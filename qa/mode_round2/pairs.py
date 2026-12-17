"""Compare paired Core processes. Warmup is group 0. Positive deltas are slower."""

import math
import random
from statistics import median

from mode_profiles_bench import distribution


def unique(items, key):
    by_key = {}
    for item in items:
        k = key(item)
        if k in by_key:
            raise ValueError(f"Duplicate measurement {k}")
        by_key[k] = item
    return by_key


def pair_runs(runs):
    binaries = {}
    runs = list(runs)
    transports = {run.get("transport") for run in runs}
    if len(transports) > 1 or not transports <= {None, "web-v1", "desktop-ipc"}:
        raise ValueError("Inconsistent or unknown transport")
    for run in runs:
        side, digest = run["side"], run.get("exe")
        if binaries.setdefault(side, digest) != digest:
            raise ValueError(f"Inconsistent {side} executable in group {run['group']}")
    sides = unique((r for r in runs if r["group"]), lambda r: (r["group"], r["side"]))
    pairs, failed = {}, []
    for group in sorted({k[0] for k in sides}):
        if {s for n, s in sides if n == group} != {"control", "candidate"}:
            raise ValueError(f"Missing or unknown side in group {group}")
        both = [sides[group, s] for s in ("control", "candidate")]
        if any(r.get("error") for r in both):
            failed.append(group)
            continue
        a, b = [unique(r["rows"], lambda x: (x["session"], x["turn"])) for r in both]
        for r in both:
            unique(r["rows"], lambda x: x["run_id"])
        if not a or a.keys() != b.keys():
            raise ValueError(f"Unmatched turns in group {group}")
        for k in a:
            for field in (
                "eligible",
                "calls",
                "reason",
                "mode",
                "saved",
                "inventory",
                "schema",
                "hits",
            ):
                if a[k].get(field) != b[k].get(field):
                    raise ValueError(f"Mismatched {field} in group {group} turn {k}")
        pairs[group] = [(a[k], b[k]) for k in sorted(a)]
    return pairs, failed


def compare(pairs, field="first_ms", *, draws=10000):
    groups = [[(a[field], b[field]) for a, b in rows] for rows in pairs.values()]
    if not groups or not all(groups):
        raise ValueError("No usable pairs")

    def pool(sample):
        return [sorted(side) for side in zip(*(row for g in sample for row in g))]

    def delta(sample):
        left, right = pool(sample)
        rank = math.ceil(0.95 * len(left)) - 1
        return median(right) - median(left), right[rank] - left[rank]

    rng = random.Random(1213)
    intervals = {}
    samples = zip(*(delta(rng.choices(groups, k=len(groups))) for _ in range(draws)))
    for metric, values in zip(("median", "p95"), samples):
        ordered = sorted(values)
        intervals[metric] = [ordered[math.ceil(q * draws) - 1] for q in (0.025, 0.975)]
    left, right = pool(groups)
    return dict(
        control=distribution(left),
        candidate=distribution(right),
        ci=intervals,
        delta=delta(groups),
        group_delta={k: delta([g]) for k, g in zip(pairs, groups)},
    )
