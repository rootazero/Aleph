"""按块交替测量隔离桌面服务，原始样本与本地请求各存一份。"""

import argparse
import json
import math
import statistics
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path

from thinking_dual import (
    boot,
    configure,
    desktop_profile,
    desktop_rpc,
    fixture_env,
    fixture_server,
    mocks,
    native_endpoint,
    paired_web_rpc,
    stop_core,
    toggle,
)


def request(call, captures, marker):
    before = len(captures)
    sent = call("chat.send", dict(mode="chat", stream=True, message=marker))
    key = sent["session_key"]
    deadline = time.monotonic() + 40
    while time.monotonic() < deadline:
        history = call("chat.history", {"session_key": key})
        if not history.get("active_run") and any(
            row.get("run_id") == sent["run_id"]
            and row["role"] == "assistant"
            and "fixture answer" in str(row)
            for row in history["messages"]
        ):
            break
        time.sleep(0.005)
    else:
        raise TimeoutError(marker)
    items = captures[before:]
    assert len(items) == 1 and items[0]["provider"] == "chat", len(items)
    body = items[0]["body"]
    assert marker in str(body["messages"]) and body["tools"]
    return dict(key=key, run=sent["run_id"], effort=body.get("reasoning_effort"))


def measure(call, captures, channel, stream, block, side, probe):
    key = run_id = None
    for op, count in [("chat", 20), ("read", 200)]:
        if op == "read" and key is None:
            raise RuntimeError(f"{side}/{channel}/{block} 没有成功请求，无法读取会话")
        warmup = (1 if probe else 50) if block == 0 else 0
        for i in range(-warmup, 1 if probe else count):
            row = dict(side=side, block=block, channel=channel, op=op, index=i)
            marker = f"protocol-turn {channel} {block} {i}"
            start = time.perf_counter_ns()
            try:
                if op == "chat":
                    row.update(request(call, captures, marker))
                    assert row["effort"] == (
                        "medium" if side == "candidate" else None
                    ), row
                    key, run_id = row["key"], row["run"]
                else:
                    history = call("chat.history", {"session_key": key})
                    assert history["session"]["session_key"] == key
                    assert any(
                        m.get("run_id") == run_id and m["role"] == "assistant"
                        for m in history["messages"]
                    )
            except Exception as error:
                row["failure"] = repr(error)
                if probe:
                    raise
            finally:
                row["ms"] = (time.perf_counter_ns() - start) / 1e6
                print(json.dumps(row), file=stream, flush=True)
            if "failure" in row and i < 0:
                raise RuntimeError(row)


@contextmanager
def connected(server, output, channel):
    with (
        desktop_profile(output, lambda _: "unused") as (home, port),
        mocks(output) as (captures, urls),
    ):
        configure(home, port, urls)
        # The benchmark includes history polling as well as the measured reads.
        with (home / "config.toml").open("a") as config:
            config.write("\n[gateway.rate_limit.rpc_default]\nmax_requests = 50000\n")
            config.write("\n[gateway.rate_limit.rpc_heavy]\nmax_requests = 500\n")
        binary = fixture_server(server, home, urls)
        with (
            tempfile.TemporaryDirectory(prefix="tl-", dir="/tmp") as temp,
            boot(
                binary,
                home,
                output,
                "desktop",
                "--desktop-ipc-auto",
                "--desktop-local",
                "--desktop-shutdown-stdin",
                tmpdir=temp,
            ) as (process, _),
        ):
            try:
                # Close the setup connection before running a different transport.
                with desktop_rpc(
                    native_endpoint(binary, home, process), name="thinking-qa"
                ) as local:
                    toggle(local, port, True)
                    if channel == "ipc":
                        yield local, captures
                        return
                with paired_web_rpc(
                    binary, home.parent, fixture_env(home), home, port, "u-owner"
                ) as web:
                    yield web, captures
            finally:
                if process.poll() is None:
                    stop_core(process)


def summarize(path):
    rows = [json.loads(line) for line in path.read_text().splitlines()]
    for side in ["baseline", "candidate"]:
        for channel in ["ipc", "gateway"]:
            for op in ["read", "chat"]:
                group = [
                    r
                    for r in rows
                    if (r["side"], r["channel"], r["op"]) == (side, channel, op)
                ]
                samples = [r for r in group if r["index"] >= 0]
                good = [r for r in samples if "failure" not in r]
                times = sorted(r["ms"] for r in good)
                medians = [
                    statistics.median(r["ms"] for r in good if r["block"] == b)
                    for b in sorted({r["block"] for r in good})
                ]
                print(
                    side,
                    channel,
                    op,
                    "warmup",
                    len(group) - len(samples),
                    "n",
                    len(samples),
                    "failed",
                    len(samples) - len(good),
                    "median",
                    statistics.median(times) if times else None,
                    "p95",
                    times[math.ceil(len(times) * 0.95) - 1] if times else None,
                    "blocks",
                    medians,
                )
    if any("failure" in r for r in rows):
        raise SystemExit(1)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--probe", action="store_true")
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=False)
    raw = args.output / "samples.jsonl"
    with raw.open("x") as stream:
        for channel in ("ipc", "gateway"):
            with (
                connected(
                    args.baseline, args.output / channel / "baseline", channel
                ) as baseline,
                connected(
                    args.candidate, args.output / channel / "candidate", channel
                ) as candidate,
            ):
                for block in range(1 if args.probe else 5):
                    for side, (call, captures) in [
                        ("baseline", baseline),
                        ("candidate", candidate),
                    ]:
                        measure(
                            call, captures, channel, stream, block, side, args.probe
                        )
                        print(block, side, channel, flush=True)
    summarize(raw)
