"""Read sanitized samples offline. From qa run python -m mode_round2.report FILE..."""

import argparse
import gzip
import json
from collections import defaultdict
from pathlib import Path

from mode_profiles_bench import distribution
from mode_round2.pairs import compare, pair_runs
from mode_round2.run import summary


def covered_us(intervals):
    """Union elapsed microseconds for one request in one clock domain."""
    domain = end = None
    total = 0
    for clock, start, stop in sorted(intervals, key=lambda interval: interval[1]):
        if not clock or (domain is not None and clock != domain) or stop < start:
            raise ValueError("Invalid interval or mixed clock domains")
        domain = clock
        if end is None or start > end:
            end = start
        total += max(0, stop - end)
        end = max(end, stop)
    return total


def spans(row):
    """Compute durations from one server's monotonic offsets, in milliseconds."""
    t = defaultdict(list)
    for name, us in row["us"]:
        t[name].append(us)
    result = {}

    def span(label, start, end, i=0):
        if t[start] and t[end]:
            result[label] = (t[end][i] - t[start][i]) / 1000

    for path in [
        "rpc execute loop mode resolved project tools_ok runner prompt prompt_done sizes budget",
        "admit admitted",
        "history history_ok",
        "preference choice",
        "context context_ok",
        "snapshot declared",
        "model model_done",
        "revalidate revalidated",
        "registry visible lookup_done search allowed",
        "converted record",
        "metadata estimate directive",
        "text wire flushed",
    ]:
        keys = path.split()
        for a, b in zip(keys, keys[1:]):
            span(a + "-" + b, a, b)
    if row["turn"] == 1:
        path = "session_prepared accepted republish first_history first_history_end pre_planner strategy_store objective scheduling plan_prompt plan_provider request_start loop".split()
        for a, b in zip(path, path[1:]):
            span(a + "-" + b, a, b)
        span("before_strategy", "session_prepared", "request_start")
    span("execution_build", "request_start", "json_done", -1)
    span("execution_wait", "send", "text", -1)
    span("encodes", "repeat", "repeat_done")
    result["server"] = t["flushed"][0] / 1000
    result["search_after_docs"] = (t["allowed"][0] - t["definitions_done"][1]) / 1000
    result["sizes_and_estimate"] = covered_us(
        [("core", t[a][0], t[b][0]) for a, b in [("sizes", "budget"), ("estimate", "directive")]]
    ) / 1000
    return result


def profiles(runs):
    stats = defaultdict(list)
    for run in runs:
        for r in run["rows"]:
            if r["eligible"] and "us" in r:
                for field, value in spans(r).items():
                    stats[field].append(value)
        if run.get("resources"):
            before, after = run["resources"]
            stats["cpu_ms"].append(after["cpu_ms"] - before["cpu_ms"])
            stats["peak_mib"].append(after["peak_mib"])
        if run.get("ready_ms") is not None:
            stats["ready_ms"].append(run["ready_ms"])
    return {k: distribution(v) for k, v in stats.items()}


def report(samples):
    pairs, _ = pair_runs(samples)
    both = [s for s in samples if s["group"] in pairs]
    search = any("answer_ms" in r for s in both for r in s["rows"])
    result = summary(samples, search)
    if both and both[0].get("transport"):
        result["transport"] = both[0]["transport"]
    for side in ("control", "candidate"):
        result[side] = profiles(s for s in both if s["side"] == side)

    if result["control"].get("server"):
        auto = {
            g: [(spans(a), spans(b)) for a, b in turns if a["eligible"]]
            for g, turns in pairs.items()
        }
        for field in [
            "search_after_docs",
            "project-tools_ok",
            "estimate-directive",
            "sizes_and_estimate",
        ]:
            result[field] = compare(auto, field)
    return result


def load(paths):
    for path in paths:
        reader = gzip.open if path.suffix == ".gz" else open
        with reader(path, "rt", encoding="utf8") as stream:
            for line in stream:
                yield json.loads(line)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("samples", nargs="+", type=Path)
    print(json.dumps(report(list(load(parser.parse_args().samples))), indent=2))
