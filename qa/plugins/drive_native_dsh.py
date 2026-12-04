#!/usr/bin/env python3
"""Exercise the real DSH profile and its structured Agent outcomes over Gateway."""

import asyncio
import json
import shutil
import subprocess
import sys
import time
from pathlib import Path

from drive_native import Conn, Ledger, alive, restart_owner, select_project, ws_connect

NAME = "qa-native-dsh"
SELECTOR = f"g:{NAME}"
ALLOWED = "qa_cordis_allow"
DENIED = "qa_cordis_deny"
MISSING = "qa_cordis_missing"


def prepare(root, dsh, bun):
    tools = dsh.parents[2] / "dsh-tools/lib/index.js"
    fixture = Path(__file__).parent / "fixtures/native/dsh/component.mjs"
    entry = root / "component.mjs"
    entry.write_text(fixture.read_text().replace("'@deepseek-ai/dsh-tools'", json.dumps(str(tools))))
    bundle = root / "bundle.mjs"
    subprocess.run([bun, "build", str(entry), "--target=node", "--format=esm", "--outfile", str(bundle)], check=True)
    for name, tool in [(NAME, ALLOWED), (f"{NAME}-missing", MISSING)]:
        package = root / name
        (package / "lib").mkdir(parents=True)
        (package / "lib/bundle.mjs").write_bytes(bundle.read_bytes())
        (package / "patch.yml").write_text("[]\n")
        (package / "package.json").write_text(json.dumps({
            "name": name, "version": "1.0.0", "type": "module",
            "dsh": {"bundle": {"patch": "patch.yml"}},
            "alephNative": {"host": "dsh", "bundle": "lib/bundle.mjs", "tools": [tool]},
        }))
    (root / "native-dsh-tools.json").write_text(json.dumps([
        [{"name": ALLOWED, "input": {}}, {"name": DENIED, "input": {}}], None,
        {"name": ALLOWED, "input": {"hold": True}}, None,
    ]))


