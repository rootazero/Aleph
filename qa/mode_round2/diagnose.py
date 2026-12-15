"""Replay controlled changes on the baseline. Use instrumented binaries only for diagnosis."""

import argparse
from pathlib import Path
import time
from mode_round2.probe import trial


def matrix(base, trace, output, variants, groups):
    errors = []
    for n in range(groups + 1):
        shift = 0 if "trace+idle" in variants else (max(n - 1, 0) // 2) % len(variants)
        order = variants[shift:] + variants[:shift]
        if n % 2 == 0 and (n or "trace+idle" in variants):
            order.reverse()
        for v in order:
            target = output / f"{n:02}-{v}"
            print(time.strftime("%H:%M:%S"), target.name, flush=True)
            try:
                trial(
                    trace if v.startswith("trace") else base,
                    target,
                    v,
                    2 if "session2" in v else 1,
                )
            except Exception as e:
                errors.append((target.name, type(e).__name__))
    return errors


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", type=Path)
    parser.add_argument("trace", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    args.output.mkdir(parents=True)
    errors = []
    for label, n, variants in [
        ("cal2", 8, ["plain+session2", "trace+session2"]),
        ("cal3", 4, ["plain+session2", "trace+session2"]),
        (
            "variants",
            8,
            [
                "trace",
                "trace+repeat",
                "trace+wide",
                "trace+nodelay",
                "trace+route20",
                "trace+exec20",
                "trace+extra20",
            ],
        ),
        ("idle", 6, ["trace", "trace+idle"]),
    ]:
        errors.extend(
            matrix(
                args.base.resolve(strict=True),
                args.trace.resolve(strict=True),
                args.output / label,
                variants,
                n,
            )
        )
    if errors:
        raise SystemExit(str(errors))
