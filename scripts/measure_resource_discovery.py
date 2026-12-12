#!/usr/bin/env python3
"""Alternate prebuilt Aleph lib tests. All raw durations are nanoseconds."""

import argparse
import math
import os
from pathlib import Path
import re
import statistics
import subprocess


def delta_samples(text, path, candidate):
    expected = {(str(size), mode, str(i)) for size in (1, 100, 1000)
                for mode in ('noop', 'single', 'all', 'concurrent') for i in range(35)}
    groups = {}
    for line in re.findall(r'DELTA,[\w,]+', text):
        _, size, mode, index, duration, read, builds, revisions, events, errors = line.split(',')
        key = size, mode, index
        if key not in expected:
            raise ValueError(f'{path}: invalid provider sample {key}')
        expected.remove(key)
        changes = int(size) if mode == 'all' else int(mode != 'noop')
        if int(errors) or (candidate and (int(builds), int(revisions), int(events)) !=
                           (changes, changes, int(changes > 0))):
            raise ValueError(f'{path}: unexpected provider turnover {line}')
        if int(index) < 5:
            continue
        metrics = dict(update=int(duration), builds=int(builds), revisions=int(revisions),
                       events=int(events), errors=int(errors))
        if mode == 'concurrent':
            metrics['three_reads'] = int(read)
        for metric, value in metrics.items():
            groups.setdefault(f'providers/{size}/{mode}/{metric}', []).append(value)
    if expected:
        raise ValueError(f'{path}: missing {len(expected)} provider samples')
    return groups


def samples(path, providers=False, candidate=False):
    result = {}

    def add(key, value):
        result.setdefault(key, []).append(int(value))

    text = path.read_text()
    if 'STAGE,' in text or not text.rstrip().endswith('PROBES_OK'):
        raise ValueError(f'{path}: incomplete or instrumented run')
    expected = {('RESOURCE', str(n)) for n in (1, 2, 100, 1000)}
    cases = ('dense', 'sparse', 'empty', 'reader', 'reader2', 'during_write', 'channels')
    expected.update(('DISCOVERY', case) for case in cases)
    expected.add(('WRITE',))
    remaining = {(*prefix, str(i)) for prefix in expected for i in range(5, 35)}
    for line in re.findall(r'(?:RESOURCE|DISCOVERY|WRITE),[\w,]+', text):
        kind, *fields = line.split(',')
        key = (kind, *fields[:1 if kind == 'WRITE' else 2])
        if key not in remaining:
            raise ValueError(f'{path}: invalid sample {key}')
        remaining.remove(key)
        if kind == 'RESOURCE':
            size, _, install, replace, describe, withdraw = fields
            for name, ns in zip(('install', 'replace', 'describe', 'withdraw'),
                                (install, replace, describe, withdraw), strict=True):
                add(f'{size}/{name}', ns)
        elif kind == 'DISCOVERY':
            case, _, rows, size, describe, encode = fields
            add(f'{case}/rows', rows)
            add(f'{case}/bytes', size)
            add(f'{case}/describe', describe)
            add(f'{case}/serialize', encode)
        else:
            add('during_write/replace', fields[1])
    if remaining:
        raise ValueError(f'{path}: missing or repeated samples')
    if providers:
        result.update(delta_samples(text, path, candidate))
    return result


def summarize(groups):
    merged = sorted(value for group in groups for value in group)
    medians = [statistics.median(group) for group in groups]
    return (statistics.median(merged), merged[math.ceil(len(merged) * .95) - 1],
            min(medians), max(medians))


def compare(pairs):
    print('metric,a50,a95,a_min50,a_max50,b50,b95,b_min50,b_max50,a50_over_b50,faster_pairs')
    for name in sorted(pairs[0]['a']):
        a, b = [[pair[arm][name] for pair in pairs] for arm in 'ab']
        if name == 'during_write/bytes':
            if [set(g) for g in a] != [set(g) for g in b]:
                raise ValueError(f'{name}: different response sizes across revisions')
        elif name.endswith(('/bytes', '/rows')) and a != b:
            raise ValueError(f'{name} differs between arms')
        old, new = summarize(a), summarize(b)
        faster = sum(statistics.median(x) > statistics.median(y) for x, y in zip(a, b, strict=True))
        print(name, *old, *new, round(old[0] / new[0], 4) if new[0] else '', faster, sep=',')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=Path)
    parser.add_argument('--binaries', nargs=2, type=Path, metavar=('BASE', 'CANDIDATE'))
    parser.add_argument('--pairs', type=int, default=5)
    parser.add_argument('--providers', action='store_true', help='Include the Search delta matrix')
    args = parser.parse_args()
    probes = ['resource_timings', 'discovery_matrix']
    if args.providers:
        probes.append('provider_delta_matrix')
    if args.pairs < 5:
        parser.error('use at least five pairs')
    if args.binaries:
        args.directory.mkdir(parents=True, exist_ok=False)
    pairs = []
    for index in range(args.pairs):
        pair = {}
        for arm in ('ab' if index % 2 == 0 else 'ba'):
            path = args.directory / f'{index + 1}-{arm}.log'
            if args.binaries:
                binary = args.binaries['ab'.index(arm)].resolve(strict=True)
                with path.open('x+') as log:
                    subprocess.run([binary, *probes, '--ignored',
                                    '--nocapture', '--test-threads=1'], stdout=log,
                                   stderr=subprocess.STDOUT, check=True,
                                   env={**os.environ, 'RUST_MIN_STACK': '33554432'})
                    log.seek(0)
                    output = log.read()
                    if f'test result: ok. {len(probes)} passed;' not in output:
                        raise ValueError(f'{path}: expected {len(probes)} ignored probes to pass')
                    log.write('\nPROBES_OK\n')
            pair[arm] = samples(path, args.providers, arm == 'b')
        pairs.append(pair)
    compare(pairs)


if __name__ == '__main__':
    main()
