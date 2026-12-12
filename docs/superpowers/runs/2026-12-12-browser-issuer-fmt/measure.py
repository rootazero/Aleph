"""Alternate exact Rust tests and emit verified, unrounded durations in ns."""

import argparse
import csv
import re
import statistics
import subprocess
import sys
from collections import defaultdict
from pathlib import Path


CASES = {
    'core': ('browser::live::issuer::tests::bench_issue', {'issue': 1000, 'deny': 1000}),
    'provider': ('browser::live::tests::bench_reconnect', {'reconnect': 50}),
}


def sample(binary, suite):
    name, expected = CASES[suite]
    result = subprocess.run([binary, '--exact', name, '--nocapture', '--test-threads=1'],
                            text=True, capture_output=True, timeout=90)
    rows = defaultdict(list)
    for kind, ns in re.findall(r'SAMPLE (\w+) (\d+)', result.stdout):
        rows[kind].append(int(ns))
    counts = {kind: len(items) for kind, items in rows.items()}
    if (result.returncode or 'test result: ok. 1 passed; 0 failed;' not in result.stdout
            or counts != expected or any(min(items) <= 0 for items in rows.values())):
        raise RuntimeError(f'{name} failed or incomplete: {counts}\n'
                           f'{result.stdout[-800:]}\n{result.stderr[-800:]}')
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ['base_core', 'new_core', 'base_provider', 'new_provider']:
        parser.add_argument(arg, type=Path)
    args = parser.parse_args()
    summary = defaultdict(list)
    writer = csv.writer(sys.stdout, lineterminator='\n')
    writer.writerow(['round', 'revision', 'case', 'ns'])
    for suite in CASES:
        pair = [(label, getattr(args, f'{label}_{suite}').resolve()) for label in ['base', 'new']]
        if pair[0][1].samefile(pair[1][1]):
            raise ValueError('Expected two independent builds')
        for _, binary in pair:
            sample(binary, suite)
        for index in range(10):
            for label, binary in pair[::1 if index % 2 == 0 else -1]:
                for kind, items in sample(binary, suite).items():
                    writer.writerows((index + 1, label, kind, ns) for ns in items)
                    summary[label, kind].append(items)
    for (label, kind), rounds in summary.items():
        pooled = sorted(ns for items in rounds for ns in items)
        medians = [statistics.median(items) for items in rounds]
        print(label, kind, f'n={len(pooled)}', f'p50={statistics.median(pooled)}',
              f'p95={pooled[len(pooled) * 95 // 100 - 1]}',
              f'round_p50={min(medians)}..{max(medians)}', file=sys.stderr)


if __name__ == '__main__':
    main()
