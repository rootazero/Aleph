"""Compare matched native captures named VERSION-SCENE-{noise,first,repeat}-NN[-a|-b]."""
import argparse
from collections import defaultdict
import json
from pathlib import Path
import re
from statistics import median

from motion_score import assess, resources


NAME = re.compile(r'([^-]+)-([^-]+)-(noise|first|repeat)-(\d+)(?:-[ab])?')


def read_run(path):
    version, scenario, group, pair = NAME.fullmatch(path.name).groups()
    report = json.loads((path / 'report.json').read_text())
    if not report['complete'] or report['version'] != version or report['scenario'] != scenario:
        raise ValueError(f'Incomplete or mislabeled capture {path}')
    if scenario != 'cancel' and report['reply_sha256'] != report['expected_sha256']:
        raise ValueError(f'Wrong reply {path}')
    events = [json.loads(line) for line in (path / 'events.jsonl').read_text().splitlines()]
    times = {e['event']: e['ms'] for e in events}
    duration = (times['tail_end'] - times['tail_start']) / 1000
    tail = report.get('tail_seconds', round(duration))
    if abs(duration - tail) > 0.1:
        raise ValueError(f'Unexpected sampling tail {path}')
    restarts = [e['core_pid'] for e in events if e['event'] == 'restart']
    window = next((e['window'] for e in events if e['event'] == 'ready'), {})
    digest = (report['input_sha256'], report['reply_sha256'], report['capture_fps_limit'], tail,
              report.get('speed', 100), window.get('width'), window.get('height'))
    samples = [json.loads(line) for line in (path / 'resources.jsonl').read_text().splitlines()]
    metrics = {f'{role}.{key}': value for role, values in resources(samples, restarts).items() for key, value in values.items()}
    if 'provider_end' in times and 'marker' in times:
        metrics['marker_ms'] = times['marker'] - times['provider_end']
    for phase, start, stop in [('active', 'provider_request', 'marker'), ('idle', 'tail_start', 'tail_end')]:
        if start not in times or stop not in times:
            continue
        subset = [s for s in samples if times[start] < s['ms'] < times[stop]]
        # Do not extrapolate through a process restart or undersampled short tail.
        for role in {s['role'] for s in subset}:
            rows = [s for s in subset if s['role'] == role]
            if len(rows) >= 2 and rows[0].get('pid') == rows[-1].get('pid'):
                metrics[f'{role}.{phase}'] = resources(rows)[role]['cpu_percent']
    return dict(version=version, scenario=scenario, group=group, pair=int(pair), digest=digest, metrics=metrics)


def compare(rows):
    scenes = defaultdict(list)
    for row in rows:
        scenes[row['scenario']].append(row)
    output = {}
    for scene, runs in scenes.items():
        output[scene] = {}
        digests = [r['digest'] for r in runs]
        if len(set(digests)) != 1:
            raise ValueError(f'Incompatible workload or capture settings for {scene}')
        for version in sorted({r['version'] for r in runs} - {'V0'}):
            result = output[scene][version] = {}
            for metric in sorted({key for r in runs for key in r['metrics']}):
                groups = defaultdict(lambda: defaultdict(list))
                for r in runs:
                    if r['version'] in ('V0', version) and metric in r['metrics']:
                        groups[r['group'], r['pair']][r['version']].append(r['metrics'][metric])
                deltas = defaultdict(list)
                for (group, _), values in sorted(groups.items()):
                    base = values['V0']
                    if group == 'noise' and len(base) == 2 and not values[version]:
                        deltas[group].append(abs(base[1] - base[0]))
                    elif group != 'noise' and len(base) == len(values[version]) == 1:
                        deltas[group].append(values[version][0] - base[0])
                noise = deltas['noise']
                pairs = [deltas['first'], deltas['repeat']]
                entry = result[metric] = dict(decision='incomplete', differences=deltas)
                if min(map(len, [noise, *pairs])) >= 5:
                    resolution = 1 if metric.endswith('_bytes') else 0.001
                    entry.update(decision=assess(noise, pairs, digests, resolution),
                                 median_delta=list(map(median, pairs)), bound=max(resolution, max(noise)))
    return output


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('command', choices=['compare'])
    parser.add_argument('root', type=Path)
    args = parser.parse_args()
    captures = [read_run(p) for p in args.root.iterdir() if p.is_dir() and NAME.fullmatch(p.name)]
    if not captures:
        parser.error('No matched capture directories')
    print(json.dumps(compare(captures), indent=2))
