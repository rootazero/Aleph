"""Probe moving sidebar buttons inside a private Linux desktop_light session."""
import argparse
from bisect import bisect_left, bisect_right
import ctypes as c
import json
from pathlib import Path
import time

from desktop_light import SCENE
from desktop_light_fixture import chat_label
from desktop_light_linux import _scale, _window, native_session


def outcome(opened, closed, samples):
    if not samples:
        return 'no-trigger'
    if abs(samples[-1] - opened) > 2:
        return 'not-returned'
    return 'returned-late' if min(samples) <= closed + 2 else 'reversed'


def verify_observation(trial):
    frames = trial['frames']
    opened, closed = trial['opened'][0], trial['closed'][0]
    progress = ((opened - frame[2]) / (opened - closed) for frame in frames)
    trigger_index = next((i for i, p in enumerate(progress) if trial['threshold'] < p < .85), None)
    click, sample = trial.get('click'), trial.get('sample')
    if bool(click) != (trigger_index is not None) or (click and sample[:3] != frames[trigger_index]):
        raise ValueError('Trigger did not use the first sample in the specified range')
    if click and click['x'] != sample[2] + (2 if trial['edge'] else sample[4] // 2):
        raise ValueError('Unexpected trigger point')
    positions = [] if trigger_index is None else [f[2] for f in frames[trigger_index + 1:]]
    expected = dict(end=frames[-1][2], finish=frames[-1][1], minimum=min(positions, default=None),
                    observed=outcome(opened, closed, positions))
    for key, value in expected.items():
        if trial[key] != value:
            raise ValueError(f'AT-SPI {key} disagrees with sampled frames')


def screen_point(window, x, y):
    # Match desktop_light_linux.observations for GTK client-side borders.
    ox, oy = window.get('origin', (0, 0))
    return (window['x'] + round((x - 2 * ox) * window['scale']),
            window['y'] + round((y - 2 * oy) * window['scale']))


def diagnose(trial, events):
    """Use only delivery and layout evidence in the reverse click's time window."""
    click = trial.get('click')
    if not click:
        return 'no-trigger'
    # GTK can deliver one physical event through multiple controllers. Calibrate
    # both coordinate systems from the stationary opening button in this trial.
    start = trial.get('start', click)
    before = [r for r in events if start['down'] <= int(r[0]) < click['down']]
    rows = [r for r in events if click['down'] <= int(r[0]) <= trial['finish']]
    buttons = [r for r in rows if r[1] in ('ButtonPress', 'ButtonRelease')]
    boxes = [r for r in rows if r[1] == 'bounds']
    targets = [r[2] for r in rows if r[1] == 'target' and r[2] != 'None']
    sequence = [r[1] for r in buttons]
    if (sequence not in (['ButtonPress', 'ButtonRelease'], ['ButtonPress'] * 2 + ['ButtonRelease'] * 2)
            or len(boxes) != len(buttons) or len({r[2] for r in boxes}) != 1):
        return 'unknown'
    node = boxes[0][2]
    dx = dy = offset = 0
    if 'start' in trial:
        initial = next((r for r in before if r[1] == 'ButtonPress'), None)
        opened = next((r for r in before if r[1:3] == ['bounds', node]), None)
        if not initial or not opened or not any(r[1:3] == ['onPress', node] for r in before):
            return 'unknown'
        dx = float(initial[2]) - start['x']
        dy = float(initial[3]) - start['y']
        offset = float(opened[3]) - trial['opened'][0]
    if any((float(r[2]), float(r[3])) != (click['x'] + dx, click['y'] + dy) for r in buttons):
        return 'unknown'
    hit = f'Some("{node}")' in targets
    fired = any(r[1:3] == ['onPress', node] and int(r[0]) >= int(buttons[-1][0]) for r in rows)
    if not fired:
        if abs(trial['end'] - trial['closed'][0]) > 2:
            return 'unknown'
        if hit:
            return 'hit-no-press'
        if not any(r[1] == 'target' for r in rows):
            return 'unknown'
        return 'miss'
    frames = [r for r in rows if r[1:3] == ['frame', node]]
    if (not frames or not hit or
            abs(float(frames[-1][3]) - offset - trial['end']) > 2 or
            ' '.join(frames[-1][7:]) not in ('隐藏侧栏', 'Hide sidebar')):
        return 'unknown'
    return outcome(trial['opened'][0], trial['closed'][0],
                   [float(r[3]) - offset for r in boxes + frames])


def summarize(trials, events):
    stamps = [int(row[0]) for row in events]
    if any(b < a for a, b in zip(stamps, stamps[1:])):
        raise ValueError('Unordered monotonic event stream')
    for trial in trials:
        first = bisect_left(stamps, trial['start']['down'])
        last = bisect_right(stamps, trial['finish'])
        yield dict(threshold=trial['threshold'], edge=trial['edge'], observed=trial['observed'],
                   diagnosis=diagnose(trial, events[first:last]))


def now():
    return time.monotonic_ns() // 1000


class Pointer:
    """Keep one connection so spawning a process doesn't consume the animation."""
    def __init__(self, window):
        self.window = window
        self.x = c.CDLL('libX11.so.6')
        self.test = c.CDLL('libXtst.so.6')
        self.x.XOpenDisplay.restype = c.c_void_p
        self.display = c.c_void_p(self.x.XOpenDisplay(None))
        if not self.display:
            raise RuntimeError('Cannot open X display')

    def click(self, box, edge=False):
        x, y, w, h = box
        x += 2 if edge else w // 2
        y += h // 2
        d = self.display
        if not self.test.XTestFakeMotionEvent(d, -1, *screen_point(self.window, x, y), c.c_ulong(0)):
            raise RuntimeError('XTest motion failed')
        record = dict(x=x, y=y, screen=screen_point(self.window, x, y))
        for action, pressed in [('down', 1), ('up', 0)]:
            record[action] = now()
            if not self.test.XTestFakeButtonEvent(d, 1, pressed, c.c_ulong(0)):
                raise RuntimeError('XTest button failed')
            self.x.XFlush(d)
        self.x.XSync(d, 0)
        record['synced'] = now()
        return record


def probe(qa, pid, shell, out, repeats, legacy_coordinates):
    import pyatspi
    chat = qa.observe(pid, lambda n: n.name == chat_label(SCENE), 'chat', timeout=35)
    initial = _window(qa, pid, shell)
    wid = str(initial['id'])
    frame = qa.observe(pid, lambda n: n.name == 'Aleph' and n.getRoleName() == 'frame', 'window')
    size = frame.queryComponent().getExtents(pyatspi.WINDOW_COORDS)
    scale = _scale(initial, size.width, size.height)
    qa.xdotool('windowactivate', '--sync', wid, 'windowsize', wid,
               str(round(1200 * scale)), str(round(815 * scale)), 'windowmove', wid, '40', '40')
    time.sleep(4)
    if not chat.queryAction().doAction(0):
        raise RuntimeError('Cannot open West Lake chat')
    qa.observe(pid, lambda n: n.name == SCENE['messages'][-2]['text'], 'user message')
    time.sleep(2)
    window = _window(qa, pid, shell)
    button = qa.observe(pid, lambda n: n.name in ('隐藏侧栏', 'Hide sidebar'), 'sidebar')
    component = button.queryComponent()

    def bounds():
        b = component.getExtents(pyatspi.WINDOW_COORDS)
        if min(b.width, b.height) <= 0:
            raise RuntimeError('Missing sidebar geometry')
        return (b.x, b.y, b.width, b.height)

    size = frame.queryComponent().getExtents(pyatspi.WINDOW_COORDS)
    window['scale'] = _scale(window, size.width, size.height)
    window['origin'] = (0, 0) if legacy_coordinates else (size.x, size.y)
    if window['scale'] != scale or (size.width, size.height) != (1200, 815):
        raise RuntimeError('Window size changed')
    pointer = Pointer(window)
    opened = bounds()
    pointer.click(opened)
    time.sleep(.75)
    closed = bounds()
    if (opened[0], closed[0]) != (215, 7):
        raise RuntimeError(f'Unexpected endpoints {opened} {closed}, window {window}')
    pointer.click(closed)
    time.sleep(.75)
    with (out / 'trials.jsonl').open('x', encoding='utf-8') as log:
        for _ in range(repeats):
            for threshold in (.16, .56, .70):
                for edge in (True, False):
                    if bounds() != opened:
                        raise RuntimeError('Sidebar not restored')
                    trial = dict(threshold=threshold, edge=edge, opened=opened, closed=closed,
                                 window=window, start=pointer.click(opened), frames=[])
                    deadline = time.monotonic() + .75
                    positions = []
                    while True:
                        before = now()
                        box = bounds()
                        after = now()
                        x = box[0]
                        progress = (opened[0] - x) / (opened[0] - closed[0])
                        if 'click' not in trial and threshold < progress < .85:
                            trial['click'] = pointer.click(box, edge)
                            trial['sample'] = [before, after, *box]
                            deadline = time.monotonic() + .75
                        elif 'click' in trial:
                            positions.append(x)
                        trial['frames'].append([before, after, x])
                        if time.monotonic() >= deadline:
                            break
                        time.sleep(.003)
                    trial.update(observed=outcome(opened[0], closed[0], positions), end=x,
                                 minimum=min(positions, default=None), finish=after, label=button.name)
                    if abs(x - closed[0]) <= 2:
                        trial['recovery'] = pointer.click(box)
                        time.sleep(.75)
                        trial['restored'] = bounds() == opened
                    print(json.dumps(trial, ensure_ascii=False), file=log, flush=True)
                    print(threshold, edge, trial['observed'], x, flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--shell', type=Path, required=True)
    parser.add_argument('--theme', choices=('light', 'dark'), required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--legacy-coordinates', action='store_true',
                        help='Reproduce the original click without GTK border correction')
    parser.add_argument('--repeats', type=int, default=4)
    args = parser.parse_args()
    if args.repeats < 1:
        parser.error('repeats must be positive')
    args.out.mkdir(parents=True, exist_ok=True)
    shell = args.shell.resolve()
    with native_session(args.server.resolve(), shell, args.out, SCENE, args.theme) as (qa, process, _, _):
        probe(qa, process.pid, shell, args.out, args.repeats, args.legacy_coordinates)
    events = [line.split()[1:] for line in (args.out / 'process.log').read_text().splitlines()
              if line.startswith('REV ')]
    trials = [json.loads(line) for line in (args.out / 'trials.jsonl').read_text().splitlines()]
    summary = list(summarize(trials, events))
    (args.out / 'summary.json').write_text(json.dumps(summary, indent=2))


if __name__ == '__main__':
    main()
