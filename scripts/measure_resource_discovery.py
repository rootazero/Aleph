#!/usr/bin/env python3
"""Alternate prebuilt Aleph probes and replay nanosecond logs."""

import argparse
import hashlib
import math
import os
from pathlib import Path
import re
import statistics
import subprocess
import sys
import time


CASES = {'dense': 1000, 'sparse': 10, 'empty': 0, 'reader': 1000,
         'reader2': 1000, 'during_write': 1000, 'channels': 128}
SAMPLES = range(5, 35)


def samples(path, mounted=False, *, legacy=False):
    return parse_matrix(path, path.read_text(), mounted, diagnostic=False, legacy=legacy)


def validate_wire_sizes(observations):
    """One revision number per owned row, identical payload otherwise."""
    normalized = set()
    for revision, size in observations:
        if revision <= 0 or size <= 0:
            raise ValueError('invalid revision or response bytes')
        normalized.add(size - 1000 * len(str(revision)))
    if len(normalized) != 1:
        raise ValueError('inconsistent bytes for observed revision')


def parse_matrix(path, text, mounted, diagnostic, *, legacy=False):
    result = {}
    expected_passes = 1 if mounted or diagnostic else 2
    summary = rf'^test result: ok\. {expected_passes} passed; 0 failed;'
    summary += r'(?: 0 ignored; 0 measured; \d+ filtered out; finished in [\d.]+s)?$'
    if (re.search(r'FAILED|panicked at|CONTROL,', text)
            or (not diagnostic and re.search(r'(?:STAGE|WRITER|LOCK|SPAN),', text))
            or not text.rstrip().endswith('PROBES_OK') or text.count('PROBES_OK') != 1
            or text.count('test result:') != 1 or not re.search(summary, text, re.MULTILINE)):
        raise ValueError(f'{path}: incomplete, failed or instrumented run')
    expected = {('DISCOVERY', case) for case in CASES if not mounted or case != 'channels'}
    if not mounted and not diagnostic:
        expected.update(('RESOURCE', str(n)) for n in (1, 2, 100, 1000))
    expected.add(('WRITE',))
    records = {(*prefix, str(i)): None for prefix in sorted(expected) for i in SAMPLES}

    def add(key, value):
        result.setdefault(key, []).append(int(value))

    for line in re.findall(r'(?:RESOURCE|DISCOVERY|WRITE),[^\r\n]+', text):
        kind, *fields = line.split(',')
        key = (kind, *fields[:1 if kind == 'WRITE' else 2])
        if key not in records or records[key] is not None:
            raise ValueError(f'{path}: invalid sample {key}')
        records[key] = fields

    # Each case was indexed in sample order, including concurrently emitted rows.
    for key, fields in records.items():
        if fields is None:
            raise ValueError(f'{path}: missing sample {key}')
        kind = key[0]
        if kind == 'RESOURCE':
            size, _, install, replace, describe, withdraw = fields
            for name, ns in zip(('install', 'replace', 'describe', 'withdraw'),
                                (install, replace, describe, withdraw), strict=True):
                add(f'{size}/{name}', ns)
        elif kind == 'DISCOVERY':
            case, _, rows, size, describe, encode = fields
            count = CASES[case]
            if int(rows) != count + (4 if mounted and count == 1000 else 0) or int(size) <= 0:
                raise ValueError(f'{path}: unexpected output {kind},{",".join(fields)}')
            add(f'{case}/rows', rows)
            add(f'{case}/bytes', size)
            add(f'{case}/describe', describe)
            add(f'{case}/serialize', encode)
        else:
            _, duration = fields
            add('during_write/replace', duration)
    if any(min(v) < 0 for v in result.values()):
        raise ValueError(f'{path}: missing samples or invalid durations')
    if 'RACE,' in text:
        races = {}
        for line in re.findall(r'RACE,[^\r\n]+', text):
            case, sample, observed, committed, window = line.split(',')[1:]
            key = case, int(sample)
            if key in races:
                raise ValueError(f'{path}: duplicate race {key}')
            races[key] = tuple(map(int, (observed, committed, window)))
        if races.keys() != {(c, i) for c in ('reader', 'during_write') for i in SAMPLES}:
            raise ValueError(f'{path}: missing or unexpected races')
        initial = races['reader', SAMPLES.start][1]
        observations = []
        for index, i in enumerate(SAMPLES):
            for case in ('dense', 'reader', 'reader2'):
                observations.append((initial, result[f'{case}/bytes'][index]))
            for case in ('reader', 'during_write'):
                observed, committed, window = races[case, i]
                write = case == 'during_write'
                other = result['during_write/replace' if write else 'reader2/describe'][index]
                if (committed != initial + (i + 1 if write else 0)
                        or committed - observed not in ((0, 1) if write else (0,))
                        or window <= 0 or window < max(result[f'{case}/describe'][index], other)):
                    raise ValueError(f'{path}: impossible revision or window {case} {i}')
                add(f'{case}/window', window)
                if write:
                    observations.append((observed, result[f'{case}/bytes'][index]))
                    add('during_write/observed_revision', observed)
                    add('during_write/committed_revision', committed)
                    add('during_write/old_count', committed - observed)
        validate_wire_sizes(observations)
    elif not legacy:
        raise ValueError(f'{path}: missing race records')
    # Legacy logs only bound the change in width.
    for key, values in result.items():
        if key.endswith('/bytes'):
            allowed = {min(values)}
            if key == 'during_write/bytes':
                allowed.add(min(values) + 1000)
            if set(values) - allowed:
                raise ValueError(f'{path}: inconsistent wire size {key}')
    costs = re.findall(r'COST,(\w+),(\d+)\s*$', text, re.MULTILINE)
    fields = {name for name, _ in costs}
    if (len(fields) != len(costs) or len(costs) != text.count('COST,')
            or fields not in (set(), {'wall_ns'}, {'wall_ns', 'cpu_ns', 'rss_bytes'})):
        raise ValueError(f'{path}: invalid process metrics')
    for field, value in costs:
        add(field, value)
    return result


