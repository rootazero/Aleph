from collections import Counter
from fractions import Fraction as F
from math import ceil, lcm
from random import Random
from statistics import median

HALF = {-1: F(1, 2), 0: F(1, 2)}
WINDOWS = {
    "full": slice(None),
    "first": slice(600),
    "last": slice(600, None),
    "prefix": slice(300),
}


def draw():
    rng = Random(20261215)
    return {
        n: [[rng.randrange(5) for _ in range(5)] for _ in range(10000)]
        for n in (0, 128)
    }


def quantile(rows, weights, q):
    if not rows:
        return None
    if weights is None:
        return sorted(x for _, x in rows)[ceil(q * len(rows)) - 1]
    counts = Counter(k for k, _ in rows)
    if weights.keys() - counts.keys():
        return None
    mass = {k: F(w, counts[k]) for k, w in weights.items()}
    scale = lcm(*(m.denominator for m in mass.values()))
    step = {k: int(v * scale) for k, v in mass.items()}
    target = ceil(q * scale)
    for x, k in sorted((x, k) for k, x in rows if k in weights):
        target -= step[k]
        if target <= 0:
            return x
    raise ValueError("invalid weights")


def ess(counts, weights):
    if weights.keys() - counts.keys():
        return None
    return 1 / sum(w * w / counts[k] for k, w in weights.items())


def supported(counts, weights, size):
    return (
        all(counts.get(k, 0) >= size * 3 // 40 for k in weights)
        and ess(counts, weights) >= size
    )


def support(arm, weights):
    reasons = []
    report = {}
    if len(arm["rows"]) != 1200:
        reasons.append("size")
    for name, span in WINDOWS.items():
        c = Counter(k for k, x, d in arm["rows"][span])
        report[name] = dict(counts=dict(c), adjacent=ess(c, HALF), all=ess(c, weights))
        if name == "prefix":
            continue
        if set(c) != set(weights):
            reasons.append(name + " strata")
        for label, mix in [("adjacent", HALF), ("all", weights)]:
            if not supported(c, mix, 800 if name == "full" else 400):
                reasons.append(name + " " + label)
    return report, reasons


def freeze(pilots):
    if len(pilots) != 2 or any(len(a["rows"]) != 1200 for a in pilots):
        return dict(eligible=False, reasons=["size"])
    counts = Counter(k for a in pilots for k, x, d in a["rows"])
    weights = {k: F(n, 2400) for k, n in counts.items()}
    checks = [support(a, weights) for a in pilots]
    reasons = [(i, x) for i, (_, errors) in enumerate(checks) for x in errors]
    return dict(
        weights=weights,
        eligible=not reasons,
        reasons=reasons,
        support=[s for s, e in checks],
    )


def stable(ratios):
    dev = [abs(r - 1) for r in ratios]
    return median(dev) <= F(1, 20) and sum(d <= F(1, 10) for d in dev) >= 4


def arrivals(rows):
    return F(sum(d > 1000000 for k, x, d in rows), len(rows)), quantile(
        [(k, d) for k, x, d in rows], None, F(95, 100)
    )


def arrival_ok(gaps):
    return sum(abs(a) <= F(1, 20) and abs(b) <= 1000000 for a, b in gaps) >= 4


def summary(rows, weights=None):
    mixes = {"natural": None}
    if weights:
        mixes.update(adjacent=HALF, all=weights)
    for k in set(k for k, _, _ in rows):
        mixes[str(k)] = {k: F(1)}
    return {
        f"{clock}/{label}/{q}": quantile(
            [(k, x + planned * d) for k, x, d in rows], mix, F(q, 100)
        )
        for clock, planned in [("actual", 0), ("planned", 1)]
        for label, mix in mixes.items()
        for q in (50, 95, 99)
    }


def uncertainty(dev, indices):
    samples = sorted(median(dev[i] for i in row) for row in indices)
    return dict(
        interval=[samples[ceil(len(samples) * q / 1000) - 1] for q in (25, 975)]
        if samples
        else None,
        leave_one=[median(dev[:j] + dev[j + 1 :]) for j in range(5)],
        limits=[min(dev), max(dev)],
    )


def calibrate(pairs, weights, indices):
    reasons = []
    out = dict(
        eligible=False, reasons=reasons, endpoints={}, noise={}, arrival=[], support=[]
    )
    if len(pairs) != 5 or any(
        (a["label"], b["label"]) != ("A1", "A2") for a, b in pairs
    ):
        reasons.append("pairing")
        return out
    arms = [a for pair in pairs for a in pair]
    for i, a in enumerate(arms):
        report, errors = support(a, weights)
        out["support"].append(report)
        reasons.extend((i, e) for e in errors)
    if reasons:
        return out
    for a, b in pairs:
        out["arrival"].append(
            tuple(y - x for x, y in zip(arrivals(a["rows"]), arrivals(b["rows"])))
        )
    if not arrival_ok(out["arrival"]):
        reasons.append("arrival")
    out["pooled"] = {
        label: summary(
            [row for a in arms if a["label"] == label for row in a["rows"]], weights
        )
        for label in ("A1", "A2")
    }
    tables = {
        s: [summary(a["rows"][span], weights) for a in arms]
        for s, span in WINDOWS.items()
    }
    out["processes"] = tables
    for key in tables["full"][0]:
        clock, label, q = key.split("/")
        if label not in ("natural", "all", "adjacent"):
            continue
        ratios = {
            s: [
                F(b[key], a[key]) if a[key] and b[key] else None
                for a, b in zip(table[::2], table[1::2])
            ]
            for s, table in tables.items()
        }
        out["endpoints"][key] = ratios
        if clock != "actual" or q == "50":
            continue
        for s in ("full", "first", "last"):
            if not stable(ratios[s]):
                reasons.append((key, s))
        if any(
            abs(median(ratios["first"]) - median(ratios[s])) > F(1, 20)
            for s in ("last", "full")
        ):
            reasons.append((key, "prefix"))
        for j in range(2):
            if median(
                abs(F(b[key], a[key]) - 1)
                for a, b in zip(tables["first"][j::2], tables["last"][j::2])
            ) > F(1, 10):
                reasons.append((key, "drift", j))
        dev = [abs(r - 1) for r in ratios["full"]]
        out["noise"][key] = dict(median=median(dev), **uncertainty(dev, indices))
    out["eligible"] = not reasons
    return out
