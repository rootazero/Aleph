#!/usr/bin/env python3
"""Exercise the installed Subagents companion through Gateway chat and config RPCs."""

import argparse
import asyncio
from collections import deque
from contextlib import asynccontextmanager, suppress
import csv
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import socket
import subprocess
import sys
import tempfile

import websockets

QA = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(QA), str(QA / "terminal"), str(QA / "channels")]
from terminal.provider_lifecycle import (  # noqa: E402
    Client, confirm_settled, eventually, kill_execution, listener, process_table,
    provider_processes, select_default,
)
from webhook_provider_lifecycle import Fixtures  # noqa: E402

HOST = "127.0.0.1"
TOPIC = "run.subagent_tree"
TASK = "qa-subagents-child"


class Model(Fixtures):
    def __init__(self):
        super().__init__()
        self.held = asyncio.Event()
        self.release = asyncio.Event()

    async def respond_model(self, writer, request, text):
        last_message = next((
            message for message in reversed(request["messages"])
            if not (isinstance(message["content"], str)
                    and message["content"].startswith("<system-reminder>"))
        ), {})
        last = last_message.get("content", "")
        prompt = next((
            message["content"] for message in reversed(request["messages"])
            if message["role"] == "user" and isinstance(message["content"], str)
            and not message["content"].startswith("<system-reminder>")
        ), "")
        tools = {tool["name"] for tool in request.get("tools", [])}
        if isinstance(last, list) and any(row.get("type") == "tool_result" for row in last):
            result = self.sse(request, "QA parent finished")
        elif ("subagent" in tools and last_message.get("role") == "user"
              and isinstance(last, str) and last.startswith("qa-subagents-start-")):
            task = TASK + ("-held" if prompt == "qa-subagents-start-held" else "-ready")
            result = self.tool_call(request, {
                "action": "run", "agent_type": "explore", "task": task, "run_in_background": True,
            })
        elif TASK in prompt:
            if TASK + "-held" in prompt:
                self.held.set()
                await self.release.wait()
            result = self.sse(request, "QA child finished")
        else:
            result = self.sse(request, text)
        self.respond(writer, result, "text/event-stream")

    def tool_call(self, request, arguments):
        events = [
            ("message_start", {"message": {"id": f"qa-{len(self.turns)}", "type": "message",
              "role": "assistant", "model": request["model"], "content": [], "stop_reason": None,
              "stop_sequence": None, "usage": {"input_tokens": 1, "output_tokens": 0}}}),
            ("content_block_start", {"index": 0, "content_block": {
                "type": "tool_use", "id": f"toolu_qa_{len(self.turns)}", "name": "subagent", "input": {},
            }}),
            ("content_block_delta", {"index": 0, "delta": {
                "type": "input_json_delta", "partial_json": json.dumps(arguments),
            }}),
            ("content_block_stop", {"index": 0}),
            ("message_delta", {"delta": {"stop_reason": "tool_use", "stop_sequence": None},
                               "usage": {"output_tokens": 4}}),
            ("message_stop", {}),
        ]
        return "".join(f"event: {kind}\ndata: {json.dumps(fields | {'type': kind})}\n\n"
                       for kind, fields in events).encode()


class TreeClient(Client):
    def __init__(self, ws):
        super().__init__(ws)
        self.tree = asyncio.Queue()

    async def receive(self):
        async for message in self.ws:
            frame = json.loads(message)
            if (reply := self.pending.get(frame.get("id"))) is not None:
                reply.set_result(frame)
            elif (event := frame.get("params", frame)).get("topic") == TOPIC:
                self.tree.put_nowait(event["data"])


@asynccontextmanager
async def connect(port, params):
    async with websockets.connect(f"ws://{HOST}:{port}/ws", proxy=None) as ws:
        client = TreeClient(ws)
        reader = asyncio.create_task(client.receive())
        try:
            await client.result("connect", params)
            await client.result("events.subscribe", {"topics": [TOPIC]})
            yield client
        finally:
            reader.cancel()
            with suppress(asyncio.CancelledError, websockets.ConnectionClosed):
                await reader


def stage(root, worker, revision, protocol=1):
    directory = root / "aleph-providers" / "subagents" / revision
    directory.mkdir(parents=True)
    executable = directory / f"aleph-subagents-provider{worker.suffix if os.name == 'nt' else ''}"
    shutil.copy2(worker, executable)
    arch = {"amd64": "x86_64", "arm64": "aarch64"}.get(platform.machine().lower(), platform.machine().lower())
    system = platform.system().lower()
    with executable.open("rb") as binary:
        digest = hashlib.file_digest(binary, "sha256").hexdigest()
    (directory / "manifest.json").write_text(json.dumps({
        "revision": revision, "platform": f"{'macos' if system == 'darwin' else system}-{arch}",
        "protocol": protocol, "sha256": digest,
    }), encoding="utf-8")
    return executable.resolve()