def quantile(values, percent):
    if percent == 50:
        return statistics.median(values)
    return sorted(values)[math.ceil(len(values) * percent / 100) - 1]


def compare(pairs, diagnostic=False):
    print('metric,q,n,a,a_min,a_max,b,b_min,b_max,a_over_b,faster_pairs,a_over_2ms,b_over_2ms,a_sum,b_sum,'
          'a_round_median,b_round_median,ties,a_reads_s,b_reads_s,a_writes_s,b_writes_s')
    names = pairs[0]['a'].keys()
    if any(run.keys() != names for pair in pairs for run in pair.values()):
        raise ValueError('inconsistent metrics')
    for name in sorted(names):
        a, b = [[pair[arm][name] for pair in pairs] for arm in 'ab']
        if name == 'during_write/bytes':
            if 'during_write/observed_revision' in names:
                validate_wire_sizes((revision, size) for pair in pairs for run in pair.values()
                                    for revision, size in zip(run['during_write/observed_revision'],
                                                              run[name], strict=True))
            elif [set(g) for g in a] != [set(g) for g in b]:
                raise ValueError(f'{name}: different response sizes across revisions')
        elif name.endswith(('/bytes', '/rows', '/committed_revision')) and a != b:
            raise ValueError(f'{name} differs between arms')
        if diagnostic and name.endswith(('/bytes', '/rows')):
            continue  # Keep the diagnostic CSV schema stable after validating wire sizes.
        pooled = [[v for group in arm for v in group] for arm in (a, b)]
        timing = not name.endswith(('/bytes', '/rows', '_bytes', '_count', '_hits', '_revision'))
        tails = [sum(v > 2_000_000 for v in arm) if timing else '' for arm in pooled]
        rates = [''] * 4
        if name in ('reader/window', 'during_write/window'):
            windows = [1e9 * len(values) / sum(values) for values in pooled]
            rates = ([2 * n for n in windows] + ['', ''] if name == 'reader/window'
                     else windows + windows)
        for q in (50, 95, 99):
            old, new = [quantile(arm, q) for arm in pooled]
            x, y = [[quantile(group, q) for group in arm] for arm in (a, b)]
            faster = sum(u > v for u, v in zip(x, y, strict=True))
            ties = sum(u == v for u, v in zip(x, y, strict=True))
            print(name, q, len(pooled[0]), old, min(x), max(x), new, min(y), max(y),
                  round(old / new, 5) if new else '', faster, *tails, *map(sum, pooled),
                  statistics.median(x), statistics.median(y), ties, *rates, sep=',')


def run(binary, path, mounted, diagnostic=False):
    tests = ['mounted_contention'] if mounted else ['discovery_matrix']
    if not mounted and not diagnostic:
        tests.append('resource_timings')
    with path.open('x+') as log:
        started = time.monotonic_ns()
        process = subprocess.Popen([binary, *tests, '--ignored', '--nocapture', '--test-threads=1'],
                                   stdout=log, stderr=subprocess.STDOUT,
                                   env={**os.environ, 'RUST_MIN_STACK': '33554432'})
        if hasattr(os, 'wait4'):
            _, status, usage = os.wait4(process.pid, 0)
            process.returncode = os.waitstatus_to_exitcode(status)
            rss = usage.ru_maxrss * (1 if sys.platform == 'darwin' else 1024)
            cpu = round((usage.ru_utime + usage.ru_stime) * 1e9)
            log.write(f'\nCOST,cpu_ns,{cpu}\nCOST,rss_bytes,{rss}\n')
        if process.wait():
            raise ValueError(f'{path}: nonzero exit {process.returncode}')
        log.write(f'\nCOST,wall_ns,{time.monotonic_ns()-started}\n')
        log.write('PROBES_OK\n')


def alternate(args, parse, diagnostic=False):
    if args.binaries:
        args.directory.mkdir(parents=True, exist_ok=False)
    pairs = []
    seen = {}
    for index in range(args.pairs):
        pair = {}
        for arm in ('ab' if index % 2 == 0 else 'ba'):
            path = args.directory / f'{index + 1}-{arm}.log'
            if args.binaries:
                binary = args.binaries['ab'.index(arm)].resolve(strict=True)
                run(binary, path, args.mounted, diagnostic)
            records = re.findall(rb'(?:DISCOVERY|WRITE|RESOURCE),[^\r\n]+', path.read_bytes())
            signature = hashlib.sha256(b'\n'.join(sorted(row.strip() for row in records))).digest()
            if signature in seen:
                raise ValueError(f'{path}: duplicate run of {seen[signature]}')
            seen[signature] = path
            pair[arm] = parse(path, args.mounted, legacy=args.legacy and not args.binaries)
        pairs.append(pair)
    compare(pairs, diagnostic=diagnostic)


def arguments(description):
    parser = argparse.ArgumentParser(description=description)
    parser.add_argument('directory', type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--legacy', action='store_true', help='replay historical logs without RACE records')
    mode.add_argument('--binaries', nargs=2, type=Path, metavar=('BASE', 'CANDIDATE'))
    parser.add_argument('--pairs', type=int, default=5)
    parser.add_argument('--mounted', action='store_true')
    args = parser.parse_args()
    if args.pairs < 5:
        parser.error('use at least five pairs')
    return args


if __name__ == '__main__':
    alternate(arguments(__doc__), samples)
