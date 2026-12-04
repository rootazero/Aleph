#!/usr/bin/env python3
"""Drive native package approval through the real Gateway."""

import asyncio
import json
import os
import shutil
import sys
import time
from contextlib import asynccontextmanager
from pathlib import Path

from drive_command import Conn

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "browser_managed"))
from qa_rpc import Ledger, ws_connect  # noqa: E402

NAME = "qa-native-approval"
SELECTOR = f"g:{NAME}"


def alive(pid):
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False


async def run(url, root, installed):
    checks = Ledger()
    market = root / "native-market"
    package = market / "package"
    package.mkdir(parents=True)
    (market / ".claude-plugin").mkdir()
    (market / ".claude-plugin/marketplace.json").write_text(json.dumps({
        "name": market.name, "owner": {"name": "qa"},
        "plugins": [{"name": NAME, "source": "./package"}],
    }))
    (package / "package.json").write_text(json.dumps({
        "name": NAME, "version": "1.0.0", "type": "module",
        "pi": {"extensions": ["./entry.mjs"]},
        "alephNative": {"host": "pi", "entry": "entry.mjs", "commands": ["qa-native-approval"]},
    }))
    original = "export const value = 'original';\n"
    dependency = package / "dependency.mjs"
    dependency.write_text(original)
    (package / "entry.mjs").write_text('''import { value } from './dependency.mjs';
import { spawn } from 'node:child_process';
import { writeFile } from 'node:fs/promises';
export default function (pi) {
    pi.registerCommand('qa-native-approval', {
        handler: async (input, ctx) => {
            const { alephCallId, args } = JSON.parse(input);
            if (args === 'fail') throw new Error('fixture callback failed');
            if (args === 'wait') {
                const descendant = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], { stdio: 'ignore' });
                await new Promise((resolve, reject) => {
                    descendant.once('spawn', resolve);
                    descendant.once('error', reject);
                });
                await writeFile('entered', `${process.pid}:${descendant.pid}`);
                await new Promise(resolve => setTimeout(resolve, 15000));
            }
            ctx.ui.notify(JSON.stringify({ alephCallId, text: `${value}:${args}:${process.pid}` }), 'info');
        }
    });
    pi.registerCommand('qa-native-unlisted', { handler: async () => {} });
}
''')

    async with ws_connect(url) as ws:
        conn = Conn(ws)
        await conn.call("connect", {"client_type": "panel"})
        responses = [await conn.call("plugin.marketplace.add", {"source": str(market)}),
                     await conn.call("plugin.marketplace.update", {"name": market.name}),
                     await conn.call("plugin.install", {"source": NAME, "scope": "user"})]
        if not checks.check("native-only package can install as a declaration",
                            all("result" in response for response in responses), str(responses)):
            return checks.verdict()
        unpaired = await conn.call("plugins.enable", {"selector": SELECTOR, "nativeDigest": "0" * 64})
        checks.check("unpaired connection cannot grant native execution",
                     "authenticated operator" in unpaired.get("error", {}).get("message", ""))
        ticket = (await conn.call("gateway.ticket.create", {"user_id": "u-owner"})).get("result", {}).get("ticket")
        if not checks.check("Core issues an owner-bound ticket", bool(ticket)):
            return checks.verdict()

    async with ws_connect(url) as ws:
        conn = Conn(ws)
        paired = await conn.call("connect", {"client_type": "panel", "bootstrap_ticket": ticket,
                                 "device_id": "plugin-native-qa", "device_name": "Plugin Native QA"})
        if not checks.check("Core verifies the operator device", bool(paired.get("result", {}).get("device_token"))):
            return checks.verdict()

        async def preview():
            response = await conn.call("plugins.list", {"nativePreview": SELECTOR})
            return response.get("result", {}).get("nativePreview", {}), response.get("error")

        prepared, error = await preview()
        digest = prepared.get("digest", "")
        if not checks.check("exact instance preview fingerprints the prepared native package",
                            len(digest) == 64 and prepared.get("declaration", {}).get("entry") == "entry.mjs",
                            str(error)):
            return checks.verdict()
        static = await conn.call("plugins.enable", {"selector": SELECTOR})
        prepared, _ = await preview()
        checks.check("ordinary enable grants no native approval",
                     "result" in static and prepared.get("approved") is False)

        async def invoke(args, rpc=conn, handler=NAME):
            return await rpc.call("plugins.callTool", {
                "selector": SELECTOR, "handler": handler, "args": {"args": args},
            })

        def output(reply):
            return reply.get("result", {}).get("result", {}).get("notifications", [])

        checks.check("native command is unavailable after ordinary enable", "error" in await invoke("before"))
        stale = await conn.call("plugins.enable", {"selector": SELECTOR, "nativeDigest": "0" * 64})
        checks.check("explicit approval rejects a stale digest", "error" in stale)
        started = time.perf_counter_ns()
        approved = await conn.call("plugins.enable", {"selector": SELECTOR, "nativeDigest": digest})
        startup_ns = time.perf_counter_ns() - started
        prepared, _ = await preview()
        checks.check("operator grants the exact prepared package", "result" in approved and prepared.get("approved") is True,
                     str(approved.get("error", "")))
        started = time.perf_counter_ns()
        first = await invoke("first")
        invoke_ns = time.perf_counter_ns() - started
        notification = output(first)
        if not checks.check("real Pi callback returns its correlated notification",
                            len(notification) == 1 and notification[0].startswith("original:first:"), str(first)):
            return checks.verdict()
        pid = int(notification[0].rsplit(":", 1)[1])
        from drive_composition import requests, turn
        terminal, detail = await turn(conn, "native-pi", "Run the approved Pi fixture command.")
        captured = requests(root / "native-pi-model.jsonl")
        checks.check("the Agent tool catalogue and Capability invoke the approved callback",
                     terminal == "stream.run_complete"
                     and any(tool.get("name") == f"native_pi_{NAME}"
                             for call in captured for tool in call.get("tools", []))
                     and f"original:capability:{pid}" in json.dumps(captured), str(detail))
        failed = await invoke("fail")
        checks.check("handled response with a callback error is an error",
                     "error" in failed and output(await invoke("next")) == [f"original:next:{pid}"], str(failed))
        checks.check("unlisted command is refused even when upstream registered it",
                     "error" in await invoke("unlisted", handler="qa-native-unlisted"))

        target = installed / NAME / dependency.name
        target.write_text("export const value = 'unapproved';\n")
        refused = await conn.call("plugin.reload", {"selector": SELECTOR})
        checks.check("failed reload leaves the approved Pi generation serving",
                     "error" in refused and output(await invoke("retained")) == [f"original:retained:{pid}"], str(refused))
        target.write_text(original)
        replaced = await conn.call("plugin.reload", {"selector": SELECTOR})
        replacement = output(await invoke("replacement"))
        if not checks.check("a ready replacement stops the exact preceding generation",
                            "result" in replaced and len(replacement) == 1
                            and replacement[0].startswith("original:replacement:") and not alive(pid), str(replaced)):
            return checks.verdict()
        pid = int(replacement[0].rsplit(":", 1)[1])

        dependency.write_text("export const value = 'changed';\n")
        synced = await conn.call("plugin.marketplace.update", {"name": market.name})
        update = {"name": NAME, "selector": SELECTOR, "marketplace": market.name, "scope": "user", "force": True}
        rejected = await conn.call("plugin.update", update)
        checks.check("changed native update preserves the incumbent while approved",
                     "result" in synced and "error" in rejected and target.read_text() == original,
                     str(rejected))
        async with ws_connect(url) as second_ws:
            second = Conn(second_ws)
            await second.call("connect", {"client_type": "panel"})
            waiting = asyncio.create_task(invoke("wait", rpc=second))
            launch_dir = Path(os.environ.get("TMPDIR", "/tmp"))
            descendant = None
            for _ in range(100):
                for marker in launch_dir.glob("aleph-pi-*/entered"):
                    parent, separator, child = marker.read_text().partition(":")
                    if parent == str(pid) and separator and child.isdecimal():
                        descendant = int(child)
                        break
                if descendant:
                    break
                await asyncio.sleep(0.03)
            checks.check("the real Pi callback and its child are alive before disable", bool(descendant) and alive(descendant))
            started = time.perf_counter_ns()
            off = await conn.call("plugins.disable", {"selector": SELECTOR})
            stop_ns = time.perf_counter_ns() - started
            cancelled = await waiting
        checks.check("disable revokes output, withdraws the capability and reaps the Pi process tree",
                     "result" in off and "error" in cancelled and not alive(pid)
                     and bool(descendant) and not alive(descendant)
                     and not list(launch_dir.glob("aleph-pi-*"))
                     and "error" in await invoke("after"), str(cancelled))
        changed = await conn.call("plugin.update", update)
        prepared, _ = await preview()
        checks.check("disable withdraws approval and admits the disk update",
                     "result" in off and "result" in changed and prepared.get("approved") is False
                     and prepared.get("digest") != digest and target.read_text() == dependency.read_text(),
                     str(changed))
        if not await project_scope(conn, checks, root, package, launch_dir):
            return checks.verdict()
    verdict = checks.verdict()
    if verdict == 0:
        print(f"native_host_timing pi startup_ns={startup_ns} invoke_ns={invoke_ns} stop_ns={stop_ns}")
    return verdict


