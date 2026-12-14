"""Replay R6 schema 1. Original DELTA logs remain with their original consumer."""

import argparse
import json
import re
from itertools import permutations
from pathlib import Path

MODES = ("noop", "equiv", "other", "route", "single", "all", "one", "multi")


def check(ok, reason):
    if not ok:
        raise ValueError(reason)


def cost(start, end, request, acquired, locked, release):
    check(start <= request <= acquired <= end and locked <= release, "clock")
    overlap = max(0, min(release, acquired) - max(locked, request))
    return end - start, end - start - (acquired - request), end - start - overlap


def sequence(rows, n, mode):
    check(len(rows) == 35, "sample count")
    for i, row in enumerate(rows):
        check(
            (row["n"], row["mode"], row["i"], row["pid"])
            == (n, mode, i, rows[0]["pid"]),
            "sequence",
        )
        if i:
            check(rows[i - 1]["after"]["v"] == row["before"]["v"], "continuity")


def validate(row, diagnostic):
    n, mode, i = row["n"], row["mode"], row["i"]
    check(row["schema"] == 1 and mode in MODES and n > 0, "schema")
    before, after = row["before"], row["after"]
    reads, writes = row["reads"], row["writes"]
    nr = 1 if mode == "one" else 3
    nw = 2 if mode == "multi" else 1
    check(len(writes) == nw and len(reads) == nr, "cardinality")
    check(sorted(r["reader"] for r in reads) == list(range(nr)), "readers")
    check(sorted(w.get("writer", 0) for w in writes) == list(range(nw)), "writers")
    changed = 1 if mode == "single" else n if mode in ("all", "one", "multi") else 0
    check(row["changed"] == changed and row["events"] == nw * bool(changed), "turnover")
    check(not row["leaked"] and not row["stale_accepted"], "retirement")
    old = before["v"]
    check(len(old) == n and min(old) > 0, "old")
    rev = max(old)
    batches = [old]
    if diagnostic:
        writes = sorted(writes, key=lambda w: w["trace"]["acquired"])
    for k, w in enumerate(writes):
        check(w["ok"] and w["start"] < w["end"], "write")
        if changed:
            new = [rev + 1] * n
            if mode == "single":
                new = old.copy()
                new[[0, n // 2, n - 1][i % 3]] = rev + 1
            batches.append(new)
        if diagnostic:
            t = w["trace"]
            for key in ("calls", "built", "tokens", "install", "remove", "drops"):
                check(t.get(key, 0) == changed, key)
            check(
                t.get("reuse", 0) == (n - changed if changed or mode == "route" else 0),
                "reuse",
            )
            for key in ("gen", "commits", "notify"):
                check(t.get(key, 0) == bool(changed), key)
            check(
                t.get("failed", 0) == 0
                and t["prev"] == rev
                and t["rev"] == rev + bool(changed),
                "transaction",
            )
            if "acquired" in t:
                check(
                    w["start"]
                    <= t["request"]
                    <= t["acquired"]
                    <= t["tree_request"]
                    <= t["tree_acquired"]
                    <= t["bound"]
                    <= t["release"]
                    <= w["end"],
                    "lock interval",
                )
                if changed:
                    check(t["bound"] <= t["commit"] <= t["release"], "commit")
                if k:
                    check(
                        writes[k - 1]["trace"]["release"] <= t["acquired"],
                        "writer serialization",
                    )
        rev += bool(changed)
    check(after["v"] == batches[-1], "postcondition")
    for boundary, reader in ((before, 9), (after, 10)):
        check(
            (boundary["pid"], boundary["seq"], boundary["reader"])
            == (row["pid"], i, reader),
            "boundary id",
        )
        check(
            not boundary["error"]
            and not boundary["timeout"]
            and boundary["start"] < boundary["mapped"] <= boundary["end"],
            "boundary clock",
        )
    check(
        before["end"] <= min(x["start"] for x in reads + writes)
        and max(x["end"] for x in reads + writes) <= after["start"],
        "bracketing",
    )
    for r in [before, *reads, after]:
        check(
            r["rows"] == n
            and r["bytes"] > 0
            and r["cursor"] == before["cursor"]
            and type(r["cursor"]) is int
            and r["cursor"] >= 0,
            "payload",
        )
        check(
            r["digest"] == before["digest"]
            and re.fullmatch("[a-f0-9]{64}", r["digest"]),
            "digest",
        )
        check(r["v"] in batches, "partial batch")
    for r in reads:
        a, b = r["start"], r["end"]
        check(
            r["pid"] == row["pid"]
            and r["seq"] == i
            and not r["error"]
            and not r["timeout"],
            "identity",
        )
        check(
            a < b
            and r["overlap"] == any(a < w["end"] and w["start"] < b for w in writes),
            "overlap",
        )
        index = batches.index(r["v"])
        if changed:
            check(
                sum(w["end"] <= a for w in writes)
                <= index
                <= sum(w["start"] < b for w in writes),
                "real time",
            )
        if diagnostic and "request" in r["trace"]:
            t = r["trace"]
            check(
                a
                <= t["request"]
                <= t["acquired"]
                <= t["mapped"]
                <= t["sort"]
                <= t["sorted"]
                <= b,
                "read clocks",
            )
            check(t["rev"] == max(r["v"]), "read version")
            if changed:
                check(
                    index == sum(w["trace"]["commit"] <= t["acquired"] for w in writes),
                    "cut",
                )

    if changed and not diagnostic:
        # Plain writers have no commit stamps. Try both orders for two writers.
        observations = [(batches.index(r["v"]), r["start"], r["mapped"]) for r in reads]

        def feasible(order):
            lower = 0
            for cut, writer in enumerate(order):
                lower = max(
                    [lower, writer["start"]]
                    + [start for batch, start, _ in observations if batch <= cut]
                )
                upper = min(
                    [writer["end"]]
                    + [end for batch, _, end in observations if batch > cut]
                )
                if lower >= upper:
                    return False
            return True

        check(
            any(feasible(order) for order in permutations(writes)), "publication order"
        )


def require_stages(trace, rebuilt, changed):
    if changed:
        check(trace.get("factory_ns", 0) > 0, "factory_ns")
    keys = "handle_request handle_acquired prepare capture captured compared delta request acquired checked tree_request tree_acquired bound callback published tree_done release released notified"
    if rebuilt:
        keys += (
            " factories prepared partition register gate gate_acquired stored cleaned"
        )
    if changed:
        keys += " tree_checked"
    for key in keys.split():
        check(type(trace.get(key)) is int, f"missing stage {key}")


def strict(row, expected, rev):
    n, mode, i = expected
    check(
        (row["n"], row["mode"], row["i"]) == expected and row["reverse"] is rev,
        "workload order",
    )
    check(row["pid"] > 0 and type(row["mount"]) is bool, "identity")
    if not row["diag"]:
        frames = [row["before"], row["after"], *row["reads"], *row["writes"]]
        check(
            all(f.get("trace") == {} and not f.get("waits") for f in frames),
            "plain trace",
        )
    validate(row, row["diag"])
    for r in row["reads"]:
        check(
            r["start"] < r["mapped"] <= r["end"]
            and r["end"] - r["start"] <= 5_000_000_000,
            "read budget",
        )
        if row["diag"]:
            t = r["trace"]
            check("request" in t and t["sorted"] <= r["mapped"], "mapped response")
            cursor = r["start"]
            waits = r["waits"]
            kinds = (
                ["entry", "tree", "tree", "tree", "entry", "entry", "tree"]
                if row["mount"]
                else ["entry"]
            )
            check([k for k, _, _ in waits] == kinds, "mount waits")
            for kind, lo, hi in waits:
                check(
                    kind in ("entry", "tree") and cursor <= lo <= hi <= r["mapped"],
                    "wait interval",
                )
                check(
                    hi <= t["request"] or (kind == "tree" and lo >= t["acquired"]),
                    "directory overlap",
                )
                cursor = hi
            check(
                t["tree_reads"] == n
                and 0 <= t["tree_read_ns"] <= t["mapped"] - t["acquired"],
                "tree probes",
            )
    for w in row["writes"]:
        check("writer" in w, "writer id")
        if row["diag"]:
            t = w["trace"]
            rebuilt = mode not in ("noop", "other", "equiv")
            require_stages(t, rebuilt, row["changed"])
            check(
                t["input_rows"] == n and t["retained"] == n + 9 - row["changed"],
                "retained count",
            )
            check(
                t.get("registry", 0) == rebuilt and t.get("agrees", 0) == n * rebuilt,
                "input comparison",
            )
            check(("commit" in t) == bool(row["changed"]), "commit stamp")


def replay(path: Path) -> list:
    diagnostic = None
    rows = []
    with open(path) as stream:
        for line in stream:
            if not line.startswith("R6 "):
                continue
            r = json.loads(line[3:])
            try:
                if diagnostic is None:
                    diagnostic = r["diag"]
                check(r["diag"] is diagnostic and type(diagnostic) is bool, "diag")
                check(r["warm"] is (r["i"] < 5), "warm")
                if not rows:
                    rev = r["reverse"]
                    check(type(rev) is bool, "direction")
                    step = -1 if rev else 1
                    order = iter(
                        (n, m, i)
                        for n in (1, 100, 1000)[::step]
                        for m in MODES[::step]
                        for i in range(35)
                    )
                strict(r, next(order), rev)
                check(
                    all(
                        ("acquired" in a["trace"]) == diagnostic
                        for a in r["reads"] + r["writes"]
                    ),
                    "instrumentation",
                )
                if rows:
                    check(
                        (r["pid"], r["mount"]) == (rows[0]["pid"], rows[0]["mount"]),
                        "process",
                    )
                    if r["n"] == rows[-1]["n"]:
                        last = rows[-1]["after"]
                        check(
                            all(
                                last[k] == r["before"][k]
                                for k in ("v", "cursor", "digest")
                            ),
                            "transition",
                        )
            except (KeyError, ValueError, TypeError, IndexError, StopIteration) as e:
                raise ValueError(f"{path} frame {len(rows) + 1}: {e}") from e
            rows.append(r)
    check(len(rows) == 3 * len(MODES) * 35, "matrix")
    for n in (1, 100, 1000):
        for mode in MODES:
            sequence([r for r in rows if r["n"] == n and r["mode"] == mode], n, mode)
    return rows


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    args = parser.parse_args()
    print(args.log, len(replay(args.log)))
