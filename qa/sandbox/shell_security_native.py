"""Measure Linux sandbox launch latency and reproduce a protected path refusal."""

import argparse
import asyncio
import base64
import json
import math
import os
from pathlib import Path
import platform
import socket
import struct
import tempfile
import time


async def send(process, **message):
    data = json.dumps(message, separators=(",", ":")).encode()
    process.stdin.write(struct.pack(">I", len(data)) + data)
    await process.stdin.drain()


async def receive(process):
    header = await asyncio.wait_for(process.stdout.readexactly(4), 15)
    size, = struct.unpack(">I", header)
    assert 0 < size <= 1024 * 1024, size
    return json.loads(await asyncio.wait_for(process.stdout.readexactly(size), 15))


async def execute(process, sequence, root, program, args=()):
    now = time.time_ns() + 10_000_000_000
    ident = {"generation": 1, "sequence": sequence}
    started = time.perf_counter_ns()
    await send(process, request="execute", id=ident, plan={
        "mode": "foreground", "capabilities": {},
        "root": {"policy_root": str(root), "cwd": str(root), "fixed_identity": None},
        "program": program, "args": list(args), "env": {},
        "timeout": {"secs": 10, "nanos": 0},
        "expires_at": {"secs_since_epoch": now // 1_000_000_000,
                       "nanos_since_epoch": now % 1_000_000_000},
        "max_output_bytes": 4096, "stdin": "none", "stdin_bytes": 0,
        "live_output": True,
    })
    output = bytearray()
    while True:
        event = await receive(process)
        assert event.get("id") == ident, event
        if event["event"] in {"output", "live_output"}:
            if event["event"] == "output" and event["stream"] == "stdout":
                output.extend(base64.b64decode(event["chunk"]))
            await send(process, request="output_credit", id=ident, stream=event["stream"])
        if event["event"] == "finished":
            return (time.perf_counter_ns() - started) / 1_000_000, event["completion"], bytes(output)


async def run(binary, protocol, root, fixture, protected_paths, count):
    local, remote = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
    with local, remote:
        environment = {**os.environ, "ALEPH_SANDBOX_OBSERVATIONS": "1"}
        process = await asyncio.create_subprocess_exec(
            binary, "serve", "1", str(remote.fileno()),
            pass_fds=(remote.fileno(),), env=environment,
            stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
        )
        remote.close()
        try:
            hello = await receive(process)
            assert hello["protocol"] == protocol and hello["event"] == "hello", hello
            config = {
                "linux": {"require_landlock": True}, "windows": {},
                "deny_read_globs": [], "allow_unix_sockets": [],
                "dangerously_allow_all_unix_sockets": False, "allow_local_binding": False,
            }
            if protocol == 2:
                config["protected_read_paths"] = [str(path) for path in protected_paths]
            await send(process, request="configure", generation=1, config=config)
            assert (await receive(process))["event"] == "configured"
            _, completion, output = await execute(process, 1, fixture.parent, "/usr/bin/cat", [str(fixture)])
            if protocol == 1:
                assert completion["spawned"] and completion["reaped"] and completion["exit_code"] == 0, completion
                assert output == b"fixture-value\n", output
            else:
                assert not completion["spawned"] and not completion["reaped"] and not output, completion
                assert completion["error"]["feature"] == "protected_read_paths", completion
            for index in range(3):
                _, warmup, _ = await execute(process, index + 2, root, "/usr/bin/true")
                assert warmup["exit_code"] == 0, warmup
            native_states = set()
            results = []
            for index in range(count):
                ms, completed, output = await execute(process, index + 5, root, "/usr/bin/true")
                assert completed["spawned"] and completed["reaped"] and completed["exit_code"] == 0, completed
                assert not output
                native = completed["native"]
                assert native["mechanism"] == "linux_landlock" and native["state"] in {"full", "partial"}, native
                native_states.add(native["state"])
                results.append(ms)
            await send(process, request="stop", generation=1)
            assert (await receive(process))["event"] == "stopped"
            assert await asyncio.wait_for(process.wait(), 10) == 0
            return {"protocol": protocol, "protected_fixture": completion, "native_noop_ms": results,
                    "native_states": sorted(native_states)}
        finally:
            if process.returncode is None:
                process.kill()
                await process.wait()


def percentile(values, fraction):
    return sorted(values)[math.ceil(fraction * len(values)) - 1]


async def benchmark(args):
    observations = {"baseline": [], "candidate": []}
    binaries = {"baseline": (args.baseline, 1), "candidate": (args.candidate, 2)}
    with tempfile.TemporaryDirectory(prefix="aleph-shell-security-") as directory:
        scratch = Path(directory).resolve()
        workspace = scratch / "workspace"
        private = scratch / "private"
        workspace.mkdir()
        private.mkdir()
        fixture = private / "credential-fixture"
        fixture.write_text("fixture-value\n", encoding="utf-8")
        protected_paths = [fixture] + [private / f"extra-{i}" / "leaf" for i in range(args.protected_count - 1)]
        for path in protected_paths[1::2]:
            path.parent.mkdir()
        for index in range(5):
            order = list(binaries) if index % 2 == 0 else list(reversed(binaries))
            for name in order:
                observations[name].append(await run(*binaries[name], workspace, fixture, protected_paths, args.count))
    result = {"host": platform.platform(), "candidate_protected_count": args.protected_count,
              "rounds": observations, "native_noop_ms": {}}
    for name, rounds in observations.items():
        samples = [ms for round_ in rounds for ms in round_["native_noop_ms"]]
        result["native_noop_ms"][name] = {
            "successes": len(samples), "p50": percentile(samples, 0.50), "p95": percentile(samples, 0.95),
        }
    return result


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("baseline", type=Path)
    cli.add_argument("candidate", type=Path)
    cli.add_argument("--count", default=30, type=int)
    cli.add_argument("--protected-count", default=32, type=int)
    options = cli.parse_args()
    if min(options.count, options.protected_count) < 1:
        cli.error("fixture and sample counts must be positive")
    print(json.dumps(asyncio.run(benchmark(options)), indent=2))
