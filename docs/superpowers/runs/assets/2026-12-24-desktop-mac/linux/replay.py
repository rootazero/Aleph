"""Offline analysis. Set PYTHONPATH to the repository's qa/nsh_s3_chat."""
from base64 import b64decode
from bisect import bisect_left, bisect_right
from collections import Counter
import csv
import json
from pathlib import Path
import sys

import numpy as np
from PIL import Image
import desktop_light as light
import desktop_light_linux as linux
from sidebar_reverse_linux import summarize


SCENE = light.SCENE


def save(path, data):
    path.write_text(json.dumps(data, indent=2, ensure_ascii=False) + '\n')


def stable(path):
    theme = path.name.split('-')[1]
    geo = linux.replay(path, SCENE, theme)
    actual = path / geo['trace']['frames'][geo['trace']['frame']]['file']
    with Image.open(actual) as shot:
        geo['crop'] = [0, 0, *shot.size]
        layout = geo['layout']
        if 'field' in layout and 'send' in layout:
            composer = light.measured_composer(shot.convert('RGB'), geo['scale'], layout['field'], layout['send'])
            if composer:
                layout['composer'] = composer
    result = light.compare_scene(light.ASSETS / SCENE['references'][theme], actual, geo)
    for key in ('overlay', 'diff'):
        if key in result:
            result[key] = str(Path(result[key]).relative_to(path.parent))
    return dict(geometry=geo, result=result)


def layout(path):
    states = {}
    for file in path.glob('*.json'):
        data = json.loads(file.read_text())
        if 'rows' not in data:
            continue
        # A pinned prompt repeats the transcript label under a separate button.
        raw = linux.observations(data, SCENE)
        rows = data['rows']
        duplicates = [i for i, row in enumerate(rows) if row['role'] == 'label' and row['parent'] is not None
                      and rows[row['parent']]['role'] == 'button'
                      and rows[row['parent']]['name'] == '跳到原消息 · ' + row['name']]
        for i in duplicates:
            rows[i]['name'] = ''
        obs = linux.observations(data, SCENE)
        row = obs['layout']
        left, top, w, h = data['rows'][0]['extents']
        labels = {a['name']: [x - 2 * left, y - 2 * top, width, height]
                  for a in data['rows'] if a['name'] and 'extents' in a
                  for x, y, width, height in [a['extents']]}
        name = file.stem
        last = labels.get(SCENE['messages'][-1]['after_map'].split('\n')[-1])
        action = row.get('last_action')
        viewport = row.get('viewport')
        tools = row.get('tools')
        visible = min(sum(viewport[1::2]), tools[1]) if viewport and tools else None
        jump = [s for s in labels if '跳到底部' in s or '回到底部' in s]
        target = [980, 815] if name.startswith(('narrow', 'closed-', 'reopened-')) else [1200, 815]
        if name == 'short':
            target = [1200, 560]
        if name == 'maximized':
            target = [1600, 1000]
        opened = name in ('open', 'narrow', 'wide') or name.startswith('reopened-')
        bottom = bool(last and action and visible and not jump and 0 < sum(last[1::2]) <= sum(action[1::2]) <= visible)
        passed = ([w, h] == target and bool(labels.get('收起工作区')) == opened and
                  bool(labels.get('展开工作区')) != opened and bool(labels.get('隐藏侧栏')) and
                  (bottom if name != 'up' else bool(jump)))
        states[name] = dict(size=[w, h], scale=obs['scale'], duplicate_prompt_rows=duplicates,
                            raw_viewport=raw['layout'].get('viewport'), viewport=viewport,
                            first=labels.get(SCENE['messages'][0]['text']),
                            second=labels.get(SCENE['messages'][2]['text']), last=last, action=action,
                            visible_bottom=visible, jump=jump, opened='收起工作区' in labels,
                            pinned={s: labels[s] for s in labels if s.startswith('跳到原消息')},
                            passed=passed, timestamp=data['monotonic_ns'])
    for mode, baseline in [('closed-', 'closed-01'), ('reopened-', 'narrow')]:
        def coords(s):
            return [s['first'][1], sum(s['last'][1::2]), sum(s['action'][1::2]), s['visible_bottom']]
        for i in range(1, 21):
            current = states[f'{mode}{i:02d}']
            if current['passed']:
                current['passed'] = all(abs(a-b) <= 2 for a, b in zip(coords(current), coords(states[baseline])))
    return dict(sorted(states.items(), key=lambda item: item[1]['timestamp']))


def strips(file):
    starts, widths = [], []
    for line in file.read_text().splitlines():
        start, end, data = line.split()
        if data != '=':
            row = np.frombuffer(b64decode(data), np.uint8).reshape((-1, 4))[:, :3]
            scale = len(row) // 270
            # Rightmost pixel unlike the main pane on the undecorated title row.
            change = np.flatnonzero((row != row[-1]).any(axis=1))
            width = int(change[-1]) / scale if len(change) else 0
        starts.append(int(start))
        widths.append(width)
    return starts, widths