def install(root, args):
    root.mkdir()
    if os.name == "nt":
        identity = subprocess.run(["whoami.exe", "/user", "/fo", "csv", "/nh"],
                                  capture_output=True, check=True, text=True)
        sid = next(csv.reader(identity.stdout.splitlines()))[1]
        subprocess.run(["icacls.exe", str(root), "/grant:r", f"*{sid}:(OI)(CI)(F)",
                        "*S-1-5-18:(OI)(CI)(F)", "*S-1-5-32-544:(OI)(CI)(F)"], check=True)
        subprocess.run(["icacls.exe", str(root), "/inheritance:r", "/remove", "*S-1-3-4"], check=True)
    server = Path(shutil.copy2(args.server, root / args.server.name))
    first = stage(root, args.companion, "qa-v1")
    second = stage(root, args.companion, "qa-v2")
    stage(root, args.companion, "qa-incompatible", protocol=65535)
    select_default(first.parent.parent, "qa-v1")
    return server, first, second


@asynccontextmanager
async def gateway(root, server, model_port):
    home = root / "home"
    aleph = home / ".aleph"
    workspace = root / "workspace"
    aleph.mkdir(parents=True)
    workspace.mkdir()
    with socket.socket() as reservation:
        reservation.bind((HOST, 0))
        port = reservation.getsockname()[1]
    config = f'''[gateway]
host = "{HOST}"
port = {port}
[general]
default_provider = "qa-local"
[providers.qa-local]
enabled = true
verified = true
protocol = "anthropic"
base_url = "http://{HOST}:{model_port}"
api_key = "qa-local-placeholder"
models = ["qa-model"]
[agents.defaults]
workspace_root = {json.dumps(str(workspace))}
[[agents.list]]
id = "main"
name = "Subagents QA"
default = true
model = "qa-model"
provider = "qa-local"
[execution]
subagents_enabled = false
'''
    for section in ("cron", "heartbeat", "mcp", "acp", "evolution", "memory", "skills"):
        config += f"\n[{section}]\nenabled = false\n"
    (aleph / "config.toml").write_text(config, encoding="utf-8")
    env = {name: os.environ[name] for name in ("PATH", "SystemRoot", "ComSpec", "TEMP", "TMP")
           if name in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), ALEPH_HOME=str(aleph),
               XDG_CONFIG_HOME=str(home / ".config"), XDG_DATA_HOME=str(home / ".local/share"),
               XDG_CACHE_HOME=str(home / ".cache"), LANG="C.UTF-8", NO_PROXY=f"localhost,{HOST}")
    log_path = root / "gateway.log"
    with log_path.open("wb") as log:
        process = await asyncio.create_subprocess_exec(str(server), "--port", str(port), "start",
                                                       cwd=root, env=env, stdout=log, stderr=log)
        try:
            await eventually(lambda: listener(process.pid, HOST, port), "Gateway did not listen", 45)
            yield process, port
        except Exception:
            with log_path.open(encoding="utf-8", errors="replace") as recorded:
                print("".join(deque(recorded, maxlen=40)), file=sys.stderr)
            raise
        finally:
            if process.returncode is None:
                process.terminate()
                try:
                    await asyncio.wait_for(process.wait(), 10)
                except TimeoutError:
                    process.kill()
                    await process.wait()


async def config(client, expected=True, **changes):
    result = await client.result("execution_config.update", changes)
    assert result["subagents_applied"] is expected, result
    return result


async def trigger(client, name, action):
    await client.result("chat.send", {
        "message": f"qa-subagents-start-{action}", "channel": f"gui:{name}", "mode": "work",
    })


async def tree_event(client, task, lifecycle=None):
    async with asyncio.timeout(60):
        node = None
        while True:
            event = await client.tree.get()
            if event["kind"] == "spawned" and event["node"]["task"] == task:
                node = event["node"]
                if lifecycle is None:
                    return node
            if node and event["kind"] == "settled" and event["node_id"] == node["node_id"]:
                assert event["lifecycle"] == lifecycle, event
                return node


