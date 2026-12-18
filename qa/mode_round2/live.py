"""Opt-in network check using independent tool-free Pi RPC clients for routing and execution."""

import hashlib
import json
import queue
import subprocess
import sys
import threading
import time
import uuid
from contextlib import ExitStack, redirect_stdout
from io import StringIO
from pathlib import Path

import auto_mode_gateway as gateway
from mode_round2.trace import Trace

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


# Pi tags only responses. The tool-free clients expect a single turn per prompt.
PROMPT_EVENTS = (
    ("agent_start", None),
    ("turn_start", None),
    ("message_start", "user"),
    ("message_end", "user"),
    ("message_start", "assistant"),
    ("message_end", "assistant"),
    ("turn_end", None),
    ("agent_end", None),
    ("agent_settled", None),
)


def check_response(ev, command, request_id):
    if (not ev or ev.get("type") != "response" or ev.get("command") != command
            or ev.get("id") != request_id or ev.get("success") is not True):
        raise ValueError(f"failed or unrelated {command} response")


class Inference:
    def __init__(self, trace):
        self.trace = trace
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
        request_id = uuid.uuid4().hex
        try:
            self.send({"type": "get_state", "id": request_id})
            check_response(self.q.get(timeout=20), "get_state", request_id)
        except Exception:
            self.close()
            raise

    def send(self, obj):
        self.p.stdin.write(json.dumps(obj) + "\n")
        self.p.stdin.flush()

    def route(self, prompt: str) -> str:
        return "".join(self.stream(prompt, "route"))

    def stream(self, prompt, kind):
        if not self.q.empty():
            raise ValueError("residual RPC events before prompt")
        request_id = uuid.uuid4().hex
        provider, model = MODEL.split("/", 1)
        self.trace.record("dispatch", kind)
        start = clock()
        self.send({"type": "prompt", "id": request_id, "message": prompt})
        first = None
        label = [] if kind == "route" else None
        sequence = iter(PROMPT_EVENTS)
        expected = next(sequence)
        system_seen = False
        acknowledged = False
        while expected or not acknowledged:
            remaining = 42 - (clock() - start)
            if remaining <= 0:
                raise TimeoutError(kind)
            try:
                ev = self.q.get(timeout=remaining)
            except queue.Empty:
                raise TimeoutError(kind) from None
            if not ev:
                raise ValueError("incomplete RPC stream")
            name = ev.get("type")
            if name == "response":
                check_response(ev, "prompt", request_id)
                if acknowledged or ev.get("data", {}).get("disposition") != "started":
                    raise ValueError("unexpected prompt disposition or duplicate response")
                acknowledged = True
                continue
            if name == "message_update" and expected == ("message_end", "assistant"):
                event = ev["assistantMessageEvent"]
                if event.get("type") in ("error", "aborted", "abort"):
                    raise ValueError("RPC stream failed")
                for envelope, key in ((ev, "message"), (event, "partial")):
                    if key not in envelope:
                        continue
                    partial = envelope[key]
                    if (not isinstance(partial, dict)
                            or partial.get("role") != "assistant"
                            or (partial.get("provider"), partial.get("model")) != (provider, model)
                            or partial.get("stopReason") in ("error", "aborted")):
                        raise ValueError("unexpected RPC update identity or status")
                if event.get("type") != "text_delta" or not event.get("delta"):
                    continue
                if first is None:
                    first = round((clock() - start) * 1000, 2)
                    self.trace.record("first_text", kind)
                if label is None:
                    yield event["delta"]
                else:
                    label.append(event["delta"])
                continue
            m = ev.get("message", {})
            role = m.get("role") if name in ("message_start", "message_end") else None
            if (not system_seen and expected == ("message_start", "user")
                    and (name, role) == ("message_start", "system")):
                system_seen = True
                expected = ("message_end", "system")
                continue
            if (name, role) != expected:
                raise ValueError("unexpected RPC event order")
            if role == "system":
                expected = ("message_start", "user")
                continue
            expected = next(sequence, None)
            if role == "user" and m.get("content") not in (prompt, [{"type": "text", "text": prompt}]):
                raise ValueError("unrelated RPC user message")
            if role == "assistant" and (m.get("provider"), m.get("model")) != (provider, model):
                raise ValueError("unexpected RPC provider or model")
            if name == "agent_settled" and ev.get("aborted") is not False:
                raise ValueError("RPC prompt did not settle successfully")
            if name == "message_end" and role == "assistant":
                answer = "".join(v.get("text", "") for v in m["content"]).strip()
                self.trace.record(
                    "network",
                    kind,
                    m.get("model"),
                    m.get("stopReason"),
                    m.get("usage", {}).get("input"),
                    m.get("usage", {}).get("output"),
                    first,
                    round((clock() - start) * 1000, 2),
                    len(answer),
                )
                if m.get("stopReason") != "stop" or not answer or first is None:
                    raise ValueError("incomplete or unexpected RPC response")
        if not self.q.empty():
            raise ValueError("residual RPC events after prompt")
        if label is not None:
            if answer != "".join(label).strip() or answer not in ("chat", "design", "code", "work"):
                raise InvalidLabel("invalid or conflicting route label")
            self.trace.record("label_checked")
            yield answer

    def close(self):
        self.p.stdin.close()
        try:
            self.p.wait(timeout=7)
        except subprocess.TimeoutExpired:
            self.p.terminate()
            self.p.wait(timeout=5)
        print("client_exit", self.p.returncode)
        assert self.p.returncode == 0