async def run(url, root, installed):
    checks = Ledger()
    tmp = root / "native-tmp"
    async with ws_connect(url) as ws:
        conn = Conn(ws)
        await conn.call("connect", {"client_type": "panel"})
        ticket = (await conn.call("gateway.ticket.create", {"user_id": "u-owner"})).get("result", {}).get("ticket")
        if not checks.check("Core issued an owner ticket", bool(ticket)):
            return checks.verdict()

    async with ws_connect(url) as ws:
        conn = Conn(ws)
        paired = await conn.call("connect", {"client_type": "panel", "bootstrap_ticket": ticket,
                                 "device_id": "plugin-native-dsh-qa", "device_name": "Plugin Native DSH QA"})
        if not checks.check("Core authenticated the operator", bool(paired.get("result", {}).get("device_token"))):
            return checks.verdict()

        async def install(name):
            return await conn.call("plugins.install", {"url": str(root / name), "scope": "user"})

        async def preview(selector):
            result = await conn.call("plugins.list", {"nativePreview": selector})
            return result.get("result", {}).get("nativePreview", {}).get("digest")

        async def call_agent(selector):
            return await conn.call("plugins.callAgent", {"selector": selector, "prompt": "Exercise the Cordis tools"})

        install_reply = await install(NAME)
        if not checks.check("native-only DSH declaration installs", "result" in install_reply, str(install_reply)):
            return checks.verdict()
        absent = await call_agent(SELECTOR)
        checks.check("installation alone exposes no callable DSH Agent", "error" in absent, str(absent))

        digest = await preview(SELECTOR)
        if not checks.check("Core previews the approved Cordis bundle", bool(digest)):
            return checks.verdict()
        start = time.perf_counter_ns()
        enabled = await conn.call("plugins.enable", {"selector": SELECTOR, "nativeDigest": digest})
        startup_ns = time.perf_counter_ns() - start
        if not checks.check("real DSH ACP Agent mounts after explicit approval", "result" in enabled, str(enabled)):
            return checks.verdict()

        start = time.perf_counter_ns()
        response = await call_agent(SELECTOR)
        invoke_ns = time.perf_counter_ns() - start
        result = response.get("result", {}).get("result", {})
        calls = result.get("toolCalls", {})
        allowed = [row for row in calls.values() if row.get("name") == ALLOWED]
        denied = [row for row in calls.values() if row.get("name") == DENIED]
        markers = list(tmp.glob(f"aleph-dsh-*/{ALLOWED}.called"))
        pid = int(markers[0].read_text()) if len(markers) == 1 else None
        checks.check("real ACP returns the session and correlated approved tool outcome",
                     bool(pid) and alive(pid) and bool(result.get("sessionId"))
                     and result.get("stopReason") == "end_turn" and len(allowed) == 1
                     and allowed[0].get("status") == "completed"
                     and f"EXECUTED:{ALLOWED}:{pid}" in json.dumps(allowed), str(response))
        checks.check("Cordis guard denies the unapproved tool before its body",
                     len(denied) == 1 and denied[0].get("status") == "failed"
                     and "outside the Aleph native plugin approval" in json.dumps(denied)
                     and not list(tmp.glob(f"aleph-dsh-*/{DENIED}.called")), str(denied))

        bundle = installed / NAME / "lib/bundle.mjs"
        original = bundle.read_bytes()
        bundle.write_bytes(original + b"\n// Changed native bytes\n")
        refused_reload = await conn.call("plugin.reload", {"selector": SELECTOR})
        checks.check("DSH rejects an unapproved replacement and retains the approved process",
                     "error" in refused_reload and bool(pid) and alive(pid), str(refused_reload))
        bundle.write_bytes(original)
        reloaded = await conn.call("plugin.reload", {"selector": SELECTOR})
        checks.check("a ready DSH replacement retires the preceding generation",
                     "result" in reloaded and bool(pid) and not alive(pid) and not markers[0].exists(),
                     str(reloaded))

        async with ws_connect(url) as second_ws:
            other = Conn(second_ws)
            await other.call("connect", {"client_type": "panel"})
            waiting = asyncio.create_task(other.call("plugins.callAgent", {
                "selector": SELECTOR, "prompt": "Hold an approved Cordis tool in flight",
            }))
            parent = child = None
            for _ in range(100):
                entered = list(tmp.glob("aleph-dsh-*/entered"))
                if len(entered) == 1:
                    parent, child = map(int, entered[0].read_text().split(":"))
                    break
                if waiting.done():
                    break
                await asyncio.sleep(0.05)
            checks.check("Cordis tool body and its child are live before the disable",
                         bool(parent and child) and alive(parent) and alive(child))
            start = time.perf_counter_ns()
            disabled = await conn.call("plugins.disable", {"selector": SELECTOR})
            stop_ns = time.perf_counter_ns() - start
            cancelled = await waiting
        withdrawn = await call_agent(SELECTOR)
        checks.check("DSH disable withdraws the Agent, discards late results and reaps the process tree",
                     "result" in disabled and "error" in withdrawn and "error" in cancelled
                     and bool(parent and child) and not alive(parent) and not alive(child)
                     and not list(tmp.glob("aleph-dsh-*")), str(cancelled))

        missing_name = f"{NAME}-missing"
        missing_selector = f"g:{missing_name}"
        missing_install = await install(missing_name)
        missing_digest = await preview(missing_selector)
        checks.check("unverified Cordis tool may be declared for review",
                     "result" in missing_install and bool(missing_digest), str(missing_install))
        if missing_digest:
            refused = await conn.call("plugins.enable", {"selector": missing_selector, "nativeDigest": missing_digest})
            unreachable = await call_agent(missing_selector)
            checks.check("ACP startup without the approved tool never publishes an Agent",
                         "error" in refused and "error" in unreachable
                         and not list(tmp.glob("aleph-dsh-*")), str(refused))
            await conn.call("plugins.disable", {"selector": missing_selector})

        if not await project_scope(conn, checks, root, tmp):
            return checks.verdict()
        bundle.write_bytes(original + b"\n// Updated after DSH disable\n")
    verdict = checks.verdict()
    if verdict == 0:
        print(f"native_host_timing dsh startup_ns={startup_ns} invoke_ns={invoke_ns} stop_ns={stop_ns}")
    return verdict


