#!/usr/bin/env python3
"""Alternate prebuilt Aleph lib tests. All raw durations are nanoseconds."""

import argparse
import math
import os
import re
import subprocess
from pathlib import Path


def probe_environment(root: Path) -> dict[str, str]:
    env = {k: os.environ[k] for k in ('PATH', 'LD_LIBRARY_PATH', 'RUSTUP_TOOLCHAIN',
                                      'SYSTEMROOT', 'LANG') if k in os.environ}
    env['RUST_MIN_STACK'] = '33554432'
    for tool in ('CARGO', 'RUSTUP'):
        key = f'{tool}_HOME'
        env[key] = os.environ.get(key, str(Path.home() / f'.{tool.lower()}'))
    root = root.resolve()
    root.mkdir(mode=0o700)
    env['HOME'] = str(root)
    for key in ('TMPDIR', 'ALEPH_HOME', 'XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'XDG_CACHE_HOME'):
        directory = root / key.lower()
        directory.mkdir(mode=0o700)
        env[key] = str(directory)
    env['TMP'] = env['TEMP'] = env['TMPDIR']
    return env


def delta_samples(text: str, path: Path) -> dict[str, list[int]]:
    expected = {(str(size), mode, str(i)) for size in (1, 100, 1000)
                for mode in ('noop', 'single', 'all', 'concurrent') for i in range(35)}
    expected.update((str(size), 'route', str(i)) for size in (2, 100, 1000) for i in range(35))
    groups = {}
    for line in re.findall(r'DELTA,[\w,]+', text):
        (_, size, mode, index, duration, read, turnover, revisions, events,
         errors, route_changes, release) = line.split(',')
        key = size, mode, index
        if key not in expected:
            raise ValueError(f'{path}: invalid provider sample {key}')
        expected.remove(key)
        if int(route_changes) != int(mode == 'route'):
            raise ValueError(f'{path}: unexpected route change {line}')
        changes = int(size) if mode == 'all' else int(mode in ('single', 'concurrent'))
        if int(errors) or (int(turnover), int(revisions), int(events)) != (
                changes, changes, int(changes > 0)):
            raise ValueError(f'{path}: unexpected provider turnover {line}')
        if int(index) < 5:
            continue
        metrics = {'update': int(duration), 'turnover': int(turnover), 'revisions': int(revisions),
                   'events': int(events), 'errors': int(errors), 'release': int(release),
                   'update_and_release': int(duration) + int(release), 'route_changes': int(route_changes)}
        if mode == 'concurrent':
            metrics['three_reads'] = int(read)
        for metric, value in metrics.items():
            groups.setdefault(f'providers/{size}/{mode}/{metric}', []).append(value)
    if expected:
        raise ValueError(f'{path}: missing {len(expected)} provider samples')
    return groups


def samples(path: Path, providers: bool = False) -> dict[str, list[int]]:
    result = {}

    def add(key, value):
        result.setdefault(key, []).append(int(value))

    text = path.read_text()
    if 'STAGE,' in text or not text.rstrip().endswith('PROBES_OK'):
        raise ValueError(f'{path}: incomplete or instrumented run')
    expected = {('RESOURCE', str(n)) for n in (1, 2, 100, 1000)}
    cases = ['dense', 'reader', 'reader2', 'during_write']
    for case in ('true_empty', 'sparse', 'empty', 'channels'):
        cases.extend([case, f'{case}_reader', f'{case}_reader2'])
        if case != 'true_empty':
            cases.append(f'{case}_during_write')
            expected.add(('WRITE', case))
    expected.update(('DISCOVERY', case) for case in cases)
    expected.update(('WIRE', case) for case in cases if not case.endswith('during_write'))
    expected.add(('WRITE',))
    remaining = {(*prefix, str(i)) for prefix in expected for i in range(5, 35)}
    for line in re.findall(r'(?:RESOURCE|DISCOVERY|WRITE|WIRE),[\w,]+', text):
        kind, *fields = line.split(',')
        key = (kind, *(fields[:-1] if kind == 'WRITE' else fields[:2]))
        if key not in remaining:
            raise ValueError(f'{path}: invalid sample {key}')
        remaining.remove(key)
        if kind == 'RESOURCE':
            size, _, install, replace, describe, withdraw = fields
            for name, ns in zip(('install', 'replace', 'describe', 'withdraw'),
                                (install, replace, describe, withdraw), strict=True):
                add(f'{size}/{name}', ns)
        elif kind == 'WIRE':
            case, _, digest = fields
            add(f'{case}/wire', int(digest, 16))
        elif kind == 'DISCOVERY':
            case, _, rows, size, describe, encode = fields
            add(f'{case}/rows', rows)
            add(f'{case}/bytes', size)
            add(f'{case}/describe', describe)
            add(f'{case}/serialize', encode)
        else:
            prefix = f'{fields[0]}_' if len(fields) == 3 else ''
            add(f'{prefix}during_write/replace', fields[-1])
    if remaining:
        raise ValueError(f'{path}: missing or repeated samples')
    if providers:
        result.update(delta_samples(text, path))
    return result


def quantile_ns(values: list[int], q: float) -> int:
    return sorted(values)[math.ceil(q * len(values)) - 1]


def summarize(groups):
    merged = [value for group in groups for value in group]
    medians = [quantile_ns(group, .5) for group in groups]
    return (*(quantile_ns(merged, q) for q in (.5, .95, .99)), min(medians), max(medians),
            '|'.join(map(str, medians)))


def rate(groups):
    # Service rate within timed sections, excluding gaps and setup between samples.
    duration = sum(map(sum, groups))
    return round(1e9 * sum(map(len, groups)) / duration, 3) if duration else None


def compare(pairs):
    for name in pairs[0]['a']:
        if name.endswith('/wire') and any(p['a'][name] != p['b'][name] for p in pairs):
            raise ValueError(f'{name} differs between arms')
    print('metric,a50,a95,a99,a_min50,a_max50,a_pairs,b50,b95,b99,b_min50,b_max50,b_pairs,a50_over_b50,faster_pairs,a_sections_s,b_sections_s')
    for name in sorted(pairs[0]['a']):
        if name.endswith('/wire'):
            continue
        a, b = [[pair[arm][name] for pair in pairs] for arm in 'ab']
        if name.endswith('during_write/bytes'):
            if [set(g) for g in a] != [set(g) for g in b]:
                raise ValueError(f'{name}: different response sizes across revisions')
        elif name.endswith(('/bytes', '/rows')) and a != b:
            raise ValueError(f'{name} differs between arms')
        old, new = summarize(a), summarize(b)
        faster = sum(quantile_ns(x, .5) > quantile_ns(y, .5) for x, y in zip(a, b, strict=True))
        timing = name.endswith(('/install', '/replace', '/describe', '/withdraw', '/serialize',
                                '/update', '/release', '/update_and_release', '/three_reads'))
        rates = (rate(a), rate(b)) if timing else ('', '')
        print(name, *old, *new, round(old[0] / new[0], 4) if new[0] else '', faster, *rates, sep=',')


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
                                   env=probe_environment(path.with_suffix('.home')))
                    log.seek(0)
                    output = log.read()
                    if f'test result: ok. {len(probes)} passed;' not in output:
                        raise ValueError(f'{path}: expected {len(probes)} ignored probes to pass')
                    log.write('\nPROBES_OK\n')
            pair[arm] = samples(path, args.providers)
        pairs.append(pair)
    compare(pairs)


if __name__ == '__main__':
    main()
