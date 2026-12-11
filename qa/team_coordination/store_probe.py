#!/usr/bin/env python3
"""Reproduce task-store races and compare successful writes across two checkouts."""

import argparse
import json
import math
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import tempfile


HERE = Path(__file__).resolve().parent
CASES = ("lost_keys", "stale_outcomes", "stale_retries")


def build_probe(workspace, source, side, offline):
    shutil.copyfile(source / "Cargo.lock", workspace / "Cargo.lock")
    features = ["--features", "candidate"] if side == "candidate" else []
    cargo = ["cargo", "--offline"] if offline else ["cargo"]
    env = dict(os.environ, ALEPH_PROBE_SOURCE=str(source), CARGO_TARGET_DIR=str(workspace / "target"))
    subprocess.run([*cargo, "test", "-j", "1", "--lib", *features], cwd=workspace, env=env, check=True)
    subprocess.run([*cargo, "build", "-j", "1", "--release", *features], cwd=workspace, env=env, check=True)
    binary_name = "coordination-probe.exe" if os.name == "nt" else "coordination-probe"
    binary = workspace / side / binary_name
    binary.parent.mkdir()
    shutil.copy2(workspace / "target" / "release" / binary_name, binary)
    return binary


def summarize(runs):
    summary = {key: sum(run[key] for run in runs) for key in (*CASES, "cases_each")}
    for key in ("edit_ns", "settlement_ns"):
        samples = sorted(sample for run in runs for sample in run[key])
        summary[key] = {
            "n": len(samples),
            "p50": statistics.median(samples),
            "p95": samples[math.ceil(len(samples) * 0.95) - 1],
        }
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=lambda path: Path(path).resolve(), required=True)
    parser.add_argument("--candidate", type=lambda path: Path(path).resolve(), default=HERE.parents[1])
    parser.add_argument("--output", type=Path, required=True, help="New directory for raw samples and summary")
    parser.add_argument("--offline", action="store_true")
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=False)
    runs = {"baseline": [], "candidate": []}
    with tempfile.TemporaryDirectory(prefix="aleph-task-store-") as scratch:
        workspace = Path(scratch) / "probe"
        shutil.copytree(HERE / "store_probe", workspace)
        binaries = {
            side: build_probe(workspace, getattr(args, side), side, args.offline)
            for side in runs
        }
        for index in range(6):
            order = tuple(runs) if index % 2 == 0 else tuple(reversed(runs))
            for side in order:
                raw = subprocess.check_output([str(binaries[side])], text=True)
                (args.output / f"{side}-{index + 1}.json").write_text(raw, encoding="utf-8")
                runs[side].append(json.loads(raw))
        boundaries = subprocess.check_output([str(binaries["candidate"]), "--boundaries"], text=True)
        (args.output / "candidate-boundaries.json").write_text(boundaries, encoding="utf-8")
    summary = {side: summarize(samples) for side, samples in runs.items()}
    encoded = json.dumps(summary, indent=2) + "\n"
    (args.output / "summary.json").write_text(encoded, encoding="utf-8")
    print(encoded, end="")
    for key in CASES:
        if summary["baseline"][key] != summary["baseline"]["cases_each"] or summary["candidate"][key] != 0:
            raise SystemExit(f"Unexpected result for {key}; see {args.output / 'summary.json'}")


if __name__ == "__main__":
    main()