async def terminal_row(client, node):
    async with asyncio.timeout(15):
        while True:
            tree = await client.result("subagent.tree", {"root_session": node["root_session"]})
            for row in tree["nodes"]:
                if row["node_id"] == node["node_id"] and row["lifecycle"] != "running":
                    return row
            await asyncio.sleep(0.1)


async def run(root, args):
    server, first, second = install(root / "install", args)
    model = Model()
    service = await asyncio.start_server(model.handle, HOST, 0)
    async with service, gateway(root, server, service.sockets[0].getsockname()[1]) as (core, port):
        async with connect(port, {"client_type": "cli"}) as owner:
            workers = lambda artifact: provider_processes(process_table(), core.pid, artifact)
            assert (await owner.result("subagent.tree"))["count"] == 0
            assert not workers(first)
            await trigger(owner, "disabled-first", "disabled")
            await eventually(lambda: any("Subagents is disabled" in json.dumps(turn) for turn in model.turns),
                             "disabled tool call never returned a capability error", 30)
            assert (await owner.result("subagent.tree"))["count"] == 0
            assert not workers(first)

            await config(owner, subagents_enabled=True)
            assert not workers(first), "enable must leave the worker cold"
            await trigger(owner, "first-child", "ready")
            node = await tree_event(owner, TASK + "-ready", "completed")
            incumbent = await eventually(lambda: workers(first), "first child did not launch the companion", 20)
            assert len(incumbent) == 1, incumbent
            root_session = node["root_session"]
            assert (await owner.result("subagent.tree", {"root_session": root_session}))["count"] == 1
            principal = await owner.result("users.create", {"display_name": "QA separate user", "role": "member"})
            ticket = await owner.result("gateway.ticket.create", {"user_id": principal["user"]["user_id"]})
            async with connect(port, {"client_type": "panel", "device_id": "subagents-qa-other",
                                      "bootstrap_ticket": ticket["ticket"], "device_name": "QA"}) as other:
                assert "error" in await other.call("subagent.tree", {"root_session": root_session})
                assert (await other.result("subagent.tree"))["count"] == 0

            rejected = await owner.call("execution_config.update", {"subagents_provider_revision": "qa-incompatible"})
            assert "error" in rejected, rejected
            assert workers(first) == incumbent
            await config(owner, subagents_provider_revision="qa-v2")
            await eventually(lambda: confirm_settled(incumbent), "replacement left old worker live", 15)
            assert not workers(second), "replacement must leave the next worker cold"

            await trigger(owner, "inflight", "held")
            held = await tree_event(owner, TASK + "-held")
            await asyncio.wait_for(model.held.wait(), 45)
            active = await eventually(lambda: workers(second), "replacement revision did not activate", 20)
            assert len(active) == 1, active
            await config(owner, subagents_enabled=False)
            await eventually(lambda: confirm_settled(active), "disable left the worker live", 15)
            model.release.set()
            row = await terminal_row(owner, held)
            assert row["lifecycle"] != "completed", row

            await config(owner, subagents_enabled=True)
            await trigger(owner, "before-crash", "ready")
            await tree_event(owner, TASK + "-ready", "completed")
            crashed = await eventually(lambda: workers(second), "worker did not return after enable", 20)
            for pid, identity in crashed.items():
                await asyncio.to_thread(kill_execution, pid, identity)
            await eventually(lambda: confirm_settled(crashed), "crashed worker remained live", 15)
            await trigger(owner, "after-crash", "ready")
            await tree_event(owner, TASK + "-ready", "completed")
            recovered = await eventually(lambda: workers(second), "worker did not restart after crash", 20)
            assert set(recovered).isdisjoint(crashed), (recovered, crashed)
            assert (await owner.result("daemon.shutdown"))["status"] == "shutting_down"
            assert await asyncio.wait_for(core.wait(), 35) == 0
            await eventually(lambda: confirm_settled(recovered), "Core shutdown left worker live", 15)
    print("Passed disabled and cold startup, actual tool and tree events, scope isolation, replacement, disable, crash, and shutdown.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, required=True)
    parser.add_argument("--companion", type=Path, required=True)
    parser.add_argument("--artifact-dir", type=Path, help="Preserve fixture state and logs in a new directory")
    args = parser.parse_args()
    args.server = args.server.resolve(strict=True)
    args.companion = args.companion.resolve(strict=True)
    if args.artifact_dir:
        args.artifact_dir.mkdir(parents=True)
        asyncio.run(run(args.artifact_dir.resolve(), args))
    else:
        with tempfile.TemporaryDirectory(prefix="aleph-subagents-qa-") as directory:
            asyncio.run(run(Path(directory), args))


if __name__ == "__main__":
    main()
