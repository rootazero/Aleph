#!/usr/bin/env python3
"""Measure an isolated Gateway and its Browser processes using Linux PSS."""

import argparse
import asyncio
from contextlib import asynccontextmanager
import json
import os
import platform
import signal
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from websockets.exceptions import InvalidMessage

QA = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(QA / "browser_managed"), str(QA / "channels")]
from qa_rpc import Rpc, ran, ws_connect  # noqa: E402
from webhook_provider_lifecycle import HOST, process_table, socket_port  # noqa: E402

PROVIDER = "aleph-browser-provider"
SAMPLES = 7
INTERVAL_SECONDS = 0.5
PAGE_TITLE = "Aleph browser provider PSS fixture"


def configure(root, browser, port, *, open_policy="allow"):
    home = root / "home"
    aleph_home = home / ".aleph"
    aleph_home.mkdir(parents=True)
    profile = root / "chromium-profile"
    config = aleph_home / "config.toml"
    config.write_text(f'''[gateway]
host = "{HOST}"
port = {port}
[general]
default_provider = "qa-local"
[agents]
[[agents.list]]
id = "main"
default = true
name = "Browser PSS QA"
[providers.qa-local]
enabled = true
verified = true
protocol = "anthropic"
base_url = "http://127.0.0.1:1"
api_key = "local-fixture"
models = ["qa-model"]
[general.browser.policy]
block_private = false
[general.browser.playwright_cli]
headless = true
[general.browser.runtime]
binary_path = {json.dumps(str(browser))}
[general.browser.profiles.default]
driver = "cdp"
engine = "chromium"
user_data_dir = {json.dumps(str(profile))}
extra_args = ["--disable-gpu"]
[policies.terminal]
enabled = false
[policies.browser]
enabled = true
''' + "".join(f"\n[{section}]\nenabled = false\n" for section in (
        "cron", "heartbeat", "mcp", "acp", "evolution", "skills", "strategy", "memory",
    )), encoding="utf-8")
    (aleph_home / "approval-policy.json").write_text(json.dumps({
        "defaults": {"browser_open": open_policy}, "allowlist": [], "blocklist": [],
    }), encoding="utf-8")
    env = {key: os.environ[key] for key in ("PATH", "LANG", "LC_ALL") if key in os.environ}
    env.update(HOME=str(home), ALEPH_HOME=str(aleph_home),
               XDG_CONFIG_HOME=str(home / ".config"), XDG_DATA_HOME=str(home / ".local/share"),
               XDG_CACHE_HOME=str(home / ".cache"), NO_PROXY="127.0.0.1,localhost",
               RUST_MIN_STACK="268435456")
    return config, profile, env


def process_pss(pid):
    fields = {}
    for line in Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines():
        name, _, value = line.partition(":")
        if name in {"Pss", "Pss_Anon", "Pss_File", "Pss_Shmem"}:
            fields[name] = int(value.split()[0])
    if "Pss" not in fields:
        raise ValueError(f"missing PSS for {pid}")
    return fields


def require_unshared_gateway(gateway_pid):
    """Reject a second process using the same Gateway executable inode."""
    executable = Path(f"/proc/{gateway_pid}/exe").stat()
    for process in Path("/proc").iterdir():
        if not process.name.isdecimal() or int(process.name) == gateway_pid:
            continue
        try:
            other = (process / "exe").stat()
        except (FileNotFoundError, ProcessLookupError, PermissionError):
            continue
        if (other.st_dev, other.st_ino) == (executable.st_dev, executable.st_ino):
            raise RuntimeError(
                f"Gateway PSS may be shared with PID {process.name}; stop the concurrent fixture"
            )


