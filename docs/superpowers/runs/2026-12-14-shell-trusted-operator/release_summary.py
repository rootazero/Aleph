"""Recompute paired Gateway timings only after verifying order and build identities."""
import argparse
import json
import re
from pathlib import Path

from gateway_timings import LOADS, METRICS, distribution, require

SIDES = ('base', 'candidate')
OBJECTS = ('commit', 'tree', 'blob', 'tag', 'missing')


def extract(root):
    builds = dict(line.split() for line in (root / 'builds.txt').read_text().splitlines())
    require(builds['base'] != builds['candidate'], 'identical Gateway binaries')
    result = {'builds': builds, 'trials': {}, 'rss_bytes': {}, 'cold_ready_ms': {}}
    for mode in ('whole', 'streaming', 'input'):
        run = json.loads((root / mode / 'compare.json').read_text())
        require(run['status'] == 'complete' and run['count'] == 30 and run['warmups'] == 5
                and run['streaming'] is (mode == 'streaming'), 'incomplete or wrong workload')
        if 'runner' in builds:
            require(builds['runner'] == run['runner_sha256'], 'different runner')
        builds['runner'] = run['runner_sha256']
        rss, = re.findall(r'(\d+) +maximum resident set size', (root / f'{mode}.log').read_text())
        result['rss_bytes'][mode] = int(rss)
        for side in SIDES:
            data = run[side]
            require(data['provider_sha256'] == builds['provider'] and data['server_sha256'] == builds[side],
                    'different binary')
            require(len(data['samples']) == (35 if mode == 'input' else 70), 'wrong sample count')
            if mode != 'input':
                result['cold_ready_ms'][f'{mode}/{side}'] = data['gateway_cold_ready_ms']
        order = []
        for i in range(35):
            for j, load in enumerate(('git',) if mode == 'input' else LOADS):
                trial = i if mode == 'input' else f'shell-qa-{i:04d}-{load}'
                for side in (SIDES if i % 2 else reversed(SIDES)):
                    order.append([side, trial])
                    row = run[side]['samples'][i if mode == 'input' else 2*i+j]
                    require(row['trial'] == trial and row['warmup'] is (i < 5), 'wrong trial')
                    if mode == 'input':
                        require(row['object_type'] == OBJECTS[i % len(OBJECTS)], 'wrong Git object')
                        metrics = ('input_ms',)
                    else:
                        require(row['workload'] == load, 'wrong output mode')
                        metrics = METRICS
                    for metric in metrics:
                        samples = result['trials'].setdefault(f'{mode}/{load}/{metric}', {})
                        samples.setdefault(side, []).append(row[metric])
        require(run['order'] == order, 'non-alternating trials')
    return result


def timings(data):
    require(len(data['trials']) == 13, 'incomplete release metrics')
    for metric, sides in data['trials'].items():
        yield metric, [distribution(sides[side][5:]) for side in SIDES]


def markdown(data):
    for metric, pair in timings(data):
        cells = [f'{p50:.3f} / {p95:.3f}' for p50, p95 in pair]
        yield f'| `{metric}` | {cells[0]} | {cells[1]} |'


def check_report(data, path):
    lines = path.read_text().splitlines()
    actual = [line for line in lines if line.startswith(('| `whole/', '| `streaming/', '| `input/'))]
    require(actual == list(markdown(data)), 'release report differs from measured pairs')


def summarize(data):
    for metric, pair in timings(data):
        print(metric, *pair)
    print('Cold ready (ms)', data['cold_ready_ms'])
    print('Peak RSS (bytes)', data['rss_bytes'])


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    source = parser.add_mutually_exclusive_group()
    source.add_argument('--capture-root', type=Path)
    source.add_argument('--samples', type=Path, default=Path(__file__).with_name('release-timings.json'))
    parser.add_argument('--out', type=Path)
    parser.add_argument('--markdown', action='store_true')
    parser.add_argument('--check-report', type=Path)
    args = parser.parse_args()
    data = extract(args.capture_root) if args.capture_root else json.loads(args.samples.read_text())
    if args.check_report:
        check_report(data, args.check_report)
    if args.markdown:
        print(*markdown(data), sep='\n')
    else:
        summarize(data)
    if args.out:
        with args.out.open('x') as out:
            json.dump(data, out, allow_nan=False, separators=(',', ':'))
            out.write('\n')
