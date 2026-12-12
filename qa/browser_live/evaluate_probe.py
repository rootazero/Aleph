"""Replay a single fixture Evaluate against its destroyed target on real Provider IPC."""

import json
from pathlib import Path
import subprocess
import sys
from threading import Event, Thread


def encode(message):
    body = json.dumps(message, separators=(",", ":")).encode()
    return len(body).to_bytes(4, "big") + body


def frames(stream):
    while header := stream.read(4):
        size = int.from_bytes(header, "big")
        if len(header) != 4 or not 0 < size <= 8 * 1024 * 1024:
            raise ValueError("invalid control frame")
        body = stream.read(size)
        if len(body) != size:
            raise EOFError("short control frame")
        yield header + body, json.loads(body)


def missing_target(reply, target):
    error = reply.get("error", {})
    return (reply["type"] == "failed" and reply.get("disposition") == "completed"
            and error.get("kind") == "browser" and error.get("browser_class") == "selector_miss"
            and error.get("detail") == f"Tab not found: {target}")


def relay(binary, directory):
    root = Path(directory)
    pending = root / "evaluate-probe.json"
    done = Event()
    with subprocess.Popen([binary, "--stdio"], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
        def forward():
            for frame, message in frames(child.stdout):
                envelope = message.get("reply", {})
                if envelope.get("id", 0) % 2:
                    reply = envelope["reply"]
                    error = reply.get("error", {})
                    target = json.loads(pending.read_text())["destroyed"]
                    missing = missing_target(reply, target)
                    (root / "evaluate-result.json").write_text(json.dumps({
                        "missing": missing, "generation": envelope["generation"], "kind": error.get("kind"),
                        "class": error.get("browser_class"),
                    }))
                    pending.unlink()
                    done.set()
                else:
                    if envelope:
                        envelope["id"] //= 2
                        frame = encode(message)
                    sys.stdout.buffer.write(frame)
                    sys.stdout.buffer.flush()

        output = Thread(target=forward, daemon=True)
        output.start()
        try:
            for frame, request in frames(sys.stdin.buffer):
                # Provider requires strictly increasing IDs. Reserve the odd ID
                # preceding each request for a possible probe on this transport.
                if "id" in request:
                    request["id"] *= 2
                    if request["request"]["type"] == "cancel":
                        request["request"]["request_id"] *= 2
                    frame = encode(request)
                operation = request.get("request", {}).get("operation", {})
                if (isinstance(operation, dict) and operation.get("type") == "browser"
                        and operation["operation"].get("type") == "evaluate" and pending.exists()):
                    fixture = json.loads(pending.read_text())
                    if operation["operation"] == {
                        "type": "evaluate", "tab_id": fixture["sibling"], "js": fixture["script"],
                    }:
                        operation["operation"]["tab_id"] = fixture["destroyed"]
                        request["id"] -= 1
                        child.stdin.write(encode(request))
                        child.stdin.flush()
                        if not done.wait(10):
                            raise TimeoutError("no reply to the destroyed-target probe")
                child.stdin.write(frame)
                child.stdin.flush()
        finally:
            child.stdin.close()
            output.join(timeout=3)
            if child.poll() is None:
                child.terminate()


if __name__ == "__main__":
    relay(sys.argv[1], sys.argv[2])
