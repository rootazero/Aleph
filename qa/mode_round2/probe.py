"""Paired Web replay. One outstanding chat, independent monotonic clocks, synthetic input only."""

import ctypes as c
import json
import os
import sys
import time
import traceback
import hashlib
from pathlib import Path
from unittest.mock import patch
from contextlib import ExitStack
from http.server import BaseHTTPRequestHandler
from websockets.sync.client import ClientConnection

import auto_mode_gateway as g
from mode_profiles_bench import sha256
from time import monotonic_ns as tick


def linux_resources(proc, ticks):
    # Fields after comm start with state (3). Count utime and stime (14, 15) only.
    fields = (proc / "stat").read_bytes().rsplit(b")", 1)[1].split()
    sizes = {}
    for line in (proc / "status").read_bytes().splitlines():
        if line.startswith((b"VmHWM:", b"VmRSS:")):
            key, value, unit = line.split()
            assert unit == b"kB"
            sizes[key] = int(value) / 1024
    return dict(
        cpu_ms=(int(fields[11]) + int(fields[12])) * 1000 / ticks,
        peak_mib=sizes[b"VmHWM:"],
        rss_mib=sizes[b"VmRSS:"],
    )


def resources(child):
    if sys.platform == "linux":
        return linux_resources(Path(f"/proc/{child.pid}"), os.sysconf("SC_CLK_TCK"))

    class Counters(c.Structure):
        _fields_ = [
            ("cb", c.c_ulong),
            ("faults", c.c_ulong),
            ("peak", c.c_size_t),
            ("rss", c.c_size_t),
            ("rest", c.c_size_t * 6),
        ]

    h = c.c_void_p(int(child._handle))
    times = [c.c_uint64() for _ in range(4)]
    mem = Counters()
    if not c.windll.kernel32.GetProcessTimes(
        h, *map(c.byref, times)
    ) or not c.windll.psapi.GetProcessMemoryInfo(h, c.byref(mem), c.sizeof(mem)):
        raise c.WinError()
    return dict(
        cpu_ms=(times[2].value + times[3].value) / 1e4,
        peak_mib=mem.peak / 2**20,
        rss_mib=mem.rss / 2**20,
    )


