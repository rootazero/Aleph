from collections import Counter
from itertools import combinations
from statistics9 import F
from schedule10 import VECTORS, order
from support10 import metrics, windows
from records9 import require

CONDITIONS = (0, 128)
REQUIRED = ("full", "first", "last")


def comparable(left, right):
    return (
        abs(left["lag_rate"] - right["lag_rate"]) <= F(1, 20)
        and abs(left["lag_p95_ns"] - right["lag_p95_ns"]) <= 1000000
    )


def spread(xs):
    return max(xs) - min(xs)


def gates(group, lag=True):
    reasons = []
    for i, m in enumerate(group):
        for w in REQUIRED:
            if not m[w]["eligible"]:
                reasons.append((i, w, "support or representation"))
        for key in ("p", "in_flight"):
            if abs(m["first"][key] - m["last"][key]) > F(1, 10):
                reasons.append((i, "half drift", key))
    for w in REQUIRED:
        for key in ("p", "in_flight"):
            if spread([m[w][key] for m in group]) > F(1, 10):
                reasons.append(("range", w, key))
    if lag:
        for i, j in combinations(range(len(group)), 2):
            if not comparable(group[i]["full"], group[j]["full"]):
                reasons.append(("lag", i, j))
    return reasons


def support_ratios(group):
    return [
        (e or F(0)) / (800 if w == "full" else 400)
        for m in group
        for w in REQUIRED
        for e in m[w]["ess"]
    ]


def select(arms):
    require(
        [(x["vector"], x["condition"], x["index"]) for x in arms]
        == [x[:3] for x in order("selection")],
        "selection order",
    )
    scores = {}
    eligible = []
    for v, offsets in enumerate(VECTORS):
        weights = {}
        groups = {}
        reasons = {}
        ratios = []
        drift = []
        for c in CONDITIONS:
            pair = [a for a in arms if (a["condition"], a["vector"]) == (c, v)]
            counts = Counter(x["k"] for a in pair for x in windows(a)["full"])
            weights[c] = {k: F(n, 2400) for k, n in counts.items()}
            ms = groups[c] = [metrics(a, weights[c]) for a in pair]
            errors = gates(ms)
            if errors:
                reasons[c] = errors
            drift.append(spread([m["full"]["p"] for m in ms]))
            ratios.extend(support_ratios(ms))
        score = (
            -min(ratios),
            max(drift),
            sum(abs(x - y) for x, y in zip(offsets, VECTORS[0])),
            v,
        )
        scores[v] = dict(
            weights=weights, groups=groups, reasons=reasons, ratios=ratios, score=score
        )
        if not reasons:
            eligible.append(score)
    if not eligible:
        return dict(status="stop", scores=scores, reasons=["no supported vector"])
    best = min(eligible)
    v = best[-1]
    for s in scores.values():
        s["distance"] = [a - b for a, b in zip(s["score"], best)]
    return dict(
        status="pass",
        winner=v,
        scores=scores,
        weights=scores[v]["weights"],
        groups=scores[v]["groups"],
        reasons=[],
    )


def validate(frozen, held):
    require(frozen["status"] == "pass" and len(held) <= 4, "validation")
    groups = {c: list(frozen["groups"][c]) for c in CONDITIONS}
    reasons = {}
    for a, (_, c, i, _) in zip(held, order("validation")):
        require(
            (a["condition"], a["index"], a["vector"]) == (c, i, frozen["winner"]),
            "holdout order",
        )
        groups[c].append(metrics(a, frozen["weights"][c]))
        errors = gates(groups[c])
        if errors:
            reasons[c] = errors
    delta = None
    if len(held) == 4:
        chosen = [m for c in CONDITIONS for m in frozen["groups"][c]]
        fresh = [m for c in CONDITIONS for m in groups[c][len(frozen["groups"][c]) :]]
        delta = min(support_ratios(fresh)) - min(support_ratios(chosen))
    return dict(
        score_delta=delta,
        status="stop" if reasons else "pass" if len(held) == 4 else "incomplete",
        groups=groups,
        reasons=reasons,
    )
