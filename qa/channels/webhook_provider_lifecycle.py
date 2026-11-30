#!/usr/bin/env python3
"""Exercise Generic Webhook against an actual aleph-server on loopback."""

import argparse
import asyncio
import hashlib
import hmac
import itertools
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import tempfile
import time
from urllib.error import HTTPError
from urllib.request import Request, urlopen

import websockets

HOST = "127.0.0.1"
SECRET = "local-webhook-lifecycle-fixture"
NAMESPACE = "aleph/gateway/channels"
DEFAULT_PATH = "/webhook/generic"
SENDER = "qa-allowed"
AGENT_REPLY = "Webhook QA agent reply"
CRON_FAILURE_PROMPT = "Fail the local Webhook QA cron run."


def signature(body):
    return "sha256=" + hmac.new(SECRET.encode(), body, hashlib.sha256).hexdigest()


def http_status(port, path, payload, valid=True):
    body = json.dumps(payload).encode()
    request = Request(f"http://{HOST}:{port}{path}", body, {
        "Content-Type": "application/json",
        "X-Webhook-Signature": signature(body) if valid else "sha256=invalid",
    })
    try:
        with urlopen(request, timeout=15) as response:
            return response.status
    except HTTPError as error:
        return error.code


class Rpc:
    def __init__(self, socket_):
        self.socket = socket_
        self.ids = itertools.count(1)

    async def call(self, method, params=None):
        sequence = next(self.ids)
        await self.socket.send(json.dumps({"jsonrpc": "2.0", "id": sequence,
                                           "method": method, "params": params or {}}))
        async with asyncio.timeout(20):
            async for raw in self.socket:
                reply = json.loads(raw)
                if reply.get("id") == sequence:
                    return reply
        raise RuntimeError(f"Gateway disconnected while handling {method}")

    async def result(self, method, params=None):
        reply = await self.call(method, params)
        assert "result" in reply, (method, reply)
        return reply["result"]


