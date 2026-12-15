"""Reproduce a candidate series. A missing gate never authorizes retention."""

from collections import defaultdict
import json
from pathlib import Path
from statistics import median
import sys

from compare import (
    T,
    analyze,
    capture,
    interference,
    environment,
    ensure_distinct,
    layout,
    pair,
    summarize,
    table,
    validate_job,
)
from replay import SLOTS, check, quantiles, parse_json
from streams import verify


def slots(i, r):
    return SLOTS[(3 * i + r + 20261214) % 10]


def decide(stages, controls, adjacent):
    check(
        len({s["arm"] for s in stages.values()}) <= 1
        and all(s["stage"] == k for k, s in stages.items()),
        "mixed candidates",
    )
    if (
        any(not s["eligible"] for s in stages.values())
        or controls is False
        or adjacent is False
    ):
        return "reject"
    if not controls or not adjacent or set(stages) != {"screen", "formal", "repeat"}:
        return "unknown"
    return "qualified"


def retry_status(excluded):
    check(1 <= len(excluded) <= 3 and all(excluded[:-1]), "retry order")
    return "unknown" if excluded[-1] else "accepted"


def block(root, label, ledger, seen):
    tries = sorted(root.glob(label + "-[0-9]"))
    statuses = []
    for i, path in enumerate(tries):
        check(path.name == f"{label}-{i}", "attempt order")
        meta = parse_json((path / "run.json").read_text())
        check(meta["stage"] + "-" + meta["arm"] == label, "block identity")
        ensure_distinct(seen, meta["jobs"])
        history = []
        for j in meta["jobs"]:
            run = parse_json((path / (j["name"] + ".json")).read_text())
            check(run["rc"] == 0, "failed process")
            history.extend(run["health"])
        excluded = interference(history)
        check(excluded == (path / "excluded").exists(), "unjustified exclusion")
        statuses.append(excluded)
        ledger.append(
            [
                path.name,
                len(meta["jobs"]),
                excluded,
                history[-1]["swap"] - history[0]["swap"],
                max(h["pressure"] for h in history),
                max(h["load"][0] for h in history),
                sorted({b for h in history for b in h["busy"]}),
            ]
        )
    if not tries or retry_status(statuses) == "unknown":
        return None
    check(
        (root / (label + ".accepted")).read_text() == tries[-1].name, "block selection"
    )
    return tries[-1]


def controls(path, out):
    jobs = parse_json((path / "run.json").read_text())["jobs"]
    rows = [
        (
            "side",
            "mount",
            "mode",
            "diag",
            "pid",
            "old",
            "new",
            "metric",
            "p50",
            "p95",
            "p99",
        )
    ]
    stats = {}
    pids = set()
    for side in "ABC":
        for mount in T:
            for mode in ("idle", "sync", "stagger"):
                j = len(pids)
                job = jobs[j]
                name = f"{j:03}-{side}-{mount}"
                check(job["name"] == name, "control order")
                diag = mode == "stagger"
                version = "catalog" if diag else "plain"
                record = parse_json((path / (name + ".json")).read_text())
                verify(path, job)
                validate_job(path.parent, side, job, record, version)
                environment(record["env"], mount, mode, 100 if diag else 30)
                r = capture(
                    path / (name + ".log"), mount, mode, 100 if diag else 30, diag
                )
                check(r["pid"] == job["pid"] and r["pid"] not in pids, "control pid")
                pids.add(r["pid"])
                r.update(mode=mode, mount=mount, index=0)
                if side != "A":
                    pair(stats["A", mount, mode], r)
                d = r["data"]
                r["q"] = summarize(d)
                stats[side, mount, mode] = r
                for k, v in r["q"].items():
                    rows.append(
                        (
                            side,
                            mount,
                            mode,
                            diag,
                            r["pid"],
                            len(d["old"]),
                            len(d["new"]),
                            k,
                            *v,
                        )
                    )
    check(len(jobs) == len(pids), "extra control")
    table(out / "controls.tsv", rows)
    return {
        s: all(
            stats[s, m, mode]["q"]["D"][r] <= 1.05 * stats["A", m, mode]["q"]["D"][r]
            for m in T
            for mode in ("idle", "sync")
            for r in (1, 2)
        )
        for s in "BC"
    }


def aa(path, out):
    jobs = parse_json((path / "run.json").read_text())["jobs"]
    check(len(jobs) == 20, "A/A cells")
    rows = [
        ("index", "mount", "side", "pid", "old", "new", "metric", "p50", "p95", "p99")
    ]
    ratios = defaultdict(list)
    pids = set()
    for j, (i, m, s) in enumerate(layout("R", "screen")):
        job = jobs[j]
        name = f"{j:03}-{s}-{m}"
        check(job["name"] == name and job["index"] == i, "noise order")
        record = parse_json((path / (name + ".json")).read_text())
        verify(path, job)
        validate_job(path.parent, s, job, record)
        environment(record["env"], m, "stagger", 100)
        d = capture(path / (name + ".log"), m, "stagger", 100, False)
        check(d["pid"] == job["pid"] and d["pid"] not in pids, "noise pid")
        pids.add(d["pid"])
        d.update(mount=m, mode="stagger", index=i, side=s)
        for k, v in summarize(d["data"]).items():
            rows.append(
                (i, m, s, d["pid"], len(d["data"]["old"]), len(d["data"]["new"]), k, *v)
            )
        if j % 2 == 0:
            prev = d
            continue
        a, b = (prev, d) if s == "R" else (d, prev)
        pair(a, b)
        for rank, x, y in zip(
            (50, 95, 99), quantiles(a["data"]["D"]), quantiles(b["data"]["D"])
        ):
            if rank != 50:
                ratios[m, str(rank)].append(y / x)
    table(out / "noise.tsv", rows)
    return {
        m: {
            r: max(0.05, median(abs(1 - v) for v in ratios[m, r])) for r in ("95", "99")
        }
        for m in T
    }


def replay(root, floors, out):
    out.mkdir()
    ledger = [
        (
            "block",
            "processes",
            "excluded",
            "swapouts",
            "pressure",
            "peak_load",
            "compiler",
        )
    ]
    seen = set()
    noise = block(root, "noise-R", ledger, seen)
    ctrl = block(root, "control-ABC", ledger, seen)
    n = aa(noise, out) if noise else None
    baseline = controls(ctrl, out) if ctrl else {}
    decisions = {}
    for arm in "BC":
        stages = {}
        for stage in ("screen", "formal", "repeat"):
            label = stage + "-" + arm
            path = block(root, label, ledger, seen)
            if path:
                check(
                    parse_json((path / "run.json").read_text())["noise"] == n,
                    "noise drift",
                )
                stages[stage] = analyze(path, floors, out / label)
        decisions[arm] = decide(stages, baseline.get(arm), None)
    table(out / "attempts.tsv", ledger)
    (out / "decisions.json").write_text(
        json.dumps(dict(noise=n, controls=baseline, decisions=decisions), indent=2)
        + "\n"
    )
    return decisions


if __name__ == "__main__":
    print(replay(*map(Path, sys.argv[1:])))
