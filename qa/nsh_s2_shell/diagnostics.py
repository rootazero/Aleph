#!/usr/bin/env python3
"""Run populated diagnostics through a real TLS Gateway and optional Linux shell."""

import argparse
import asyncio
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
from contextlib import closing
import sqlite3
import subprocess
import tempfile
import time

from desktop_ipc import desktop_rpc
from diagnostics_fixture import (CHILD_TASK, SECOND_CHILD_TASK, MEMBER, ROOT_PROMPT,
                                 TRANSCRIPT_TEXT, seed_traces)
from run import Gateway, fixture_port, pairing_ticket, sha256, write_config
from verify_loop_wakeups import WakeupModel, most_recent_user_input


class DiagnosticsModel(WakeupModel):
    """Emit bounded natural delegation through the real model/tool protocol."""

    async def respond_model(self, writer, request, text):
        messages = request["messages"]
        user_index, prompt = most_recent_user_input(messages)
        has_result = any(isinstance(message["content"], list) and any(
            block.get("type") == "tool_result" for block in message["content"]
        ) for message in messages[user_index + 1:])
        tasks = [CHILD_TASK, SECOND_CHILD_TASK] if prompt == ROOT_PROMPT else []
        tools = [tool["name"] for tool in request.get("tools", [])]
        self.requests.append({"prompt": prompt, "delegate": tasks if not has_result and tools else [], "tools": tools})
        if tasks and not has_result and tools:
            assert "subagent" in tools, f"subagent tool unavailable: {tools}"
            body = self.tool_use(request, "subagent", {
                "action": "run", "batch_tasks": [{"task": task} for task in tasks],
                "context": "isolated", "timeout_secs": 120, "run_in_background": True,
            })
        else:
            # Call the inherited SSE formatter directly to preserve the production provider shape.
            body = super(WakeupModel, self).sse(request, TRANSCRIPT_TEXT if tools else "[]")
        self.respond(writer, body, "text/event-stream")


def machine_state():
    """Capture contention alongside measurements without inspecting process arguments."""
    commands = subprocess.check_output(["ps", "-eo", "comm="], text=True).splitlines()
    return {"load_average": os.getloadavg(),
            "memory_kib": {line.split(":")[0]: int(line.split()[1])
                           for line in Path("/proc/meminfo").read_text().splitlines()
                           if line.split(":")[0] in {"MemTotal", "MemAvailable", "SwapTotal", "SwapFree"}},
            "concurrent_processes": {name: commands.count(name)
                                     for name in ("cargo", "rustc", "nsh", "chromium", "aleph-server")}}


def package_info(directory):
    files = sorted(path for path in directory.rglob("*") if path.is_file())
    digest = hashlib.sha256()
    total = 0
    for path in files:
        encoded = path.read_bytes()
        total += len(encoded)
        digest.update(str(path.relative_to(directory)).encode() + b"\0" + encoded)
    return {"path": str(directory), "files": len(files), "bytes": total, "sha256": digest.hexdigest()}


def seed_native(endpoint, data, out):
    """Create actual operator-owned sibling runs without requiring a Web package."""
    with desktop_rpc(endpoint, name="diagnostics-native-seed") as call:
        sent = call("chat.send", {"message": data["root_prompt"], "channel": "gui:release-review"})
        deadline = time.monotonic() + 120
        while time.monotonic() < deadline:
            tree = call("subagent.tree", {"root_session": sent["session_key"]})
            nodes = tree["nodes"]
            if len(nodes) == 2 and all(node["lifecycle"] == "completed" for node in nodes):
                assert {node["task"] for node in nodes} == {data["child_task"], data["second_child_task"]}
                assert all(not node.get("parent_id") for node in nodes)
                (out / "native-seed.json").write_text(json.dumps({"sent": sent, "tree": tree}, indent=2) + "\n")
                return
            time.sleep(0.25)
        raise AssertionError(f"native sibling runs did not complete: {tree}")


def read_scoped_audit(database, expected):
    """Select only the expected cross-user read identifiers, without content."""
    with closing(sqlite3.connect(database)) as db, db:
        rows = db.execute("SELECT detail FROM security_audit_log WHERE event_type='scoped_content_read' AND actor_user=? AND session_id=?",
                          (expected["actor"], expected["session_id"])).fetchall()
    found = set()
    for (detail,) in rows:
        method = detail.split(":", 1)[0]
        if method in expected["methods"] and re.search(rf"\brun {re.escape(expected['run_id'])}(?:\s|$)", detail):
            found.add(method)
    return [{"method": method, "actor": expected["actor"], "session_id": expected["session_id"],
             "run_id": expected["run_id"]} for method in expected["methods"] if method in found]


