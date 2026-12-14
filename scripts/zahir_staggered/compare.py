"""Verify paired macOS discovery captures and reproduce the frozen decisions."""

import csv
import json
import re
import sys
from collections import defaultdict
from pathlib import Path
from random import Random
from statistics import median

from replay import check, load, quantiles, parse_json
from streams import LAUNCH, verify

T = {"default": 115761041, "extra": 116369375}
PAIRS = {"screen": 5, "formal": 20, "repeat": 5}
RANKS = (50, 95, 99)


def classify(values):
    wins = sum(v < 0.99 for v in values)
    losses = sum(v > 1.01 for v in values)
    return wins, len(values) - wins - losses, losses


def threshold(frozen, noise):
    return max(0.10, 2 * frozen, 2 * noise)


def verdict(stage, ratios, minimum, upper):
    n = PAIRS[stage]
    check(len(ratios) == n, "incomplete pairs")
    return classify(ratios)[0] * 5 >= 4 * n and (
        stage == "screen" or (upper < 1 and median(ratios) <= 1 - minimum)
    )


def pair(a, b):
    check(a["pid"] != b["pid"], "same process")
    for k in ("output", "mount", "mode", "index"):
        check(a[k] == b[k], k)


def balanced(old, new):
    if not old or not new:
        return None
    observations = sorted([(x, len(new)) for x in old] + [(x, len(old)) for x in new])
    result = []
    cumulative = 0
    for x, weight in observations:
        cumulative += weight
        while len(result) < 3 and cumulative * 100 >= RANKS[len(result)] * 2 * len(
            old
        ) * len(new):
            result.append(x)
    return result


def interference(samples):
    check(
        len(samples) >= 2
        and all(
            a["time"] < b["time"] and a["swap"] <= b["swap"]
            for a, b in zip(samples, samples[1:])
        ),
        "health clock",
    )
    return samples[-1]["swap"] > samples[0]["swap"] or any(
        h["busy"] or h["pressure"] >= 4 for h in samples
    )


def layout(arm, stage):
    for i in range(PAIRS[stage]):
        for mount in T:
            for side in ("A", arm) if i % 2 == 0 else (arm, "A"):
                yield i, mount, side


def interval(values):
    rng = Random(20261214)
    estimates = sorted(median(rng.choices(values, k=len(values))) for _ in range(10000))
    return estimates[249], estimates[9749]


def summarize(data):
    result = {k: quantiles(v) for k, v in data.items() if v}
    fixed = balanced(data["old"], data["new"])
    if fixed:
        result["balanced"] = fixed
    return result


def capture(path, mount, mode, count, diagnostic):
    data = defaultdict(list)
    backlog = 0
    for frame in load(path, mode, count, mount, T[mount] if mode == "stagger" else 0):
        check(frame["diag"] == diagnostic, "instrumentation")
        ref = frame["before"]
        if not frame["i"]:
            output = (ref["cursor"], ref["digest"], ref["v"][0], ref["bytes"])
        if frame["warm"]:
            continue
        for w in frame["writes"]:
            data["writer"].append(w["end"] - w["start"])
            data["writer_cpu"].append(w["cpu"])
        for r in frame["reads"]:
            d = r["end"] - r["start"]
            data["D"].append(d)
            data["old" if r["v"] == ref["v"] else "new"].append(d)
            data["planned"].append(r["end"] - r["plan"])
            data["lag"].append(r["lag"])
            data["cpu"].append(r["cpu"])
            backlog += int(r["backlog"])
    return dict(pid=frame["pid"], output=output, data=data, backlog=backlog)


def table(path, rows):
    with path.open("x", newline="") as f:
        writer = csv.writer(f, delimiter="\t", lineterminator="\n")
        writer.writerows(rows)


def eligible(stage, result):
    return result["advance"] and (
        stage == "screen" or (result["stable"] and result["adjacent"])
    )


def environment(actual, mount, mode, count):
    expected = dict(
        R6_MOUNT=mount,
        R7_MODE=mode,
        R7_T=str(T[mount] if mode == "stagger" else 0),
        R7_COUNT=str(count),
    )
    check(actual == expected, "workload parameters")


def ensure_distinct(seen, jobs):
    ids = {job["pid"] for job in jobs}
    check(len(ids) == len(jobs) and not seen.intersection(ids), "reused process")
    seen.update(ids)


def validate_job(directory, side, job, record, version="plain"):
    stem = ("A" if side == "R" else side) + "-" + version
    sha, path = (directory / f"hash-{stem}.log").read_text().strip().split(maxsplit=1)
    check(re.fullmatch("[0-9a-f]{64}", sha) and job["sha"] == sha, "binary digest")
    check(
        Path(path).name == stem + "-opt"
        and record["rc"] == 0
        and record["argv"] in ([path, "r7"], [*LAUNCH, path, "r7"]),
        "command",
    )
    check(len(record["health"]) >= 2, "missing telemetry")


