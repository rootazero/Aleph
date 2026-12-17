"""Alternate two Core test binaries on identical manifest fixtures."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import statistics
import subprocess

from plugins.bench_ingestion import digest, plant, LAYOUTS

TEST = "extension::manifest::bench::measure_ingestion"


def sample(binary, root, expected, count):
    proc = subprocess.run(
        [binary, "--exact", TEST, "--ignored", "--nocapture"],
        env=dict(os.environ, ALEPH_PLUGIN_BENCH_ROOT=str(root)),
        capture_output=True,
        text=True,
        check=True,
    )
    if "1 passed; 0 failed; 0 ignored" not in proc.stdout or digest(root) != expected:
        raise ValueError("probe did not run exactly once or altered the corpus")
    (row,) = [
        json.loads(line.split("=", 1)[1])
        for line in proc.stdout.splitlines()
        if line.startswith("plugin_ingestion_sample=")
    ]
    if row["package_count"] != count:
        raise ValueError("wrong package count")
    return row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("control", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    args.output.mkdir(mode=0o700)
    binaries = {"A": args.control.resolve(), "B": args.candidate.resolve()}
    summary = {}
    for label, binary in binaries.items():
        with binary.open("rb") as src:
            summary[label] = hashlib.file_digest(src, "sha256").hexdigest()
    with (args.output / "samples.jsonl").open("x") as log:
        for copies in (1, 8):
            count = copies * len(LAYOUTS)
            root = args.output.resolve() / str(count)
            plant(root, copies)
            fingerprint = digest(root)
            pairs = []
            for index in range(17):
                pair = {}
                for label in "BA" if index % 2 else "AB":
                    row = sample(binaries[label], root, fingerprint, count)
                    print(
                        json.dumps(
                            dict(row, arm=label, pair=index, corpus=fingerprint)
                        ),
                        file=log,
                        flush=True,
                    )
                    pair[label] = row["warm"]["elapsed_ns"]
                if index:
                    pairs.append(pair)
            summary[count] = {
                label: statistics.median(p[label] for p in pairs) for label in binaries
            }
            summary[count]["paired_delta_ns"] = statistics.median(
                p["B"] - p["A"] for p in pairs
            )
    print(json.dumps(summary, indent=2))


if __name__ == "__main__":
    main()
