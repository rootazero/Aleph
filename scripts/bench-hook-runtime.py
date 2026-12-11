#!/usr/bin/env python3
"""Alternate Hook benchmark binaries and report per-case latency quantiles."""

import argparse
import csv
import math
import statistics
import subprocess
from collections import Counter, defaultdict
from pathlib import Path

TEST = "extension::hooks::dispatch_bench::benchmark_hook_dispatch"


def percentile(values, p):
    return sorted(values)[math.ceil(p * len(values)) - 1]


def collect(binary):
    result = subprocess.run(
        [binary, TEST, "--exact", "--ignored", "--nocapture", "--test-threads=1"],
        capture_output=True,
        text=True,
    )
    if result.returncode:
        raise RuntimeError(
            f"{binary} exited with {result.returncode}\n{result.stdout}\n{result.stderr}"
        )
    samples = []
    for line in result.stdout.splitlines():
        marker = line.find("hook_sample,")
        if marker >= 0:
            _, case, lane, nanoseconds = line[marker:].split(",")
            samples.append((case, lane, float(nanoseconds)))
    if not samples:
        raise ValueError(f"{binary} produced no benchmark samples")
    return samples


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=lambda path: str(Path(path).resolve()))
    parser.add_argument("candidate", type=lambda path: str(Path(path).resolve()))
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--out", default="hook-runtime-samples.csv")
    args = parser.parse_args()
    if args.rounds < 2:
        parser.error("at least two rounds are needed to alternate the execution order")
    variants = [("baseline", args.baseline), ("candidate", args.candidate)]
    batches = defaultdict(lambda: defaultdict(list))
    expected = None
    with open(args.out, "w", newline="") as output:
        writer = csv.writer(output)
        writer.writerow(["round", "variant", "case", "lane", "ns"])
        for round_number in range(args.rounds):
            order = variants if round_number % 2 == 0 else reversed(variants)
            for variant, binary in order:
                observations = collect(binary)
                counts = Counter((case, lane) for case, lane, _ in observations)
                if expected is None:
                    expected = counts
                elif counts != expected:
                    raise ValueError(f"sample mismatch in round {round_number + 1}: {variant}")
                for case, lane, ns in observations:
                    batches[(case, lane)][variant].append(ns)
                    writer.writerow([round_number + 1, variant, case, lane, ns])

    print("| Case | Operation | n per variant | Baseline P50 / P95 [min–max] (ns) | Candidate P50 / P95 [min–max] (ns) | Baseline / candidate P50 / P95 |")
    print("|---|---|---:|---:|---:|---:|")
    for (case, lane), samples in sorted(batches.items()):
        baseline, candidate = samples["baseline"], samples["candidate"]
        before = statistics.median(baseline), percentile(baseline, 0.95)
        after = statistics.median(candidate), percentile(candidate, 0.95)
        print(
            f"| {case} | {lane} | {len(baseline)} | "
            f"{before[0]:.1f} / {before[1]:.1f} [{min(baseline):.1f}–{max(baseline):.1f}] | "
            f"{after[0]:.1f} / {after[1]:.1f} [{min(candidate):.1f}–{max(candidate):.1f}] | "
            f"{before[0] / after[0]:.2f}× / {before[1] / after[1]:.2f}× |"
        )


if __name__ == "__main__":
    main()
