import argparse
from collections import Counter
from fractions import Fraction as F
from pathlib import Path
from campaign10 import run_chain, write
from records9 import require
from statistics9 import HALF
from support10 import windows, metrics


def independent(rows, weights, q):
    counts = Counter(k for k, x in rows)
    if not rows or weights and set(weights) - counts.keys():
        return None
    if weights is None:
        return sorted(x for k, x in rows)[(len(rows) * q - 1) // 100]
    mass = F(0)
    for x, k in sorted((x, k) for k, x in rows if k in weights):
        mass += weights[k] / counts[k]
        if mass * 100 >= q:
            return x
    raise ValueError("CDF")


def audit(arm, weights):
    table = metrics(arm, weights)
    for w, rows in windows(arm).items():
        for clock, xs in [
            ("actual", [(r["k"], r["end"] - r["start"]) for r in rows]),
            ("planned", [(r["k"], r["end"] - r["plan"]) for r in rows]),
            ("lag", [(r["k"], r["start"] - r["plan"]) for r in rows]),
        ]:
            for mix, values in [
                ("all", weights),
                ("natural", None),
                ("adjacent", HALF),
            ]:
                for q in (50, 95, 99):
                    require(
                        independent(xs, values, q) == table[w]["tails"][clock][mix][q],
                        "quantile",
                    )
    return table


def replay(root, roots, out):
    require(
        not out.exists()
        and not out.is_symlink()
        and root.resolve() not in out.resolve().parents
        and roots.is_file(),
        "output or roots",
    )
    out.mkdir()

    def report(decision, state):
        stage = decision["stage"]
        write(out / (stage + ".json"), decision)
        if stage == "freeze" and "selection" in state:
            for j, a in enumerate(state["selection"]):
                s = decision["data"]["scores"][a["vector"]]
                c = a["condition"]
                require(
                    audit(a, s["weights"][c]) == s["groups"][c][a["index"] - 1],
                    "selection",
                )
        if stage in ("holdout", "aa"):
            for i, a in enumerate(decision["arms"]):
                write(
                    out / f"{stage}-{i}.json",
                    audit(a, state["freeze"]["weights"][a["condition"]]),
                )

    decision = run_chain(root, roots, report=report)
    write(out / "decision.json", decision)
    return 0


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    for key in ("root", "roots", "out"):
        parser.add_argument("--" + key, type=Path, required=True)
    args = parser.parse_args()
    raise SystemExit(replay(args.root, args.roots, args.out))
