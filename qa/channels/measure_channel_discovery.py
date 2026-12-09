#!/usr/bin/env python3
"""Measure Channel discovery and local Webhook delivery through a real Gateway."""

import argparse
import asyncio
from contextlib import asynccontextmanager
import json
import math
from pathlib import Path
import shutil
import statistics
import sys
import tempfile
import time

from webhook_provider_lifecycle import (
    Fixtures, HOST, Rpc, configure, connect, select_provider, socket_port, stage_provider,
)

WARMUPS = 20
SAMPLES = 200


def elapsed_us(started):
    return (time.perf_counter_ns() - started) / 1_000


def latencies(samples):
    return {
        "samples": len(samples),
        "p50_us": round(statistics.median(samples), 1),
        "p95_us": round(sorted(samples)[math.ceil(0.95 * len(samples)) - 1], 1),
    }


@asynccontextmanager
async def gateway(binary, root, port, env):
    log_path = root / "server.log"
    with log_path.open("wb") as log:
        started = time.perf_counter_ns()
        proc = await asyncio.create_subprocess_exec(
            str(binary), "--port", str(port), "start", cwd=root, env=env, stdout=log, stderr=log,
        )
        try:
            async with await connect(proc, port) as ws:
                rpc = Rpc(ws)
                await rpc.result("connect", {"client": "channel-discovery-bench", "version": "1"})
                yield rpc, round(elapsed_us(started) / 1_000, 1)
        except Exception:
            print("\n".join(log_path.read_text(errors="replace").splitlines()[-20:]), file=sys.stderr)
            raise
        finally:
            if proc.returncode is None:
                proc.terminate()
                try:
                    await asyncio.wait_for(proc.wait(), timeout=8)
                except TimeoutError:
                    proc.kill()
                    await proc.wait()


async def sample_rpc(rpc, method, params):
    elapsed = []
    sizes = []
    for index in range(WARMUPS + SAMPLES):
        started = time.perf_counter_ns()
        frame = await rpc.result(method, params)
        duration = elapsed_us(started)
        if index >= WARMUPS:
            elapsed.append(duration)
            sizes.append(len(json.dumps(frame, ensure_ascii=False, separators=(",", ":")).encode()))
    return {
        **latencies(elapsed),
        "median_result_bytes": int(statistics.median(sizes)),
        "rows": len(frame.get("capabilities", frame.get("channels", []))),
    }


async def sample_discovery(binary, namespace, count):
    with tempfile.TemporaryDirectory(prefix="aleph-channel-discovery-") as temporary:
        root = Path(temporary)
        port = socket_port()
        env = configure(root, port, socket_port(), False)
        config = Path(env["ALEPH_HOME"]) / "config.toml"
        before, after = config.read_text().split("[channels.webhook]", 1)
        _, suffix = after.split("[cron]", 1)
        rows = "".join(
            f'\n[channels.fixture-{i}]\ntype = "webhook"\nenabled = false\n'
            f'path = "/webhook/fixture-{i}"\n'
            for i in range(count)
        )
        config.write_text(before + rows + "\n[cron]" + suffix)
        async with gateway(binary, root, port, env) as (rpc, ready_ms):
            discovery = await sample_rpc(rpc, "capabilities.describe", {"namespace": namespace})
            full_discovery = await sample_rpc(rpc, "capabilities.describe", {})
            listing = await sample_rpc(rpc, "channels.list", {})
            assert listing["rows"] == count, listing
            return {
                "configured": count,
                "ready_ms": ready_ms,
                "describe_filtered": discovery,
                "describe_full": full_discovery,
                "channels_list": listing,
            }


async def sample_delivery(binary, companion):
    with tempfile.TemporaryDirectory(prefix="aleph-channel-delivery-") as temporary:
        root = Path(temporary).resolve()
        install = root / "install"
        install.mkdir()
        binary = Path(shutil.copy2(binary, install / binary.name))
        providers = install / "aleph-providers" / "webhook"
        stage_provider(providers, companion, "benchmark")
        select_provider(providers, "benchmark")
        fixture = Fixtures()
        async with await asyncio.start_server(fixture.handle, HOST, 0) as server:
            port = socket_port()
            env = configure(root, port, server.sockets[0].getsockname()[1], True)
            async with gateway(binary, root, port, env) as (rpc, _):
                elapsed = []
                for index in range(WARMUPS + SAMPLES):
                    text = f"Channel benchmark delivery {index}"
                    started = time.perf_counter_ns()
                    await rpc.result("channel.send", {"channel_id": "qa-second", "to": "bench", "text": text})
                    await fixture.expect_callback("/callback/second", "bench", text)
                    if index >= WARMUPS:
                        elapsed.append(elapsed_us(started))
                assert len(fixture.callbacks) == WARMUPS + SAMPLES, len(fixture.callbacks)
                return {"webhook_send": {**latencies(elapsed), "received": len(fixture.callbacks)}}


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, required=True)
    parser.add_argument("--namespace", required=True)
    parser.add_argument("--companion", type=Path, help="Also measure active sends with a staged Webhook provider")
    args = parser.parse_args()
    binary = args.server.resolve(strict=True)
    for count in (0, 1, 16, 128):
        print(json.dumps(await sample_discovery(binary, args.namespace, count)), flush=True)
    if args.companion:
        print(json.dumps(await sample_delivery(binary, args.companion.resolve(strict=True))), flush=True)


if __name__ == "__main__":
    asyncio.run(main())
