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
import platform
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from urllib.error import HTTPError
from urllib.request import Request, urlopen

import websockets

HOST = "127.0.0.1"
SECRET = "local-webhook-lifecycle-fixture"
NAMESPACE = "aleph/gateway"
CHANNEL_SERVICE = "aleph/gateway/channels"
DEFAULT_PATH = "/webhook/generic"
SENDER = "qa-allowed"
AGENT_REPLY = "Webhook QA agent reply"
CRON_FAILURE_PROMPT = "Fail the local Webhook QA cron run."


def signature(body, secret=SECRET):
    return "sha256=" + hmac.new(secret.encode(), body, hashlib.sha256).hexdigest()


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
        self.drop_callback = None
        self.hold_callback = asyncio.Event()
        self.release_callback = asyncio.Event()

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
                    if path == "/callback/lost" and self.drop_callback is not None:
                        assert hmac.compare_digest(headers.get("x-webhook-signature", ""), signature(body))
                        core_pid, process_id, identity = self.drop_callback
                        assert owned_providers(core_pid).get(process_id) == identity, "Webhook child identity changed"
                        os.kill(process_id, signal.SIGTERM if os.name == "nt" else signal.SIGKILL)
                        await reader.read()
                        return
                    if path == "/callback/second" and b"QA retirement in flight" in body:
                        self.hold_callback.set()
                        await self.release_callback.wait()
                    self.respond(writer, b"{}", "application/json")
                elif path.split("?", 1)[0] == "/v1/messages":
                    request = json.loads(body)
                    if CRON_FAILURE_PROMPT in str(request["messages"]):
                        error = b'{"type":"error","error":{"type":"invalid_request_error","message":"QA rejected response"}}'
                        self.respond(writer, error, "application/json", "400 Bad Request")
                        return await writer.drain()
                    latest = request["messages"][-1]["content"]
                    if isinstance(latest, str) and latest.startswith("Select the mode for the primary requested outcome."):
                        text = "chat"
                    elif isinstance(latest, str) and latest.startswith("Generate a concise topic title"):
                        text = "Webhook QA"
                    else:
                        self.turns.append(request)
                        text = AGENT_REPLY
                    await self.respond_model(writer, request, text)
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

    async def respond_model(self, writer, request, text):
        self.respond(writer, self.sse(request, text), "text/event-stream")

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

    async def expect_callback(self, path, conversation, message, *, prefix=False, secret=SECRET):
        async with asyncio.timeout(30):
            while True:
                for index, (actual_path, signed, body) in enumerate(self.callbacks):
                    if index in self.checked_callbacks:
                        continue
                    payload = json.loads(body)
                    actual = payload["message"]
                    matches = actual.startswith(message) if prefix else actual == message
                    if actual_path == path and payload["conversation_id"] == conversation and matches:
                        assert hmac.compare_digest(signed or "", signature(body, secret)), payload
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
        settings = settings.replace(f'secret = "{SECRET}"\n', "", 1)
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


