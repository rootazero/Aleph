from fractions import Fraction
from records9 import require
from service import schedule

VECTORS = (
    (-10, 5, 40, 85, 96, 99, 100, 102, 110, 150),
    (-10, 5, 40, 85, 96, 99, 100, 110, 130, 150),
    (-10, 5, 40, 85, 96, 100, 110, 125, 140, 150),
    (-10, 5, 40, 85, 99, 105, 120, 135, 150, 165),
    (-10, 5, 40, 85, 100, 120, 135, 150, 165, 180),
)


def period(ns):
    require(len(ns) == 35 and all(type(x) is int and x > 0 for x in ns), "estimate")
    a, b = sorted(ns[5:])[14:16]
    return round(Fraction(a + b, 2))


def slots(origin, t, vector, mode):
    require(type(origin) is int and type(t) is int and t > 0, "clock")
    if mode in ("delay", "estimate"):
        return schedule(
            origin,
            60000000 if mode == "delay" else 100000000,
            4 if mode == "delay" else 35,
            mode,
        )
    require(type(vector) is int and 0 <= vector < 5, "vector")
    rows = schedule(origin, t, 405, mode)
    for row in rows:
        s, r = row["socket"], row["round"]
        if s and mode != "sync":
            percent = VECTORS[vector][(r + (0, 3, 7)[s - 1]) % 10]
            row["plan"] = (
                origin + max(3 * t, 80000000) * r + round(Fraction(percent * t, 100))
            )
    return sorted(rows, key=lambda x: (x["plan"], x["id"]))


def order(stage):
    if stage == "selection":
        first = [(v, c) for v in range(5) for c in ((128, 0) if v % 2 else (0, 128))]
        return [
            (v, c, i, "A")
            for i, seq in enumerate((first, first[::-1]), 1)
            for v, c in seq
        ]
    if stage == "validation":
        return [(None, c, i // 2 + 1, "A") for i, c in enumerate((128, 0, 0, 128))]
    if stage == "calibration":
        block = [(c, label) for c in (0, 128) for label in ("A1", "A2")]
        return [
            (None, c, i, label)
            for i in range(1, 6)
            for c, label in (block if i % 2 else block[::-1])
        ]
    require(stage in ("estimate", "delay", "sync", "readonly"), "stage")
    return [(None, c, 1, "A") for c in (0, 128)]
