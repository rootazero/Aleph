#!/usr/bin/env python3
"""Bound a live Search publication using observations from four Gateway clients."""

import argparse
import asyncio
from contextlib import AsyncExitStack
from hashlib import sha256
import json
from pathlib import Path
import tempfile
from time import monotonic_ns

from webhook_provider_lifecycle import Rpc, configure, connect, socket_port

NAMESPACE = "aleph/search/providers"
NAMES = [f"test-{i:04}" for i in range(1000)]
IDS = [f"{NAMESPACE}/{name}" for name in NAMES]


def emit(**fields):
    print(json.dumps(fields, separators=(",", ":")), flush=True)


def encoded(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode()


def publication_window(start, end, old, new, reads):
    if new <= old or any(r[2] not in (old, new) or r[0] >= r[1] for r in reads):
        raise ValueError("unexpected version or invalid read interval")
    lower = max([start] + [a for a, _, v in reads if v == old])
    upper = min([end] + [b for _, b, v in reads if v == new])
    if lower >= upper:
        raise ValueError("no possible publication time")
    covered = [i for i, (a, b, _) in enumerate(reads) if a <= lower and upper <= b]
    return lower, upper, covered


async def exercise(clients, rounds):
    expected = None

    async def read(index, label):
        nonlocal expected
        start = monotonic_ns()
        data = await clients[index].result("capabilities.describe", {"namespace": NAMESPACE})
        end = monotonic_ns()
        size = len(encoded(data))
        rows = data["capabilities"]
        descriptors = [row["descriptor"] for row in rows]
        if [d["id"] for d in descriptors] != IDS or not all(
            d["schema"]["fingerprint"] and "provider_status" in d for d in descriptors
        ):
            raise ValueError("incomplete or unordered Search batch")
        (version,) = {d.pop("revision") for d in descriptors}
        digest = sha256(encoded(rows)).hexdigest()
        if expected is None:
            expected = digest, data["cursor"]
        if (digest, data["cursor"]) != expected:
            raise ValueError("Search payload or cursor changed")
        emit(label=label, reader=index, start=start, end=end, rev=version,
             rows=len(rows), cursor=data["cursor"], digest=digest, size=size)
        return start, end, version

    for i in range(rounds):
        old = (await read(1, "before"))[2]
        # Routing defaults alone retain every provider. Vary one per-backend
        # input for every name, keeping the public descriptors unchanged.
        patch = {"backends": {name: {"min_request_interval_ms": 100 + i % 2} for name in NAMES}}
        async with asyncio.TaskGroup() as group:
            early = group.create_task(read(3, i))
            await asyncio.sleep(0)
            start = monotonic_ns()
            change = group.create_task(clients[0].result("config.patch", {
                "path": "search", "patch": patch, "dry_run": False,
            }))

            async def stream(index):
                events = []
                while not change.done() or not events:
                    events.append(await read(index, i))
                return events

            streams = [group.create_task(stream(j)) for j in (1, 2)]
            result = await change
            end = monotonic_ns()
            if result["reload_impact"]["kind"] != "live":
                raise ValueError("Search change was not applied live")
        events = sorted([early.result()] + [r for s in streams for r in s.result()])
        new = (await read(1, "after"))[2]
        lower, upper, indexes = publication_window(start, end, old, new, events)
        emit(patch=i, start=start, end=end, old=old, new=new, events=len(events),
             lower=lower, upper=upper, covered=[events[k] for k in indexes])


async def run(binary: Path, rounds: int, exercise_fn=exercise):
    with tempfile.TemporaryDirectory(prefix="aleph-search-") as temporary:
        root = Path(temporary)
        port = socket_port()
        env = configure(root, port, socket_port(), False)
        config = Path(env["ALEPH_HOME"]) / "config.toml"
        with config.open("a") as f:
            f.write('\n[search]\nenabled=true\ndefault_provider="test-0000"\nmax_results=5\n')
            for name in NAMES:
                f.write(f'[search.backends.{name}]\nprovider_type="searxng"\nbase_url="https://search.invalid"\n')
        with (root / "server.log").open("wb") as log:
            proc = await asyncio.create_subprocess_exec(
                str(binary), "--port", str(port), "start", cwd=root, env=env, stdout=log, stderr=log,
            )
            try:
                emit(pid=proc.pid, count=len(IDS), config_hash=sha256(config.read_bytes()).hexdigest())
                async with AsyncExitStack() as stack:
                    clients = []
                    for _ in range(4):
                        rpc = Rpc(await stack.enter_async_context(await connect(proc, port)))
                        await rpc.result("connect", {"client": "channel-discovery-bench", "version": "1"})
                        clients.append(rpc)
                    await exercise_fn(clients, rounds)
            finally:
                if proc.returncode is None:
                    proc.terminate()
                    try:
                        await asyncio.wait_for(proc.wait(), timeout=8)
                    except TimeoutError:
                        proc.kill()
                        await proc.wait()
                emit(exit=proc.returncode)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, required=True)
    parser.add_argument("--rounds", type=int, default=35)
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error("--rounds must be positive")
    asyncio.run(run(args.server.resolve(strict=True), args.rounds))