def analyze(path):
    reduced = (path / 'reduced.jsonl').exists()
    records = path / ('reduced.jsonl' if reduced else 'trials.jsonl')
    trials = list(map(json.loads, records.read_text().splitlines()))
    events = [line.split()[1:] for line in (path / 'process.log').read_text().splitlines() if line.startswith('REV ')]
    event_times = [int(e[0]) for e in events]
    stamps, pixels = strips(path / 'pixels.tsv')
    diagnoses = [None] * len(trials) if reduced else [r['diagnosis'] for r in summarize(trials, events)]
    for i, (trial, diagnosis) in enumerate(zip(trials, diagnoses), 1):
        click = trial.get('click')
        down = (click or trial['start'])['down']
        end = trial['finish']
        rows = events[bisect_left(event_times, down):bisect_right(event_times, end)]
        widths = pixels[bisect_left(stamps, down):bisect_right(stamps, end)]
        box = next((e for e in rows if e[1] == 'bounds'), None)
        button = next((e for e in rows if e[1] == 'ButtonPress'), None)
        node = box[2] if box else None
        frames = [e for e in rows if e[1:3] == ['frame', node]]
        press = next((e for e in rows if e[1:3] == ['onPress', node]), None)
        common = dict(run=path.name, trial=i, down_us=down, finish_us=end, end=trial['end'], label=trial['label'],
                      pixel_min=min(widths), pixel_max=max(widths), pixel_end=widths[-1], pixels=len(widths),
                      dispatch_us=int(button[0]) - down if button else None, root_x=button[2] if button else None,
                      left=box[3] if box else None, width=box[5] if box else None, node=node,
                      targets='|'.join(e[2] for e in rows if e[1] == 'target'), fired_us=press[0] if press else None,
                      frame_min=min((float(e[3]) for e in frames), default=None),
                      frame_label=' '.join(frames[-1][7:]) if frames else None)
        if reduced:
            xs = sorted(set(e[2] for e in trial['frames']))
            gtk = sorted(set(float(e[3]) for e in frames))
            target = trial['target']
            scale = len(b64decode((path / 'pixels.tsv').read_text().splitlines()[0].split()[-1])) // (270 * 4)
            edge = (scale - 1) / scale
            passed = (trial['label'] == ('显示侧栏' if target == 7 else '隐藏侧栏') and set(widths) <= {edge, 252 + edge} and widths[-1] == (edge if target == 7 else 252 + edge)
                      and set(xs) <= {7, 215} and trial['end'] == target and trial['initial'] == 222 - target
                      and (not events or (press and gtk and set(gtk) <= {8, 216} and float(frames[-1][3]) == target + 1)))
            yield dict(**common, atspi=xs, gtk=gtk, divider=sorted(set(widths)), target=target, passed=bool(passed))
        else:
            sample = trial.get('sample')
            progress = [(215-f[2])/208 for f in trial['frames']]
            idx = next((j for j, f in enumerate(progress) if trial['threshold'] < f < .85), None)
            if bool(click) != (idx is not None) or (click and sample[:3] != trial['frames'][idx]):
                raise ValueError('Trigger did not use the first sample in the specified range')
            if click and click['x'] != sample[2] + (2 if trial['edge'] else sample[4]//2):
                raise ValueError('Unexpected trigger point')
            yield dict(**common, threshold=trial['threshold'], edge=trial['edge'], observed=trial['observed'],
                       diagnosis=diagnosis, minimum=trial['minimum'], sample_x=sample[2] if sample else None,
                       request_x=click['x'] if click else None, restored=trial.get('restored'))


def main(results, out):
    out.mkdir(parents=True, exist_ok=True)
    groups, reduced, states, captures = [], [], {}, {}
    for line in (results / 'exits').read_text().splitlines():
        name, status = line.split()
        if status != '0':
            continue
        path = results / name
        if (path / 'trials.jsonl').exists():
            groups.extend(analyze(path))
        elif (path / 'reduced.jsonl').exists():
            reduced.extend(analyze(path))
        elif (path / 'before.json').exists():
            captures[name] = stable(path)
        else:
            states[name] = layout(path)
    for rows, name in [(groups, 'trials'), (reduced, 'reduced')]:
        if rows:
            with (out / f'{name}.csv').open('w') as stream:
                writer = csv.DictWriter(stream, fieldnames=list(rows[0]), lineterminator='\n')
                writer.writeheader()
                writer.writerows(rows)
    save(out / 'layout.json', states)
    save(out / 'checks.json', captures)
    print(Counter((r['run'], r['diagnosis']) for r in groups))
    print('Reduced motion', Counter(r['passed'] for r in reduced))
    print('Layout failures', {name: [k for k, s in rows.items() if not s['passed']] for name, rows in states.items()})
    print('Capture', {k: [c for c, v in a['result']['checks'].items() if not v['passed']] for k,a in captures.items()})
    if (len(groups) != 198 or len(reduced) != 54 or not all(r['passed'] for r in reduced)
            or len(states) != 4 or any(len(group) != 50 or not all(s['passed'] for s in group.values())
                                       for group in states.values())
            or len(captures) != 2 or not all(r['result']['passed'] for r in captures.values())):
        raise ValueError('Incomplete evidence or failed layout, capture or reduced-motion check')


if __name__ == '__main__':
    main(*(Path(p) for p in sys.argv[1:]))