def analyze(root, floors, out):
    meta = parse_json((root / "run.json").read_text())
    arm, stage = meta["arm"], meta["stage"]
    check(arm in ("B", "C") and stage in PAIRS, "group")
    with floors.open() as f:
        limits = {
            (r["mount"], int(r["rank"])): float(r["floor"])
            for r in csv.DictReader(f, delimiter="\t")
            if r["mode"] == "stagger" and r["metric"] == "D"
        }
    samples = []
    pooled = defaultdict(lambda: defaultdict(list))
    pairs = defaultdict(list)
    runs = [
        (
            "pair",
            "mount",
            "side",
            "pid",
            "old",
            "new",
            "backlog",
            "metric",
            "p50",
            "p95",
            "p99",
        )
    ]
    expected = list(layout(arm, stage))
    check(len(meta["jobs"]) == len(expected), "missing cell")
    pids = set()
    for j, (i, mount, side) in enumerate(expected):
        job = meta["jobs"][j]
        name = f"{j:03}-{side}-{mount}"
        check(job["name"] == name and job["index"] == i, "order")
        record = parse_json((root / (name + ".json")).read_text())
        bound = verify(root, job)
        check(bound or stage == "screen", "historical RSS has no independent PID")
        validate_job(root.parent, side, job, record)
        environment(record["env"], mount, "stagger", 100)
        samples.extend(record["health"])
        r = capture(root / (name + ".log"), mount, "stagger", 100, False)
        check(r["pid"] == job["pid"] and r["pid"] not in pids, "unmatched process")
        pids.add(r["pid"])
        err = (root / (name + ".err")).read_text()
        rss = int(re.search(r"(\d+)\s+maximum resident set size", err)[1])
        check(rss > 0, "rss")
        data = r["data"]
        data["rss"] = [rss]
        for key, v in data.items():
            pooled[mount, side][key].extend(v)
        stats = summarize(data)
        for key, values in stats.items():
            runs.append(
                (
                    i,
                    mount,
                    side,
                    r["pid"],
                    len(data["old"]),
                    len(data["new"]),
                    r["backlog"],
                    key,
                    *values,
                )
            )
        r.update(index=i, mount=mount, mode="stagger", stats=stats, side=side)
        if j % 2 == 0:
            previous = r
            continue
        a, b = (previous, r) if side == arm else (r, previous)
        pair(a, b)
        for k, values in a["stats"].items():
            if k not in b["stats"]:
                continue
            for rank, x, y in zip(RANKS, values, b["stats"][k]):
                if x > 0:
                    pairs[mount, k, rank].append(y / x)
    check(not interference(samples), "interference")
    results = [
        (
            "mount",
            "metric",
            "rank",
            "ratios",
            "wins",
            "ties",
            "losses",
            "median",
            "min",
            "max",
            "lo",
            "hi",
            "minimum",
            "pass",
        )
    ]
    primary = []
    stable = []
    adjacent = []
    for (mount, k, rank), ratios in sorted(pairs.items()):
        lo, hi = interval(ratios)
        minimum = passed = ""
        if rank in (95, 99) and k in ("D", "balanced"):
            minimum = threshold(limits[mount, rank], meta["noise"][mount][str(rank)])
            passed = len(ratios) == PAIRS[stage] and verdict(stage, ratios, minimum, hi)
            (primary if k == "D" else stable).append(passed)
        if rank == 95 and k in ("cpu", "writer", "rss"):
            adjacent.append(len(ratios) == PAIRS[stage] and median(ratios) <= 1.05)
        results.append(
            (
                mount,
                k,
                rank,
                json.dumps(ratios),
                *classify(ratios),
                median(ratios),
                min(ratios),
                max(ratios),
                lo,
                hi,
                minimum,
                passed,
            )
        )
    check(len(primary) == 4, "missing primary cells")
    summary = {
        "arm": arm,
        "stage": stage,
        "advance": all(primary),
        "stable": len(stable) == 4 and all(stable),
        "adjacent": len(adjacent) == 6 and all(adjacent),
    }
    summary["eligible"] = eligible(stage, summary)
    out.mkdir()
    table(out / "process.tsv", runs)
    table(out / "ratios.tsv", results)
    table(
        out / "pooled.tsv",
        [("mount", "side", "metric", "p50", "p95", "p99")]
        + [
            (m, s, k, *v)
            for (m, s), d in pooled.items()
            for k, v in summarize(d).items()
        ],
    )
    (out / "decision.json").write_text(json.dumps(summary, indent=2) + "\n")
    return summary


if __name__ == "__main__":
    print(analyze(*map(Path, sys.argv[1:])))