class Fixtures:
    def __init__(self):
        self.callbacks = []
        self.checked_callbacks = set()
        self.turns = []
        self.paths = []

    async def handle(self, reader, writer):
        try:
            async with asyncio.timeout(15):
                first = (await reader.readline()).decode().split()
                if not first:
                    return
                _, path, _ = first
                self.paths.append(path)
                headers = {}
                while (line := await reader.readline()) not in (b"\r\n", b""):
                    name, value = line.decode().split(":", 1)
                    headers[name.lower()] = value.strip()
                body = await reader.readexactly(int(headers.get("content-length", 0)))
                if path.startswith("/callback/"):
                    self.callbacks.append((path, headers.get("x-webhook-signature"), body))
                    self.respond(writer, b"{}", "application/json")
                elif path.split("?", 1)[0] == "/v1/messages":
                    request = json.loads(body)
                    if CRON_FAILURE_PROMPT in str(request["messages"]):
                        error = b'{"type":"error","error":{"type":"invalid_request_error","message":"QA rejected response"}}'
                        self.respond(writer, error, "application/json", "400 Bad Request")
                        return await writer.drain()
                    latest = request["messages"][-1]["content"]
                    if isinstance(latest, str) and latest.startswith("Generate a concise topic title"):
                        text = "Webhook QA"
                    else:
                        self.turns.append(request)
                        text = AGENT_REPLY
                    self.respond(writer, self.sse(request, text), "text/event-stream")
                else:
                    writer.write(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                await writer.drain()
        finally:
            writer.close()
            await writer.wait_closed()

    @staticmethod
    def respond(writer, body, content_type, status="200 OK"):
        writer.write((f"HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\n"
                      f"Content-Length: {len(body)}\r\nConnection: close\r\n\r\n").encode() + body)

    def sse(self, request, text):
        events = [
            ("message_start", {"message": {"id": f"qa-{len(self.turns)}", "type": "message",
                "role": "assistant", "model": request["model"], "content": [], "stop_reason": None,
                "stop_sequence": None, "usage": {"input_tokens": 1, "output_tokens": 0}}}),
            ("content_block_start", {"index": 0, "content_block": {"type": "text", "text": ""}}),
            ("content_block_delta", {"index": 0, "delta": {"type": "text_delta", "text": text}}),
            ("content_block_stop", {"index": 0}),
            ("message_delta", {"delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 4}}),
            ("message_stop", {}),
        ]
        return "".join(f"event: {kind}\ndata: {json.dumps(fields | {'type': kind})}\n\n"
                       for kind, fields in events).encode()

    async def expect_callback(self, path, conversation, message, *, prefix=False):
        async with asyncio.timeout(30):
            while True:
                for index, (actual_path, signed, body) in enumerate(self.callbacks):
                    if index in self.checked_callbacks:
                        continue
                    payload = json.loads(body)
                    actual = payload["message"]
                    matches = actual.startswith(message) if prefix else actual == message
                    if actual_path == path and payload["conversation_id"] == conversation and matches:
                        assert hmac.compare_digest(signed or "", signature(body)), payload
                        self.checked_callbacks.add(index)
                        return
                await asyncio.sleep(0.05)


def socket_port():
    with socket.socket() as reservation:
        reservation.bind((HOST, 0))
        return reservation.getsockname()[1]


def configure(root, port, fixture_port, enabled):
    home = root / "home"
    aleph = home / ".aleph"
    aleph.mkdir(parents=True)
    workspace = root / "workspace"
    workspace.mkdir()
    base = f"http://{HOST}:{fixture_port}"
    settings = f'''[gateway]
host = "{HOST}"
port = {port}
[providers.qa-local]
enabled = true
protocol = "anthropic"
base_url = "{base}"
api_key = "qa-not-a-real-key"
models = ["qa-model"]
[agents.defaults]
workspace_root = {json.dumps(str(workspace))}
[[agents.list]]
id = "main"
name = "QA"
default = true
model = "qa-model"
provider = "qa-local"
[channels.webhook]
secret = "{SECRET}"
callback_url = "{base}/callback/default"
allowed_senders = ["{SENDER}"]
[channels.qa-second]
type = "webhook"
path = "/webhook/qa-second"
secret = "{SECRET}"
callback_url = "{base}/callback/second"
[channels.qa-disabled]
type = "webhook"
enabled = false
path = "/webhook/qa-disabled"
'''
    if not enabled:
        settings = settings.replace("[channels.webhook]\n", "[channels.webhook]\nenabled = false\n")
        settings = settings.replace("[channels.qa-second]\n", "[channels.qa-second]\nenabled = false\n")
    settings += "\n[cron]\nenabled = true\ncheck_interval_secs = 1\n"
    for section in ("heartbeat", "mcp", "acp", "evolution", "memory", "skills", "strategy"):
        settings += f"\n[{section}]\nenabled = false\n"
    (aleph / "config.toml").write_text(settings, encoding="utf-8")
    env = {key: os.environ[key] for key in ("PATH", "SystemRoot", "ComSpec", "TEMP", "TMP")
           if key in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), ALEPH_HOME=str(aleph),
               XDG_CONFIG_HOME=str(home / ".config"), XDG_DATA_HOME=str(home / ".local/share"),
               XDG_CACHE_HOME=str(home / ".cache"), NO_PROXY="127.0.0.1,localhost",
               RUST_MIN_STACK="268435456")
    return env


async def connect(process, port):
    async with asyncio.timeout(75):
        while process.returncode is None:
            try:
                return await websockets.connect(f"ws://{HOST}:{port}/ws", proxy=None)
            except OSError:
                await asyncio.sleep(0.05)
    raise RuntimeError(f"Gateway exited with {process.returncode} before accepting connections")


def footprint(pid, started):
    result = {"ready_ms": round((time.monotonic() - started) * 1000), "core_pid": pid}
    if os.name == "posix":
        rows = subprocess.check_output(["ps", "-axo", "pid=,ppid=,rss="], text=True).splitlines()
        processes = [tuple(map(int, row.split())) for row in rows if row.strip()]
        result["core_rss_kib"] = next(rss for child, _, rss in processes if child == pid)
        result["direct_children"] = [child for child, parent, _ in processes if parent == pid]
    return result


async def discover(rpc):
    data = await rpc.result("capabilities.describe", {"namespace": NAMESPACE})
    return {entry["descriptor"]["id"].rsplit("/", 1)[1] for entry in data["capabilities"]}


async def exercise_bound(owner, port, fixture_port, fixtures):
    assert await discover(owner) == {"webhook", "qa-second", "qa-disabled"}
    assert not fixtures.callbacks and not fixtures.turns
    payload = {"id": "qa-first-ingress", "sender_id": SENDER, "conversation_id": "qa-inbound",
               "message": "Reply using the local Webhook QA model."}
    assert await asyncio.to_thread(http_status, port, DEFAULT_PATH, payload, False) == 403
    assert await asyncio.to_thread(http_status, port, "/webhook/qa-disabled", payload) == 404

    address = {"channel_id": "qa-second", "to": "qa-admin", "text": "QA admin send"}
    async with websockets.connect(f"ws://{HOST}:{port}/ws", proxy=None) as unopened:
        assert "error" in await Rpc(unopened).call("channel.send", address)
    principal = await owner.result("users.create", {"display_name": "Webhook QA Member", "role": "member"})
    ticket = await owner.result("gateway.ticket.create", {"user_id": principal["user"]["user_id"]})
    async with websockets.connect(f"ws://{HOST}:{port}/ws", proxy=None) as ws:
        member = Rpc(ws)
        await member.result("connect", {"client_type": "panel", "bootstrap_ticket": ticket["ticket"],
                                        "device_id": "qa-webhook-member", "device_name": "Webhook QA"})
        assert "error" in await member.call("channel.send", address)
        assert await discover(member) == set()
    assert not fixtures.callbacks and not fixtures.turns

    cold = {"id": "qa-created-cold", "type": "webhook", "config": {"enabled": False}}
    assert (await owner.result("channel.create", cold))["status"] == "disabled"
    assert "qa-created-cold" in await discover(owner)
    assert "error" in await owner.call("channel.start", {"channel_id": "qa-created-cold"})
    await owner.result("channel.delete", {"id": "qa-created-cold"})
    collision = {"id": "qa-collision", "type": "webhook", "config": {
        "path": DEFAULT_PATH, "secret": SECRET,
        "callback_url": f"http://{HOST}:{fixture_port}/callback/collision",
    }}
    result = await owner.result("channel.create", collision)
    assert result["status"] == "created_but_start_failed", result
    await owner.result("channel.delete", {"id": "qa-collision"})

    await owner.result("channel.send", address)
    await fixtures.expect_callback("/callback/second", "qa-admin", "QA admin send")
    assert await asyncio.to_thread(http_status, port, DEFAULT_PATH,
                                   payload | {"id": "qa-denied-ingress", "sender_id": "qa-denied"}) == 200
    pairing = payload | {"id": "qa-pairing-ingress", "message": "Request QA access."}
    assert await asyncio.to_thread(http_status, port, DEFAULT_PATH, pairing) == 200
    async with asyncio.timeout(10):
        while True:
            requests = (await owner.result("channel.pairing.list", {}))["requests"]
            pending = next((row for row in requests if row["channel"] == "webhook"
                            and row["sender_id"] == SENDER), None)
            if pending is not None:
                assert all(row["sender_id"] != "qa-denied" for row in requests)
                await owner.result("channel.pairing.approve", {"channel": "webhook", "code": pending["code"]})
                break
            await asyncio.sleep(0.05)
    assert await asyncio.to_thread(http_status, port, DEFAULT_PATH, payload) == 200
    assert await asyncio.to_thread(http_status, port, DEFAULT_PATH, payload) == 200
    await fixtures.expect_callback("/callback/default", "qa-inbound", AGENT_REPLY)
    assert len(fixtures.turns) == 1, fixtures.paths

    job = await owner.result("cron.create", {
        "name": "Webhook QA proactive alert", "schedule_kind": {"kind": "every", "every_ms": 86_400_000},
        "prompt": CRON_FAILURE_PROMPT,
        "failure_alert": {
            "after": 1,
            "target": {"kind": "Gateway", "channel": "qa-second", "chat_id": "qa-proactive"},
        },
    })
    await owner.result("cron.run", {"job_id": job["job"]["id"]})
    await fixtures.expect_callback("/callback/second", "qa-proactive",
                                   "⚠️ Webhook QA proactive alert:", prefix=True)
    assert len(fixtures.turns) == 1, fixtures.paths

    await owner.result("channel.stop", {"channel_id": "webhook"})
    assert await asyncio.to_thread(http_status, port, DEFAULT_PATH, payload) == 404
    assert "webhook" in await discover(owner)
    await owner.result("channel.start", {"channel_id": "webhook"})
    await owner.result("channel.delete", {"id": "webhook"})
    assert await discover(owner) == {"qa-second", "qa-disabled"}
    assert await asyncio.to_thread(http_status, port, DEFAULT_PATH, payload) == 404


async def run(args, root):
    fixtures = Fixtures()
    async with await asyncio.start_server(fixtures.handle, HOST, 0) as http:
        fixture_port = http.sockets[0].getsockname()[1]
        port = socket_port()
        env = configure(root, port, fixture_port, not args.disabled)
        log_path = root / "gateway.log"
        with log_path.open("wb") as log:
            started = time.monotonic()
            process = await asyncio.create_subprocess_exec(
                str(args.server), "--port", str(port), "start", cwd=root, env=env, stdout=log, stderr=log)
            try:
                async with await connect(process, port) as ws:
                    owner = Rpc(ws)
                    await owner.result("connect", {"client_type": "cli"})
                    print(json.dumps(footprint(process.pid, started)), flush=True)
                    if args.stage == "bound" and not args.disabled:
                        await exercise_bound(owner, port, fixture_port, fixtures)
                    if args.disabled:
                        assert await asyncio.to_thread(http_status, port, DEFAULT_PATH, {}) == 404
                        if args.stage == "bound":
                            assert await discover(owner) == {"webhook", "qa-second", "qa-disabled"}
                        assert not fixtures.callbacks and not fixtures.turns
                    result = await owner.result("daemon.shutdown")
                    assert result["status"] == "shutting_down", result
                async with asyncio.timeout(45):
                    await process.wait()
            finally:
                if process.returncode is None:
                    process.kill()
                    await process.wait()
                if process.returncode != 0:
                    print(f"Fixture paths: {fixtures.paths!r}", flush=True)
                    print(f"Fixture turns: {[(turn.get('model'), str(turn.get('messages', [])[-1:])[:240]) for turn in fixtures.turns]!r}",
                          flush=True)
                    print(f"Fixture deliveries: {[(path, json.loads(body)) for path, _, body in fixtures.callbacks]!r}",
                          flush=True)
            assert process.returncode == 0, process.returncode
        print(f"Passed {args.stage}, disabled={args.disabled}, graceful server shutdown", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, required=True)
    parser.add_argument("--stage", choices=("baseline", "bound"), required=True)
    parser.add_argument("--disabled", action="store_true")
    args = parser.parse_args()
    args.server = args.server.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="aleph-webhook-qa-") as directory:
        root = Path(directory)
        try:
            asyncio.run(run(args, root))
        except Exception:
            log_path = root / "gateway.log"
            if log_path.exists():
                print("\n".join(log_path.read_text(errors="replace").splitlines()[-35:]))
            raise


if __name__ == "__main__":
    main()
