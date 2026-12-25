"""Compare two isolated NSH chat windows with the same scrolling and typing workload."""
import argparse
import json
import platform
import re
import subprocess
import time
from pathlib import Path

import numpy as np
from PIL import Image

from desktop_light import SCENE
from desktop_light_fixture import save
from desktop_light_macos import capture, screenshot
from motion_native_macos import now, record_window


def complete(report: dict) -> bool:
    frames = report.get('frames', [])
    return (report.get('changed_pixels', 0) > 100 and bool(report.get('typed'))
            and bool(report.get('resize')) and len(report.get('keys', [])) == 20
            and len(report.get('key_ms', [])) == 20 and not report.get('dropped')
            and len(frames) >= 20
            and all(row.get('frame') == i and 'pts_ms' in row for i, row in enumerate(frames))
            and all(a['pts_ms'] < b['pts_ms'] for a, b in zip(frames, frames[1:])))


def expected_views(version: str, *, solid: bool, tools: int, composer: bool, left: bool,
                   right: bool, sidebar: bool, pinned: bool, popup: bool) -> int:
    if version not in ('legacy', 'v1', 'v2'):
        raise ValueError(version)
    if solid or version == 'legacy':
        return 0
    return tools + composer + left + right + (sidebar + pinned + popup if version == 'v2' else 0)

def pinned_verified(before, after, body_pixels, inside_pixels):
    return (before['labels'] == after['labels'] and 'chat-pinned-prompt' in before['labels']
            and before['bounds'] == after['bounds'] and body_pixels > 100 and inside_pixels > 10)

def popup_verified(version, scene, counts, visible, changed_pixels, residual):
    closed = expected_views(version, **scene)
    opened = expected_views(version, **dict(scene, popup=True))
    return (visible and counts == [closed, opened, closed]
            and changed_pixels >= 400 and residual < changed_pixels)

WIDE_CHAT = dict(solid=False, tools=6, composer=True, left=True, right=True,
                 sidebar=True, pinned=True, popup=False)

def chat_scene(snapshot, solid=False):
    rows = snapshot['rows']
    labels = [label for row in rows for label in row['labels']]
    tools = sum(any(label.startswith('chat-glass-') and label != 'chat-glass-left'
                    for label in row['labels']) for row in rows
                if row['role'] == 'AXButton' and row['bounds'][1] > 650)
    return dict(solid=solid, tools=tools,
                composer=sum(row['role'] == 'AXTextArea' and '消息' in row['labels'] for row in rows) == 1,
                left='隐藏侧栏' in labels or '显示侧栏' in labels,
                right='通知' in labels and 'panel-workspace-toggle' in labels,
                sidebar='desktop-chat-sidebar' in labels, pinned='chat-pinned-prompt' in labels,
                popup=False)

def verified(report: dict) -> bool:
    # Archived v1 reports predate scene snapshots.
    version = report.get('version', 'v1')
    if version == 'legacy':
        return complete(report) and report.get('views') == [0, 0]
    expected = expected_views(version, **WIDE_CHAT)
    return (complete(report) and report.get('tools') == 6 and report.get('views') == [expected] * 2
            and ('version' not in report or report.get('scenes') == [WIDE_CHAT] * 2)
            and report.get('under_glass', 0) > 10 and report.get('placeholder_contrast', 0) >= 4.5)


def rows(path):
    return [json.loads(line) for line in path.read_text().splitlines()]


def run(*args):
    command = list(map(str, args))
    if command[-1] != 'snapshot':
        return subprocess.check_output(command, text=True, timeout=60)
    # AX can report the new bounds before the onscreen window finishes resizing.
    for attempt in range(6):
        try:
            return subprocess.check_output(command, text=True, timeout=60, stderr=subprocess.PIPE)
        except subprocess.CalledProcessError as error:
            if attempt == 5 or not error.stderr.startswith('No visible Aleph window:'):
                error.add_note(error.stderr)
                raise
            time.sleep(.1)


def native_views(lines):
    return sum(int(line.split()[0]) for line in lines
               if re.search(r'\s(?:NSKVONotifying_)?NSGlassEffectView\s+ObjC\s+AppKit\s*$', line))


def count_views(out, pid, stage):
    # Only inspect the isolated shell that the fixture launched.
    log = run('heap', '--noContent', pid)
    lines = [line for line in log.splitlines() if 'GlassEffectView' in line]
    (out / f'heap-{stage}.txt').write_text('\n'.join(lines))
    return native_views(lines)


