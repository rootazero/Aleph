"""From qa, run python -m mode_round2.run CONTROL CANDIDATE OUT [--search]."""

import argparse
import json
import sys
import traceback
from pathlib import Path

from mode_profiles_bench import sha256
from mode_round2.pairs import compare, pair_runs
from mode_round2.probe import trial
from mode_round2.search import search


def run(args):
    if not __debug__ or sys.platform not in ("win32", "linux"):
        raise RuntimeError(
            "Web resource measurements require Linux or Windows with Python assertions"
        )
    if args.pairs < 1 or args.start < 0 or args.sessions < 1:
        raise ValueError("Invalid group or session count")
    args.output.mkdir(parents=True)
    servers = {
        side: getattr(args, side).resolve(strict=True)
        for side in ("control", "candidate")
    }
    hashes = {side: sha256(path) for side, path in servers.items()}
    failures = []
    with (args.output / "samples.jsonl").open("x", encoding="utf8") as stream:
        for group in range(args.start, args.start + args.pairs):
            sides = list(servers) if group % 2 else list(reversed(servers))
            for position, side in enumerate(sides):
                folder = args.output / f"{group:02}-{side}"
                try:
                    if args.search:
                        shift = (group // 2) % 3
                        order = [0, 1, 2] * 2
                        result = search(servers[side], folder, order[shift : shift + 3])
                    else:
                        variant = "trace" if args.trace or args.reuse else "plain"
                        if args.reuse and side == "candidate":
                            variant += "+reuse"
                        trial(
                            servers[side],
                            folder,
                            variant,
                            args.sessions,
                        )
                        result = json.loads(
                            (folder / "result.json").read_text(encoding="utf8")
                        )
                except Exception as e:
                    traceback.print_exc()
                    result = dict(
                        rows=[],
                        error=[
                            type(e).__name__,
                            *[
                                f"{Path(t.filename).name}:{t.lineno}"
                                for t in traceback.extract_tb(e.__traceback__)
                            ],
                        ],
                    )
                    partial = folder / "result.json"
                    if partial.is_file():
                        result["rows"] = json.loads(partial.read_text(encoding="utf8"))[
                            "rows"
                        ]
                    failures.append(folder.name)
                assert sha256(servers[side]) == hashes[side]
                result.update(
                    group=group,
                    side=side,
                    position=position,
                    exe=hashes[side],
                    transport="web-v1",
                )
                print(
                    json.dumps(result, separators=(",", ":")), file=stream, flush=True
                )
                print(folder.name, result.get("error") or "ok", flush=True)
    if failures:
        print("Incomplete runs:", failures, file=sys.stderr)
    return bool(failures)


def summary(runs, search=False):
    pairs, failed = pair_runs(runs)
    result = dict(groups=len(pairs), failed=failed)

    def select(pred):
        return {i: [(a, b) for a, b in g if pred(a)] for i, g in pairs.items()}

    if search:
        for n in range(3):
            subset = select(lambda r: r["turn"] == n)
            result[n] = {
                f: compare(subset, f) for f in ("first_ms", "answer_ms", "cpu_ms")
            }
            for index in range(n):
                costs = {
                    group: [
                        tuple({"ms": r["search_ms"][index]} for r in pair)
                        for pair in rows
                    ]
                    for group, rows in subset.items()
                }
                result[n][f"query_{index + 1}_ms"] = compare(costs, "ms")
    else:
        for key, pred in [
            ("all", lambda r: True),
            ("auto", lambda r: r["eligible"]),
            ("fixed", lambda r: not r["eligible"]),
            ("first", lambda r: r["eligible"] and r["turn"] == 1 and not r["session"]),
            (
                "new_session",
                lambda r: r["eligible"] and r["turn"] == 1 and r["session"],
            ),
            ("later_auto", lambda r: r["turn"] != 1 and r["eligible"]),
        ]:
            subset = select(pred)
            if key == "new_session" and not any(subset.values()):
                continue
            result[key] = compare(subset)
        result["routing"] = compare(select(lambda r: r["eligible"]), "routing_ms")
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("control", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument(
        "--pairs",
        type=int,
        default=8,
        help="Number of pairs including group 0 if requested",
    )
    parser.add_argument(
        "--start", type=int, default=1, help="Group 0 is an optional warmup"
    )
    parser.add_argument("--sessions", type=int, default=1)
    kind = parser.add_mutually_exclusive_group()
    kind.add_argument("--trace", action="store_true")
    kind.add_argument(
        "--reuse",
        action="store_true",
        help="Compare trace vs trace+reuse on the instrumented A binary",
    )
    kind.add_argument("--search", action="store_true")
    sys.exit(run(parser.parse_args()))