def trial(exe, out, variant, repeat=1):
    out.mkdir(parents=True)
    flags = set(variant.split("+"))
    traced = "trace" in flags
    receipts, chunks, calls, rows, fixture = [], {}, [], [], []
    timings, keys, resource = {}, [], []
    import threading

    active = threading.local()
    original_env, original_cfg = g.fixture_env, g.write_config
    original_recv = ClientConnection.recv
    original_parse, original_setup = (
        BaseHTTPRequestHandler.parse_request,
        BaseHTTPRequestHandler.setup,
    )

    def env(*args, **kwargs):
        values = original_env(*args, **kwargs)
        if traced:
            values["ALEPH_ROUND2"] = "1"
        if "reuse" in flags:
            values["ALEPH_ROUND2_REUSE"] = "1"
        if "repeat" in flags:
            values["ALEPH_ROUND2_REPEAT"] = "1"
        return values

    def cfg(home, *args, **kwargs):
        original_cfg(home, *args, **kwargs)
        if "wide" in flags:
            with (home / "config.toml").open("a", encoding="utf8") as f:
                f.write('\n[tools]\ncore = ["*"]\n')

    class Writer:
        def __init__(self, h):
            self.handler, self.stream = h, h.wfile

        def __getattr__(self, k):
            return getattr(self.stream, k)

        def write(self, b):
            n = self.stream.write(b)
            if b'"text_delta"' in b or (b'"end_turn"' in b and b'"content"' in b):
                self.handler.clock.setdefault("delta", tick())
            return n

    def setup(self):
        self.disable_nagle_algorithm = "nodelay" in flags
        original_setup(self)
        self.wfile = Writer(self)

    def parse(self):
        ok = original_parse(self)
        self.clock = dict(request=tick())
        if ok and self.command == "POST":
            active.clock = self.clock
        return ok

    def recv(self, *args, **kwargs):
        frame = original_recv(self, *args, **kwargs)
        timings["received"] = tick()
        return frame

    def reply(body):
        routed = "Available modes:" in str(body["messages"]) and "Context JSON:" in str(
            body["messages"]
        )
        rec = active.clock
        rec.update(
            parsed=tick(),
            routed=routed,
            execution="Usage mode:" in str(body.get("system")),
        )
        rec["aux"] = (
            "strategy"
            if "You are a strategist planning" in str(body.get("system"))
            else "topic"
            if "You are a title generator." in str(body.get("system"))
            else "extra"
        )
        fixture.append(rec)
        calls.append((routed, body))
        if (
            "route20" if routed else "exec20" if rec["execution"] else "extra20"
        ) in flags:
            time.sleep(0.020)
        rec["released"] = tick()
        return g.TURNS[len(receipts)][2] if routed else "fixture answer"

    def observe(frame):
        data = frame.get("params", {})
        if frame["method"] == "stream.response_chunk" and data.get("delta"):
            if data["run_id"] not in chunks:
                chunks[data["run_id"]] = time.monotonic()
                timings["decode"] = tick() - timings["received"]

    def rpc(method, params):
        if method == "chat.send":
            timings.clear()
            fixture.clear()
            timings["start"] = tick()
        r = call(method, params)
        if method == "chat.send":
            timings["ack"] = tick() - timings["start"]
            if not params.get("session_key"):
                assert r["session_key"] not in keys
                keys.append(r["session_key"])
        return r

    ready_ms = error = None
    try:
        with ExitStack() as stack:
            for obj, k, v in [
                (g, "fixture_env", env),
                (g, "write_config", cfg),
                (BaseHTTPRequestHandler, "parse_request", parse),
                (BaseHTTPRequestHandler, "setup", setup),
                (ClientConnection, "recv", recv),
            ]:
                stack.enter_context(patch.object(obj, k, v))
            start = tick()
            with g.desktop_core(
                exe, out, reply, observe, timed_turns=rows, web=True
            ) as (call, home, child, port):
                ready_ms = (tick() - start) / 1e6
                if "idle" in flags:
                    time.sleep(1)
                rpc.read_frame = call.read_frame
                resource.append(resources(child))
                cursor = (out / "web.log").stat().st_size
                traced_by_id = {}
                for k in range(repeat):
                    receipts.clear()
                    for i, row in enumerate(g.replay(rpc, chunks, calls, False)):
                        if traced:
                            with (out / "web.log").open("rb") as stream:
                                stream.seek(cursor)
                                segment = stream.read()
                                cursor = stream.tell()
                            records = [
                                line.split(b"M2 ", 1)[1].split(b" ", 1)
                                for line in segment.splitlines()
                                if b"M2 " in line
                            ]
                            assert (
                                len(records) == 1 and row["run_id"] not in traced_by_id
                            ), len(records)
                            ident, record = records[0]
                            assert not ident or ident.decode() == row["run_id"]
                            traced_by_id[row["run_id"]] = json.JSONDecoder().raw_decode(
                                record.decode("utf8", errors="replace")
                            )[0]
                        receipts.append(row)
                        del row["text"]
                        row.pop("route")
                        rows.append(row)
                        row.update(
                            session=k,
                            turn=i + 1,
                            ack_ms=timings["ack"] / 1e6,
                            decode_ms=timings["decode"] / 1e6,
                        )
                        assert [x["routed"] for x in fixture] == [r for r, b in calls]
                        row["http"] = [
                            dict(
                                kind="router"
                                if t["routed"]
                                else "exec"
                                if t["execution"]
                                else t["aux"],
                                stream=bool(b.get("stream")),
                                budget=b.get("max_tokens"),
                                n_tools=len(b.get("tools", [])),
                                **{
                                    key: round((t[key] - timings["start"]) / 1e6, 3)
                                    for key in [
                                        "request",
                                        "parsed",
                                        "released",
                                        "delta",
                                    ]
                                    if key in t
                                },
                            )
                            for t, (_, b) in zip(fixture, calls)
                        ]
                        row["extra_ms"] = [
                            (t["request"] - timings["start"]) / 1e6
                            for t in fixture
                            if not (t["routed"] or t["execution"])
                        ]
                        assert len(fixture) - len(row["extra_ms"]) == 1 + row["calls"]
                        for t, (is_route, b) in zip(fixture, calls):
                            if not (is_route or t["execution"]):
                                continue
                            label = "router" if is_route else "exec"
                            row[label] = {
                                name: (t[b1] - t[a]) / 1e6
                                for name, a, b1 in [
                                    ("read", "request", "parsed"),
                                    ("wait", "parsed", "released"),
                                    ("write", "released", "delta"),
                                ]
                            }
                            if not is_route:
                                names = sorted(x["name"] for x in b.get("tools", []))
                                row["inventory"] = hashlib.sha256(
                                    json.dumps(names).encode()
                                ).hexdigest()
                                row["schema"] = hashlib.sha256(
                                    json.dumps(
                                        b.get("tools", []), sort_keys=True
                                    ).encode()
                                ).hexdigest()
                        fixture.clear()
                resource.append(resources(child))
        if traced:
            pts = traced_by_id
            assert len(pts) == len(rows) == (out / "web.log").read_bytes().count(b"M2 ")
            for row in rows:
                points = row["us"] = pts[row["run_id"]]
                labels = [p[0] for p in points]
                assert (
                    labels[-1] == "flushed"
                    and labels.count("model") == row["calls"]
                    and "emit" in labels
                )
                assert all(a[1] <= b[1] for a, b in zip(points, points[1:]))
    except Exception as e:
        error = [
            type(e).__name__,
            *[
                f"{Path(t.filename).name}:{t.lineno}"
                for t in traceback.extract_tb(e.__traceback__)
            ],
        ]
        raise
    finally:
        result = dict(
            exe=sha256(exe),
            variant=variant,
            error=error,
            resources=resource,
            ready_ms=ready_ms,
            rows=rows,
        )
        (out / "result.json").write_text(json.dumps(result, indent=2), encoding="utf-8")
        print(out.name, variant, len(rows), error or "ok", flush=True)


if __name__ == "__main__":
    assert __debug__ and sys.platform in ("win32", "linux")
    exe, out, variant, repeat = sys.argv[1:]
    trial(Path(exe).resolve(strict=True), Path(out).resolve(), variant, int(repeat))