def placeholder_contrast(path):
    # Isolate the first glyphs of the empty composer in the fixed desktop scene.
    with Image.open(path) as image:
        scale = image.width / SCENE['window'][0]
        rect = tuple(round(n * scale) for n in (370, 754, 430, 773))
        rgb = np.asarray(image.crop(rect).convert('RGB')) / 255
    linear = np.where(rgb <= .04045, rgb / 12.92, ((rgb + .055) / 1.055) ** 2.4)
    dark, background, light = np.percentile(linear @ [.2126, .7152, .0722], [1, 50, 99]) + .05
    return float(max(background / dark, light / background))


def changed(first, last, rect):
    def crop(path):
        with Image.open(path) as image:
            scale = image.width / SCENE['window'][0]
            return np.array(image.crop(tuple(round(n * scale) for n in rect)).convert('RGB'), dtype=int)
    return int((np.abs(crop(first) - crop(last)).max(axis=2) >= 3).sum())


def resized(snapshot, size):
    width, height = size
    if (snapshot['width'], snapshot['height']) != (width, height):
        return False

    def visible(row):
        x, y, w, h = row['bounds']
        return 0 <= x < x + w <= width and 0 <= y < y + h <= height

    fields = [row for row in snapshot['rows'] if row['role'] == 'AXTextArea']
    buttons = [row for row in snapshot['rows'] if row['role'] == 'AXButton'
               and visible(row) and row['bounds'][1] < 40]
    return (len(fields) == 1 and visible(fields[0]) and '1' * 20 in fields[0]['labels']
            and all(sum(label in row['labels'] for row in buttons) == 1
                    for label in ('隐藏侧栏', '通知', 'panel-workspace-toggle')))


def sample(out, desktop, gateway, pid, before, window):
    def action(*args):
        return json.loads(run(out / 'p16_mac', pid, desktop.shell, *args))

    def snap(name):
        screenshot(desktop, pid, window, before['scale'], out / name)

    def resize(width, height):
        action('size', width, height)
        time.sleep(.35)
        return action('snapshot')

    scene = chat_scene(before)
    report = dict(tools=scene['tools'], scenes=[scene])
    action('activate')
    report['views'] = [count_views(out, pid, 'before')]
    with record_window(out / 'motion_capture', out, 60, pid, gateway.child.pid, window):
        time.sleep(.5)
        report['start'] = now()
        action('scroll-run', 630, 420, 6)
        report['end'] = now()
        time.sleep(.45)
        snap('scrolled.png')
        action('scroll', 630, 420, -5000)
        time.sleep(.5)
        keys = run(desktop.session_ax, 'type-motion', pid, '消息')
        report['keys'] = [float(s.split('=')[1]) for s in keys.splitlines() if s.startswith('key_ms=')]
        time.sleep(.4)
        save(out / 'typed.json', action('snapshot'))
        report['resize_start'] = now()
        narrow = resize(880, 620)
        save(out / 'narrow.json', narrow)
        wide = resize(*SCENE['window'])
        report['resize_end'] = now()
        save(out / 'restored.json', wide)
        report['scenes'].append(chat_scene(wide))
        report['resize'] = resized(narrow, (880, 620)) and resized(wide, SCENE['window'])
    report['views'].append(count_views(out, pid, 'after'))
    save(out / 'events.json', report)
    return report


def key_delays(keys, visible, end):
    # Use actual inter-key intervals so cold-start latency is never censored.
    return [float(frame - key) for key, limit in zip(keys, keys[1:] + [end])
            if (frame := next((t for t in visible if key <= t < limit), None)) is not None]


def analyze(out, report):
    typed = json.loads((out / 'typed.json').read_text())
    report['typed'] = any(r['role'] == 'AXTextArea' and '1' * 20 in r['labels'] for r in typed['rows'])
    log = rows(out / 'frames.jsonl')
    frames = report['frames'] = [r for r in log if 'frame' in r]
    report['dropped'] = sum('dropped' in r for r in log)
    stamps = np.array([f['display_ms'] for f in frames])
    intervals = np.diff(stamps[(stamps > report['start'] + 100) & (stamps < report['end'] - 50)])
    report['scroll_ms'] = np.percentile(intervals, [50, 95]).tolist()
    report['over_33ms'] = int((intervals > 33.4).sum())
    report['peak_mib'] = max(r['rss_bytes'] for r in rows(out / 'resources.jsonl')
                             if r['role'] == 'shell') / 2**20
    report['placeholder_contrast'] = placeholder_contrast(out.parent / 'frame-0.png')
    report['changed_pixels'] = changed(out.parent / 'frame-0.png', out / 'scrolled.png', (360, 180, 1050, 550))
    report['under_glass'] = changed(out.parent / 'frame-0.png', out / 'scrolled.png', (390, 746, 910, 781))
    # Detect the first visible change in the editable region after each key.
    raw = subprocess.check_output(['ffmpeg', '-v', 'error', '-i', out / 'window.mov', '-vf',
                                   'crop=220:24:368:750,format=gray,settb=1/60,setpts=N', '-enc_time_base', '1:60', '-fps_mode', 'passthrough',
                                   '-f', 'rawvideo', '-'], timeout=60)
    pixels = np.frombuffer(raw, dtype=np.uint8).reshape(len(frames), -1).astype(int)
    visible = stamps[1:][(np.abs(np.diff(pixels, axis=0)) > 35).sum(axis=1) > 12]
    report['key_ms'] = key_delays(report['keys'], visible, report['resize_start'])
    report['verified'] = verified(report)
    save(out / 'metrics.json', report)
    print({k: v for k, v in report.items() if k not in ('frames', 'keys')})


