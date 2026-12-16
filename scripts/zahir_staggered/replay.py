"""Replay schema 7 internal discovery streams. Older formats use provider_replay.py."""

import json
import sys
from math import ceil
import re

SLOTS = (-10, 5, 40, 85, 96, 99, 100, 102, 110, 150)


def check(ok, reason):
    if not ok:
        raise ValueError(reason)


def parse_json(text):
    def unique(pairs):
        result = dict(pairs)
        check(len(result) == len(pairs), "duplicate JSON key")
        return result

    return json.loads(text, object_pairs_hook=unique)


def union(a, b, intervals):
    total = 0
    end = a
    for x, y in sorted(intervals):
        check(x <= y, "interval")
        total += max(0, min(y, b) - max(x, end))
        end = max(end, y)
    return total


def quantiles(values):
    v = sorted(values)
    return [v[ceil(len(v) * p / 100) - 1] for p in (50, 95, 99)]


def validate(row):
    n, i = row["n"], row["i"]
    old, new = row["before"], row["after"]
    reads, writes = row["reads"], row["writes"]
    mode = row["mode"]
    check(row["schema"] == 7 and row["warm"] == (i < 5) and row["pid"] > 0, "header")
    check(mode in ("idle", "sync", "stagger", "pilot", "forced"), "mode")
    changed = mode != "idle"
    check(
        len(writes) == int(changed) and len(reads) == (0 if mode == "pilot" else 3),
        "group",
    )
    check(
        row["events"] == int(changed)
        and row["changed"] == n * changed
        and not row["stale_accepted"]
        and not row["leaked"],
        "lifecycle",
    )
    check(
        len(old["v"]) == n
        and len(set(old["v"])) == 1
        and new["v"] == [old["v"][0] + changed] * n,
        "versions",
    )
    if changed:
        w = writes[0]
        check(
            w["writer"] == 0
            and w["ok"]
            and w.get("cpu", -1) >= 0
            and old["end"] <= row["epoch"] <= w["start"] < w["end"] <= new["start"],
            "write",
        )
        t = w["trace"]
        if row["diag"]:
            check(
                all(
                    t.get(k) == v
                    for k, v in [
                        ("commits", 1),
                        ("notify", 1),
                        ("calls", n),
                        ("built", n),
                        ("install", n),
                        ("prev", old["v"][0]),
                        ("rev", new["v"][0]),
                    ]
                ),
                "counts",
            )
            check(
                t["g1"] - t["g0"] == 1 and t["b1"] - t["b0"] == n and t["drops"] == n,
                "nonce/drop",
            )
            check(w["start"] <= t["acquired"] <= t["release"] <= w["end"], "hold")
        else:
            check(not t, "unexpected write trace")
    ids = [f"aleph/search/providers/test-{j:04}" for j in range(n)]
    for r, read in enumerate(reads + [old, new]):
        a, m, b = map(read.get, ("start", "mapped", "end"))
        check(
            a < m < b <= a + 5_000_000_000
            and read["cpu"] >= 0
            and read["pid"] == row["pid"]
            and read["seq"] == i,
            "time/identity",
        )
        check(
            read["rows"] == n
            and read["ids"] == ids
            and read["bytes"] > 0
            and not read["error"]
            and not read["timeout"],
            "payload",
        )
        check(
            type(read["cursor"]) is int and read["cursor"] == old["cursor"] >= 0,
            "cursor",
        )
        check(
            re.fullmatch("[0-9a-f]{64}", read["digest"])
            and read["digest"] == old["digest"],
            "digest",
        )
        check(
            read["v"] in (old["v"], new["v"])
            and all(type(v) is int and v > 0 for v in read["v"]),
            "batch",
        )
        expected = old if read["v"] == old["v"] else new
        check(read["bytes"] == expected["bytes"], "batch length")
        if r >= len(reads):
            check(read["reader"] == 9 + r - len(reads), "reference")
            continue
        check(
            old["end"] <= a < b <= new["start"]
            and read["reader"] == read["connection"] == r,
            "reader",
        )
        delta = (
            row["t"] * SLOTS[(3 * i + r + 20261214) % 10] // 100
            if mode == "stagger"
            else 0
        )
        plan = row["epoch"] + delta
        check(
            plan <= read["launch"] <= a
            and read["plan"] == plan
            and read["lag"] == a - plan >= 0
            and read["backlog"] == (a - plan > 1_000_000)
            and read["sent"],
            "plan",
        )
        check(
            read["overlap"] == (changed and a < w["end"] and w["start"] < b), "overlap"
        )
        if changed:
            check(
                (m > w["start"] or read["v"] == old["v"])
                and (a < w["end"] or read["v"] == new["v"]),
                "cut",
            )
        t = read["trace"]
        if row["diag"]:
            keys = ("request", "acquired", "mapped", "sort", "sorted")
            check(all(k in t for k in keys), "stage")
            ts = [a] + [t[k] for k in keys] + [m]
            check(
                ts == sorted(ts) and t["tree_reads"] == n and t["rev"] == read["v"][0],
                "mapping",
            )
            if changed:
                wt = w["trace"]
                check(
                    (t["mapped"] <= wt["acquired"] and read["v"] == old["v"])
                    or (t["acquired"] >= wt["release"] and read["v"] == new["v"]),
                    "illegal cut",
                )
            waits = read["waits"]
            check(sum(k == "row" for k, x, y in waits) == n, "tree count")
            expected = (
                ["entry", "tree", "tree", "tree", "entry", "entry", "tree"]
                if row["mount"]
                else ["entry"]
            )
            check([k for k, x, y in waits if k != "row"] == expected, "early access")
            prev = a
            for k, x, y in waits:
                check(k in ("row", "entry", "tree") and prev <= x <= y <= m, "wait")
                prev = y
                if k == "row":
                    check(t["acquired"] <= x <= y <= t["mapped"], "nested")
        else:
            check(not t and not read.get("waits"), "unexpected trace")


