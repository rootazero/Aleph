from collections import Counter
from statistics9 import F, HALF, WINDOWS, ess, quantile
from records9 import require
from schedule10 import VECTORS


def windows(arm):
    rows = sorted(
        (x for x in arm["reads"] if x["round"] >= 5),
        key=lambda x: (x["round"], x["socket"]),
    )
    require(
        [(r["round"], r["socket"]) for r in rows]
        == [(i, s) for i in range(5, 405) for s in (1, 2, 3)],
        "read grid",
    )
    return {name: rows[sl] for name, sl in WINDOWS.items()}


def support(counts, weights, half):
    require(
        sum(weights.values()) == 1 and all(w > 0 for w in weights.values()), "weights"
    )
    return all(counts.get(k, 0) >= (30 if half else 60) for k in weights) and ess(
        counts, weights
    ) >= (400 if half else 800)


def ranks(xs, w=None):
    return {q: quantile(xs, w, F(q, 100)) for q in (50, 95, 99)}


def summarize(rows, weights, arm, name):
    n = len(rows)
    counts = Counter(r["k"] for r in rows)
    mixes = {"natural": None, "adjacent": HALF, "all": weights}
    clocks = {"actual": [], "planned": [], "lag": []}
    cross = Counter()
    overlap = Counter()
    edges = []
    for r in rows:
        a, b = r["start"], r["end"]
        k = r["k"]
        eps = 2 * r["resolution"]
        start, end = r["write_start"], r["write_end"]
        edges.extend([(a, 1), (b, -1)])
        if start is not None:
            overlap["in_flight"] += start + eps < a < end - eps
            overlap["after"] += a > end + eps
            overlap["before"] += a < start - eps
            overlap["intersect"] += max(a, start) + eps < min(b, end)
        s = r["socket"]
        offset = (
            0
            if arm["mode"] == "sync"
            else VECTORS[arm["vector"]][(r["round"] + (0, 3, 7)[s - 1]) % 10]
        )
        cross[f"{offset}/{s}/{k}"] += 1
        for clock, x in zip(clocks, (b - a, b - r["plan"], a - r["plan"])):
            clocks[clock].append((k, x))
    active = peak = 0
    for _, change in sorted(edges):
        active += change
        peak = max(peak, active)
    tails = {
        clock: {mix: ranks(xs, w) for mix, w in mixes.items()}
        for clock, xs in clocks.items()
    }
    half = name != "full"
    flight = F(overlap["in_flight"], n)
    after = F(overlap["after"], n)
    eligible = (
        name != "prefix"
        and arm["mode"] == "natural"
        and counts.keys() == weights.keys()
        and all(support(counts, w, half) for w in (HALF, weights))
        and flight >= F(1, 5)
        and after >= F(1, 10)
    )
    writes = [
        (None, x["end"] - x["start"])
        for x in arm["writes"]
        if rows[0]["round"] <= x["round"] <= rows[-1]["round"]
    ]
    return dict(
        counts=dict(counts),
        ess=[ess(counts, w) for w in (HALF, weights)],
        p=F(counts[0], n),
        in_flight=flight,
        after=after,
        lag_rate=F(sum(x > 1000000 for _, x in clocks["lag"]), n),
        lag_p95_ns=tails["lag"]["natural"][95],
        tails=tails,
        eligible=eligible,
        cross=dict(cross),
        overlap=dict(overlap),
        peak=peak,
        backlog=dict(Counter(r["backlog"] for r in rows)),
        writes=ranks(writes),
    )


def metrics(arm, weights):
    return {
        name: summarize(rows, weights, arm, name) for name, rows in windows(arm).items()
    }
