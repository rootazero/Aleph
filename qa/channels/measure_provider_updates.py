"""Use the stock isolated four-client fixture with multiple types of patch."""

import argparse
import asyncio
import json
from hashlib import sha256
from pathlib import Path
from time import monotonic_ns as now

import measure_search_publication as live


def interval(mode, iteration):
    # Keep the ranges disjoint even when a run exceeds 100 rounds.
    return (200 if mode == "single" else 300) + iteration % 100


def validate_cursor(value):
    if type(value) is not int or value < 0:
        raise ValueError("invalid describe cursor")


def expected_versions(old, new, mode, index):
    if (
        not old
        or len(old) != len(new)
        or any(type(v) is not int or v <= 0 for v in old + new)
    ):
        raise ValueError("invalid revision vector")
    wanted = old.copy()
    if mode in ("single", "all"):
        if max(new) <= max(old):
            raise ValueError("non-advancing search revision")
        if mode == "single":
            wanted[index] = max(new)
        else:
            wanted = [max(new)] * len(old)
    elif mode not in ("noop", "route"):
        raise ValueError(mode)
    if new != wanted:
        raise ValueError(f"unexpected batch for {mode} at index {index}")


async def exercise(clients, rounds):
    previous = None
    expected = None
    seq = [0] * 4

    async def read(reader):
        nonlocal expected
        start = now()
        data = await clients[reader].result(
            "capabilities.describe", {"namespace": live.NAMESPACE}
        )
        end = now()
        payload = live.encoded(data)
        rows = data["capabilities"]
        desc = [r["descriptor"] for r in rows]
        if [d["id"] for d in desc] != live.IDS or not all(
            d["schema"]["fingerprint"] and d["provider_status"] for d in desc
        ):
            raise ValueError("incomplete search response")
        versions = [d.pop("revision") for d in desc]
        digest = sha256(
            json.dumps(rows, sort_keys=True, separators=(",", ":")).encode()
        ).hexdigest()
        cursor = data["cursor"]
        validate_cursor(cursor)
        if expected is None:
            expected = (digest, cursor)
        if (digest, cursor) != expected:
            raise ValueError("descriptor drift")
        seq[reader] += 1
        return dict(
            reader=reader,
            seq=seq[reader],
            start=start,
            end=end,
            v=versions,
            bytes=len(payload),
            rows=len(desc),
            digest=digest,
            cursor=cursor,
            error=None,
            timeout=False,
        )

    for mode in ["noop", "route", "single", "all"]:
        for i in range(rounds):
            idx = [0, 500, 999][i % 3]
            if mode == "noop":
                patch = {"max_results": 5}
            if mode == "route":
                patch = {"max_results": 8 + i % 2}
            if mode == "single":
                patch = {
                    "backends": {
                        live.NAMES[idx]: {"min_request_interval_ms": interval(mode, i)}
                    }
                }
            if mode == "all":
                patch = {
                    "backends": {
                        name: {"min_request_interval_ms": interval(mode, i)}
                        for name in live.NAMES
                    }
                }
            before = await read(1)
            if previous is not None and previous != before["v"]:
                raise ValueError("version changed between patches")

            async def update():
                start = now()
                result = await clients[0].result(
                    "config.patch", dict(path="search", patch=patch, dry_run=False)
                )
                if mode == "noop" and (
                    result.get("reload_impact") or result.get("diff")
                ):
                    raise ValueError("unexpected reload")
                return dict(
                    start=start,
                    end=now(),
                    impact=result.get("reload_impact", {}).get("kind"),
                    diff=len(result.get("diff", [])),
                )

            writer, *reads = await asyncio.gather(update(), read(1), read(2), read(3))
            after = await read(1)
            old = before["v"]
            new = after["v"]
            previous = new
            for r in reads:
                r["overlap"] = r["start"] < writer["end"] and writer["start"] < r["end"]
            live.emit(
                i=i, mode=mode, before=before, after=after, reads=reads, writer=writer
            )
            expected_versions(old, new, mode, idx)
            if mode != "noop" and (writer["impact"] != "live" or not writer["diff"]):
                raise ValueError(f"no live change for {mode}")
            if old != new:
                live.publication_window(
                    writer["start"],
                    writer["end"],
                    old,
                    new,
                    [(r["start"], r["end"], r["v"]) for r in reads],
                )
            elif any(r["v"] != old for r in reads):
                raise ValueError("unexpected revision during stable update")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, required=True)
    parser.add_argument("--rounds", type=int, default=35)
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error("--rounds must be positive")
    asyncio.run(live.run(args.server.resolve(strict=True), args.rounds, exercise))