def controls(out, desktop, gateway, pid, before, window):
    def snapshot(stage):
        data = json.loads(run(out / 'p16_mac', pid, desktop.shell, 'snapshot'))
        save(out / (stage + '.json'), data)
        return {label for row in data['rows'] for label in row['labels']}

    run(out / 'p16_mac', pid, desktop.shell, 'activate')
    counts = [count_views(out, pid, 'before')]
    for stage, button, expected in (
        ('sidebar-off', '隐藏侧栏', '显示侧栏'), ('sidebar-on', '显示侧栏', '隐藏侧栏'),
        ('workspace-on', '展开工作区', '收起工作区'), ('workspace-off', '收起工作区', '展开工作区'),
        ('menu-open', '会话操作', '会话操作'), ('menu-closed', '会话操作', '消息'),
        ('alerts', '通知', '关闭提醒'), ('return', '关闭提醒', '消息'),
    ):
        run(out / 'p16_mac', pid, desktop.shell, 'press', button)
        time.sleep(.65)
        labels = snapshot(stage)
        if stage in ('workspace-on', 'alerts', 'return', 'menu-open', 'menu-closed'):
            screenshot(desktop, pid, window, before['scale'], out / (stage + '.png'))
        if expected not in labels or (stage == 'menu-closed' and '清除草稿' in labels):
            raise ValueError(f'{stage}: unexpected control state')
    # The native popup is composited into the window but its labels may not
    # appear among the main window's AX children. Verify the rendered region.
    changes = {}
    for name, closed, rect in [('menu-open', 'menu-closed', (750, 590, 1000, 670)),
                               ('alerts', 'return', (425, 320, 775, 490))]:
        opened = out / (name + '.png')
        restored = out / (closed + '.png')
        changes[name] = changed(opened, restored, rect)
        if changes[name] < 400 or changed(out.parent / 'frame-0.png', restored, rect) >= changes[name]:
            raise ValueError(f'{name} did not open and close')
    counts.append(count_views(out, pid, 'after'))
    return dict(views=counts, changed_pixels=changes)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('server', 'shell', 'out'):
        parser.add_argument('--' + name, required=True, type=Path)
    parser.add_argument('--theme', choices=['light', 'dark'], default='light')
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--baseline', action='store_true')
    mode.add_argument('--v1', action='store_true', help='First release with nine chat surfaces')
    parser.add_argument('--controls', choices=['solid', 'frosted'])
    args = parser.parse_args()
    root = args.out.resolve()
    root.mkdir(parents=True)
    out = root / 'motion'
    out.mkdir()
    for helper in (('p16_mac',) if args.controls else ('p16_mac', 'motion_capture')):
        run('swiftc', '-O', Path(__file__).with_name(helper + '.swift'), '-o', out / helper)
    version = 'legacy' if args.baseline else 'v1' if args.v1 else 'v2'
    report = dict(system=platform.platform(), theme=args.theme, version=version)
    if args.controls:
        capture(args.server.resolve(), args.shell.resolve(), root, SCENE, args.theme,
                exercise=lambda *params: report.update(controls(out, *params)), translucency=args.controls)
        save(out / 'controls.json', report)
        scene = dict(WIDE_CHAT, solid=args.controls == 'solid')
        if report['views'] != [expected_views(version, **scene)] * 2:
            raise SystemExit('Unexpected native glass view count')
        return
    scene = dict(SCENE, messages=SCENE['messages'] * 4)
    capture(args.server.resolve(), args.shell.resolve(), root, scene, args.theme,
            exercise=lambda *params: report.update(sample(out, *params)))
    analyze(out, report)
    if args.baseline and (not complete(report) or report['views'] != [0, 0]):
        raise SystemExit('Invalid baseline capture')
    if not args.baseline and not report['verified']:
        raise SystemExit('Insufficient native glass evidence')


if __name__ == '__main__':
    main()