async def project_scope(conn, checks, root, tmp):
    project_id = await select_project(conn, root / "dsh-project")
    if not checks.check("Core selects the authorized DSH project", bool(project_id)):
        return False
    project_package = root / "dsh-project-package"
    shutil.copytree(root / NAME, project_package)
    installed = await conn.call("plugins.install", {"url": str(project_package), "scope": "project"})
    selector = installed.get("result", {}).get("plugin", {}).get("selector", "")
    if not checks.check("same DSH ID has an independent selector", selector.startswith("p:"), str(installed)):
        return False
    preview = await conn.call("plugins.list", {"nativePreview": selector})
    grant = preview.get("result", {}).get("nativePreview", {})
    if not checks.check("DSH project copy starts without approval",
                        grant.get("approved") is False and bool(grant.get("digest")), str(preview)):
        return False
    enabled = await conn.call("plugins.enable", {"selector": selector, "nativeDigest": grant["digest"]})
    request = {"selector": selector, "prompt": "Run the scoped DSH Agent"}
    response = await conn.call("plugins.callAgent", request)
    checks.check("the authorized project uses the DSH Agent Capability",
                 "result" in enabled and bool(response.get("result", {}).get("result", {}).get("sessionId")),
                 str(response))
    outsider = await select_project(conn, root / "dsh-unrelated-project")
    rejected = await conn.call("plugins.callAgent", request)
    checks.check("another project cannot invoke the DSH Agent selector", bool(outsider) and "error" in rejected)
    await conn.call("panel.project.select", {"project_id": project_id})
    disabled = await conn.call("plugins.disable", {"selector": selector})
    return checks.check("DSH project disable removes its private state",
                        "result" in disabled and not list(tmp.glob("aleph-dsh-*")))


async def check_restart(url, root, installed):
    checks = Ledger()
    async with restart_owner(url, "dsh") as conn:
        bundle = installed / NAME / "lib/bundle.mjs"
        checks.check("updated DSH bytes remain on disk after restart",
                     bundle.read_bytes().endswith(b"\n// Updated after DSH disable\n"))
        response = await conn.call("plugins.list", {"nativePreview": SELECTOR})
        approval = response.get("result", {}).get("nativePreview", {})
        call = {"selector": SELECTOR, "prompt": "Run the newly approved DSH Agent"}
        checks.check("restart does not revive the previous DSH approval",
                     approval.get("approved") is False and "error" in await conn.call("plugins.callAgent", call)
                     and not list((root / "native-tmp").glob("aleph-dsh-*")), str(approval))
        if approval.get("digest"):
            enabled = await conn.call("plugins.enable", {"selector": SELECTOR, "nativeDigest": approval["digest"]})
            answer = await conn.call("plugins.callAgent", call)
            checks.check("the new DSH approval enables the updated Agent",
                         "result" in enabled and bool(answer.get("result", {}).get("result", {}).get("sessionId")),
                         str(answer))
            disabled = await conn.call("plugins.disable", {"selector": SELECTOR})
            checks.check("updated DSH host is reclaimed",
                         "result" in disabled and not list((root / "native-tmp").glob("aleph-dsh-*")))
    return checks.verdict()


if __name__ == "__main__":
    if sys.argv[1] == "prepare":
        prepare(Path(sys.argv[2]).resolve(), Path(sys.argv[3]).resolve(strict=True), sys.argv[4])
    else:
        driver = check_restart if len(sys.argv) == 5 and sys.argv[4] == "restart" else run
        sys.exit(asyncio.run(driver(sys.argv[1], Path(sys.argv[2]).resolve(), Path(sys.argv[3]).resolve())))