class InvalidLabel(ValueError):
    """The completed classifier response conflicts with its stream or vocabulary."""


def trial(output, server, text, expected):
    output.mkdir()
    errors = []
    chunks = {}
    jobs = []
    trace = Trace(lambda row: print(*row[2:], "request", row[0], "ns", row[1], flush=True))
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
                mode = jobs[0].route(prompt)
                trace.record("raw_mode", mode)
                return mode
            if "Usage mode:" in str(body.get("system")):
                assert text in str(body["messages"])
                calls.append("execution")
                return jobs[1].stream(text, "execution")
            return "Fixture"
        except InvalidLabel as e:
            trace.record("invalid_reply", "route", type(e).__name__)
            return "error"
        except Exception as e:
            # Record a source location without logging model output or exception text.
            frame = e.__traceback__
            while frame.tb_next is not None and frame.tb_next.tb_frame.f_code.co_filename == __file__:
                frame = frame.tb_next
            trace.record("failure_site", frame.tb_frame.f_code.co_name, frame.tb_lineno)
            trace.record("invalid_reply", "failure", type(e).__name__)
            errors.append(type(e).__name__)
            return "error"

    def observe(frame):
        p = frame.get("params", {})
        if frame["method"] == "stream.response_chunk" and (p.get("delta") or "").strip():
            if p["run_id"] not in chunks:
                chunks[p["run_id"]] = clock()
                trace.record("client_content", p["run_id"])

    rows = []
    try:
        for i in range(2):
            jobs.append(Inference(trace))
        with gateway.desktop_core(
            server, output, reply, observe, web=True, timed_turns=rows, trace=trace
        ) as (call, home, child, port):
            start = clock()
            r = call("chat.send", {"message": text, "stream": True})
            run = r["run_id"]
            trace.record("run_id", run)
            while run not in chunks:
                call.read_frame("stream.response_chunk")
            for _ in range(100):
                h = call("chat.history", {"session_key": r["session_key"]})
                if not h["active_run"] and len(h["messages"]) >= 2:
                    break
                time.sleep(0.1)
            route = h["session"]["mode_route"]
            ok = expected in str(h["messages"][-1].get("content"))
            trace.record(
                "first_ms",
                round((chunks[run] - start) * 1000, 2),
                route["mode"],
                route["reason"],
                "answer_ok",
                ok,
                errors.copy(),
            )
            rows.append({"eligible": True, "run_id": run})
            assert ok and route["run_id"] == run
        trace.record("route_ms", rows[0]["routing_ms"], "exit", child.returncode)
    finally:
        deadline = time.monotonic() + trace.shutdown_timeout
        exits = StringIO()
        try:
            with redirect_stdout(exits), ExitStack() as cleanup:
                for job in reversed(jobs):
                    cleanup.callback(job.close)
                # Core may have fallen back while Pi is still producing the route.
                trace.wait_for_requests(deadline)
        finally:
            trace.finish(trailer=exits.getvalue().splitlines(), deadline=deadline)
    if errors:
        raise RuntimeError(f"bridge failed: {errors}")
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
