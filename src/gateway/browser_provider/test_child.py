#!/usr/bin/env python3
"""Supervised stdio + bulk child used by the Core lifecycle tests."""

import base64
import hashlib
import json
import pathlib
import socket
import struct
import subprocess
import sys
import time

MODE = "normal"
ROOT = pathlib.Path(__file__).parent


def read_frame(stream):
    header = stream.read(4)
    if not header:
        return None
    return json.loads(stream.read(struct.unpack(">I", header)[0]))


def write_frame(stream, value):
    data = json.dumps(value).encode()
    stream.write(struct.pack(">I", len(data)) + data)
    stream.flush()


assert sys.argv[1:] == ["--stdio"]
hello = read_frame(sys.stdin.buffer)
(ROOT / "started").touch()
if MODE == "blocked":
    while not (ROOT / "release").exists():
        time.sleep(0.01)
if MODE == "detached":
    worker = subprocess.Popen(
        [sys.executable, "-c", "import time; time.sleep(60)"],
        start_new_session=True,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    (ROOT / "descendant").write_text(str(worker.pid))
address, port = hello["bulk"]["addr"].rsplit(":", 1)
bulk = socket.create_connection((address, int(port))).makefile("rwb")
generation = hello["generation"]
challenge = hello["bulk"]["challenge"]
if MODE == "bad_proof":
    challenge[0] ^= 1
write_frame(bulk, {"generation": generation, "challenge": challenge})
write_frame(sys.stdout.buffer, {field: hello[field] for field in (
    "protocol", "generation", "revision", "config_revision"
)})
write_frame(sys.stdout.buffer, {"type": "demand", "generation": generation,
                                "active": MODE == "active_demand"})
inputs = {}
sequence = 0
while (envelope := read_frame(sys.stdin.buffer)) is not None:
    request = envelope["request"]
    kind = request["type"]
    reply = {"type": "acknowledged"}
    if kind == "switch_engine" and MODE == "no_reply":
        mutation = ROOT / "mutation"
        count = int(mutation.read_text()) if mutation.exists() else 0
        mutation.write_text(str(count + 1))
        sys.exit(9)
    if kind == "list_profiles":
        if MODE == "control_event":
            sequence += 1
            write_frame(sys.stdout.buffer, {"type": "event", "event": {
                "generation": generation, "seq": 1 if sequence == 1 else 3,
                "event": {"type": "document_boundary", "profile": "default",
                          "browser_session_id": "fixture", "target_id": None, "epochs": [],
                          "cause": "top_level_navigation"},
            }})
        reply = {"type": "profiles", "profiles": [["default", True]]}
    elif kind == "apply_config":
        revision = request["revision"]
        reply = {"type": "config_applied", "revision": revision + (MODE == "bad_ack")}
    elif kind == "begin_transfer":
        manifest = request["manifest"]
        inputs[manifest["transfer"]] = manifest
    elif kind == "finish_transfer":
        manifest = inputs[request["transfer"]]
        data = bytearray()
        while len(data) < manifest["len"]:
            packet = read_frame(bulk)
            assert packet["generation"] == generation
            chunk = packet["chunk"]
            assert chunk["transfer"] == manifest["transfer"] and chunk["offset"] == len(data)
            data.extend(base64.b64decode(chunk["bytes"]))
        assert list(hashlib.sha256(data).digest()) == manifest["sha256"]
    elif kind == "render_pdf":
        assert request["source"] in inputs
        data = b"verified browser artifact"
        transfer = request["destination"]
        write_frame(bulk, {"type": "artifact", "generation": generation, "chunk": {
            "transfer": transfer, "offset": 0, "bytes": base64.b64encode(data).decode(),
        }})
        reply = {"type": "artifact", "manifest": {
            "transfer": transfer, "len": len(data), "sha256": list(hashlib.sha256(data).digest()),
        }}
    write_frame(sys.stdout.buffer, {"type": "reply", "reply": {
        "generation": generation, "id": envelope["id"], "reply": reply,
    }})
    if kind == "shutdown":
        break