def browser_tree(gateway_pid, profile, known):
    """Follow verified profile/worker roots, retaining identities across reparenting."""
    table = process_table()
    selected = set()
    marker = os.fsencode(f"--user-data-dir={profile}")
    workers = set()
    engines = set()
    active = {}
    for pid, (parent, _, _, _) in table.items():
        try:
            fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
            if fields[0] == "Z":
                continue
            active[pid] = (parent, fields[19])
            if parent == gateway_pid and Path(os.readlink(f"/proc/{pid}/exe")).name == PROVIDER:
                workers.add(pid)
            if marker in Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0"):
                engines.add(pid)
        except (FileNotFoundError, ProcessLookupError, PermissionError):
            continue
    selected.update(pid for pid, (_, started) in active.items() if known.get(pid) == started)
    selected.update(workers | engines)
    while True:
        children = {pid for pid, (ppid, _) in active.items() if ppid in selected}
        if children <= selected:
            break
        selected.update(children)
    known.update({pid: active[pid][1] for pid in selected})
    return selected, workers, engines


def stop_baseline_chromium(gateway_pid, profile, known):
    # The original CDP manager only reaps the other drivers. Exit the verified
    # test-owned Chromium process while the original Gateway remains online.
    _, _, engines = browser_tree(gateway_pid, profile, known)
    table = process_table()
    roots = [pid for pid in engines if pid in table and table[pid][0] == gateway_pid]
    if len(roots) != 1:
        raise RuntimeError(f"expected one scratch Chromium owned by Gateway, found {roots}")
    signal_owned_process(roots[0], known, signal.SIGTERM)


def signal_owned_process(pid, known, signum):
    process = os.pidfd_open(pid)
    try:
        fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
        if known[pid] != fields[19]:
            raise RuntimeError(f"PID {pid} no longer identifies the measured process")
        signal.pidfd_send_signal(process, signum)
    finally:
        os.close(process)


def summarize(samples):
    return {"median": statistics.median(samples), "min": min(samples), "max": max(samples)}


async def measure(gateway_pid, profile, known, worker_expected, engine_expected):
    rows = []
    while len(rows) < SAMPLES:
        selected, workers, engines = browser_tree(gateway_pid, profile, known)
        if bool(workers) != worker_expected or bool(engines) != engine_expected:
            raise RuntimeError(f"unexpected Browser processes: workers={workers}, engines={engines}")
        if not engine_expected and not worker_expected and selected:
            raise RuntimeError(f"previous Browser descendants remain: {selected}")
        require_unshared_gateway(gateway_pid)
        try:
            gateway = process_pss(gateway_pid)
            browser_pss = sum(process_pss(pid)["Pss"] for pid in selected)
            rows.append({
                "gateway_kib": gateway["Pss"],
                "gateway_anon_kib": gateway.get("Pss_Anon"),
                "gateway_file_kib": gateway.get("Pss_File"),
                "gateway_shmem_kib": gateway.get("Pss_Shmem"),
                "browser_tree_kib": browser_pss,
                "total_kib": gateway["Pss"] + browser_pss,
                "browser_pids": sorted(selected),
            })
        except (FileNotFoundError, ProcessLookupError):
            # Resample a coherent view when a short-lived Chromium helper exits.
            pass
        await asyncio.sleep(INTERVAL_SECONDS)
    numeric_keys = [key for key in rows[0] if key != "browser_pids"
                    and all(row[key] is not None for row in rows)]
    return {"samples": rows, **{key: summarize([row[key] for row in rows]) for key in numeric_keys}}


