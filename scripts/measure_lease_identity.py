#!/usr/bin/env python3
"""Compare lease_sampling_probe executables linked to the two server builds."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess

from measure_resource_discovery_pass3 import probe_environment, quantile_ns, rate, summarize


def check_row(side, phase, index, line):
    duration, published, outcome, a, b = line.split()
    if int(published) < 0 or (phase == 'rotate') != (int(published) > 0):
        raise ValueError(f'invalid publication timing for {phase}')
    expected = ('A', 1, 0)
    if phase == 'denied' or (phase == 'rotate' and side == 'base'):
        expected = ('denied', 0, 0)
    elif phase == 'rotate' and index % 2 == 0:
        expected = ('B', 0, 1)
    actual = (outcome, int(a), int(b))
    if actual != expected or int(duration) <= 0:
        raise ValueError(f'{side}/{phase}/{index} expected {expected}, got {line}')
    return dict(elapsed_ns=int(duration), publish_ns=int(published),
                total_ns=int(duration) + int(published), outcome=outcome, calls_a=int(a), calls_b=int(b))


def measure_groups(groups):
    p50, p95, _, low, high, medians = summarize(groups)
    return dict(p50=p50, p95=p95, min_p50=low, max_p50=high, pair_p50=medians,
                pair_p95='|'.join(str(quantile_ns(group, .95)) for group in groups),
                operations_per_second=rate(groups))


def run(args):
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    sides = ('base', 'head')
    binaries = dict(zip(sides, args.binaries, strict=True))
    meta = {}
    for side, rev in zip(sides, args.revisions, strict=True):
        path = binaries[side].resolve(strict=True)
        with path.open('rb') as stream:
            digest = hashlib.file_digest(stream, 'sha256').hexdigest()
        meta[side] = dict(path=str(path), revision=rev, sha256=digest)
    if meta['base']['sha256'] == meta['head']['sha256']:
        raise ValueError('expected distinct fixture builds')
    phases = ('bound', 'resolve', 'stable') if args.profile else ('stable', 'denied', 'rotate')
    metrics = phases if args.profile else (*phases, 'publication', 'publication_and_request')
    groups = {name: {side: [] for side in sides} for name in metrics}
    with (output / 'raw.jsonl').open('x') as raw:
        for pair in range(args.pairs):
            for side in sides[::1 if pair % 2 == 0 else -1]:
                env = probe_environment(output / f'{side}-{pair}')
                for phase in phases:
                    load = os.getloadavg()
                    process = subprocess.run([meta[side]['path'], phase], capture_output=True,
                                             env=env, text=True, timeout=30)
                    (output / f'{side}-{pair}-{phase}.log').write_text(process.stderr)
                    process.check_returncode()
                    lines = process.stdout.splitlines()
                    if len(lines) != 35:
                        raise ValueError(f'{side}/{phase} expected 35 rows, got {len(lines)}')
                    sample = []
                    for index, line in enumerate(lines):
                        row = check_row(side, phase, index, line)
                        record = dict(**meta[side], side=side, pair=pair, phase=phase, load=load,
                                      index=index, warmup=index < 5, **row)
                        print(json.dumps(record), file=raw)
                        if index >= 5:
                            sample.append(row)
                    groups[phase][side].append([r['elapsed_ns'] for r in sample])
                    if phase == 'rotate':
                        groups['publication'][side].append([r['publish_ns'] for r in sample])
                        groups['publication_and_request'][side].append([r['total_ns'] for r in sample])
    result = {}
    for phase, arms in groups.items():
        result[phase] = {}
        for side, values in arms.items():
            denied = phase == 'denied' or (
                phase in ('rotate', 'publication_and_request') and side == 'base')
            result[phase][side] = dict(**measure_groups(values), outcome='denied' if denied else 'success')
        if phase in ('stable', 'denied', 'bound', 'resolve'):
            result[phase]['ratio'] = result[phase]['head']['p50'] / result[phase]['base']['p50']
    summary = json.dumps(result, indent=2)
    (output / 'summary.json').write_text(summary + '\n')
    print(summary)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binaries', nargs=2, type=Path, required=True)
    parser.add_argument('--revisions', nargs=2, required=True)
    parser.add_argument('--pairs', type=int, default=5)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--profile', action='store_true', help='measure components separately')
    options = parser.parse_args()
    if options.pairs < 1:
        parser.error('--pairs must be positive')
    run(options)
