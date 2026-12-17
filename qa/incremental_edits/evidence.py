"""Cargo JSON validation and paired summaries."""

import json
from statistics import median, quantiles


def validate(lines, status, expected):
    events = [json.loads(line) for line in lines]
    if (
        status
        or not events
        or events[-1] != {"reason": "build-finished", "success": True}
    ):
        raise ValueError("failed or truncated build")
    targets = {
        (e["package_id"], e["target"]["name"], ",".join(e["target"]["kind"]))
        for e in events
        if e["reason"] == "compiler-artifact" and e["fresh"] is False
    }
    if expected is not None and targets != expected:
        raise ValueError(f"unexpected artifacts: {targets ^ expected}")
    return targets


def stats(seconds):
    q1, _, q3 = quantiles(seconds, n=4, method="inclusive")
    iqr = q3 - q1
    return dict(
        samples=seconds,
        median=median(seconds),
        iqr=iqr,
        outliers=[x for x in seconds if x < q1 - 1.5 * iqr or x > q3 + 1.5 * iqr],
    )


def pairs(rows):
    groups = {}
    for row in rows:
        key = tuple(row[k] for k in ("target", "edit", "order", "index"))
        group = groups.setdefault(key, {})
        version = row["version"]
        if version in group:
            raise ValueError("duplicate")
        group[version] = row["seconds"]
    if any(set(g) != {"old", "new"} for g in groups.values()):
        raise ValueError("missing pair")
    return [g["new"] - g["old"] for _, g in sorted(groups.items())]
