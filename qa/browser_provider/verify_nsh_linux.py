#!/usr/bin/env python3
"""Exercise the Browser Provider from an unpacked Linux NSH release."""

import argparse
import asyncio
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile

import measure_linux as fixture


LOCAL_PORT = 18790
DESKTOP_ENV = (
    "XDG_RUNTIME_DIR",
    "WAYLAND_DISPLAY",
    "DISPLAY",
    "DBUS_SESSION_BUS_ADDRESS",
    "XDG_CURRENT_DESKTOP",
)


def expect(condition, detail):
    if not condition:
        raise RuntimeError(detail)


def packaged_gateway(shell_pid, gateway_path):
    children = Path(f"/proc/{shell_pid}/task/{shell_pid}/children").read_text().split()
    for pid in map(int, children):
        try:
            if Path(f"/proc/{pid}/exe").resolve(strict=True) == gateway_path:
                return pid
        except FileNotFoundError:
            continue
    raise RuntimeError("NSH did not launch the Gateway from this package")


async def verify(packaged, browser, scratch):
    probe = await asyncio.start_server(fixture.serve_page, fixture.HOST, LOCAL_PORT)
    probe.close()
    await probe.wait_closed()
    page = await asyncio.start_server(fixture.serve_page, fixture.HOST, 0)
    page_url = f"http://{fixture.HOST}:{page.sockets[0].getsockname()[1]}/"
    config, profile, env = fixture.configure(scratch, browser, LOCAL_PORT)
    env.update({key: os.environ[key] for key in DESKTOP_ENV if key in os.environ})
    log_path = scratch / "nsh.log"
    gateway_fd = None

    async with page, asyncio.timeout(120):
        with log_path.open("wb") as log:
            shell = subprocess.Popen(
                [packaged / "Aleph"], cwd=packaged, env=env,
                stdout=log, stderr=subprocess.STDOUT, start_new_session=True,
            )
            try:
                async with fixture.connect(shell, LOCAL_PORT) as ws:
                    gateway = packaged_gateway(shell.pid, packaged / "aleph-server")
                    gateway_fd = os.pidfd_open(gateway)
                    rpc = fixture.Rpc(ws)
                    connected = await rpc.call("connect", {"client_info": {"name": "nsh-browser-qa"}})
                    expect(connected.get("result"), connected)

                    cold = await fixture.passive_status(rpc)
                    expect(cold["state"] == "Cold" and cold["generation"] == 0, cold)
                    expect(not fixture.browser_tree(gateway, profile, {})[0], "Browser already running")

                    ok, opened = await rpc.invoke("browser_open", {"url": page_url, "profile": "default"})
                    expect(fixture.ran(ok, opened), opened)
                    ok, snapshot = await rpc.invoke("browser_snapshot", {"profile": "default"})
                    expect(fixture.ran(ok, snapshot) and fixture.PAGE_TITLE in json.dumps(snapshot), snapshot)
                    ready = await fixture.provider_status(rpc)
                    expect(ready["state"] == "Ready", ready)

                    known = {}
                    live, workers, engines = fixture.browser_tree(gateway, profile, known)
                    expect(len(workers) == 1 and engines, f"Unexpected Browser process tree: {live}")
                    worker = Path(f"/proc/{next(iter(workers))}/exe").resolve(strict=True)
                    providers = packaged / "aleph-providers" / "browser"
                    expect(worker.is_relative_to(providers), f"Provider is outside the package: {worker}")

                    fixture.replace_browser_policy(config, "enabled = true", "enabled = false")
                    async with asyncio.timeout(35):
                        reply = await rpc.call("config.reload", {})
                        fixture.require_reload(reply, "Disabled")
                        disabled = reply["result"]["browser_provider"]["snapshot"]
                    async with asyncio.timeout(15):
                        while fixture.browser_tree(gateway, profile, known)[0]:
                            await asyncio.sleep(0.2)
                    return {
                        "package": str(packaged),
                        "gateway_pid": gateway,
                        "browser_provider": str(worker.relative_to(packaged)),
                        "cold": cold["state"],
                        "ready": ready["state"],
                        "disabled": disabled["state"],
                        "browser_processes_after_stop": 0,
                    }
            finally:
                if gateway_fd is None:
                    try:
                        gateway_fd = os.pidfd_open(packaged_gateway(shell.pid, packaged / "aleph-server"))
                    except (FileNotFoundError, ProcessLookupError, RuntimeError):
                        pass
                if gateway_fd is not None:
                    try:
                        signal.pidfd_send_signal(gateway_fd, signal.SIGTERM)
                    except ProcessLookupError:
                        pass
                    os.close(gateway_fd)
                shell.terminate()
                try:
                    await asyncio.to_thread(shell.wait, timeout=5)
                except subprocess.TimeoutExpired:
                    shell.kill()
                    await asyncio.to_thread(shell.wait)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path, help="unpacked Aleph directory containing the NSH launcher")
    parser.add_argument("--chrome", type=Path, required=True, help="Chromium or Google Chrome executable")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="aleph-nsh-linux-qa-") as directory:
        scratch = Path(directory)
        try:
            result = asyncio.run(verify(args.package.resolve(strict=True), args.chrome.resolve(strict=True), scratch))
        except Exception:
            for path in (scratch / "nsh.log", *sorted((scratch / "home/.aleph/logs").glob("*"))):
                if path.is_file():
                    print(path.name, *path.read_text(errors="replace").splitlines()[-20:], sep="\n", file=sys.stderr)
            raise
        print(json.dumps(result))


if __name__ == "__main__":
    main()
