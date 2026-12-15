"""Replay zero, one and two searches, each in a new Auto session on one Core."""

import functools
import hashlib
import json
import time
from unittest.mock import patch

import auto_mode_gateway as gateway
from mode_round2.probe import resources


def search(server, output, order):
    def elapsed():
        return round(1000 * (time.monotonic() - start), 3)

    def tool(messages, tools):
        if not tools or len(operations) >= count:
            return None
        assert "tool_search" in tools
        n = len(operations)
        operations.append(elapsed())
        return (
            f"qa_find_{n}",
            "tool_search",
            dict(query=["file read", "file edit"][n], limit=1),
        )

    def reply(body):
        if "Available modes:" in str(body["messages"]):
            routes.append(elapsed())
            return "design"
        if "Usage mode:" not in str(body.get("system")):
            return "fixture answer"
        assert "Usage mode: design" in str(body["system"])
        requests.append(elapsed())
        if operations:
            results = [
                b
                for m in body["messages"]
                if isinstance(m.get("content"), list)
                for b in m["content"]
                if b.get("type") == "tool_result"
            ]
            raw = json.dumps(results[-1]["content"], sort_keys=True)
            assert not results[-1].get("is_error") and "results" in raw
            hits.append(hashlib.sha256(raw.encode()).hexdigest())
        return "fixture answer" if len(operations) >= count else "searching"

    def observe(frame):
        p = frame.get("params", {})
        if frame["method"] == "stream.response_chunk" and p.get("delta"):
            chunks.append((p["run_id"], p["delta"], elapsed()))

    samples = []
    keys = set()
    install = functools.partial(gateway.install, tool_turn=tool)
    with (
        patch.object(gateway, "install", install),
        gateway.desktop_core(server, output, reply, observe, web=True) as (
            call,
            _,
            child,
            _,
        ),
    ):
        for count in order:
            chunks, operations, routes, requests, hits = [], [], [], [], []
            before = resources(child)
            start = time.monotonic()
            result = call(
                "chat.send", {"message": "Sketch a profile page", "stream": True}
            )
            run = result["run_id"]
            key = result["session_key"]
            assert key not in keys
            keys.add(key)
            while "fixture answer" not in "".join(t for i, t, _ in chunks if i == run):
                if elapsed() > 20000:
                    raise TimeoutError("Missing final answer")
                call.read_frame("stream.response_chunk")
            times = [t for i, _, t in chunks if i == run]
            end = resources(child)
            while elapsed() < 25000:
                history = call("chat.history", {"session_key": key})
                if (
                    not history["active_run"]
                    and history["messages"][-1].get("run_id") == run
                ):
                    break
                time.sleep(0.1)
            else:
                raise TimeoutError("No settled history")
            assert (
                len(requests) == 1 + count and len(routes) == 1 and len(hits) == count
            )
            assert history["session"]["mode_route"] == dict(
                run_id=run, mode="design", reason="model"
            )
            # History echoes the same completion on the call and result messages.
            durations = {}
            for msg in history["messages"]:
                if info := msg.get("tool_call"):
                    assert info["run_id"] == run and info["name"] == "tool_search"
                    assert (
                        durations.setdefault(info["call_id"], info["duration_ms"])
                        == info["duration_ms"]
                    )
            assert len(durations) == count
            samples.append(
                dict(
                    run_id=run,
                    eligible=True,
                    calls=1,
                    reason="model",
                    mode="design",
                    session=len(samples),
                    turn=count,
                    first_ms=times[0],
                    answer_ms=times[-1],
                    search_ms=list(durations.values()),
                    provider_ms=requests,
                    hits=hits,
                    cpu_ms=end["cpu_ms"] - before["cpu_ms"],
                    peak_mib=end["peak_mib"],
                )
            )
    return dict(rows=samples)
