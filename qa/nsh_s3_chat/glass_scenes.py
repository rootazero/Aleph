"""Record a repeatable desktop glass comparison against the isolated West Lake scene."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
from unittest.mock import patch

import numpy as np
from PIL import Image

import glass_macos as glass


def text_contrasts(path):
    # Isolate text from icons, borders and shadows at the fixed wide layout.
    regions = dict(directory=(409, 701, 460, 719), model=(495, 701, 525, 719),
                   mode=(560, 701, 620, 719), permission=(660, 701, 715, 719),
                   prompt=(835, 10, 1067, 30))
    return dict(placeholder=glass.placeholder_contrast(path),
                **{name: glass.text_contrast(path, box) for name, box in regions.items()})


def option_visible(ink):
    # Each expected title needs its own foreground; a blank glass panel is insufficient.
    return len(ink) >= 3 and min(ink) > 15


def response_ms(frames, changes, start, end):
    if len(frames) != len(changes) or any(row['frame'] != i for i, row in enumerate(frames)):
        raise ValueError('Missing or duplicate video frame')
    stamps = [f['display_ms'] for f in frames]
    if any(a >= b for a, b in zip(stamps, stamps[1:])):
        raise ValueError('Unordered frames')
    for stamp, visible in zip(stamps, changes):
        if start < stamp <= end and visible:
            return stamp - start
    raise ValueError(f'No new response between {start} and {end}')


def latency(out, events):
    frames = [f for f in glass.rows(out / 'frames.jsonl') if 'frame' in f]
    results = {}
    for kind, rect in [('hover', (20, 508, 200, 24)), ('popup', (550, 368, 190, 76))]:
        x, y, w, h = rect
        raw = subprocess.check_output([
            'ffmpeg', '-v', 'error', '-i', out / 'window.mov', '-vf',
            f'crop={w}:{h}:{x}:{y},format=gray,settb=1/60,setpts=N',
            '-enc_time_base', '1:60', '-fps_mode', 'passthrough', '-f', 'rawvideo', '-'
        ], timeout=90)
        pixels = np.frombuffer(raw, np.uint8).reshape(-1, w * h).astype(np.int16)
        changes = np.r_[False, (np.abs(np.diff(pixels, axis=0)) > 6).sum(axis=1) > 40]
        results[kind] = [response_ms(frames, changes, start, end) for action, start, end in events
                         if action == kind]
    return results


def row(rows, label):
    return next(r for r in rows if label in r['labels'])


def title_ink(path, rects):
    with Image.open(path) as image:
        scale = image.width / glass.SCENE['window'][0]
        def ink(rect):
            grey = np.asarray(image.crop(tuple(round(p * scale) for p in rect)).convert('L'), int)
            return int((np.abs(grey - np.median(grey)) > 55).sum())
        return [ink(rect) for rect in rects]


# West Lake at the large text setting: distinct choices, error text, and close labels.
STRESS_TITLES = {
    'directory': [(400, 448, 504, 468), (399, 584, 496, 602), (400, 654, 468, 673)],
    'model': [(499, 565, 590, 584), (490, 596, 580, 616), (696, 659, 785, 678)],
    'permission': [(679, 354, 749, 374), (680, 419, 746, 440), (680, 570, 744, 592)],
    'theme': [(222, 87, 290, 105), (312, 87, 352, 105), (386, 87, 423, 105)],
}


def stress_popup(name, image, version, solid, counts, change, residual):
    ink = title_ink(image, STRESS_TITLES[name])
    scene = dict(glass.WIDE_CHAT, solid=solid)
    if not glass.popup_verified(version, scene, counts, option_visible(ink), change, residual):
        raise ValueError(f'Unexpected {name} popup or failed dismissal: {ink}, {change}, {residual}')
    return ink


def verify_stage(name, version, visible, count):
    # The settings and log pages retain the collapse button without chat glass.
    chat = name not in {'archive', 'calendar', 'archive-closed', 'logs', 'level', 'logs-closed'}
    expected = dict(glass.WIDE_CHAT, solid=visible['solid'], sidebar=name != 'collapsed',
                    tools=6 if chat else 0, composer=chat, right=chat, pinned=chat and name != 'jump',
                    bottom=name in {'moved', 'jump'})
    if visible != expected:
        raise ValueError(f'Unexpected controls at {name}: {visible}')
    popup = name in {'directory', 'model', 'permission', 'theme', 'mode', 'options', 'calendar', 'level'}
    scene = dict(expected, left=chat, popup=popup)
    if count != glass.expected_views(version, **scene):
        raise ValueError(f'Unexpected native view count at {name}: {count}')


def action_coverage(image, send, dark=False):
    # Check the inset between the two wings as well as total ink.
    rgb = np.asarray(image.convert('RGB'))
    if send:
        margin = round(image.width * 7 / 36)
        center = rgb[margin:-margin, margin:-margin]
        mask = center.max(axis=2) < 65 if dark else center.min(axis=2) > 215
        def ink(x, y):
            return mask[int(mask.shape[0] * y / 22), int(mask.shape[1] * x / 22)]
        if not (ink(4, 17) and ink(17, 17) and ink(11, 5) and not ink(11, 19)):
            raise ValueError('Missing send arrow wings, tip or notch')
    else:
        mask = np.ptp(rgb, axis=2) > 18
    ratio = float(mask.mean())
    if not ((0.12 < ratio < 0.45) if send else (ratio > 0.55)):
        raise ValueError(f'Unexpected action coverage {ratio:.3f}, send={send}')
    return ratio


def action_slot(rows, expected):
    actions = [r for r in rows if r['role'] == 'AXButton'
               and set(r['labels']).intersection({'语音对话', '发送', '停止'})]
    if len(actions) != 1 or expected not in actions[0]['labels'] or actions[0]['bounds'][2:] != [36, 36]:
        raise ValueError(f'Expected a single 36pt {expected} action, got {actions}')
    return actions[0]['bounds']


def exercise(out, report, desktop, gateway, pid, before, window):
    def action(*args):
        result = json.loads(glass.run(out / 'p16_mac', pid, desktop.shell, *args))
        if (result['id'] != window['id'] or result['pid'] != pid or
                Path(result['executable']) != desktop.shell):
            raise ValueError('Changed capture target')
        return result

    def snap(name):
        time.sleep(.48)
        data = action('snapshot')
        glass.save(out / f'{name}.json', data)
        glass.screenshot(desktop, pid, window, before['scale'], out / f'{name}.png')
        counts[name] = glass.count_views(out, pid, name)
        verify_stage(name, version, glass.chat_scene(data, solid), counts[name])
        print(name, counts[name], flush=True)
        return data['rows']

    def measure(kind, *args):
        start = action(*args)['event_ms']
        time.sleep(.38)
        events.append((kind, start, glass.now()))

    def delta(a, b, rect):
        return glass.changed(out / f'{a}.png', out / f'{b}.png', rect)

    counts = report['views'] = {}
    events = report['events'] = []
    solid = report['material'] == 'solid'
    version = report['version']
    action('activate')
    action('scroll', 510, 420, 0)
    first = snap('rest')
    if version == 'v3' and not solid:
        lines = (out / 'heap-rest.txt').read_text().splitlines()
        report['visual_effect_views'] = glass.native_views(lines, 'NshMaterialBackdrop')
        if not report['visual_effect_views']:
            raise ValueError('No AppKit visual effect view')
        with Image.open(out / 'rest.png') as image:
            report['ground'] = glass.sidebar_pixels(np.asarray(image.convert('RGB')), report['theme'])
    if report.get('appearance'):
        action('press', '外观与设置')
        time.sleep(.9)
        action('press', '设置页：外观')

        def appearance(name):
            time.sleep(.65)
            data = action('snapshot')
            glass.save(out / f'{name}.json', data)
            glass.screenshot(desktop, pid, window, before['scale'], out / f'{name}.png')
            choices = {label for r in data['rows'] if r['role'] == 'AXRadioButton' for label in r['labels']}
            if not {'云线', '仙女座', '液态玻璃', '标准'} <= choices:
                raise ValueError(f'Appearance choices missing in {name}')
            if ('通透' in choices, '磨砂' in choices) != (name != 'standard',) * 2:
                raise ValueError(f'Unexpected glass options in {name}')
            return data['rows']

        appearance('appearance')
        action('press', '通透')
        appearance('clear')
        action('press', '标准')
        appearance('standard')
        action('press', '液态玻璃')
        appearance('restored')
        action('size', 880, 620)
        time.sleep(.8)
        window = desktop.main_window(pid)
        action('scroll', 625, 490, -355)
        rows = appearance('narrow')
        x, y, w, h = row(rows, '通透')['bounds']
        if not (0 < x < x + w <= 880 and 0 < y < y + h <= 620):
            raise ValueError('Material selection is out of view')
        return
    if report.get('bottom'):
        for _ in range(4):
            action('scroll', 630, 420, 5)
        moved = snap('moved')
        button = next(r for r in moved if r['role'] == 'AXButton' and any(
            label.startswith('跳到底部') for label in r['labels']))
        x, y, w, h = report['button'] = button['bounds']
        if version != 'v1' and ([w, h] != [36, 36] or '跳到底部' not in button['labels']):
            raise ValueError(f'Unexpected jump control: {button}')
        action('click', x+w/2, y+h/2)
        snap('returned')
        if delta('rest', 'returned', (420, 80, 955, 560)) >= delta('rest', 'moved', (420, 80, 955, 560)):
            raise ValueError('Transcript did not return to the tail')
        return
    if report.get('action'):
        slot = report['slot'] = action_slot(first, '语音对话')
        field = row(first, '消息')['bounds']
        action('click', field[0]+12, field[1]+10)
        for cmd, stage, label, draft in [('draft', 'send', '发送', '12'), ('erase-pair', 'empty', '语音对话', '')]:
            action(cmd)
            rows = snap(stage)
            inputs = [r for r in rows if r['role'] == 'AXTextArea']
            if (action_slot(rows, label) != slot or len(inputs) != 1 or inputs[0]['bounds'] != field
                    or ('12' in inputs[0]['labels']) != bool(draft)):
                raise ValueError(f'Composer moved or draft mismatch at {stage}')
        if report['material'] == 'frosted':
            x, y, w, h = slot
            box = tuple(round(v * before['scale']) for v in (x, y, x+w, y+h))
            report['coverage'] = {}
            for stage in ('rest', 'send', 'empty'):
                with Image.open(out / f'{stage}.png') as image:
                    report['coverage'][stage] = action_coverage(image.crop(box), stage == 'send', report['theme'] == 'dark')
        return
    if report.get('stress'):
        action('scroll', 116, 505, -240)
        snap('scrolled')
        if delta('rest', 'scrolled', (8, 295, 222, 675)) < 400:
            raise ValueError('History did not scroll with a stable view count')
        action('scroll', 116, 505, 5000)
        action('scroll', 510, 420, 0)
        base = 'rest'
        for name, label in [('directory', glass.tool_label('projects', solid)),
                            ('model', glass.tool_label('capabilities', solid)),
                            ('permission', glass.tool_label('check', solid)), ('theme', 'Panel 主题')]:
            x, y, w, h = row(first, label)['bounds']
            action('click', x+w/2, y+h/2)
            snap(name)
            action('click', 1010, 180)
            snap(name + '-closed')
            closed = name + '-closed'
            rect = (20, 70, 1060, 690)
            report[name + '_ink'] = stress_popup(
                name, out / f'{name}.png', version, solid, [counts[key] for key in (base, name, closed)],
                delta(base, name, rect), delta(base, closed, rect))
            base = closed
        action('press', '隐藏侧栏')
        snap('collapsed')
        action('press', '显示侧栏')
        snap('expanded')
        action('size', 880, 620)
        time.sleep(.8)
        resized = desktop.main_window(pid)
        if resized['id'] != window['id'] or (resized['width'], resized['height']) != (880, 620):
            raise ValueError('Wrong narrow window')
        window = resized
        snap('narrow')
        return
    report['contrast'] = text_contrasts(out / 'rest.png')
    x, y, w, h = row(first, glass.tool_label('galaxy', solid))['bounds']
    if not (530 <= x <= 542 and 690 <= y <= 700):
        raise ValueError('Unexpected mode trigger layout')
    with glass.record_window(out / 'motion_capture', out, 60, pid, gateway.child.pid, window):
        time.sleep(.5)
        measure('hover', 'scroll', 112, 521, 0)
        hovered = snap('history')
        row(hovered, '重命名 未命名聊天 114')
        row(hovered, '重命名 西湖清晨散步路线')
        action('scroll', 510, 420, 0)
        restored = snap('leave')
        if any('删除 未命名聊天 114' in r['labels'] for r in restored):
            raise ValueError('Stale hover actions')
        for _ in range(2):
            measure('hover', 'scroll', 112, 521, 0)
            action('scroll', 510, 420, 0)
            time.sleep(.32)
        for _ in range(4):
            action('scroll', 630, 420, 5)
        moved = snap('moved')
        pin = row(first, 'chat-pinned-prompt')
        px, py, pw, ph = pin['bounds']
        inside = delta('rest', 'moved', (px+7, py+4, px+pw-7, py+ph-4))
        report['pinned_pixels'] = inside
        if version != 'v1' and not solid and not glass.pinned_verified(
                pin, row(moved, 'chat-pinned-prompt'), delta('rest', 'moved', (400, 50, 975, 400)), inside):
            raise ValueError('Pinned foreground or sampling changed unexpectedly')
        action('scroll', 630, 420, -5000)
        snap('closed')
        for i in range(3):
            measure('popup', 'click', x+w/2, y+h/2)
            if i == 0:
                snap('mode')
                action('scroll', 638, 505, -110)
                snap('options')
            action('click', 505, 295)
            time.sleep(.46)
        snap('restored')
    report['response_ms'] = latency(out, events)
    if delta('mode', 'options', (550, 368, 815, 614)) < 400:
        raise ValueError('No option movement')
    report['hover_pixels'] = delta('rest', 'history', (16, 508, 180, 533))
    if report['hover_pixels'] < 100:
        raise ValueError('No hover highlight')

    def check_popup(names, rect, titles, chat=False):
        base, opened, closed = names
        scene = dict(glass.WIDE_CHAT, solid=solid)
        if not chat:
            scene.update(tools=0, composer=False, left=False, right=False, pinned=False)
        ink = title_ink(out / f'{opened}.png', titles)
        report[opened + '_ink'] = ink
        if not glass.popup_verified(version, scene, [counts[n] for n in names], option_visible(ink),
                                    delta(base, opened, rect), delta(base, closed, rect)):
            raise ValueError(f'Popup verification failed: {opened}, ink={ink}')

    check_popup(('closed', 'mode', 'restored'), (550, 368, 815, 614),
                [(565, y, 600, y+18) for y in (370, 414, 458)], True)
    action('press', '展开工作区')
    snap('workspace')
    action('press', '收起工作区')
    time.sleep(.65)
    action('click', px+pw/2, py+ph/2)
    jumped = snap('jump')
    if any(pin['labels'] == r['labels'] for r in jumped):
        raise ValueError('Original prompt did not return to the viewport')
    action('press', '外观与设置')
    time.sleep(.7)
    action('press', '设置页：会话历史')
    snap('archive')
    action('press', '选择起始日期')
    snap('calendar')
    action('click', 541, 522)
    snap('archive-closed')
    check_popup(('archive', 'calendar', 'archive-closed'), (765, 245, 970, 445),
                [(770, y, 964, y+22) for y in (306, 334, 362)])
    action('press', '外观与设置')
    time.sleep(.75)
    action('press', '更多')
    time.sleep(.6)
    action('click', 85, 287)
    time.sleep(.7)
    action('press', '服务器日志')
    snap('logs')
    action('press', '日志级别')
    snap('level')
    action('click', 680, 200)
    snap('logs-closed')
    check_popup(('logs', 'level', 'logs-closed'), (270, 155, 390, 315),
                [(278, y, 320, y+20) for y in (178, 206, 234)])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('server', 'shell', 'out'):
        parser.add_argument('--' + name, required=True, type=Path)
    parser.add_argument('--theme', choices=['light', 'dark'], default='light')
    parser.add_argument('--material', choices=['solid', 'clear', 'frosted'], default='frosted')
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--v1', action='store_true')
    mode.add_argument('--v2', action='store_true', help='Glass sidebar before the system sidebar')
    scenario = parser.add_mutually_exclusive_group()
    scenario.add_argument('--appearance', action='store_true', help='Switch the material on the appearance page')
    scenario.add_argument('--stress', action='store_true', help='Add 1000 sessions, large text and a narrow layout')
    scenario.add_argument('--bottom', action='store_true', help='Scroll away and jump to the latest message')
    scenario.add_argument('--action', action='store_true', help='Check the empty, typed and cleared composer slot')
    args = parser.parse_args()
    root = args.out.resolve()
    out = root / 'scenes'
    out.mkdir(parents=True)
    version = 'v1' if args.v1 else 'v2' if args.v2 or args.material == 'clear' else 'v3'
    report = dict(version=version, theme=args.theme, material=args.material)
    scene = glass.SCENE
    if args.appearance:
        if args.material != 'frosted' or args.v1:
            parser.error('--appearance starts in the current frosted mode')
        report['appearance'] = True
    if args.bottom:
        report['bottom'] = True
    if args.action:
        report['action'] = True
    if args.stress:
        report['stress'] = True
        scene = dict(scene, extra_sessions=1000, text_size='large')
    for helper in ('p16_mac', 'motion_capture'):
        glass.run('swiftc', '-O', Path(__file__).with_name(helper + '.swift'), '-o', out / helper)
    with tempfile.TemporaryDirectory(prefix='nsh-qa-glass-', dir='/private/tmp') as ipc:
        with patch.dict(os.environ, ALEPH_QA_IPC_DIR=ipc, ALEPH_QA_DATA_DIR=str(root)):
            try:
                result = glass.capture(args.server.resolve(), args.shell.resolve(), root, scene, args.theme,
                                       exercise=lambda *params: exercise(out, report, *params), translucency=args.material)
                if args.appearance:
                    saved = json.loads((root / 'appearance.json').read_text())
                    expected = dict(scheme=args.theme, light='cloudLine', dark='andromeda',
                                    size={'kind': 'scale', 'value': 'default'}, translucency='clear')
                    report['saved'] = {k: saved[k] for k in expected}
                    if report['saved'] != expected:
                        raise ValueError('Material switch changed theme, size or remembered variant')
                elif not result['scene_checks']['appearance']:
                    raise ValueError('Saved appearance does not match the requested scene')
                # Save every stage of a failing baseline before reporting its contrast failure.
                if 'contrast' in report and min(report['contrast'].values()) < 4.5:
                    raise ValueError(f"Insufficient text contrast: {report['contrast']}")
                report['verified'] = True
            finally:
                glass.save(out / 'report.json', report)


if __name__ == '__main__':
    main()