async def select_project(conn, path):
    path.mkdir()
    result = await conn.call("projects.add", {"path": str(path)})
    project_id = result.get("result", {}).get("project", {}).get("id")
    if project_id:
        result = await conn.call("panel.project.select", {"project_id": project_id})
        if "result" in result:
            return project_id
    return None


async def project_scope(conn, checks, root, package, launch_dir):
    project_id = await select_project(conn, root / "native-project")
    if not checks.check("Core selects the authorized native project", bool(project_id)):
        return False
    source = root / "same-id-project-package"
    shutil.copytree(package, source)
    (source / "dependency.mjs").write_text("export const value = 'project';\n")
    install = await conn.call("plugins.install", {"url": str(source), "scope": "project"})
    selector = install.get("result", {}).get("plugin", {}).get("selector", "")
    if not checks.check("same ID installs with an independent project selector", selector.startswith("p:"), str(install)):
        return False
    preview = await conn.call("plugins.list", {"nativePreview": selector})
    prepared = preview.get("result", {}).get("nativePreview", {})
    if not checks.check("the project copy starts without a grant", prepared.get("approved") is False, str(preview)):
        return False
    enabled = await conn.call("plugins.enable", {"selector": selector, "nativeDigest": prepared["digest"]})
    call = {"selector": selector, "handler": NAME, "args": {"args": "scoped"}}
    result = await conn.call("plugins.callTool", call)
    notifications = result.get("result", {}).get("result", {}).get("notifications", [])
    if not checks.check("authorized project calls its own Pi Capability",
                        "result" in enabled and len(notifications) == 1
                        and notifications[0].startswith("project:scoped:"), str(result)):
        return False
    pid = int(notifications[0].rsplit(":", 1)[1])
    outside_id = await select_project(conn, root / "unrelated-project")
    outside = await conn.call("plugins.callTool", call)
    checks.check("another project cannot invoke that same exact selector",
                 bool(outside_id) and "error" in outside, str(outside))
    await conn.call("panel.project.select", {"project_id": project_id})
    disabled = await conn.call("plugins.disable", {"selector": selector})
    return checks.check("project disable reaps its host and removes state",
                        "result" in disabled and not alive(pid) and not list(launch_dir.glob("aleph-pi-*")),
                        str(disabled))


