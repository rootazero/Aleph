from statistics import median
from statistics9 import F, draw, stable
from select10 import CONDITIONS, REQUIRED, comparable, gates, validate
from support10 import metrics
from records9 import require


def interval(values, indices):
    ranked = sorted(values)
    rep = sorted(sorted(values[i] for i in row)[2] for row in indices)
    loo = [median(values[:i] + values[i + 1 :]) for i in range(5)]
    return dict(
        median=ranked[2],
        leave_one_out=loo,
        loo=[min(loo), max(loo)],
        bootstrap=[rep[249], rep[9749]],
    )


def admission(frozen, held, pairs):
    result = validate(frozen, held)
    require(result["status"] == "pass", "holdout")
    reasons = []
    samples = {}
    joint = {}
    for c in CONDITIONS:
        samples[c] = []
        joint[c] = []
        for i, pair in enumerate(pairs[c], 1):
            require(
                [(a["condition"], a["vector"], a["index"], a["label"]) for a in pair]
                == [(c, frozen["winner"], i, label) for label in ("A1", "A2")],
                "pair order",
            )
            a, b = [metrics(x, frozen["weights"][c]) for x in pair]
            samples[c].append((a, b))
            joint[c].append(comparable(a["full"], b["full"]))
        errors = gates(result["groups"][c] + [x for p in samples[c] for x in p], False)
        if errors:
            reasons.append((c, errors))
        if joint[c].count(False) > 1:
            reasons.append((c, "arrival mismatch"))
    return dict(reasons=reasons, joint=joint, samples=samples)


def calibrate(frozen, held, pairs):
    require(
        set(pairs) == set(CONDITIONS) and all(len(ps) == 5 for ps in pairs.values()),
        "pair count",
    )
    info = admission(frozen, held, pairs)
    reasons = info["reasons"]
    cells = {}
    noise = {}
    if reasons:
        return dict(status="stop", metrics=info, reasons=reasons)
    indices = draw()
    for c in CONDITIONS:
        for mix in ("natural", "adjacent", "all"):
            for q in (95, 99):
                key = f"{c}/{mix}/{q}"
                cell = cells[key] = {}
                med = {}
                values = {
                    w: [
                        [x[w]["tails"]["actual"][mix][q] for x in p]
                        for p in info["samples"][c]
                    ]
                    for w in REQUIRED
                }
                if not all(
                    x and x > 0
                    for rows in values.values()
                    for pair in rows
                    for x in pair
                ):
                    reasons.append((key, "denominator"))
                    continue
                for w, rows in values.items():
                    ratios = [F(b, a) for a, b in rows]
                    dev = [abs(x - 1) for x in ratios]
                    med[w] = median(ratios)
                    cell[w] = dict(
                        values=rows,
                        ratios=ratios,
                        ratio=interval(ratios, indices[c]),
                        noise=interval(dev, indices[c]),
                    )
                    if not stable(ratios):
                        reasons.append((key, w, "noise"))
                if any(abs(med["first"] - med[w]) > F(1, 20) for w in ("full", "last")):
                    reasons.append((key, "ratio drift"))
                cell["drift"] = [
                    median(
                        [
                            abs(F(b[j], a[j]) - 1)
                            for a, b in zip(values["first"], values["last"])
                        ]
                    )
                    for j in (0, 1)
                ]
                if max(cell["drift"]) > F(1, 10):
                    reasons.append((key, "common drift"))
                noise[key] = cell["full"]["noise"]["median"]
    return dict(
        status="stop" if reasons else "pass",
        metrics=info,
        reasons=reasons,
        cells=cells,
        indices=indices,
        noise={} if reasons else noise,
    )
