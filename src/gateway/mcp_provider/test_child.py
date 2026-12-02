#!/usr/bin/python3
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import time

MODE = "normal"
ROOT = Path(__file__).parent


def receive():
    header = sys.stdin.buffer.read(4)
    if not header:
        return None
    size, = struct.unpack("<I", header)
    return json.loads(sys.stdin.buffer.read(size))


def send(frame):
    body = json.dumps(frame).encode()
    sys.stdout.buffer.write(struct.pack("<I", len(body)) + body)
    sys.stdout.buffer.flush()


def reply(frame, kind, **fields):
    send({"type": "response", "id": frame["id"], "result": {"Ok": {"type": kind, **fields}}})


with (ROOT / "starts").open("a") as started:
    started.write(str(os.getpid()) + "\n")
if MODE == "crash_with_open_stdout":
    child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"], start_new_session=True)
    (ROOT / "descendant").write_text(str(child.pid))

if guardian_receipts := os.environ.get("ALEPH_MCP_GUARDIAN_FD"):
    guardian_receipts = int(guardian_receipts)
    os.set_inheritable(guardian_receipts, False)
    os.write(guardian_receipts, struct.pack("<BI", 0, os.getpid()))

first = receive()
assert sys.argv[1:] == ["--stdio"] and first["request"]["type"] == "hello"
hello = first["request"]["hello"]
if MODE == "gated_hello":
    (ROOT / "hello_received").touch()
    while not (ROOT / "release_hello").exists():
        time.sleep(0.005)
if MODE == "late":
    time.sleep(30)
if MODE == "malformed":
    hello["provider_generation"] += 1
reply(first, "hello", hello=hello)

for frame in iter(receive, None):
    request = frame["request"]
    kind = request["type"]
    if kind == "list":
        if MODE == "crash_with_open_stdout":
            os._exit(11)
        reply(frame, "list", bindings=[])
    elif kind == "connect":
        key = request["spec"]["key"]
        if MODE == "stale_callback":
            key["provider_generation"] += 1
        send({"type": "callback_request", "id": 1, "key": key, "request": {"type": "o_auth_refresh"}})
        callback = receive()
        assert callback["type"] == "callback_response" and callback["id"] == 1
        assert callback["key"] == key
        assert callback["result"] == {"Ok": {"type": "o_auth_refresh", "headers": {"A": "test"}}}
        send({"type": "catalog_changed", "key": key, "revision": 1})
        reply(frame, "connect", binding={"key": key, "revision": 1, "status": {"state": "ready"}})
    elif kind == "shutdown":
        if MODE == "drain":
            (ROOT / "draining").touch()
            time.sleep(0.35)
        reply(frame, "shutdown")
        break
    elif kind == "cancel":
        reply(frame, "cancel", cancelled=False)