def persist_scoped_audit(aleph, out):
    expected = json.loads((out / "audit-reads.json").read_text())
    deadline = time.monotonic() + 10
    while True:
        evidence = read_scoped_audit(aleph / "data/security.db", expected)
        (out / "scoped-content-read.json").write_text(json.dumps(evidence, indent=2) + "\n")
        if len(evidence) == len(expected["methods"]):
            return
        assert time.monotonic() < deadline, f"missing ScopedContentRead methods for {expected['run_id']}"
        time.sleep(0.1)


async def scenario(args, out, root):
    model = DiagnosticsModel()
    async with await asyncio.start_server(model.handle, "127.0.0.1", 0) as model_server:
        home, aleph = root / "home", root / "aleph"
        home.mkdir(mode=0o700)
        aleph.mkdir(mode=0o700)
        assets = root / "panel"
        if args.baseline_web:
            assets.symlink_to(args.baseline_web, target_is_directory=True)
        else:
            assets.mkdir()
        port = fixture_port()
        write_config(aleph, port, assets, preview_bookmarks=True)
        config = aleph / "config.toml"
        with config.open("a") as stream:
            stream.write(f'''\n[general]
language = "en"
default_provider = "release-review"
[providers.release-review]
enabled = true
verified = true
protocol = "anthropic"
base_url = "http://127.0.0.1:{model_server.sockets[0].getsockname()[1]}"
api_key = "local-fixture"
models = ["release-review-model"]
timeout_seconds = 120
[policies.tool_permissions.overrides]
subagent = "allow"
[gateway.rate_limit.auth]
max_requests = 256
[gateway.rate_limit.rpc_default]
max_requests = 4096
''')
        env = dict(os.environ, HOME=str(home), ALEPH_HOME=str(aleph), USERPROFILE=str(home),
                   XDG_CONFIG_HOME=str(home / ".config"), XDG_DATA_HOME=str(home / ".local/share"),
                   XDG_CACHE_HOME=str(home / ".cache"), NO_PROXY="localhost,127.0.0.1", RUST_MIN_STACK="268435456")
        # The installation is private and co-located, so provider discovery uses the normal trust checks.
        server = args.server
        if args.subagents_provider:
            install = root / "install"
            install.mkdir(mode=0o700)
            server = install / "aleph-server"
            shutil.copy2(args.server, server)
            staging = root / "stage"
            staging.mkdir()
            command = 'source "$1"; stage_provider "$2" "$3" "$4" linux-x86_64 "dev-$5" "$6" "$5" subagents development; select_provider "$2" "$3" subagents'
            protocol_file = Path(__file__).resolve().parents[2] / "shared/protocol/src/subagents_provider.rs"
            protocol = next(line.split(" = ")[1].rstrip(";") for line in protocol_file.read_text().splitlines()
                            if line.startswith("pub const SUBAGENTS_PROVIDER_PROTOCOL:"))
            subprocess.run(["bash", "-c", command, "stage-diagnostics",
                            str(Path(__file__).resolve().parents[2] / "scripts/install.sh"), str(install),
                            str(staging), str(args.subagents_provider), sha256(args.subagents_provider), protocol], check=True)
        with (out / "gateway.log").open("w") as log:
            gateway = Gateway(server, root, env, port, log)
            try:
                await asyncio.to_thread(gateway.start, "desktop.sock")
                data = seed_traces(aleph)
                with closing(sqlite3.connect(aleph / "data/security.db")) as db, db:
                    db.execute("INSERT INTO users (user_id,display_name,role,status,created_at) VALUES (?,?,'member','active',1700000000)",
                               (MEMBER, "Release reviewer"))
                if getattr(args, "native_only", False):
                    await asyncio.to_thread(seed_native, gateway.endpoint, data, out)
                else:
                    tickets = {role: await asyncio.to_thread(pairing_ticket, server, root, env, user)
                               for role, user in (("operator", "u-owner"), ("member", MEMBER))}
                    cert = next(aleph.rglob("cert.pem"))
                    public = subprocess.check_output(["openssl", "x509", "-in", str(cert), "-pubkey", "-noout"])
                    der = subprocess.check_output(["openssl", "pkey", "-pubin", "-outform", "DER"], input=public)
                    packages = {"baseline": package_info(args.baseline_web)}
                    if args.final_web:
                        packages["final"] = package_info(args.final_web)
                    fixture = {"origin": f"https://127.0.0.1:{port}", "spki": base64.b64encode(hashlib.sha256(der).digest()).decode(),
                               "tickets": tickets, "data": data, "packages": packages, "asset_link": str(assets),
                               "out": str(out), "samples": args.samples, "trace_only": args.trace_only,
                               "widths": [1100, 390], "audit_scoped_reads": args.audit_scoped_reads,
                               "skip_directory": args.skip_directory}
                    process = await asyncio.create_subprocess_exec("node", str(Path(__file__).with_name("diagnostics_web.cjs")),
                        stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT,
                        env=dict(os.environ, NODE_PATH=str(args.node_modules)))
                    output, _ = await process.communicate(json.dumps(fixture).encode())
                    (out / "browser.log").write_bytes(output)
                    if process.returncode:
                        raise RuntimeError(f"Chromium runner failed ({process.returncode}); see {out / 'browser.log'}")
                    if args.audit_scoped_reads:
                        await asyncio.to_thread(persist_scoped_audit, aleph, out)
                if args.shell:
                    from diagnostics_native_linux import exercise_native
                    baseline_shell = getattr(args, "baseline_shell", None)
                    shells = [("baseline", baseline_shell), ("final", args.shell)] if baseline_shell else [(args.native_variant, args.shell)]
                    for round_number in range(args.samples if baseline_shell else 1):
                        for variant, shell in (reversed(shells) if round_number % 2 else shells):
                            native_out = out / f"native-{variant}-{round_number}" if baseline_shell else out
                            native_out.mkdir(exist_ok=True)
                            await exercise_native(shell, env, gateway.endpoint, native_out, variant, data)
            finally:
                (out / "provider-requests.json").write_text(json.dumps(model.requests, indent=2) + "\n")
                if gateway.child:
                    await asyncio.to_thread(gateway.stop)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("server", "node-modules", "out"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    for name in ("baseline-web", "final-web", "subagents-provider", "shell", "baseline-shell"):
        parser.add_argument(f"--{name}", type=Path)
    parser.add_argument("--skip-directory", action="store_true", help="partial UI validation only: omit unavailable baseline Core directory checks")
    parser.add_argument("--audit-scoped-reads", action="store_true", help="verify operator reads of a real member run in security.db")
    parser.add_argument("--native-only", action="store_true", help="validate the embedded shell without a Web package")
    parser.add_argument("--samples", type=int, default=6)
    parser.add_argument("--native-variant", choices=("baseline", "final"), default="final")
    parser.add_argument("--trace-only", action="store_true", help="explicitly skip tree seeding; never counts as full acceptance")
    args = parser.parse_args()
    if args.skip_directory and args.audit_scoped_reads:
        parser.error("--skip-directory cannot satisfy --audit-scoped-reads")
    if args.audit_scoped_reads and (args.trace_only or args.native_only):
        parser.error("--audit-scoped-reads requires the browser and real member delegation")
    if args.baseline_shell and not args.native_only:
        parser.error("--baseline-shell requires --native-only")
    if args.native_only and (not args.shell or args.trace_only):
        parser.error("--native-only requires --shell and populated subagents")
    if not args.native_only and not args.baseline_web:
        parser.error("Web validation requires --baseline-web")
    if not 1 <= args.samples <= 30:
        parser.error("--samples must be 1..30")
    if not args.trace_only and not args.subagents_provider:
        parser.error("full populated-tree validation requires --subagents-provider")
    for name in ("server", "baseline_web", "final_web", "node_modules", "subagents_provider", "shell", "baseline_shell"):
        if getattr(args, name):
            setattr(args, name, getattr(args, name).resolve(strict=True))
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    provenance = {"checkout": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
                  "server": str(args.server), "server_sha256": sha256(args.server), "trace_only": args.trace_only,
                  "native_only": args.native_only, "audit_scoped_reads": args.audit_scoped_reads,
                  "skip_directory": args.skip_directory,
                  "chromium": os.environ.get("ALEPH_QA_CHROMIUM"),
                  "shell": str(args.shell) if args.shell else None,
                  "shell_sha256": sha256(args.shell) if args.shell else None,
                  "baseline_shell_sha256": sha256(args.baseline_shell) if args.baseline_shell else None,
                  "provider_sha256": sha256(args.subagents_provider) if args.subagents_provider else None}
    (out / "provenance.json").write_text(json.dumps(provenance, indent=2) + "\n")
    activity = {"start": machine_state()}
    try:
        with tempfile.TemporaryDirectory(prefix="aleph-diagnostics-") as temporary:
            asyncio.run(scenario(args, out, Path(temporary)))
    finally:
        activity["end"] = machine_state()
        (out / "machine-state.json").write_text(json.dumps(activity, indent=2) + "\n")
    print(f"PASS diagnostics; evidence: {out}")


if __name__ == "__main__":
    main()