async def serve_page(reader, writer):
    try:
        await reader.readuntil(b"\r\n\r\n")
        body = f"<!doctype html><title>{PAGE_TITLE}</title><h1>{PAGE_TITLE}</h1>".encode()
        writer.write(f"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: text/html\r\n"
                     f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
        await writer.drain()
    except (asyncio.IncompleteReadError, ConnectionResetError):
        # Chromium may open and then discard a speculative connection.
        pass
    finally:
        writer.close()
        await writer.wait_closed()


@asynccontextmanager
async def connect(gateway, port):
    while gateway.poll() is None:
        try:
            ws = await ws_connect(f"ws://{HOST}:{port}/ws")
        except (OSError, InvalidMessage):
            # A listener may accept and close before its HTTP router is ready.
            await asyncio.sleep(0.2)
        else:
            try:
                yield ws
            finally:
                await ws.close()
            return
    raise RuntimeError(f"Gateway exited {gateway.returncode} during startup")


async def provider_status(rpc, required=True):
    reply = await rpc.call("capabilities.describe", {"namespace": "aleph/resources"})
    if "error" in reply:
        raise RuntimeError(f"capabilities.describe: {reply['error']}")
    rows = reply.get("result", {}).get("capabilities", [])
    matches = [row["descriptor"]["provider_status"] for row in rows
               if row["descriptor"]["id"] == "aleph/resources/browser.runtime"]
    if not required and not matches:
        return None
    if len(matches) != 1:
        raise RuntimeError(f"expected one Browser Provider capability: {reply}")
    return matches[0]


async def passive_status(rpc, required=True):
    for method in ("browser_config.get", "tools.catalog"):
        reply = await rpc.call(method, {})
        if "error" in reply:
            raise RuntimeError(f"{method}: {reply['error']}")
    return await provider_status(rpc, required=required)


async def check_cold_variant(args, root, policy, expected_state, *, denied=False):
    """Run passive discovery and optionally assert approval denial before activation."""
    root.mkdir()
    port = socket_port()
    config, profile, env = configure(root, args.chrome, port, open_policy="deny" if denied else "allow")
    config.write_text(config.read_text().replace("[policies.browser]\nenabled = true", policy))
    with (root / "gateway.log").open("wb") as log:
        gateway = subprocess.Popen([args.server, "--config", config, "--port", str(port), "start"],
                                   cwd=root, env=env, stdout=log, stderr=subprocess.STDOUT)
        try:
            async with asyncio.timeout(40), connect(gateway, port) as ws:
                rpc = Rpc(ws)
                connected = await rpc.call("connect", {"client_info": {"name": "qa-browser-provider-cold"}})
                if "error" in connected:
                    raise RuntimeError(f"connect: {connected['error']}")
                status = await passive_status(rpc)
                if denied:
                    ok, result = await rpc.invoke(
                        "browser_open", {"url": f"http://{HOST}:1/", "profile": "default"}
                    )
                    if ran(ok, result) or "Action denied by approval policy" not in json.dumps(result):
                        raise RuntimeError(f"browser_open did not reach the approval denial: {result}")
                    status = await provider_status(rpc)
                if status["state"] != expected_state or status["generation"] != 0:
                    raise RuntimeError(f"unexpected dormant state with {policy!r}: {status}")
                if browser_tree(gateway.pid, profile, {})[0]:
                    raise RuntimeError(f"Browser processes started during dormant QA with {policy!r}")
                return status["state"]
        finally:
            stop_gateway(gateway)


def stop_gateway(gateway):
    if gateway.poll() is None:
        gateway.terminate()
        try:
            gateway.wait(timeout=20)
        except subprocess.TimeoutExpired:
            gateway.kill()
            gateway.wait()


async def run(args, root):
    port = socket_port()
    config, profile, env = configure(root, args.chrome, port)
    page = await asyncio.start_server(serve_page, HOST, 0)
    page_url = f"http://{HOST}:{page.sockets[0].getsockname()[1]}/"
    with (root / "gateway.log").open("wb") as log:
        gateway = subprocess.Popen([args.server, "--config", config, "--port", str(port), "start"],
                                   cwd=root, env=env, stdout=log, stderr=subprocess.STDOUT)
        try:
            async with page, asyncio.timeout(200):
                async with connect(gateway, port) as ws:
                    rpc = Rpc(ws)
                    connected = await rpc.call("connect", {"client_info": {"name": "qa-browser-provider-pss"}})
                    if "error" in connected:
                        raise RuntimeError(f"connect: {connected['error']}")
                    known = {}
                    status = await passive_status(rpc, required=args.provider)
                    if args.provider and (status["state"] != "Cold" or status["generation"] != 0):
                        raise RuntimeError(f"Browser Provider activated by a passive query: {status}")
                    await asyncio.sleep(5)
                    cold = await measure(gateway.pid, profile, known, False, False)
                    ok, result = await rpc.invoke("browser_open", {"url": page_url, "profile": "default"})
                    if not ran(ok, result) or not result.get("tab_id"):
                        raise RuntimeError(f"browser_open did not load fixture: {result}")
                    ok, result = await rpc.invoke("browser_snapshot", {"profile": "default"})
                    if not ran(ok, result) or PAGE_TITLE not in json.dumps(result):
                        raise RuntimeError(f"browser_snapshot did not observe fixture: {result}")
                    active = await measure(gateway.pid, profile, known, args.provider, True)
                    if args.provider:
                        ready = await provider_status(rpc)
                        if ready.get("state") != "Ready" or not ready.get("accepting"):
                            raise RuntimeError(f"Browser Provider did not become ready: {ready}")
                        replace_browser_policy(config, "enabled = true", "enabled = false")
                        reply = await rpc.call("config.reload", {})
                        require_reload(reply, "Disabled")
                    else:
                        stop_baseline_chromium(gateway.pid, profile, known)
                    while browser_tree(gateway.pid, profile, known)[0]:
                        await asyncio.sleep(0.5)
                    stopped = await measure(gateway.pid, profile, known, False, False)
                    lifecycle = None
                    if args.provider:
                        disabled = await provider_status(rpc)
                        if disabled.get("state") != "Disabled" or disabled.get("cleanup_unconfirmed"):
                            raise RuntimeError(f"Browser Provider stop was unconfirmed: {disabled}")
                        ok, denied = await rpc.invoke("browser_open", {"url": page_url, "profile": "default"})
                        if ran(ok, denied):
                            raise RuntimeError(f"browser_open succeeded while disabled: {denied}")
                        if browser_tree(gateway.pid, profile, known)[0]:
                            raise RuntimeError("browser_open while disabled created a browser process")
                        replace_browser_policy(config, "enabled = false", "enabled = true")
                        resumed = await rpc.call("config.reload", {})
                        require_reload(resumed, "Cold")
                        if browser_tree(gateway.pid, profile, known)[0]:
                            raise RuntimeError(f"re-enable did not leave the provider dormant: {resumed}")
                        ok, reopened = await rpc.invoke("browser_open", {"url": page_url, "profile": "default"})
                        restarted = await provider_status(rpc)
                        if not ran(ok, reopened) or restarted["generation"] <= ready["generation"]:
                            raise RuntimeError(f"fresh generation activation failed: {reopened}, {restarted}")
                        lifecycle = await verify_worker_crash(
                            rpc, gateway.pid, profile, known, page_url, restarted["generation"]
                        )
                        lifecycle["disabled_generation"] = disabled["generation"]
                        lifecycle["reenabled_generation"] = restarted["generation"]
                        lifecycle["rejected_replacement_generation"] = await verify_bad_replacement(
                            rpc, config, lifecycle["recovered_generation"]
                        )
                    return {"cold": cold, "active": active, "stopped": stopped,
                            "stop_trigger": "disable" if args.provider else "fixture_chromium_sigterm",
                            **({"lifecycle": lifecycle} if lifecycle is not None else {})}
        finally:
            stop_gateway(gateway)


def replace_browser_policy(config, current, replacement):
    text = config.read_text()
    before = f"[policies.browser]\n{current}"
    if text.count(before) != 1:
        raise RuntimeError("expected exactly one matching Browser Provider policy section")
    pending = config.with_suffix(".pending")
    pending.write_text(text.replace(before, f"[policies.browser]\n{replacement}"))
    pending.replace(config)


async def verify_bad_replacement(rpc, config, generation):
    missing = f"qa-absent-{os.urandom(8).hex()}"
    bad_policy = f'enabled = true\nprovider_revision = "{missing}"'
    replace_browser_policy(config, "enabled = true", bad_policy)
    try:
        reply = await rpc.call("config.reload", {})
        result = reply.get("result") or {}
        if result.get("ok") is not False or not any(
                failure.get("subsystem") == "policies.browser" for failure in result.get("failed", [])):
            raise RuntimeError(f"config.reload did not reject the missing Browser Provider: {reply}")
        status = await provider_status(rpc)
        if status["state"] != "Ready" or status["generation"] != generation or not status["accepting"]:
            raise RuntimeError(f"rejected replacement disrupted the current Browser Provider: {status}")
        return generation
    finally:
        replace_browser_policy(config, bad_policy, "enabled = true")
        require_reload(await rpc.call("config.reload", {}), "Ready")


async def verify_worker_crash(rpc, gateway_pid, profile, known, page_url, generation):
    _, workers, engines = browser_tree(gateway_pid, profile, known)
    if len(workers) != 1 or not engines:
        raise RuntimeError(f"crash test needs an active Browser tree: {workers=}, {engines=}")
    signal_owned_process(next(iter(workers)), known, signal.SIGKILL)
    async with asyncio.timeout(35):
        while True:
            status = await provider_status(rpc)
            if (status["state"] == "Cold" and not status["cleanup_unconfirmed"]
                    and not browser_tree(gateway_pid, profile, known)[0]):
                break
            await asyncio.sleep(0.25)
    ok, result = await rpc.invoke("browser_open", {"url": page_url, "profile": "default"})
    recovered = await provider_status(rpc)
    if not ran(ok, result) or recovered["state"] != "Ready" or recovered["generation"] <= generation:
        raise RuntimeError(f"Browser Provider did not recover from worker death: {result}, {recovered}")
    return {"crashed_generation": generation, "recovered_generation": recovered["generation"]}


def require_reload(reply, expected_state):
    result = reply.get("result") or {}
    receipt = result.get("browser_provider") or {}
    snapshot = receipt.get("snapshot") or {}
    if (not result.get("ok") or not receipt.get("persisted") or not receipt.get("applied")
            or snapshot.get("state") != expected_state or snapshot.get("cleanup_unconfirmed")):
        raise RuntimeError(f"config.reload did not confirm Browser Provider {expected_state}: {reply}")


async def verify(args, root):
    measured = await run(args, root)
    if args.provider:
        measured["cold_start_variants"] = {
            "disabled": await check_cold_variant(
                args, root / "disabled", "[policies.browser]\nenabled = false", "Disabled"
            ),
            "approval_denied": await check_cold_variant(
                args, root / "denied", "[policies.browser]\nenabled = true", "Cold", denied=True
            ),
            "missing_revision": await check_cold_variant(
                args, root / "missing-revision",
                f'[policies.browser]\nenabled = true\nprovider_revision = "qa-absent-{os.urandom(8).hex()}"',
                "Cold",
            ),
        }
    return measured


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, required=True)
    parser.add_argument("--chrome", type=Path, required=True)
    parser.add_argument("--provider", action="store_true", help="expect an installed Browser Provider")
    args = parser.parse_args()
    if platform.system() != "Linux":
        parser.error("Linux /proc PSS is required")
    args.server = args.server.resolve(strict=True)
    args.chrome = args.chrome.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="aleph-browser-pss-") as scratch:
        root = Path(scratch)
        try:
            results = asyncio.run(verify(args, root))
        except Exception:
            for log in sorted(root.rglob("gateway.log")):
                print(f"{log.relative_to(root)}:", file=sys.stderr)
                print("\n".join(log.read_text(errors="replace").splitlines()[-35:]), file=sys.stderr)
            raise
        print(json.dumps({"server": str(args.server), "chrome": str(args.chrome),
                          "kernel": platform.release(), "captured_unix_secs": int(time.time()),
                          **results}, indent=2))


if __name__ == "__main__":
    main()