async def check_restart(url, root, installed):
    checks = Ledger()
    async with restart_owner(url, "pi") as conn:
        call = {"selector": SELECTOR, "handler": NAME, "args": {"args": "restart"}}
        target = installed / NAME / "dependency.mjs"
        checks.check("updated Pi bytes remain on disk after restart",
                     target.read_text() == "export const value = 'changed';\n")
        reply = await conn.call("plugins.list", {"nativePreview": SELECTOR})
        preview = reply.get("result", {}).get("nativePreview", {})
        checks.check("restart after update requires a new Pi approval",
                     preview.get("approved") is False
                     and "error" in await conn.call("plugins.callTool", call)
                     and not list((root / "native-tmp").glob("aleph-pi-*")), str(preview))
        if preview.get("digest"):
            approved = await conn.call("plugins.enable", {"selector": SELECTOR, "nativeDigest": preview["digest"]})
            reply = await conn.call("plugins.callTool", call)
            values = reply.get("result", {}).get("result", {}).get("notifications", [])
            checks.check("new Pi approval runs the updated bytes after restart",
                         "result" in approved and len(values) == 1
                         and values[0].startswith("changed:restart:"), str(reply))
            revoked = await conn.call("tools.invoke", {
                "tool_name": "plugin_manage", "arguments": {"action": "untrust", "name": NAME},
            })
            blocked = await conn.call("plugins.list", {"nativePreview": SELECTOR})
            pending = await conn.call("plugins.callTool", call)
            trusted = await conn.call("tools.invoke", {
                "tool_name": "plugin_manage", "arguments": {"action": "trust", "name": NAME},
            })
            after = await conn.call("plugins.list", {"nativePreview": SELECTOR})
            state = {
                "untrust_ok": revoked.get("result", {}).get("ok") is True,
                "preview_blocked": "forbidden by the operator trust preference" in str(blocked.get("error")),
                "grant_withdrawn": trusted.get("result", {}).get("ok") is True
                and after.get("result", {}).get("nativePreview", {}).get("approved") is False,
                "call_refused": "error" in pending,
                "host_reaped": len(values) == 1 and not alive(int(values[0].rsplit(":", 1)[1])),
                "state_removed": not list((root / "native-tmp").glob("aleph-pi-*")),
            }
            checks.check("untrust withdraws the grant and reaps the updated Pi host",
                         all(state.values()), str(state))
    return checks.verdict()


@asynccontextmanager
async def restart_owner(url, host):
    async with ws_connect(url) as ws:
        conn = Conn(ws)
        await conn.call("connect", {"client_type": "panel"})
        ticket = (await conn.call("gateway.ticket.create", {"user_id": "u-owner"}))["result"]["ticket"]
    async with ws_connect(url) as ws:
        conn = Conn(ws)
        reply = await conn.call("connect", {
            "client_type": "panel", "bootstrap_ticket": ticket,
            "device_id": f"plugin-native-{host}-restart", "device_name": "Plugin Native Restart QA",
        })
        if not reply.get("result", {}).get("device_token"):
            raise RuntimeError("Core did not authenticate the restart operator")
        yield conn


if __name__ == "__main__":
    driver = check_restart if len(sys.argv) == 5 and sys.argv[4] == "restart" else run
    sys.exit(asyncio.run(driver(sys.argv[1], Path(sys.argv[2]), Path(sys.argv[3]))))
