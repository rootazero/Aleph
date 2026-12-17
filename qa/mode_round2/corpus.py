"""Replay the fixed offline corpus on an actual isolated Gateway, one fresh process per row."""

import argparse
import hashlib
import json
import sys
import tempfile
import time
from pathlib import Path

import auto_mode_gateway as gateway

CASES = Path(__file__).resolve().parents[1] / "auto_mode_cases.jsonl"


def digest(value):
    return hashlib.sha256(
        json.dumps(
            value, ensure_ascii=False, sort_keys=True, separators=(",", ":")
        ).encode()
    ).hexdigest()


def trial(exe, out, case, web):
    out.mkdir()
    calls = []
    chunks = {}
    rows = []
    stage = None

    def respond(body):
        route = "Available modes:" in str(body["messages"]) and "Context JSON:" in str(
            body["messages"]
        )
        if route:
            calls.append(("route", body))
            return mode
        if "Usage mode:" in str(body.get("system")):
            calls.append(("execute", body))
            return case["previous_answer"] if stage == "previous" else "Fixture answer"
        return "Fixture"

    def observe(frame):
        p = frame.get("params", {})
        if (
            frame["method"] == "stream.response_chunk"
            and (p.get("delta") or "").strip()
        ):
            chunks.setdefault(p["run_id"], time.monotonic_ns())

    key = None
    with gateway.desktop_core(
        exe, out, respond, observe, web=web, timed_turns=rows
    ) as (call, home, child, port):
        for stage in ["previous", "current"] if case["previous_mode"] else ["current"]:
            calls.clear()
            previous = stage == "previous"
            mode = case["previous_mode"] if previous else case["expected"]
            message = case["previous_user"] if previous else case["current"]
            params = {"message": message, "stream": True}
            if key:
                params.update(session_key=key, memory="on")
            start = time.monotonic_ns()
            result = call("chat.send", params)
            run = result["run_id"]
            key = result["session_key"]
            while run not in chunks:
                if time.monotonic_ns() - start > 15_000_000_000:
                    raise TimeoutError("client")
                call.read_frame("stream.response_chunk")
            while time.monotonic_ns() - start < 20_000_000_000:
                hist = call("chat.history", {"session_key": key})
                session = hist["session"]
                if not hist["active_run"] and any(
                    row.get("run_id") == run and row["role"] == "assistant"
                    for row in hist["messages"]
                ):
                    break
                time.sleep(0.05)
            else:
                raise TimeoutError("history")
            assert session["last_run"]["run_id"] == run
            assert [kind for kind, _ in calls] == ["route", "execute"], [
                kind for kind, _ in calls
            ]
            execution = calls[-1][1]
            assert "Usage mode: " + mode in str(execution["system"]), mode
            if previous:
                assert session["mode_route"] == dict(
                    mode=mode, reason="model", run_id=run
                )
                continue
            assert session["mode_route"] == dict(
                mode=mode, reason="model", run_id=run
            ), session.get("mode_route")
            route = calls[0][1]
            assert (
                route["max_tokens"] == 128
                and not route.get("tools")
                and route["tool_choice"] == {"type": "none"}
                and route["model"] == execution["model"]
            )
            prompt = route["messages"][0]["content"]
            ctx = json.loads(prompt.split("Context JSON: ", 1)[1])
            expected = {k: v for k, v in case.items() if k != "expected"}
            expected.setdefault("attachments", [])
            assert ctx == expected, [
                k for k in set(ctx) | set(expected) if ctx.get(k) != expected.get(k)
            ]
            tools = execution.get("tools", [])
            assert tools and len({t["name"] for t in tools}) == len(tools)
            system = json.dumps(
                execution["system"],
                ensure_ascii=False,
                sort_keys=True,
                separators=(",", ":"),
            )
            root = json.dumps(str(home.parent), ensure_ascii=False)[1:-1]
            assert home.parent.name.startswith("aleph-auto-") and root in system
            normalized = json.loads(system.replace(root, "<fixture-root>"))
            row = dict(
                input_schema=digest([(t["name"], t["input_schema"]) for t in tools]),
                run_id=run,
                eligible=True,
                mode=mode,
                origin="model",
                calls=[k for k, _ in calls],
                first_ms=(chunks[run] - start) / 1e6,
                route=digest(prompt),
                system_raw=digest(execution["system"]),
                system=digest(normalized),
                messages=digest(execution["messages"]),
                tools=digest(sorted(t["name"] for t in tools)),
                schema=digest(tools),
            )
            rows.append(row)
    assert child.returncode == 0, child.returncode
    return dict(row, exit=child.returncode)


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("server", type=Path)
    ap.add_argument("output", type=Path)
    ap.add_argument("--web", action="store_true")
    ap.add_argument("--indices", type=int, nargs="+")
    args = ap.parse_args()
    if not __debug__:
        raise SystemExit("assertions required")
    data = CASES.read_bytes().replace(b"\r\n", b"\n")
    assert (
        hashlib.sha256(data).hexdigest()
        == "7251767e7a465a9635918ae7ab82f19dd7554848cecafa71c4cfa543082d5298"
    )
    cases = list(map(json.loads, data.splitlines()))
    assert len(cases) == 32
    out = args.output.resolve()
    out.mkdir(mode=0o700)
    exe = args.server.resolve()
    failed = 0
    tempfile.tempdir = str(out)
    with exe.open("rb") as f:
        sha = hashlib.file_digest(f, "sha256").hexdigest()
    indices = args.indices or list(range(32))
    assert len(set(indices)) == len(indices) and set(indices) <= set(range(32))
    with (out / "results.jsonl").open("x") as f:
        for i in indices:
            try:
                row = trial(exe, out / str(i), cases[i], args.web)
            except Exception as e:
                import traceback

                traceback.print_exc()
                row = {"error": type(e).__name__}
                failed += 1
            print(json.dumps(dict(row, index=i, server=sha)), file=f, flush=True)
    sys.exit(bool(failed))
