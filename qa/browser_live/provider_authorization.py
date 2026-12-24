#!/usr/bin/env python3
"""Verify Browser Provider authorization through real Gateway, CDP and Viewer sockets.

Requires Python 3.11+, websockets and Pillow. Pass just-built Gateway and Browser
Provider binaries and a local Chrome executable. Uses disposable loopback-only
fixtures, a paired owner and a fresh Chrome profile. Evidence goes to stdout.
"""

import argparse
import asyncio
from contextlib import AsyncExitStack, asynccontextmanager
from dataclasses import dataclass
import hashlib
import io
import json
import os
from pathlib import Path
import platform
import re
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import time
from urllib.error import HTTPError
from urllib.parse import parse_qs, urlsplit
from urllib.request import ProxyHandler, Request, build_opener
from uuid import uuid4

from PIL import Image
from websockets.exceptions import ConnectionClosed, InvalidHandshake
from websockets.legacy.client import connect as websocket_connect

QA = Path(__file__).resolve().parents[1]
ROOT = QA.parent
sys.path[:0] = [str(QA / "browser_managed"), str(QA / "channels")]
from qa_rpc import Rpc, ran  # noqa: E402
from webhook_provider_lifecycle import socket_port  # noqa: E402

HOST = "127.0.0.1"
VIEWER = "/viewer/browser"
WAIT = 25
PERMISSIONS = (("frames",), ("human_input",), ("navigate",), ("human_input", "navigate"))
MARKERS = {"old": (217, 25, 35), "new": (25, 42, 220), "sibling": (25, 200, 45)}
MUTATE = "window.qaMutation = (window.qaMutation || 0) + 1"
READ = "window.qaMutation || 0"


class CheckError(Exception):
    """A failure whose message can be published without printing wire payloads."""


def require(condition, message):
    if not condition:
        raise CheckError(message)


def evidence(check, **fields):
    print(json.dumps({"check": check, **fields}, sort_keys=True), flush=True)


def connect(url, origin):
    return websocket_connect(url, origin=origin, ping_interval=None, max_size=16 * 1024 * 1024)