PHASES = (
    "construct",
    "request",
    "acquired",
    "tree_acquired",
    "before_commit",
    "released",
    "cleanup",
)


def verify(rows, mode, count, mount, t):
    stream = iter(rows)
    prev = identity = None
    for phase in PHASES if mode == "forced" else [None]:
        for i in range(count + 5):
            row = next(stream, None)
            check(row is not None and row["i"] == i, "missing or duplicate")
            check((row["mode"], row["mount"], row["t"]) == (mode, mount, t), "workload")
            check(not phase or row["phase"] == phase, "phase order")
            validate(row)
            key = (
                row["pid"],
                row["diag"],
                row["n"],
                row["before"]["digest"],
                row["before"]["cursor"],
            )
            check(identity is None or identity == key, "inconsistent series")
            identity = key
            if prev:
                check(
                    prev["end"] <= row["before"]["start"]
                    and prev["v"] == row["before"]["v"],
                    "gap",
                )
            prev = row["after"]
            if phase:
                expected = row[
                    "before" if phase in ("construct", "request") else "after"
                ]["v"]
                check(all(r["v"] == expected for r in row["reads"]), "forced cut")
            yield row
    check(next(stream, None) is None, "extra rows")


def verify_trace(row):
    if not row["diag"]:
        return

    def ordered(ts, keys, a, b):
        check(all(k in ts for k in keys), "missing phase")
        times = [a] + [ts[k] for k in keys] + [b]
        check(times == sorted(times), "phase chronology")

    if row["writes"]:
        w = row["writes"][0]
        wt = w["trace"]
        ordered(
            wt,
            "handle_request handle_acquired rebuild prepare capture inputs_clone captured compared factories last_factory prepared partition inherit register gate gate_acquired delta request acquired checked tree_request tree_acquired tree_checked bound commit callback published tree_done release released notified stored cleaned".split(),
            w["start"],
            w["end"],
        )

    for r in [row["before"], *row["reads"], row["after"]]:
        t = r["trace"]
        ordered(
            t,
            "consistent request acquired mapped sort sorted response assemble".split(),
            r["start"],
            r["mapped"],
        )
        check(
            all(
                t.get(k, -1) >= 0
                for k in ("lookup", "clone", "wire", "schema", "status")
            ),
            "row stages",
        )
        check(
            all(y <= t["request"] for k, x, y in r["waits"] if k != "row"),
            "early lock order",
        )
        check(
            t["wire"] + t["schema"] + t["status"] <= t["assemble"] - t["response"],
            "nested response",
        )
        check(
            t["lookup"]
            + t["clone"]
            + sum(y - x for k, x, y in r["waits"] if k == "row")
            <= t["mapped"] - t["acquired"],
            "nested map",
        )
    if row["mode"] == "forced":
        bounds = dict(
            construct=("factories", "prepared"),
            request=("prepared", "request"),
            acquired=("request", "acquired"),
            tree_acquired=("tree_request", "tree_acquired"),
            before_commit=("tree_checked", "bound"),
            released=("release", "released"),
            cleanup=("stored", "cleaned"),
        )
        a, b = bounds[row["phase"]]
        for r in row["reads"]:
            check(wt[a] <= r["start"] <= wt[b], "trigger arrival")
            if row["phase"] in ("acquired", "tree_acquired", "before_commit"):
                check(r["waits"][0][2] >= wt["release"], "released early")
            else:
                check(r["end"] <= wt[b], "missing pause")


def load(path, mode, count, mount, t):
    with open(path) as f:

        def parse(line):
            check(line.startswith("R7 "), "expected R7 record")
            return parse_json(line[3:])

        normalized = None
        rows = map(parse, f)
        for row in verify(rows, mode, count, mount == "extra", t):
            check(row["n"] == 1000, "size")
            verify_trace(row)
            for ref in (row["before"], row["after"]):
                size = ref["bytes"] - sum(len(str(v)) for v in ref["v"])
                if normalized is None:
                    normalized = size
                check(size == normalized and size > 0, "normalized response length")
            yield row


if __name__ == "__main__":
    path, mode, count, mount, t = sys.argv[1:]
    print(sum(1 for _ in load(path, mode, int(count), mount, int(t))))
