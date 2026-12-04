#!/usr/bin/env python3
"""Exercise the real DSH profile and its structured Agent outcomes over Gateway."""

import asyncio
import json
import subprocess
import sys
import time
from pathlib import Path

from drive_native import Conn, Ledger, alive, ws_connect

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
    ]))


async def run(url, root):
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

        installed = await install(NAME)
        if not checks.check("native-only DSH declaration installs", "result" in installed, str(installed)):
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

        start = time.perf_counter_ns()
        disabled = await conn.call("plugins.disable", {"selector": SELECTOR})
        stop_ns = time.perf_counter_ns() - start
        withdrawn = await call_agent(SELECTOR)
        checks.check("DSH stop withdraws the Agent, reaps its PID and removes state",
                     "result" in disabled and "error" in withdrawn and bool(pid) and not alive(pid)
                     and not list(tmp.glob("aleph-dsh-*")), str(disabled))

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
    verdict = checks.verdict()
    if verdict == 0:
        print(f"native_host_timing dsh startup_ns={startup_ns} invoke_ns={invoke_ns} stop_ns={stop_ns}")
    return verdict


if __name__ == "__main__":
    if sys.argv[1] == "prepare":
        prepare(Path(sys.argv[2]).resolve(), Path(sys.argv[3]).resolve(strict=True), sys.argv[4])
    else:
        sys.exit(asyncio.run(run(sys.argv[1], Path(sys.argv[2]).resolve())))