class Owner(Rpc):
    """Keep publication and lifecycle events arriving between RPC responses."""

    def __init__(self, ws):
        super().__init__(ws)
        self.events = []

    async def receive(self):
        reply = json.loads(await self.ws.recv())
        params = reply.get("params") or {}
        topic = params.get("topic", reply.get("method", ""))
        data = params.get("data", params)
        if topic.startswith("browser.live.") or topic == "stream.tool_start":
            self.events.append((time.time_ns() // 1000, topic, data))
        return reply

    async def call(self, method, params):
        self._id += 1
        await self.ws.send(json.dumps({"jsonrpc": "2.0", "id": self._id, "method": method, "params": params}))
        async with asyncio.timeout(90):
            while (reply := await self.receive()).get("id") != self._id:
                pass
        return reply

    async def result(self, method, params):
        reply = await self.call(method, params)
        require("result" in reply, f"{method} RPC refused ({reply.get('error', {}).get('code')})")
        return reply["result"]

    async def event(self, topic, field, predicate):
        async with asyncio.timeout(WAIT):
            while True:
                for _, observed, data in self.events:
                    value = data.get(field)
                    if observed == topic and value and predicate(value):
                        return value
                await self.receive()


def fixture_page(name):
    red, green, blue = MARKERS[name]
    return f"""<!doctype html><meta charset="utf-8"><title>QA {name}</title>
<style>body{{margin:0}} #marker,#motion{{height:50vh}} #marker{{background:rgb({red},{green},{blue})}}</style>
<div id="marker">QA {name}</div><div id="motion"></div>
<script>
  window.qaMutation = 0;
  let i = 0;
  setInterval(() => document.getElementById('motion').style.background =
    `hsl(${{++i * 31 % 360}} 80% 40%)`, 143);
</script>""".encode()


def scripted_turn(request, turns):
    """Answer only fixture prompts, with one real tool call per turn."""
    messages = request["messages"]
    tool_names = {item.get("name") for item in request.get("tools", [])}
    context = json.dumps(messages)
    prompt = next((p for p in turns if p in context), None)
    call = turns.get(prompt) if tool_names and "toolu_qa_action" not in context else None
    call_id = "toolu_qa_action"
    if call:
        name, arguments = call
        if name not in tool_names:
            require("tool_search" in tool_names and "toolu_qa_search" not in context,
                    f"{name} was absent from the Agent tool catalog after discovery")
            name, arguments = "tool_search", {"query": name}
            call_id = "toolu_qa_search"
    events = []

    def event(kind, **data):
        payload = json.dumps({"type": kind, **data})
        events.append(f"event: {kind}\ndata: {payload}\n\n")

    event("message_start", message={"id": "msg-qa", "type": "message", "role": "assistant", "content": [],
                                    "model": "qa-model", "usage": {"input_tokens": 1, "output_tokens": 0}})
    if call:
        event("content_block_start", index=0, content_block={"type": "tool_use", "id": call_id,
                                                             "name": name, "input": {}})
        event("content_block_delta", index=0, delta={"type": "input_json_delta",
                                                     "partial_json": json.dumps(arguments)})
    else:
        event("content_block_start", index=0, content_block={"type": "text", "text": ""})
        event("content_block_delta", index=0, delta={"type": "text_delta", "text": "Fixture turn complete."})
    event("content_block_stop", index=0)
    event("message_delta", delta={"stop_reason": "tool_use" if call else "end_turn", "stop_sequence": None},
          usage={"output_tokens": 1})
    event("message_stop")
    return "".join(events).encode()


async def serve_fixture(reader, writer, turns, failures):
    try:
        async with asyncio.timeout(10):
            header = (await reader.readuntil(b"\r\n\r\n")).decode("ascii").split("\r\n")
            method, path, _ = header[0].split()
            fields = dict(line.lower().split(":", 1) for line in header[1:] if ":" in line)
            if method == "POST" and path == "/v1/messages":
                body = await reader.readexactly(int(fields["content-length"]))
                reply, content_type = scripted_turn(json.loads(body), turns), "text/event-stream"
            elif method == "GET" and path.removeprefix("/") in MARKERS:
                reply, content_type = fixture_page(path[1:]), "text/html; charset=utf-8"
            else:
                writer.write(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                await writer.drain()
                return
            writer.write(f"HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {len(reply)}\r\n"
                         "Cache-Control: no-store\r\nConnection: close\r\n\r\n".encode() + reply)
            await writer.drain()
    except (asyncio.IncompleteReadError, ConnectionError):
        pass
    except CheckError as error:
        failures.append(str(error))
    except (ValueError, KeyError, TimeoutError):
        failures.append("fixture HTTP request was malformed or incomplete")
    finally:
        writer.close()


def configuration(root, chrome, port, fixture):
    home = root / "home"
    aleph_home = home / ".aleph"
    aleph_home.mkdir(parents=True)
    workspace = root / "workspace"
    workspace.mkdir()
    profile = root / "chrome-profile"
    origin = f"http://{HOST}:{port}"
    config = aleph_home / "config.toml"
    config.write_text(f'''[gateway]
host = "{HOST}"
port = {port}
allowed_origins = ["{origin}"]
browser_viewer_origin = "{origin}"
[general]
default_provider = "qa-local"
[providers.qa-local]
enabled = true
verified = true
protocol = "anthropic"
base_url = "{fixture}"
api_key = "local-fixture"
models = ["qa-model"]
[agents.defaults]
workspace_root = {json.dumps(str(workspace))}
[[agents.list]]
id = "main"
default = true
name = "Browser authorization QA"
provider = "qa-local"
model = "qa-model"
[general.browser.policy]
block_private = false
[general.browser.playwright_cli]
headless = true
[general.browser.runtime]
binary_path = {json.dumps(str(chrome))}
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
        "defaults": {action: "allow" for action in (
            "browser_open", "browser_navigate", "browser_evaluate",
        )}, "allowlist": [], "blocklist": [],
    }), encoding="utf-8")
    env = {name: os.environ[name] for name in ("PATH", "LANG", "LC_ALL") if name in os.environ}
    env.update(HOME=str(home), ALEPH_HOME=str(aleph_home), XDG_CONFIG_HOME=str(home / ".config"),
               XDG_DATA_HOME=str(home / ".local/share"), XDG_CACHE_HOME=str(home / ".cache"),
               NO_PROXY=f"{HOST},localhost", RUST_MIN_STACK="268435456")
    return config, env


def stage(root, args, *, source=ROOT):
    """Use the installer's verified Provider layout in the disposable root."""
    installer = source / "scripts/install.sh"
    protocol = (source / "crates/aleph-browser-provider-ipc/src/lib.rs").read_text()
    version = re.search(r"^pub const PROTOCOL_VERSION: u16 = (\d+);$", protocol, re.MULTILINE)[1]
    machine = {"arm64": "aarch64", "aarch64": "aarch64", "x86_64": "x86_64"}.get(platform.machine())
    system = {"Darwin": "macos", "Linux": "linux"}.get(platform.system())
    require(machine and system, "Provider staging requires macOS or Linux on arm64 or x86_64")
    binary = root / "aleph-server"
    shutil.copy2(args.server, binary)
    executable = args.provider
    if args.require_epochs:
        import shlex
        executable = root / "probe"
        command = [sys.executable, Path(__file__).with_name("evaluate_probe.py").resolve(), args.provider.resolve(), root]
        executable.write_text("#!/bin/sh\nexec " + shlex.join(map(str, command)) + "\n")
        executable.chmod(0o700)
    with executable.open("rb") as provider:
        digest = hashlib.file_digest(provider, "sha256").hexdigest()
    work = root / "stage"
    work.mkdir()
    command = '''source "$1"
stage_provider "$2" "$3" "$4" "$5" "dev-$7" "$6" "$7" browser development
select_provider "$2" "$3" browser'''
    result = subprocess.run(["bash", "-ec", command, "stage-browser", installer, root, work, executable,
                             f"{system}-{machine}", version, digest], capture_output=True)
    require(result.returncode == 0, f"Browser Provider staging failed (exit {result.returncode})")
    return binary


@asynccontextmanager
async def gateway(root, binary, config, env, port):
    # Keep Gateway teardown scoped to the disposable run.
    with (root / "gateway.log").open("wb") as log:
        process = subprocess.Popen([binary, "--config", config, "--port", str(port), "start"],
                                   cwd=root, env=env, stdout=log, stderr=subprocess.STDOUT,
                                   start_new_session=True)
        try:
            origin = f"http://{HOST}:{port}"
            url = f"ws://{HOST}:{port}/ws"
            async with asyncio.timeout(45):
                while True:
                    require(process.poll() is None, f"isolated Gateway exited ({process.returncode})")
                    try:
                        bootstrap = await connect(url, origin)
                        break
                    except (OSError, InvalidHandshake):
                        await asyncio.sleep(0.15)
            try:
                local = Owner(bootstrap)
                hello = await local.result("connect", {"client_info": {"name": "qa-provider-bootstrap"}})
                require(hello["authorized"], "loopback Gateway bootstrap was unauthorized")
                ticket = await local.result("gateway.ticket.create", {})
            finally:
                await bootstrap.close()
            device_id = f"qa-browser-{uuid4()}"
            async with connect(url, origin) as enrollment:
                hello = await Owner(enrollment).result("connect", {
                    "client_type": "panel", "bootstrap_ticket": ticket["ticket"],
                    "device_id": device_id, "device_name": "Browser authorization QA",
                })
                require(hello.get("authorized") and hello.get("device_token"), "owner enrollment did not pair")
                token = hello["device_token"]
            async with connect(url, origin) as ws:
                owner = Owner(ws)
                hello = await owner.result("connect", {"client_type": "panel", "device_id": device_id,
                                                        "device_token": token})
                require(hello["authorized"], "paired owner credential was refused")
                yield owner, origin
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    await asyncio.to_thread(process.wait, 8)
                except subprocess.TimeoutExpired:
                    pass
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            await asyncio.to_thread(process.wait)


async def post(origin, path, body):
    def request():
        opener = build_opener(ProxyHandler({}))
        payload = json.dumps(body).encode()
        try:
            with opener.open(Request(origin + path, data=payload, headers={
                "Origin": origin, "Content-Type": "application/json",
            }), timeout=WAIT) as reply:
                return reply.status, json.load(reply)
        except HTTPError as error:
            error.close()
            return error.code, None

    return await asyncio.to_thread(request)


def target(resource):
    return resource["binding"]["viewer"]["target"]


async def publish(owner, prompt):
    run = await owner.result("agent.run", {
        "input": prompt, "session_key": f"agent:main:qa-{uuid4()}", "stream": True, "mode": "work", "exec_tier": "auto",
    })
    resource = await owner.event("browser.live.resource", "resource", lambda value:
                                 value.get("binding", {}).get("viewer", {}).get("task", {}).get("run_id") == run["run_id"])
    require(resource["redaction"] == "pending", "tool publication did not start Pending")
    decision = await owner.result("browser.viewer.resource.decide", {
        "resource_id": resource["resource_id"], "expected_revision": resource["revision"], "decision": "safe",
    })
    approved = decision["resource"]
    require(approved["resource_id"] == resource["resource_id"] and approved["binding"] == resource["binding"]
            and approved["redaction"] == "safe" and approved["revision"] > resource["revision"],
            "owner approval did not advance the exact published resource to Safe")
    return approved


@dataclass(frozen=True)
class Frame:
    received: float
    header: dict
    marker: tuple
    pixels: str


def decode_frame(raw, received):
    require(len(raw) >= 8, "truncated viewer frame prefix")
    header_size, image_size = struct.unpack_from(">II", raw)
    require(0 < header_size <= 16 * 1024 and image_size > 0 and len(raw) == 8 + header_size + image_size,
            "malformed viewer frame sizes")
    boundary = 8 + header_size
    header = json.loads(raw[8:boundary])
    require(header["version"] == 1 and header["content_type"] == "image/jpeg", "unexpected viewer frame format")
    with Image.open(io.BytesIO(raw[boundary:])) as jpeg:
        require(jpeg.format == "JPEG", "viewer image did not decode as JPEG")
        pixels = jpeg.convert("RGB")
        require(pixels.width >= 10 and pixels.height >= 10, "empty viewer frame")
        marker = pixels.getpixel((pixels.width // 2, pixels.height // 4))
        motion = pixels.crop((0, pixels.height // 2, pixels.width, pixels.height)).tobytes()
    return Frame(received, header, marker, hashlib.sha256(motion).hexdigest())


def check_frame(frame, state, marker):
    for key in ("resource_id", "binding", "connection_epoch", "stream_epoch"):
        require(frame.header[key] == state[key], f"frame {key} disagrees with active viewer state")
    require(max(abs(actual - expected) for actual, expected in zip(frame.marker, MARKERS[marker])) <= 25,
            "frame pixel marker belongs to another document")


def check_readback(resource, snapshot, state):
    require(snapshot is not None and state is not None, "viewer Attach lacked Snapshot or State")
    require(snapshot["resource"] == resource and state["resource_id"] == resource["resource_id"]
            and state["binding"] == resource["binding"]["viewer"], "viewer Attach returned another resource or binding")
    for key in ("connection_epoch", "stream_epoch", "control_epoch", "controller", "viewport_css_px"):
        require(state[key] == snapshot[key], f"viewer Snapshot and State disagree on {key}")


def check_overlap(resource, before, after, frames, binary_count, start, end, marker):
    check_readback(resource, *before)
    check_readback(resource, *after)
    require(before[1] == after[1], "control-only viewer state changed during the overlap")
    require(binary_count == 0, "control-only viewer received binary data")
    window = [frame for frame in frames if start <= frame.received <= end]
    require(len(window) >= 3 and len({frame.pixels for frame in window}) >= 3,
            "positive source lacked three changing decoded frames during the overlap")
    seqs = [frame.header["seq"] for frame in window]
    require(all(left < right for left, right in zip(seqs, seqs[1:])), "positive frame sequence did not increase")
    for frame in window:
        check_frame(frame, before[1], marker)
    return seqs


class Viewer:
    """Read every message from AuthHello through teardown, including early binaries."""

    def __init__(self, ws, resource, marker, permissions):
        self.ws = ws
        self.resource = resource
        self.marker = marker
        self.permissions = permissions
        self.frames = []
        self.binary_count = 0
        self.controls = asyncio.Queue()
        self.condition = asyncio.Condition()
        self.closed_at = None
        self.failure = None
        self.frame_state = None

    async def read(self):
        try:
            async for raw in self.ws:
                if isinstance(raw, bytes):
                    self.binary_count += 1
                    require("frames" in self.permissions, "control-only viewer received binary data")
                    frame = decode_frame(raw, time.monotonic())
                    if self.frames:
                        require(frame.header["seq"] > self.frames[-1].header["seq"],
                                "viewer sent a repeated or decreasing frame sequence")
                    check_frame(frame, self.frame_state, self.marker)
                    self.frames.append(frame)
                else:
                    self.controls.put_nowait(json.loads(raw))
                async with self.condition:
                    self.condition.notify_all()
        except ConnectionClosed:
            pass
        except Exception as error:
            self.failure = error
        finally:
            self.closed_at = time.time_ns() // 1000
            self.controls.put_nowait(None)
            async with self.condition:
                self.condition.notify_all()

    def require_live(self):
        if self.failure:
            raise self.failure
        require(self.closed_at is None, "viewer connection ended during a live check")

    async def message(self, kind, matches=lambda message: True):
        async with asyncio.timeout(WAIT):
            while (message := await self.controls.get()) is not None:
                require(message["type"] not in ("error", "auth_error"), f"viewer refused {kind}")
                if message["type"] == kind and matches(message):
                    return message
        self.require_live()

    async def attach(self):
        self.require_live()
        await self.ws.send(json.dumps({"type": "attach", "request": {"last_frame_seq": None}}))
        snapshot = (await self.message("snapshot"))["snapshot"]
        state = (await self.message("state"))["state"]
        check_readback(self.resource, snapshot, state)
        self.require_live()
        return snapshot, state

    async def changing_frames(self, start):
        async with asyncio.timeout(WAIT), self.condition:
            def ready():
                return self.closed_at is not None or len({frame.pixels for frame in self.frames if frame.received >= start}) >= 3

            await self.condition.wait_for(ready)
            self.require_live()

    async def ended(self):
        async with asyncio.timeout(WAIT), self.condition:
            await self.condition.wait_for(lambda: self.closed_at is not None)
        if self.failure:
            raise self.failure


@dataclass(frozen=True, repr=False)
class Credentials:
    grant_id: str
    nonce: str
    ticket: str
    ws_path: str
    generation: int
    next_secret: str


def auth_hello(grant_id, generation, secret):
    return json.dumps({"type": "auth_hello", "hello": {
        "protocol_version": 1, "grant_id": grant_id, "rotation_generation": generation, "secret": secret,
    }})


@asynccontextmanager
async def viewer(owner, origin, resource, permissions, marker):
    issued = await owner.result("browser.viewer.grant.issue", {
        "resource_id": resource["resource_id"], "permissions": list(permissions),
    })
    launch = urlsplit(issued["launch_url"])
    require(f"{launch.scheme}://{launch.netloc}" == origin and launch.path == VIEWER and not launch.query,
            "issuer selected an unexpected viewer origin or path")
    fragment = parse_qs(launch.fragment, strict_parsing=True)
    grant_id, nonce = issued["grant_id"], fragment["nonce"][0]
    require(fragment["grant_id"] == [grant_id], "launch fragment grant id was inconsistent")
    status, consumed = await post(origin, VIEWER + "/consume", {"grant_id": grant_id, "nonce": nonce})
    require(status == 200, f"consume denied {','.join(permissions)} ({status})")
    status, exchanged = await post(origin, VIEWER + "/exchange", {"ticket": consumed["ticket"]})
    require(status == 200, f"exchange denied {','.join(permissions)} ({status})")
    require(exchanged["grant_id"] == grant_id and exchanged["ws_path"] == VIEWER + "/ws",
            "exchange produced an inconsistent grant or socket path")
    snapshot = exchanged["snapshot"]
    require(snapshot["resource"] == resource, "exchange snapshot belongs to another resource")
    url = "ws" + origin.removeprefix("http") + exchanged["ws_path"]
    async with connect(url, origin) as ws:
        await ws.send(auth_hello(grant_id, exchanged["rotation_generation"], exchanged["current_secret"]))
        first = await asyncio.wait_for(ws.recv(), WAIT)
        require(isinstance(first, str), "viewer sent binary before AuthOk")
        auth = json.loads(first)
        require(auth["type"] == "auth_ok", "viewer did not accept AuthHello")
        accepted = auth["ok"]
        require(accepted["protocol_version"] == 1
                and accepted["ws_generation"] == exchanged["rotation_generation"] + 1,
                "AuthOk did not rotate the viewer credential")
        credentials = Credentials(grant_id, nonce, consumed["ticket"], exchanged["ws_path"],
                                  accepted["ws_generation"], accepted["next_secret"])
        client = Viewer(ws, resource, marker, permissions)
        # Check the first frame even if it arrives before the Attach response.
        client.frame_state = {"resource_id": resource["resource_id"], "binding": resource["binding"]["viewer"],
                              "connection_epoch": snapshot["connection_epoch"], "stream_epoch": snapshot["stream_epoch"]}
        reader = asyncio.create_task(client.read())
        try:
            await client.attach()
            yield client, credentials
        finally:
            await ws.close()
            await reader
            if client.failure:
                raise client.failure


async def old_credentials_denied(origin, credentials):
    status, _ = await post(origin, VIEWER + "/consume", {"grant_id": credentials.grant_id, "nonce": credentials.nonce})
    require(status == 403, "old fragment nonce was accepted")
    status, _ = await post(origin, VIEWER + "/exchange", {"ticket": credentials.ticket})
    require(status == 403, "old exchange ticket was accepted")
    url = "ws" + origin.removeprefix("http") + credentials.ws_path
    async with connect(url, origin) as ws:
        await ws.send(auth_hello(credentials.grant_id, credentials.generation, credentials.next_secret))
        raw = await asyncio.wait_for(ws.recv(), WAIT)
        require(isinstance(raw, str) and json.loads(raw) == {
            "type": "auth_error", "error": {"code": "unauthorized", "close": True},
        }, "latest rotated viewer secret was accepted after termination")
        await asyncio.wait_for(ws.wait_closed(), WAIT)


async def tool(owner, name, **arguments):
    ok, body = await owner.invoke(name, {"profile": "default", **arguments})
    if not ran(ok, body):
        if isinstance(body, dict) and "outside the operator trust boundary" in str(body.get("message", "")):
            raise CheckError(f"{name} failed: use --scratch-dir under a trusted, operator-owned directory; "
                             "check parent ownership and group/world write permissions")
        raise CheckError(f"{name} failed")
    return body


async def cdp_call(ws, method, params):
    await ws.send(json.dumps({"id": 1, "method": method, "params": params}))
    async with asyncio.timeout(WAIT):
        while (reply := json.loads(await ws.recv())).get("id") != 1:
            pass
    require("result" in reply, f"isolated Chrome refused {method}")
    return reply["result"]


async def destroyed(cdp, tab_id):
    async with asyncio.timeout(WAIT):
        while True:
            event = json.loads(await cdp.recv())
            if event.get("method") == "Target.targetDestroyed" and event["params"]["targetId"] == tab_id:
                return


def chrome_socket(root, tab_id=None):
    port, path = (root / "chrome-profile" / "DevToolsActivePort").read_text().splitlines()[:2]
    require(port.isdecimal() and path.startswith("/devtools/browser/"), "invalid isolated Chrome port file")
    if tab_id is not None:
        require(re.fullmatch(r"[A-Za-z0-9_-]+", tab_id), "invalid fixture Chrome target id")
        path = f"/devtools/page/{tab_id}"
    return websocket_connect(f"ws://{HOST}:{port}{path}", ping_interval=None)


async def mutation_value(root, tab_id):
    # Read the exact Chrome target independently of the Gateway active-tab picker.
    async with chrome_socket(root, tab_id) as page:
        reply = await cdp_call(page, "Runtime.evaluate", {"expression": READ, "returnByValue": True})
        require("exceptionDetails" not in reply, "fixture mutation readback threw in Chrome")
        return reply["result"]["value"]


def human_has_control(body):
    return "human has control of browser target" in json.dumps(body).lower()


async def after_releases(human, initial, count):
    # Gateway grant revocation precedes asynchronous Provider lease release.
    # Wait for the Provider state event before reading back the first Attach.
    expected = initial + count
    await human.message("state", lambda message: message["state"]["control_epoch"] >= expected)
    _, state = await human.attach()
    require(state["control_epoch"] == expected, "Attach missed the committed Provider revocations")
    return state


async def matrix(owner, origin, resource, root):
    async with viewer(owner, origin, resource, PERMISSIONS[0], "old") as (source, frames_cred):
        async with viewer(owner, origin, resource, PERMISSIONS[1], "old") as (human, human_cred):
            ids = {frames_cred.grant_id, human_cred.grant_id}
            for grants in PERMISSIONS[1:]:
                async with AsyncExitStack() as stack:
                    if grants == PERMISSIONS[1]:
                        control, credentials = human, human_cred
                    else:
                        control, credentials = await stack.enter_async_context(viewer(owner, origin, resource, grants, "old"))
                        require(credentials.grant_id not in ids, "grant ids were reused")
                        ids.add(credentials.grant_id)
                    before = await control.attach()
                    if control is human:
                        initial = before[1]["control_epoch"]
                    start = time.monotonic()
                    await source.changing_frames(start)
                    after = await control.attach()
                    end = time.monotonic()
                    seqs = check_overlap(resource, before, after, source.frames, control.binary_count, start, end, "old")
                    source.require_live()
                    control.require_live()
                    evidence("overlap", permissions=grants, control_binary=control.binary_count, sequence=seqs,
                             resource=resource["resource_id"], target=target(resource)["target_id"],
                             connection_epoch=source.frame_state["connection_epoch"],
                             stream_epoch=source.frame_state["stream_epoch"],
                             source_ws_generation=frames_cred.generation, control_ws_generation=credentials.generation)
            require(len(ids) == 4, "the permission matrix did not use four distinct grants")
            revoked = await owner.result("browser.viewer.grant.revoke", {"grant_id": frames_cred.grant_id})
            require(revoked["revoked"] is True, "owner revoke did not acknowledge the Frames grant")
            await source.ended()
            await old_credentials_denied(origin, frames_cred)
            evidence("revoke", acknowledged=True, stream_ended=True, credentials_denied=True)

            state = await after_releases(human, initial, len(ids) - 1)
            require(state["controller"]["controller_type"] == "agent", "viewer did not start under Agent control")
            async def take_control(epoch, seq):
                await human.ws.send(json.dumps({"type": "take", "request": {
                    "expected_control_epoch": epoch, "action_seq": seq,
                    "expires_at_ms": time.time_ns() // 1_000_000 + 5000,
                }}))
                result = (await human.message("control_result"))["result"]
                require(result["action_seq"] == seq, "Take returned an unexpected action sequence")
                return result

            epoch = state["control_epoch"]
            take = await take_control(epoch, 1)
            require(take["accepted"] and take["control_epoch"] > epoch,
                    f"HumanInput Take failed (reason={take['reason']}, expected_epoch={epoch}, "
                    f"result_epoch={take['control_epoch']})")
            _, taken = await human.attach()
            require(taken["control_epoch"] == take["control_epoch"], "Attach did not reflect accepted Take")
            require(taken["resource_id"] == state["resource_id"] and taken["binding"] == state["binding"]
                    and taken["controller"]["controller_type"] == "human" and taken["controller"]["viewer_session_id"],
                    "the sole remaining viewer did not become the human controller")
            tab_id = target(resource)["target_id"]
            require(await mutation_value(root, tab_id) == 0, "fixture mutation did not start at zero")
            ok, refused = await owner.invoke("browser_evaluate", {"profile": "default", "script": MUTATE})
            require(not ran(ok, refused) and human_has_control(refused),
                    "Agent mutation did not report HumanHasControl")
            require(await mutation_value(root, tab_id) == 0, "refused Agent mutation changed the human-controlled page")
            human.require_live()
            evidence("take", attach_epoch=epoch, control_epoch=taken["control_epoch"], agent_error="HumanHasControl", page_unchanged=True)
        # The context closes the socket directly, with no Cede command.
        async with asyncio.timeout(WAIT):
            while True:
                ok, retry = await owner.invoke("browser_evaluate", {"profile": "default", "script": MUTATE})
                if ran(ok, retry):
                    break
                require(human_has_control(retry), "Agent retry refused for a reason other than a pending handback")
                await asyncio.sleep(0.1)
        require(await mutation_value(root, tab_id) == 1, "Agent retry did not change the same target exactly once")
        await old_credentials_denied(origin, human_cred)
        evidence("disconnect_handback", agent_retry=True, mutation=1)


def check_transition(old, boundary, start, invalidated, end):
    require(start <= invalidated <= end, "stream ended before the Provider boundary or navigation started too late")
    check_demotion(old, boundary)


def check_demotion(old, boundary):
    require(boundary["resource_id"] == old["resource_id"] and boundary["binding"] == old["binding"]
            and boundary["revision"] > old["revision"] and boundary["redaction"] == "pending",
            "navigation missed the original target's document boundary")


async def navigation(owner, origin, old, prompt, root, sibling_id, probe_generation):
    async with viewer(owner, origin, old, ("frames",), "old") as (source, old_cred):
        await source.changing_frames(time.monotonic())
        source.require_live()
        new = await publish(owner, prompt)
        await source.ended()
        run = new["binding"]["viewer"]["task"]["run_id"]
        starts = [t for t, topic, data in owner.events if topic == "stream.tool_start"
                  and data.get("run_id") == run and data.get("tool_name") == "browser_navigate"]
        boundaries = [(t, data["resource"]) for t, topic, data in owner.events if topic == "browser.live.resource"
                      and data["resource"]["resource_id"] == old["resource_id"]
                      and data["resource"]["revision"] > old["revision"]]
        require(len(starts) == 1 and boundaries, f"navigation observed {len(starts)} tool starts and {len(boundaries)} boundaries")
        demotion, boundary = boundaries[0]
        # The two WebSockets can deliver their messages out of order. Only
        # the Provider can identify when it removed the actual live ticket.
        require(starts[0] <= min(demotion, source.closed_at), "stream or resource ended before navigation")
        check_demotion(old, boundary)
        interval = (boundary, starts[0], source.closed_at)
        tool_to_close_ms = (source.closed_at - starts[0]) / 1000
        await old_credentials_denied(origin, old_cred)
        require(new["resource_id"] != old["resource_id"] and target(new) == target(old),
                "navigation did not republish a new resource for the same target")
        old_first_seq = source.frames[0].header["seq"]
        old_last_seq = source.frames[-1].header["seq"]
        old_connection = source.frame_state["connection_epoch"]
        old_stream = source.frame_state["stream_epoch"]
    async with viewer(owner, origin, new, ("frames",), "new") as (source, new_cred):
        require(new_cred.grant_id != old_cred.grant_id, "navigation reused the former grant")
        await source.changing_frames(0)
        source.require_live()
        evidence("navigation", old_resource=old["resource_id"], new_resource=new["resource_id"],
                 target=target(new)["target_id"], old_stream_ended=True, old_credentials_denied=True,
                 demoted_revision=boundary["revision"], tool_to_close_ms=tool_to_close_ms,
                 old_first_sequence=old_first_seq, old_last_sequence=old_last_seq,
                 old_connection_epoch=old_connection, old_stream_epoch=old_stream, old_ws_generation=old_cred.generation,
                 new_first_sequence=source.frames[0].header["seq"], new_last_sequence=source.frames[-1].header["seq"],
                 new_connection_epoch=source.frame_state["connection_epoch"], new_stream_epoch=source.frame_state["stream_epoch"],
                 new_ws_generation=new_cred.generation)
        await destruction(owner, root, new, sibling_id, probe_generation)
        await source.ended()
    return new, interval


def require_missing_tab(ok, selection, target_id):
    require(ok and isinstance(selection, dict) and selection.get("success") is False
            and re.search(rf"Tab not found: {re.escape(target_id)}\b", selection.get("message", "")),
            "switch did not explicitly report the destroyed target as missing")


async def destruction(owner, root, resource, sibling_id, probe_generation):
    tab_id = target(resource)["target_id"]
    tabs = (await tool(owner, "browser_tabs", action="list"))["tabs"]
    require({tab_id, sibling_id} <= {tab["id"] for tab in tabs}, "target and sibling were not both present")
    async with chrome_socket(root) as cdp:
        await cdp_call(cdp, "Target.setDiscoverTargets", {"discover": True})
        await tool(owner, "browser_tabs", action={"close": {"tab_id": tab_id}})
        await destroyed(cdp, tab_id)
    closed = await owner.event("browser.live.closed", "closed", lambda value: value["resource_id"] == resource["resource_id"])
    require(closed["reason"] == "target_closed" and closed["binding"] == resource["binding"],
            "resource close event did not match the destroyed target")

    async def switch(target_id):
        return await owner.invoke("browser_tabs", {"profile": "default", "action": {"switch": {"tab_id": target_id}}})

    require_missing_tab(*await switch(tab_id), tab_id)
    require(await mutation_value(root, sibling_id) == 0, "refused destroyed-target mutation fell through to the sibling")
    require(ran(*await switch(sibling_id)), "the same operation was refused on the surviving sibling")
    tabs = (await tool(owner, "browser_tabs", action="list"))["tabs"]
    require([tab["id"] for tab in tabs if tab["active"]] == [sibling_id],
            "browser selection resolved to a different target before mutation")
    if probe_generation:
        pending = root / "evaluate-probe.tmp"
        pending.write_text(json.dumps({"sibling": sibling_id, "destroyed": tab_id, "script": MUTATE}))
        pending.replace(root / "evaluate-probe.json")
    await tool(owner, "browser_evaluate", script=MUTATE)
    if probe_generation:
        result = root / "evaluate-result.json"
        require(result.exists(), "Provider IPC did not observe the sibling Evaluate")
        reply = json.loads(result.read_text())
        require(reply["missing"] and reply["generation"] == probe_generation,
                f"destroyed-target IPC Evaluate lacked a matching TabNotFound reply ({reply})")
    require(await mutation_value(root, sibling_id) == 1, "sibling mutation was not observed on the intended target")
    evidence("target_destroyed", resource=resource["resource_id"], target=tab_id, sibling=sibling_id,
             lifecycle=closed["reason"], switch_error="TabNotFound", ipc_evaluate_error="TabNotFound" if probe_generation else None,
             sibling_mutation=1)


def correlate_epochs(log, old, new, generation, required, interval):
    records = []
    with log.open(encoding="utf-8", errors="replace") as lines:
        for line in lines:
            if line.startswith("QA_BROWSER "):
                records.append(json.loads(line.removeprefix("QA_BROWSER ")))
    if not records:
        require(not required, "instrumented Provider emitted no BrowserReceipt or ViewerAttachment evidence")
        evidence("internal_epochs", verified=False)
        return

    tab_id = target(old)["target_id"]
    receipts = set()
    attachments = {resource["resource_id"]: [] for resource in (old, new)}
    ids = set()
    lifecycle = []
    for row in records:
        if row["target"] != tab_id:
            continue
        event = row["event"]
        pair = (row["generation"], row["epoch"])
        if event == "receipt":
            receipts.add(pair)
        elif event == "attach" and row["resource"] in attachments:
            require(pair in receipts and pair[0] == generation and pair[1] > 0,
                    "ViewerAttachment did not match a prior BrowserReceipt and the ready Provider generation")
            require(type(row.get("id")) is int and row["id"] > 0 and row["id"] not in ids,
                    "duplicate or missing Provider attachment identity")
            ids.add(row["id"])
            attachments[row["resource"]].append(pair)
            lifecycle.append((event, row["resource"], row["id"], pair))
        elif event in ("boundary", "destroyed"):
            if event == "boundary":
                boundary, start, end = interval
                invalidated = row["at_us"]
                check_transition(old, boundary, start, invalidated, end)
            lifecycle.append((event, row.get("resource"), row.get("id"), pair))

    old_pairs, new_pairs = (attachments[resource["resource_id"]] for resource in (old, new))
    require(len(old_pairs) == 5 and len(new_pairs) == 1 and len(set(old_pairs)) == 1 and len(lifecycle) == 8,
            "Provider diagnostics missed attachment or target destruction evidence")
    require([entry[:2] for entry in lifecycle[:5]] == [("attach", old["resource_id"])] * 5
            and lifecycle[5] == ("boundary", *lifecycle[4][1:])
            and lifecycle[6][:2] == ("attach", new["resource_id"])
            and lifecycle[7][0] == "destroyed" and lifecycle[7][3] == lifecycle[6][3],
            "Provider missed the live boundary ticket or destroyed a different generation or document")
    evidence("ticket_invalidation", resource=old["resource_id"],
             tool_to_boundary_us=invalidated - start, boundary_to_close_us=end - invalidated)
    require(new_pairs[0][1] > old_pairs[0][1], "navigation did not advance the Provider document epoch")
    for resource, pairs in zip((old, new), (old_pairs, new_pairs)):
        evidence("internal_epochs", verified=True, resource=resource["resource_id"], target=tab_id,
                 provider_generation=pairs[0][0], document_epoch=pairs[0][1], attachments=len(pairs))


async def run(args):
    # Provider installation checks include the staging path's ancestors.
    with tempfile.TemporaryDirectory(prefix="browser-authorization-", dir=args.scratch_dir) as tmp:
        root = Path(tmp).resolve()
        binary = stage(root, args)
        turns = {}
        fixture_failures = []
        fixture = await asyncio.start_server(lambda r, w: serve_fixture(r, w, turns, fixture_failures), HOST, 0)
        async with fixture, asyncio.timeout(240):
            fixture_url = f"http://{HOST}:{fixture.sockets[0].getsockname()[1]}"
            port = socket_port()
            config, env = configuration(root, args.chrome, port, fixture_url)
            open_prompt, navigate_prompt = f"QA open {uuid4()}", f"QA navigate {uuid4()}"
            turns.update({open_prompt: ("browser_open", {"url": fixture_url + "/old", "engine": "chromium"}),
                          navigate_prompt: ("browser_navigate", {"action": {"goto": {"url": fixture_url + "/new"}}})})
            async with gateway(root, binary, config, env, port) as (owner, origin):
                await owner.result("events.subscribe", {"topics": ["browser.live.*", "stream.tool_start"], "except": []})
                sibling = await tool(owner, "browser_open", url=fixture_url + "/sibling", engine="chromium")
                evidence("fixture_ready", paired_owner=True, sibling_open=True)
                try:
                    old = await publish(owner, open_prompt)
                except TimeoutError:
                    require(not fixture_failures, fixture_failures[0] if fixture_failures else "fixture model failed")
                    raise CheckError("Agent browser_open did not publish a live resource") from None
                require(target(old)["target_id"] != sibling["tab_id"], "Agent opened the sibling target")
                catalog = await owner.result("capabilities.describe", {"namespace": "aleph/resources"})
                browser = [item["descriptor"]["provider_status"] for item in catalog["capabilities"]
                           if item["descriptor"]["id"] == "aleph/resources/browser.runtime"]
                require(len(browser) == 1, "Gateway did not expose the Browser Provider capability")
                status = browser[0]
                require(status["state"] == "Ready" and status["generation"] > 0, "isolated Browser Provider never became ready")
                evidence("publication", resource=old["resource_id"], target=target(old)["target_id"],
                         provider_generation=status["generation"], revision=old["revision"], redaction=old["redaction"])
                await matrix(owner, origin, old, root)
                new, interval = await navigation(owner, origin, old, navigate_prompt, root, sibling["tab_id"],
                                       status["generation"] if args.require_epochs else None)
                correlate_epochs(root / "gateway.log", old, new, status["generation"], args.require_epochs, interval)
                require(not fixture_failures, "fixture model or page failed to serve a request")
    evidence("authorization_passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, required=True, help="path to aleph-server")
    parser.add_argument("--provider", type=Path, required=True, help="path to aleph-browser-provider")
    parser.add_argument("--chrome", type=Path, required=True, help="path to the Chrome executable")
    parser.add_argument("--scratch-dir", type=Path, default=Path.home() / ".cache",
                        help="trusted parent for the disposable install, profile and credentials (default: ~/.cache)")
    parser.add_argument("--require-epochs", action="store_true",
                        help="require redacted QA_BROWSER receipt, attachment and destruction diagnostics")
    args = parser.parse_args()
    for name in ("server", "provider", "chrome"):
        path = getattr(args, name)
        if not path.is_file() or not os.access(path, os.X_OK):
            parser.error(f"--{name} requires an existing executable")
        setattr(args, name, path.resolve())
    args.scratch_dir.mkdir(parents=True, exist_ok=True)
    try:
        asyncio.run(run(args))
    except CheckError as error:
        evidence("authorization_failed", reason=str(error))
        return 1
    except Exception as error:
        # Library diagnostics can include request or response bodies with credentials.
        evidence("authorization_failed", reason=type(error).__name__)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