def process_table():
    if os.name == "nt":
        command = ("$p = Get-CimInstance Win32_Process; "
                   "ConvertTo-Json -Compress -InputObject @($p | Select-Object "
                   "ProcessId,ParentProcessId,CreationDate,Name,WorkingSetSize)")
        result = subprocess.check_output(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", command],
                                         text=True, timeout=15)
        return {row["ProcessId"]: (row["ParentProcessId"], row["Name"],
                                   int(row["WorkingSetSize"] or 0) // 1024, row["CreationDate"])
                for row in json.loads(result)}
    rows = subprocess.check_output(["ps", "-ww", "-axo", "pid=,ppid=,rss=,lstart=,comm="],
                                   text=True, timeout=5).splitlines()
    table = {}
    for row in rows:
        process, parent, rss, day, month, date, time, year, command = row.split(maxsplit=8)
        table[int(process)] = (int(parent), Path(command).name, int(rss), f"{day} {month} {date} {time} {year}")
    return table


def owned_providers(core_pid, table=None):
    if table is None:
        table = process_table()
    executable = "aleph-webhook-provider.exe" if os.name == "nt" else "aleph-webhook-provider"
    providers = {}
    for pid, (parent, name, _, started) in table.items():
        if parent != core_pid:
            continue
        if platform.system() == "Linux":
            try:
                name = Path(os.readlink(f"/proc/{pid}/exe")).name
            except OSError:
                continue
        if name == executable:
            providers[pid] = started
    return providers


def footprint(pid, started):
    ready_ms = round((time.monotonic() - started) * 1000)
    table = process_table()
    providers = owned_providers(pid, table)
    return {"ready_ms": ready_ms, "core_pid": pid, "core_rss_kib": table[pid][2],
            "direct_children": sorted(child for child, row in table.items() if row[0] == pid),
            "processes": [{"pid": child, "rss_kib": table[child][2]} for child in sorted(providers)]}


async def discover(rpc, *, permitted=True):
    data = await rpc.result("capabilities.describe", {"namespace": NAMESPACE})
    assert "channel_cursor" not in data, data
    entries = [entry for entry in data["capabilities"]
               if entry["descriptor"]["id"] == CHANNEL_SERVICE]
    assert len(entries) == int(permitted), data
    if permitted:
        schema = entries[0]["schema"]
        assert schema["contract_version"] == 1, schema
        assert set(schema["operations"]) == {
            "channels.list", "channels.status", "channel.start", "channel.stop", "channel.send",
        }, schema
        instances = await rpc.result("capabilities.describe", {"namespace": CHANNEL_SERVICE})
        validate_instances(instances["capabilities"], await channel_ids(rpc))
    return entries


def validate_instances(rows, names):
    found = set()
    for row in rows:
        descriptor = row["descriptor"]
        name = descriptor["provider_status"]["channel_id"]
        fingerprint = hashlib.sha256(f"{CHANNEL_SERVICE}\0{name}".encode()).hexdigest()
        if (name in found or descriptor["id"] != f"{CHANNEL_SERVICE}/{fingerprint}"
                or descriptor["kind"] != "Resource" or type(descriptor["revision"]) is not int
                or descriptor["revision"] <= 0
                or row["schema"]["contract"] != "ChannelInstance"):
            raise ValueError(f"invalid or duplicate channel instance {name}")
        found.add(name)
    if found != names:
        raise ValueError(f"channel inventory mismatch {found ^ names}")


async def channel_ids(rpc):
    rows = (await rpc.result("channels.list"))["channels"]
    names = {row["id"] for row in rows}
    if len(names) != len(rows):
        raise ValueError("duplicate channels.list ID")
    return names


async def exercise_bound(owner, port, fixture_port, fixtures):
    service = await discover(owner)
    assert await channel_ids(owner) == {"webhook", "qa-second", "qa-disabled"}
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
        assert "error" in await member.call("channels.list")
        assert "error" in await member.call("channels.status", {"channel_id": "qa-second"})
        await discover(member, permitted=False)
    assert not fixtures.callbacks and not fixtures.turns

    cold = {"id": "qa-created-cold", "type": "webhook", "config": {"enabled": False}}
    assert (await owner.result("channel.create", cold))["status"] == "disabled"
    assert "qa-created-cold" in await channel_ids(owner)
    assert (await owner.result("channels.status", {"channel_id": "qa-created-cold"}))["status"] == "disabled"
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
    assert "webhook" in await channel_ids(owner)
    await owner.result("channel.start", {"channel_id": "webhook"})
    await owner.result("channel.delete", {"id": "webhook"})
    assert await channel_ids(owner) == {"qa-second", "qa-disabled"}
    assert await discover(owner) == service
    assert await asyncio.to_thread(http_status, port, DEFAULT_PATH, payload) == 404


def stage_provider(providers, binary, revision):
    directory = providers / revision
    directory.mkdir(parents=True)
    executable = directory / f"aleph-webhook-provider{'.exe' if os.name == 'nt' else ''}"
    shutil.copy2(binary, executable)
    arch = {"amd64": "x86_64", "arm64": "aarch64"}.get(platform.machine().lower(), platform.machine().lower())
    with executable.open("rb") as artifact:
        digest = hashlib.file_digest(artifact, "sha256").hexdigest()
    system = {"Darwin": "macos"}.get(platform.system(), platform.system().lower())
    (directory / "manifest.json").write_text(json.dumps({
        "revision": revision, "platform": f"{system}-{arch}",
        "protocol": 1, "sha256": digest,
    }), encoding="utf-8")
    return executable


def select_provider(providers, revision):
    temporary = providers / "default-revision.staged"
    temporary.write_text(revision + "\n", encoding="utf-8")
    temporary.replace(providers / "default-revision")


async def webhook_callback_ack_then_child_loss_is_indeterminate(owner, core_pid, port, fixture_port, fixtures):
    instance = "qa-lost"
    before = owned_providers(core_pid)
    created = await owner.result("channel.create", {"id": instance, "type": "webhook", "config": {
        "path": "/webhook/lost", "secret": SECRET,
        "callback_url": f"http://{HOST}:{fixture_port}/callback/lost",
    }})
    assert created["status"] == "started", created
    active = owned_providers(core_pid)
    new_children = active.keys() - before.keys()
    assert len(new_children) == 1, "Webhook created no independent provider"
    lost_pid = new_children.pop()
    fixtures.drop_callback = (core_pid, lost_pid, active[lost_pid])
    reply = await owner.call("channel.send", {"channel_id": instance, "to": "qa-lost", "text": "Unknown delivery"})
    assert reply["error"]["code"] == -32603, reply
    assert reply["error"]["data"]["delivery_outcome"] == "indeterminate", reply
    async with asyncio.timeout(5):
        while await asyncio.to_thread(http_status, port, "/webhook/lost", {}) != 404:
            await asyncio.sleep(0.05)
    assert instance in await channel_ids(owner)
    await discover(owner)
    await owner.result("channel.delete", {"id": instance})
    assert sum(path == "/callback/lost" for path, _, _ in fixtures.callbacks) == 1
    assert owned_providers(core_pid) == before
    assert lost_pid not in process_table(), "Webhook child was not reaped"


async def failed_activation_recovers_current_settings(owner, core_pid, providers, fixtures, config_path):
    original = config_path.read_text(encoding="utf-8")
    section = re.search(r'(?m)^\[channels\.(?:qa-second|"qa-second")\][ \t]*\n(?:[^\[\n][^\n]*\n|\n)*', original)
    assert section is not None, "QA secondary channel disappeared from the persisted config"
    rotated_secret = "local-webhook-rotated-qa-secret"
    heading, _, fields = section.group().partition("\n")
    fields = re.sub(r"(?m)^[ \t]*secret[ \t]*=.*\n?", "", fields)
    rotated = f'{heading}\nsecret = "{rotated_secret}"\n{fields}\n'
    config_path.write_text(original[:section.start()] + rotated + original[section.end():], encoding="utf-8")
    await owner.result("config.reload")
    await owner.result("channel.start", {"channel_id": "qa-second"})

    # A private fixture passes the real wire preflight, then exits on activation.
    # The installed provider executable has no test-only modes.
    fixture = providers.parent.parent / "activate-failure"
    fixture.write_text(f"#!{sys.executable}\n" + '''
import json
import struct
import sys

def receive():
    size, = struct.unpack(">I", sys.stdin.buffer.read(4))
    return json.loads(sys.stdin.buffer.read(size))

request = receive()
assert request.pop("request")["kind"] == "preflight"
request["reply"] = {"kind": "prepared"}
body = json.dumps(request).encode()
sys.stdout.buffer.write(struct.pack(">I", len(body)) + body)
sys.stdout.buffer.flush()
assert receive()["request"]["kind"] == "activate"
sys.exit(17)
''', encoding="utf-8")
    fixture.chmod(0o755)
    stage_provider(providers, fixture, "qa-activation-failure")
    select_provider(providers, "qa-activation-failure")
    incumbent = owned_providers(core_pid)
    result = await owner.result("config.reload")
    assert any(item["subsystem"] == "webhook_provider:qa-second" for item in result["failed"]), result
    recovered = owned_providers(core_pid)
    assert len(recovered) == 1 and not recovered.keys() & incumbent.keys(), recovered
    assert not (incumbent.keys() & process_table().keys()), "fallback left the incumbent unreaped"
    await owner.result("channel.send", {"channel_id": "qa-second", "to": "qa-retire", "text": "After fallback"})
    await fixtures.expect_callback("/callback/second", "qa-retire", "After fallback", secret=rotated_secret)
    select_provider(providers, "qa-v2")
    config_path.write_text(original, encoding="utf-8")
    await owner.result("config.reload")
    await owner.result("channel.start", {"channel_id": "qa-second"})


async def rolling_replacement(owner, core_pid, port, fixtures, providers, companion, config_path):
    initial = owned_providers(core_pid)
    await owner.result("config.reload")
    assert owned_providers(core_pid) == initial, "same revision restarted a Webhook"

    await owner.result("channel.stop", {"channel_id": "webhook"})
    incumbent = owned_providers(core_pid)
    assert len(incumbent) == 1 and incumbent.keys() < initial.keys()
    for revision, broken in (("qa-bad-digest", "sha256"), ("qa-bad-version", "protocol")):
        executable = stage_provider(providers, companion, revision)
        manifest = executable.with_name("manifest.json")
        metadata = json.loads(manifest.read_text(encoding="utf-8"))
        metadata[broken] = "0" * 64 if broken == "sha256" else 99
        manifest.write_text(json.dumps(metadata), encoding="utf-8")
        select_provider(providers, revision)
        result = await owner.result("config.reload")
        assert any(item["subsystem"] == "webhook_provider:qa-second" for item in result["failed"]), result
        assert owned_providers(core_pid) == incumbent, "rejected candidate displaced the incumbent"
        await owner.result("channel.send", {"channel_id": "qa-second", "to": "qa-retire", "text": revision})
        await fixtures.expect_callback("/callback/second", "qa-retire", revision)

    stage_provider(providers, companion, "qa-v2")
    select_provider(providers, "qa-v2")
    async with websockets.connect(f"ws://{HOST}:{port}/ws", proxy=None) as ws:
        sender = Rpc(ws)
        await sender.result("connect", {"client_type": "cli"})
        sending = asyncio.create_task(sender.call("channel.send", {
            "channel_id": "qa-second", "to": "qa-retire", "text": "QA retirement in flight",
        }))
        async with asyncio.timeout(10):
            await fixtures.hold_callback.wait()
            switching = asyncio.create_task(owner.result("config.reload"))
            try:
                # An invalid signature distinguishes a mounted route from an
                # unmounted route without queuing behind the held callback.
                while await asyncio.to_thread(http_status, port, "/webhook/qa-second", {}, False) != 404:
                    assert not switching.done(), switching.result()
                    await asyncio.sleep(0.05)
            finally:
                fixtures.release_callback.set()
            result = await sending
            assert result["error"]["data"]["delivery_outcome"] == "indeterminate", result
            await switching

    replacement = owned_providers(core_pid)
    assert len(replacement) == 1 and not replacement.keys() & initial.keys()
    assert not (incumbent.keys() & process_table().keys()), "replacement left the incumbent unreaped"
    assert await asyncio.to_thread(http_status, port, DEFAULT_PATH, {}) == 404, "reload revived a stopped Webhook"
    await owner.result("channel.send", {"channel_id": "qa-second", "to": "qa-retire", "text": "After cutover"})
    await fixtures.expect_callback("/callback/second", "qa-retire", "After cutover")
    if os.name == "posix":
        await failed_activation_recovers_current_settings(owner, core_pid, providers, fixtures, config_path)
    await owner.result("channel.start", {"channel_id": "webhook"})
    assert len(owned_providers(core_pid)) == 2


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
                    if args.stage == "provider":
                        initial = owned_providers(process.pid)
                        assert len(initial) == (0 if args.disabled else 2), initial
                    if args.replacement:
                        providers = args.server.parent / "aleph-providers" / "webhook"
                        config_path = Path(env["ALEPH_HOME"]) / "config.toml"
                        await rolling_replacement(owner, process.pid, port, fixtures, providers, args.companion, config_path)
                        fixtures.callbacks.clear()
                        fixtures.checked_callbacks.clear()
                    if args.stage in {"bound", "provider"} and not args.disabled:
                        await exercise_bound(owner, port, fixture_port, fixtures)
                    if args.stage == "provider" and not args.disabled:
                        assert len(owned_providers(process.pid)) == 1
                        await webhook_callback_ack_then_child_loss_is_indeterminate(owner, process.pid, port, fixture_port, fixtures)
                    if args.disabled:
                        assert await asyncio.to_thread(http_status, port, DEFAULT_PATH, {}) == 404
                        if args.stage in {"bound", "provider"}:
                            await discover(owner)
                            assert await channel_ids(owner) == {"webhook", "qa-second", "qa-disabled"}
                        assert not fixtures.callbacks and not fixtures.turns
                        if args.stage == "provider" and args.companion:
                            await owner.result("secrets.set", {"key": "channel:webhook:secret", "value": SECRET})
                            settings = await owner.result("capabilities.settings.list")
                            item = next(row for row in settings["items"] if row["id"] == "channel:webhook")
                            assert item["runtime_state"] == "disabled", item
                            receipt = await owner.result("capabilities.settings.set", {
                                "id": item["id"], "enabled": True, "revision": item["revision"],
                            })
                            assert receipt["item"]["configured_enabled"], receipt
                            await owner.result("channel.send", {
                                "channel_id": "webhook", "to": "qa-vault", "text": "Hydrated on enable",
                            })
                            await fixtures.expect_callback("/callback/default", "qa-vault", "Hydrated on enable")
                            await owner.result("channel.stop", {"channel_id": "webhook"})
                            assert await asyncio.to_thread(http_status, port, DEFAULT_PATH, {}) == 404
                            print("PASS cold Webhook enables with the newly stored secret", flush=True)
                    before_shutdown = owned_providers(process.pid) if args.stage == "provider" else {}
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
            if before_shutdown:
                assert not (before_shutdown.keys() & process_table().keys()), "server left Webhook children unreaped"
        print(f"Passed {args.stage}, disabled={args.disabled}, graceful server shutdown", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, required=True)
    parser.add_argument("--stage", choices=("baseline", "bound", "provider"), required=True)
    parser.add_argument("--companion", type=Path, help="Stage a trusted fixture beside a private copy of the server")
    parser.add_argument("--replacement", action="store_true", help="Exercise private-fixture provider cutover")
    parser.add_argument("--disabled", action="store_true")
    args = parser.parse_args()
    if args.replacement and (args.stage != "provider" or not args.companion or args.disabled):
        parser.error("--replacement requires enabled --stage provider with --companion")
    args.server = args.server.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="aleph-webhook-qa-") as directory:
        root = Path(directory).resolve()
        if args.companion:
            install = root / "install"
            install.mkdir()
            args.server = Path(shutil.copy2(args.server, install / args.server.name))
            providers = install / "aleph-providers" / "webhook"
            stage_provider(providers, args.companion.resolve(strict=True), "qa-v1")
            select_provider(providers, "qa-v1")
        try:
            asyncio.run(run(args, root))
        except Exception:
            log_path = root / "gateway.log"
            if log_path.exists():
                print("\n".join(log_path.read_text(errors="replace").splitlines()[-35:]))
            raise


if __name__ == "__main__":
    main()
