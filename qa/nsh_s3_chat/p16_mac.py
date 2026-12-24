"""Exercise an isolated release window via AX with optional owned-window captures."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from desktop_light import SCENE
from desktop_light_fixture import chat_label, save, seed_scene
from desktop_light_macos import observed_layout, screenshot
from PIL import Image
import numpy as np
from run import s2


class Desktop(s2.Desktop):
    def perform(self, pid, *args):
        return json.loads(subprocess.check_output([self.winlist, str(pid), self.shell, *map(str, args)], timeout=12))

    def main_window(self, pid):
        try:
            return self.perform(pid, 'window')
        except subprocess.CalledProcessError:
            return None

    def bring_to_front(self, pid):
        for _ in range(15):
            try:
                self.perform(pid, 'activate')
                return
            except subprocess.CalledProcessError:
                time.sleep(0.25)
        self.perform(pid, 'activate')


def inspect(snapshot):
    rows = snapshot['rows']
    layout = observed_layout(rows, SCENE)
    labels = {label: row['bounds'] for row in rows for label in row['labels']}
    prompts = [label for label in labels if label.startswith('跳到原消息 · ')]
    viewport = layout.get('viewport')
    field = layout.get('field')
    last = labels.get(SCENE['messages'][-1]['after_map'].split('\n')[-1])
    tools = layout.get('tools')
    bottom = min(viewport[1] + viewport[3], tools[1]) if viewport and tools else None
    last_edge = last[1] + last[3] if last else None
    return dict(size=[snapshot['width'], snapshot['height']], field=field, viewport=viewport,
                first=labels.get(SCENE['messages'][0]['text']), second=labels.get(SCENE['messages'][2]['text']),
                tools=tools, last=last, last_edge=last_edge, visible_bottom=bottom, last_action=layout.get('last_action'),
                jump=any(label.startswith('跳到底部') for label in labels), pinned=prompts,
                prompt_bounds=[labels[label] for label in prompts],
                show=labels.get('显示侧栏'), left=labels.get('隐藏侧栏'), right=labels.get('收起工作区'), expand=labels.get('展开工作区'),
                draft=any('12' in row['labels'] for row in rows if row['role'] in ('AXTextField', 'AXTextArea')))


def check_cycles(states):
    def coordinates(state):
        return [state['first'][1], state['last_edge'], state['visible_bottom'], sum(state['last_action'][1::2])]

    cycles = {}
    for action in ('close', 'open'):
        samples = [states[f'{action}-{i}'] for i in range(1, 21)]
        baseline = coordinates(states['narrow-open'] if action == 'open' else samples[0])
        failures = []
        for i, state in enumerate(samples, 1):
            current = coordinates(state)
            if (state['size'] != [980, 815] or not state['left'] or bool(state['right']) != (action == 'open')
                    or bool(state['expand']) != (action == 'close')
                    or state['jump'] or not 0 < current[1] <= current[3] <= current[2]
                    or any(abs(a - b) > 2 for a, b in zip(current, baseline))):
                failures.append(i)
        cycles[action] = dict(baseline=baseline, failures=failures,
                              jump_button_visible_at=[i for i, state in enumerate(samples, 1) if state['jump']],
                              samples=list(map(coordinates, samples)))
    return cycles


def title_rows(before, after, button, scale, *, right=1060):
    x, y, w, h = button
    result = {}
    for row in (34, 35):
        box = tuple(round(v * scale) for v in (370, row, right, row + 1))
        a, b = (np.asarray(img.crop(box).convert('RGB')) for img in (before, after))
        yy, xx = np.indices(a.shape[:2])
        px, py = (xx + box[0] + .5) / scale, (yy + box[1] + .5) / scale
        inside = (x <= px) & (px < x + w) & (y <= py) & (py < y + h)
        changed = (a != b).any(axis=2)
        outside = ((a != a[0, 0]) | (b != b[0, 0])).any(axis=2) & ~inside
        result[str(row)] = dict(pure=all(bool((v == v[0, 0]).all()) for v in (a, b)),
                                outside=int(outside.sum()), changed=int(changed.sum()))
    return result


def exercise(desktop, pid, out, pixels=False):
    def act(*args):
        return desktop.perform(pid, *args)

    def snap(name, delay=0.75):
        time.sleep(delay)
        data = act('snapshot')
        save(out / f'{name}.json', data)
        state = inspect(data)
        states[name] = state
        save(out / 'states.json', states)
        return state

    def center(box):
        x, y, w, h = box
        return x + w / 2, y + h / 2

    def scroll(state, amount):
        act('scroll', *center(state['viewport']), amount)

    def compare_scroll(name, state):
        def capture(key):
            data = json.loads((out / f'{key}.json').read_text())
            del data['rows']
            button, = states[key]['prompt_bounds']
            path = out / f'{key}.png'
            screenshot(desktop, pid, data, data['scale'], path)
            return button, Image.open(path).convert('RGB'), data['scale']

        button, before, scale = capture(name)
        scroll(state, 12 if name == 'regular' else 35)
        other = snap(name + '-scroll')
        bounds, after, second_scale = capture(name + '-scroll')
        if (button != bounds or scale != second_scale or state['pinned'] != other['pinned']
                or state['second'][1] == other['second'][1] or before.size != after.size):
            raise RuntimeError('Expected same prompt geometry over different scroll positions')
        rows = title_rows(before, after, button, scale)
        extended = title_rows(before, after, button, scale, right=button[0] + button[2])
        save(out / f'{name}-rows.json', dict(button=button, scale=scale, rows=rows, through_button=extended))
        scroll(other, -5000)
        snap(name + '-return')

    states = {}
    act('size', 1200, 815)
    time.sleep(0.7)
    act('press', chat_label(SCENE))
    regular = snap('regular', 2)
    if pixels:
        compare_scroll('regular', regular)
    act('press', '展开工作区')
    snap('wide-open')
    act('size', 980, 815)
    narrow = snap('narrow-open')
    if not (narrow['right'] and not narrow['jump'] and narrow['last_edge'] is not None
            and narrow['last_edge'] <= narrow['visible_bottom']):
        raise RuntimeError('Not at the narrow window tail')
    scroll(narrow, 145)
    snap('up')
    act('press', '收起工作区')
    snap('up-reflow')
    act('press', '展开工作区')
    reading = snap('up-reopen')
    for index in range(2, 5):
        act('press', '收起工作区')
        snap(f'up-reflow-{index}')
        act('press', '展开工作区')
        reading = snap(f'up-reopen-{index}')
    # Move beyond the closed layout's tail before testing the same round trip.
    scroll(reading, 35)
    snap('away')
    act('press', '收起工作区')
    snap('away-closed')
    act('press', '展开工作区')
    reading = snap('away-reopen')
    scroll(reading, 5000)
    top = snap('top')
    scroll(top, -145)
    snap('down-partway')
    scroll(top, -5000)
    latest = snap('bottom')
    if latest['pinned']:
        data = json.loads((out / 'bottom.json').read_text())
        button = next(row for row in data['rows'] if latest['pinned'][0] in row['labels'])
        save(out / 'prompt-button.json', button)
        act('click', *center(button['bounds']))
        jumped = snap('prompt-click')
        scroll(jumped, -5000)
        snap('prompt-return')
    if 'prompt-return' not in states or states['prompt-return']['jump']:
        raise RuntimeError('Prompt click and return not observed')
    for i in range(1, 21):
        act('press', '收起工作区')
        snap(f'close-{i}')
        act('press', '展开工作区')
        snap(f'open-{i}')
    cycles = check_cycles(states)
    save(out / 'cycles.json', cycles)
    act('press', '收起工作区')
    snap('narrow-closed')
    act('size', 1200, 560)
    short = snap('short')
    if pixels:
        compare_scroll('short', short)
    act('size', 1200, 815)
    restored = snap('restored')
    act('press', '隐藏侧栏')
    snap('left-closed')
    act('press', '显示侧栏')
    snap('left-restored')
    for side, label, undo in [('left', '隐藏侧栏', '显示侧栏'), ('right', '展开工作区', '收起工作区')]:
        result = act('reverse', label)
        save(out / f'{side}-events.json', result)
        after = snap(f'{side}-reversed')
        if bool(after[side]) != bool(restored[side]):
            act('press', undo)
            snap(f'{side}-recovered')
    act('click', *center(regular['field']))
    act('draft')
    snap('typed')
    act('press', '通知')
    snap('notifications')
    act('press', '关闭提醒')
    snap('dismissed')
    act('size', 980, 815)
    snap('draft-resized')
    act('size', 1200, 815)
    snap('draft-restored')
    validate(out, states, cycles)
    if pixels:
        for name in ('regular', 'short'):
            data = json.loads((out / f'{name}-rows.json').read_text())
            if any(row['outside'] or row['changed'] for group in ('rows', 'through_button')
                   for row in data[group].values()):
                raise RuntimeError(f'Unexpected title pixels: {name}')


def validate(out, states, cycles, *, close_label='关闭提醒', historical_left_end=None):
    def require(ok, name):
        if not ok:
            raise RuntimeError(f'Failed macOS AX check: {name}')

    require(all(not group['failures'] for group in cycles.values()), 'workspace cycles')
    for name, height in [('regular', 815), ('short', 560), ('restored', 815)]:
        s = states[name]
        require(s['size'] == [1200, height] and not s['jump'] and
                0 < s['last_edge'] <= sum(s['last_action'][1::2]) <= s['visible_bottom'], name)
    for name in ('up', 'up-reflow', 'up-reopen', 'top', 'prompt-click'):
        require(states[name]['jump'], name)
    if historical_left_end is None:
        for index in range(2, 5):
            for key in (f'up-reflow-{index}', f'up-reopen-{index}'):
                require(states[key]['jump'], key)
        for key in ('away', 'away-closed', 'away-reopen'):
            require(states[key]['jump'], key)
        before, after = states['away'], states['away-reopen']
        closed, tail = states['away-closed'], states['close-1']
        require(before['right'] and after['right'] and closed['expand'] and not closed['right']
                and closed['size'] == tail['size'] and closed['viewport'] == tail['viewport']
                and closed['second'][1] > tail['second'][1] + 2
                and abs(closed['second'][1] - before['second'][1]) <= 2
                and before['size'] == after['size']
                and before['viewport'] == after['viewport']
                and abs(before['second'][1] - after['second'][1]) <= 2, 'reading position')
    require(states['up-reopen']['last_edge'] > states['up-reopen']['visible_bottom'], 'reading')
    for name, index in [('up', 0), ('down-partway', 0), ('bottom', 2), ('prompt-click', 0), ('prompt-return', 2)]:
        require(states[name]['pinned'] == ['跳到原消息 · ' + SCENE['messages'][index]['text']], name)
    require(not states['top']['pinned'] and states['bottom']['second'][1] < 0 and
            36 <= states['prompt-click']['second'][1] < states['prompt-click']['visible_bottom'], 'jump')
    for name in ('typed', 'notifications', 'dismissed', 'draft-resized', 'draft-restored'):
        require(states[name]['draft'], name)
    for name in ('notifications', 'dismissed'):
        rows = json.loads((out / f'{name}.json').read_text())['rows']
        require(any(close_label in row['labels'] for row in rows) == (name == 'notifications'), name)
    left_end = states['left-closed']['show'][0] if 'left-closed' in states else historical_left_end
    require(left_end is not None, 'missing left endpoint')
    for side, end in [('left', left_end), ('right', states['wide-open']['right'][0])]:
        stable = states[f'{side}-reversed']
        baseline = states['restored']
        require(f'{side}-recovered' not in states and baseline['left'] and baseline['expand'] and
                baseline['right'] is None and all(stable[k] == baseline[k] for k in ('size', 'left', 'right', 'expand')),
                f'{side} stable state')
        event = json.loads((out / f'{side}-events.json').read_text())
        after = event['after']
        start = event['xs'][0]
        require(event['requested'] and after and end + 2 < min(event['xs'] + after) < start - 10 and
                abs(after[-1] - start) <= 2, side)


def run(args):
    out = args.out.resolve()
    out.mkdir(mode=0o700)
    with tempfile.TemporaryDirectory(dir=out.parent, prefix='run-') as tmp:
        root = Path(tmp)
        home, aleph = root / 'home', root / 'aleph'
        for directory in (home, aleph):
            directory.mkdir(mode=0o700)
        port = s2.fixture_port()
        s2.write_config(aleph, port, None)
        with (aleph / 'config.toml').open('a') as config:
            config.write('\n[general]\nlanguage = "zh-Hans"\n')
        seed_scene(aleph, SCENE)
        appearance = aleph / 'appearance/desktop.json'
        appearance.parent.mkdir()
        save(appearance, dict(version=1, revision=1, themeRevision=1, scheme=args.theme,
                              size=dict(kind='scale', value='default')))
        env = dict(HOME=str(home), ALEPH_HOME=str(aleph), PATH=os.environ['PATH'],
                   RUST_LOG='info', NO_PROXY='127.0.0.1,localhost')
        desktop = Desktop(args.shell.resolve(), out.parent / 'p16_mac', root,
                          {**env, 'ALEPH_SHELL_PANEL': 'tsx', 'ALEPH_SHELL_HOTKEY': 'disabled'}, out)
        with (out / 'gateway.log').open('w') as log:
            gateway = s2.Gateway(args.server.resolve(), root, env, port, log)
            try:
                gateway.start('gw.sock', graceful_shutdown=True)
                ipc = {'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint)}
                desktop.run('initial', ipc, settle=4, capture_screen=False)
                key, layout = desktop.layout()
                desktop.write_layout(key, {**layout, 'active': s2.tabs('chat')[0]})
                desktop.run('chat', ipc, settle=4, action=lambda pid: exercise(desktop, pid, out, args.pixels), capture_screen=False)
            finally:
                if gateway.child is not None:
                    code = gateway.stop()
                    print('gateway exit', code)
                if appearance.exists():
                    save(out / 'appearance.json', json.loads(appearance.read_text()))
            s2.require(code == 0, 'Gateway did not exit cleanly')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--pixels', action='store_true')
    parser.add_argument('--theme', choices=['light', 'dark'], required=True)
    for argument in ('server', 'shell', 'out'):
        parser.add_argument('--' + argument, type=Path, required=True)
    run(parser.parse_args())
