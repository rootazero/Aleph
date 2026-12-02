#!/usr/bin/env python3
"""Compare signed Feishu cutover packages with isolated homes on the same host."""

import argparse
import asyncio
import json
from pathlib import Path
import sys
import tempfile
import time
from urllib.error import HTTPError, URLError

from feishu_provider_lifecycle import assert_port_closed, configure_feishu, signed_challenge
import webhook_provider_lifecycle as gateway


async def listener_ready(port, started_at):
    async with asyncio.timeout(25):
        while True:
            try:
                assert await asyncio.to_thread(signed_challenge, port) == "qa-ready"
            except HTTPError as error:
                if error.code != 503:
                    raise
            except (URLError, TimeoutError):
                pass
            else:
                return round((time.monotonic() - started_at) * 1000)
            await asyncio.sleep(0.05)


async def sample(server, build, iteration, root, env, port, hook, enabled, startup):
    log_path = root / f"{startup}.log"
    with log_path.open("wb") as log:
        started_at = time.monotonic()
        process = await asyncio.create_subprocess_exec(
            str(server), "--port", str(port), "start", cwd=root, env=env, stdout=log, stderr=log,
        )
        listener = asyncio.create_task(listener_ready(hook, started_at)) if enabled else None
        try:
            async with await gateway.connect(process, port) as ws:
                owner = gateway.Rpc(ws)
                await owner.result("connect", {"client_type": "cli"})
                gateway_ms = round((time.monotonic() - started_at) * 1000)
                listener_ms = await listener if listener else None
                if not enabled:
                    assert_port_closed(hook)
                table = gateway.process_table()
                children = {
                    pid: (rss, child_start)
                    for pid, (parent, executable, rss, child_start) in table.items()
                    if parent == process.pid and Path(executable).stem == "aleph-feishu-provider"
                }
                core_rss = table[process.pid][2]
                assert len(children) == int(enabled and build == "candidate"), children
                provider_rss = sum(rss for rss, _ in children.values())
                assert (await owner.result("daemon.shutdown"))["status"] == "shutting_down"
            assert await asyncio.wait_for(process.wait(), 35) == 0
            remaining = gateway.process_table()
            assert all(pid not in remaining or remaining[pid][3] != child_start
                       for pid, (_, child_start) in children.items()), "Feishu provider was left running"
            assert_port_closed(hook)
        except Exception:
            print(log_path.read_text(errors="replace")[-6000:], file=sys.stderr)
            raise
        finally:
            if listener and not listener.done():
                listener.cancel()
            if listener:
                await asyncio.gather(listener, return_exceptions=True)
            if process.returncode is None:
                process.terminate()
                try:
                    await asyncio.wait_for(process.wait(), 10)
                except TimeoutError:
                    process.kill()
                    await process.wait()
        print(json.dumps({"build": build, "iteration": iteration, "enabled": enabled, "startup": startup,
                          "gateway_ms": gateway_ms, "listener_ms": listener_ms,
                          "core_rss_kib": core_rss, "provider_rss_kib": provider_rss,
                          "simultaneous_rss_kib": core_rss + provider_rss}), flush=True)


async def run(baseline, candidate, iterations, temp):
    mock_port = gateway.socket_port()
    mock = await asyncio.create_subprocess_exec(
        sys.executable, str(Path(__file__).with_name("mock_lark.py")), str(mock_port),
        str(temp / "platform-observations.jsonl"), stdout=asyncio.subprocess.PIPE,
    )
    builds = [("baseline", baseline), ("candidate", candidate)]
    try:
        assert b"mock lark" in await asyncio.wait_for(mock.stdout.readline(), 10)
        for iteration in range(iterations):
            ordered = builds if iteration % 2 == 0 else reversed(builds)
            for build, server in ordered:
                for enabled in (False, True):
                    root = temp / f"{iteration}-{build}-{enabled}"
                    port, hook = gateway.socket_port(), gateway.socket_port()
                    env, _ = configure_feishu(root, port, hook, mock_port, mock_port, enabled, "webhook", False)
                    for startup in ("fresh_home", "reused_home"):
                        await sample(server, build, iteration, root, env, port, hook, enabled, startup)
    finally:
        if mock.returncode is None:
            mock.terminate()
            await mock.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=lambda value: Path(value).resolve(strict=True))
    parser.add_argument("candidate", type=lambda value: Path(value).resolve(strict=True))
    parser.add_argument("--iterations", type=int, default=3)
    args = parser.parse_args()
    if args.iterations < 1:
        parser.error("--iterations must be at least one")
    with tempfile.TemporaryDirectory(prefix="aleph-feishu-measure-") as temp:
        asyncio.run(run(args.baseline, args.candidate, args.iterations, Path(temp)))


if __name__ == "__main__":
    main()
