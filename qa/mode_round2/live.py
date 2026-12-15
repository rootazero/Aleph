"""Opt-in network check using independent tool-free Pi RPC clients for routing and execution."""

import hashlib
import json
import queue
import subprocess
import sys
import threading
import time
from pathlib import Path

import auto_mode_gateway as gateway

P = Path.cwd()
CLI = None
MODEL = None


def flags():
    return [
        "--no-extensions",
        "--no-context-files",
        "--no-tools",
        "--no-skills",
        "--no-mcp",
        "--no-session",
        "--no-prompt-templates",
        "--no-themes",
        "--thinking",
        "off",
        "--model",
        MODEL,
        "--system-prompt",
        "You answer a synthetic test prompt directly. Follow its output format.",
    ]


clock = time.perf_counter


class Inference:
    def __init__(self):
        self.q = queue.Queue()
        self.p = subprocess.Popen(
            ["node", str(CLI), *flags(), "--mode", "rpc"],
            stdout=subprocess.PIPE,
            stdin=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            cwd=P,
            encoding="utf-8",
        )

        def listen():
            for line in self.p.stdout:
                if line.startswith("{"):
                    self.q.put(json.loads(line))
            self.q.put(None)

        threading.Thread(target=listen, daemon=True).start()
        self.send({"type": "get_state"})
        while True:
            ev = self.q.get(timeout=20)
            assert ev is not None
            if ev.get("type") == "response" and ev.get("command") == "get_state":
                assert ev["success"]
                break

    def send(self, obj):
        self.p.stdin.write(json.dumps(obj) + "\n")
        self.p.stdin.flush()

    def stream(self, prompt, kind):
        start = clock()
        self.send({"type": "prompt", "message": prompt})
        first = None
        answer = ""
        while clock() - start < 42:
            ev = self.q.get(timeout=45)
            assert ev is not None
            event = ev.get("assistantMessageEvent", {})
            if event.get("type") == "text_delta" and event.get("delta"):
                if first is None:
                    first = round((clock() - start) * 1000, 2)
                yield event["delta"]
            m = ev.get("message", {})
            if ev.get("type") == "message_end" and m.get("role") == "assistant":
                answer = "".join(v.get("text", "") for v in m["content"]).strip()
                print(
                    "network",
                    kind,
                    m.get("model"),
                    m.get("stopReason"),
                    m.get("usage", {}).get("input"),
                    m.get("usage", {}).get("output"),
                    first,
                    round((clock() - start) * 1000, 2),
                    len(answer),
                    flush=True,
                )
                assert (
                    m.get("model") == MODEL.split("/", 1)[1]
                    and m.get("stopReason") == "stop"
                    and answer
                )
                assert first is not None
                return
        raise TimeoutError(kind)

    def close(self):
        self.p.stdin.close()
        try:
            self.p.wait(timeout=7)
        except subprocess.TimeoutExpired:
            self.p.terminate()
            self.p.wait(timeout=5)
        print("client_exit", self.p.returncode)
        assert self.p.returncode == 0


def trial(output, server, text, expected):
    output.mkdir()
    errors = []
    chunks = {}
    jobs = []
    calls = []

    def reply(body):
        try:
            if "Available modes:" in str(body["messages"]):
                prompt = body["messages"][0]["content"]
                assert text in prompt and len(prompt) < 1800 and not body.get("tools")
                assert all(x not in prompt for x in ["\\", ":/", "@", "zou", "http"])
                ctx = json.loads(prompt.split("Context JSON: ", 1)[1])
                assert ctx == {
                    "current": text,
                    "attachments": [],
                    "previous_mode": None,
                    "previous_user": None,
                    "previous_answer": None,
                }
                calls.append("route")
                mode = "".join(jobs[0].stream(prompt, "route")).strip()
                print(
                    "raw_mode",
                    mode if mode in ["chat", "design", "code", "work"] else "invalid",
                )
                return mode
            if "Usage mode:" in str(body.get("system")):
                assert text in str(body["messages"])
                calls.append("execution")
                return jobs[1].stream(text, "execution")
            return "Fixture"
        except Exception as e:
            errors.append(type(e).__name__)
            return "error"

    def observe(frame):
        p = frame.get("params", {})
        if frame["method"] == "stream.response_chunk" and p.get("delta"):
            chunks.setdefault(p["run_id"], (clock(), p["delta"]))

    rows = []
    try:
        for i in range(2):
            jobs.append(Inference())
        with gateway.desktop_core(
            server, output, reply, observe, web=True, timed_turns=rows
        ) as (call, home, child, port):
            start = clock()
            r = call("chat.send", {"message": text, "stream": True})
            run = r["run_id"]
            while run not in chunks:
                call.read_frame("stream.response_chunk")
            for _ in range(100):
                h = call("chat.history", {"session_key": r["session_key"]})
                if not h["active_run"] and len(h["messages"]) >= 2:
                    break
                time.sleep(0.1)
            route = h["session"]["mode_route"]
            ok = expected in str(h["messages"][-1].get("content"))
            print(
                "first_ms",
                round((chunks[run][0] - start) * 1000, 2),
                route["mode"],
                route["reason"],
                "answer_ok",
                ok,
                errors,
            )
            rows.append({"eligible": True, "run_id": run})
            assert ok and not errors and route["run_id"] == run
        print("route_ms", rows[0]["routing_ms"], "exit", child.returncode)
    finally:
        for job in jobs:
            job.close()
    assert sorted(calls) == ["execution", "route"], calls


if __name__ == "__main__":
    if not __debug__ or len(sys.argv) != 6 or sys.argv[1] != "--live":
        raise SystemExit("usage: live.py --live SERVER NEW_OUT CLI_JS PROVIDER/MODEL")
    server = Path(sys.argv[2]).resolve()
    P = Path(sys.argv[3]).resolve()
    P.mkdir(mode=0o700)
    CLI = Path(sys.argv[4]).resolve()
    MODEL = sys.argv[5]
    with server.open("rb") as f:
        print("sha256", hashlib.file_digest(f, "sha256").hexdigest())
    for i, (prompt, expected) in enumerate(
        [
            ("Calculate 729 + 142. Reply with digits only.", "871"),
            (
                "Implement a Python function named triple that returns three times its input. Reply with the single line of code only.",
                "triple",
            ),
            (
                "Draft a six-word announcement containing the word Solstice. Reply with the announcement only.",
                "Solstice",
            ),
        ]
    ):
        trial(P / ("case-" + str(i)), server, prompt, expected)
