"""Capture West Lake in an isolated X11 session or a Windows QA desktop."""

import argparse
import json
import math
from pathlib import Path
import subprocess
import sys
import time

from PIL import ImageChops, ImageGrab

from desktop_light_fixture import save


def verify_embedded_panel(shell, bundle):
    """An archived bundle can predate the last local cargo build."""
    import hashlib
    import mmap
    expected = bundle.read_bytes()
    with shell.open('rb') as binary, mmap.mmap(binary.fileno(), 0, access=mmap.ACCESS_READ) as image:
        if not expected or image.find(expected) == -1:
            raise ValueError('Missing or stale embedded Panel. Rebuild the host after the Panel bundle.')
    return hashlib.sha256(expected).hexdigest()


def edge_delta(gray, rect):
    """Weakest of the two rims against a flat background, excluding content."""
    import numpy as np
    x, y, w, h = rect
    center = gray[:, x + w // 3:x + 2 * w // 3]
    def contrast(band, outside):
        return float(np.max(np.abs(np.median(band, axis=1) - np.median(outside))))
    return min(contrast(center[y:y+5], center[y-3:y]),
               contrast(center[y+h-5:y+h+3], center[y+h+3:y+h+6]))


def audit(folder):
    """Check the constant 1200-point desktop fixture at 100% scale."""
    import numpy as np
    from PIL import Image
    from glass_macos import text_contrast
    rows = json.loads((folder / 'rest.json').read_text(encoding='utf8'))['rows']
    path = folder / 'rest.png'
    with Image.open(path) as image:
        if image.width != 1200:
            raise ValueError("Expected a 1200-pixel wide client")
        gray = np.asarray(image.convert('L'), dtype=float)
    def control(name):
        return next(r['extents'] for r in rows if r['name'] == name)
    x, y, w, h = control('选择对话模型')
    rim = edge_delta(gray, (x, y, w, h))
    label = text_contrast(path, (x + w // 2, y + 8, x + w - 6, y + h - 8))
    x, y, w, h = editor_rect(rows, gray.shape[1], gray.shape[0])
    placeholder = text_contrast(path, (x + 5, y, x + 64, y + h))
    if rim < 12 or min(label, placeholder) < 4.5:
        raise ValueError(f"Check visibility: rim={rim}, model={label:.2f}, placeholder={placeholder:.2f}")
    return dict(rim=rim, model=round(label, 2), placeholder=round(placeholder, 2))


def model_trigger(rows: list, size=None) -> dict:
    return picker_button(rows, '选择对话模型', size)


def picker_button(rows, label, size):
    matches = [r for r in rows if isinstance(r, dict) and r.get('name') == label
               and r.get('role', '').lower() == 'button']
    if len(matches) != 1:
        raise ValueError(f'Expected one {label} button, got {len(matches)}')
    box = matches[0].get('extents')
    if (not isinstance(box, (list, tuple)) or len(box) != 4 or any(type(i) is not int for i in box)
            or min(box[:2]) < 0 or min(box[2:]) <= 0):
        raise ValueError(f'Invalid {label} bounds: {box!r}')
    if size is not None and (box[0] + box[2] > size[0] or box[1] + box[3] > size[1]):
        raise ValueError(f'{label} outside window')
    return matches[0]


def model_catalog(call):
    try:
        items = call('chat.models.list', {})['items']
    except RuntimeError as error:
        if 'Selectable model publication is unavailable' not in str(error):
            raise
        return 'error'
    if not isinstance(items, list):
        raise ValueError('Invalid chat.models.list response')
    return 'choices' if items else 'empty'


def verify_catalog(state: str, observed: str, fixture: bool) -> None:
    if state not in ('choices', 'empty', 'error') or state != observed or (fixture and state != 'choices'):
        raise ValueError(f'Model picker showed {observed}, Core returned {state}, fixture={fixture}')


def check_catalog(out, fixture, call):
    # Query only after timing to avoid warming the picker.
    path = out / 'response.json'
    run = json.loads(path.read_text(encoding='utf-8'))
    observed = run['popup_outcome']
    # A failed recheck must not leave an earlier success eligible for replay.
    if 'catalog' in run:
        del run['catalog']
        save(path, run)
    state = model_catalog(call)
    catalog = dict(state=state, fixture=fixture, observed=observed)
    save(out / 'catalog.json', catalog)
    verify_catalog(state, observed, fixture)
    save(path, {**run, 'catalog': catalog})


def popup_outcome(rows):
    names = {r['name'] for r in rows}
    states = {'模型暂不可用。': 'error', '没有可用模型。': 'empty', '正在读取模型…': 'loading'}
    seen = [state for label, state in states.items() if label in names]
    if any(r['role'].lower() == 'button' and r['name'].startswith('选择qa-s3 ') for r in rows):
        seen.append('choices')
    if '关闭模型选择' not in names or len(seen) != 1:
        raise ValueError(f'Missing or ambiguous model popup outcome: {seen}')
    return seen[0]


def require_complete_run(run):
    if 'catalog_required' in run or 'catalog' in run:
        catalog = run.get('catalog')
        if (run.get('catalog_required') is not True or not isinstance(catalog, dict)
                or type(catalog.get('fixture')) is not bool or catalog.get('observed') != run.get('popup_outcome')):
            raise ValueError('Missing or inconsistent model catalog verification')
        verify_catalog(catalog.get('state'), run.get('popup_outcome'), catalog['fixture'])
    # Phase 4 has no picker metadata. Once present it must cover all three trials.
    if {'popup_states', 'trigger', 'initial_size', 'popup_outcome'}.intersection(run):
        state = run.get('popup_outcome')
        if state == 'loading':
            raise ValueError('Loading is a diagnostic outcome, not a completed picker sample')
        if state not in ('error', 'choices', 'empty') or run.get('popup_states') != [state] * 3:
            raise ValueError('Incomplete or inconsistent model popup outcomes')
        size = run.get('initial_size')
        if not isinstance(size, list) or len(size) != 2 or any(type(n) is not int or n <= 0 for n in size):
            raise ValueError('Invalid model trigger window')
        model_trigger([run.get('trigger')], size)
    for key in ('typed', 'draft'):
        if run.get(key) is not True:
            raise ValueError(f'{key}: input was not confirmed across the resize')
    for key, count in (('key_ms', 20), ('scroll_ms', 6), ('popup_ms', 3)):
        samples = run.get(key)
        if (not isinstance(samples, list) or len(samples) != count
                or any(type(x) not in (int, float) or not math.isfinite(x) or x <= 0 for x in samples)):
            raise ValueError(f'{key}: expected {count} valid response times, got {samples!r}')


def summarize(runs, *, diagnostic=False):
    """Only an explicit diagnostic summary may pool incomplete samples."""
    import numpy as np
    outcomes = {run.get('popup_outcome') for run in runs}
    if len(outcomes) != 1:
        raise ValueError('Do not pool different popup outcomes or unclassified archives')
    if not diagnostic:
        for run in runs:
            require_complete_run(run)
    def distribution(samples):
        values = [x for x in samples if x is not None]
        low, high = [round(float(x), 2) for x in np.percentile(values, [50, 95])] if values else (None, None)
        return dict(p50=low, p95=high, count=len(values), missing=len(samples) - len(values))

    result = {'popup_outcome': runs[0]['popup_outcome']} if 'popup_outcome' in runs[0] else {}
    for key, first in (('key_ms', 2), ('scroll_ms', 1), ('popup_ms', 1)):
        result[key] = distribution([x for run in runs for x in run[key]])
        if diagnostic:
            continue
        # Split before pooling so each launch contributes its own cold samples.
        result[key]['first'] = [run[key][:first] for run in runs]
        result[key]['repeat'] = distribution([x for run in runs for x in run[key][first:]])
    result['peak_mib'] = [round(max(r['rss_mib'] for r in run['resources']), 2) for run in runs]
    for stage in ('idle', 'keys', 'scroll'):
        cpu = []
        for run in runs:
            rows = {r['stage']: r for r in run['resources']}
            if stage + '-start' in rows:
                a, b = rows[stage + '-start'], rows[stage + '-end']
                cpu.append(round(100 * (b['cpu_ms'] - a['cpu_ms']) / (b['ms'] - a['ms']), 2))
        result[stage + '_pct'] = cpu
    return result


def editor_rect(rows, width, height):
    matches = [row['extents'] for row in rows if row['name'] == '消息' and row['role'] in ('text', 'Edit')]
    if len(matches) != 1:
        raise ValueError(f'Expected one message editor, got {matches}')
    x, y, w, h = matches[0]
    if not (0 <= x < x + w <= width and 0 <= y < y + h <= height):
        raise ValueError(f'Editor outside client: {matches}')
    return x, y, w, h


def floating_action(rest, typed):
    def slot(rows, expected):
        buttons = [r for r in rows if r["role"].lower() == "button"
                   and r["name"] in ("语音对话", "发送", "停止")]
        if len(buttons) == 1 and buttons[0]["name"] == expected and buttons[0]["extents"][2:] == [36, 36]:
            return buttons[0]["extents"]
    voice = slot(rest, "语音对话")
    return voice is not None and voice == slot(typed, "发送")


def changed_pixels(before, frame):
    histogram = ImageChops.difference(before, frame).convert('L').histogram()
    return sum(histogram[36:])


def record_interactions(out, grab, read, move, click, wheel, type_one):
    """Capture a separate demonstration, keeping recording out of latency samples."""
    started = time.monotonic()
    events = []

    def burst(name, duration=.7):
        end = time.monotonic() + duration
        while time.monotonic() < end:
            image = grab()
            file = f'clip-{len(events):03}.png'
            events.append(dict(action=name, seconds=round(time.monotonic() - started, 4), file=file))
            image.save(out / file, compress_level=1)
            time.sleep(.04)

    def center(rows, *labels):
        item = next(r for r in rows if r['name'] in labels and r['role'].lower() == 'button')
        x, y, w, h = item['extents']
        return x + w // 2, y + h // 2

    width, height = grab().size
    rows = read('ready')
    x, y, w, h = editor_rect(rows, width, height)
    move(x + w // 2, y // 2)
    burst('rest')
    for direction in (1, 1, 1, -1, -1, -1):
        wheel(direction)
        burst('scroll', .42)
    trigger = center(rows, '模式 · 自动')
    move(*trigger)
    burst('hover')
    click(*trigger)
    burst('open')
    move(trigger[0] + 38, trigger[1] - 98)
    for _ in range(3):
        wheel(-1)
        burst('menu-scroll', .35)
    click(x + w // 2, y // 3)
    burst('dismiss')
    click(x + 8, y + h // 2)
    for _ in range(5):
        type_one()
        burst('type', .16)
    click(*center(rows, '隐藏侧栏'))
    burst('collapse', 1.2)
    folded = read('folded')
    click(*center(folded, '显示侧栏', '展开侧栏'))
    burst('restore', 1.2)
    center(read('restored'), '隐藏侧栏')
    save(out / 'clip.json', events)


def exercise(out, pid, read, check, move, click, wheel, type_one, narrow, record):
    import psutil
    process = psutil.Process(pid)
    report = {'pid': pid, 'scroll_ms': [], 'key_ms': [], 'popup_ms': [], 'resources': []}
    frames = []

    def resources(stage):
        times = process.cpu_times()
        report['resources'].append(dict(stage=stage, ms=time.monotonic() * 1000,
                                        cpu_ms=(times.user + times.system) * 1000,
                                        rss_mib=process.memory_info().rss / 1048576))

    def grab():
        left, top, width, height = check()
        return ImageGrab.grab((left, top, left + width, top + height), all_screens=True).convert('RGB')

    if record:
        record_interactions(out, grab, read, move, click, wheel, type_one)
        return

    def snap(name):
        time.sleep(0.55)
        image = grab()
        image.save(out / f'{name}.png')
        rows = read(name)
        resources(name)
        return rows

    def response(key, count, rect, event):
        before = grab().crop(rect)
        start = time.monotonic()
        event()
        injected = time.monotonic()
        grabs, captures = [], []
        elapsed = None
        while time.monotonic() - start < 1.5:
            capture_start = time.monotonic()
            image = grab()
            end = time.monotonic()
            grabs.append((end - capture_start) * 1000)
            delta = changed_pixels(before, image.crop(rect))
            captures.append(dict(start_ms=(capture_start-start)*1000, end_ms=(end-start)*1000, pixels=delta))
            if delta >= count:
                elapsed = (time.monotonic() - start) * 1000
                frames.append((key, image))
                break
            time.sleep(0.008)
        report[key].append(elapsed)
        report.setdefault('probes', []).append(dict(event=key, injection_ms=(injected-start)*1000,
                                                     grab_ms=grabs, response_ms=elapsed, captures=captures,
                                                     threshold=count, trial=len(report[key])))
        time.sleep(.16)

    try:
        _, _, width, height = check()
        rows = snap('rest')
        x, y, w, h = editor_rect(rows, width, height)
        resources('settling')
        time.sleep(4)
        resources('idle-start')
        time.sleep(5)
        resources('idle-end')
        move(x + w // 2, y // 2)
        time.sleep(.3)
        resources('scroll-start')
        for direction in [1, -1] * 3:
            response('scroll_ms', 200, (x, y // 4, x + w, y - 90), lambda: wheel(direction))
        resources('scroll-end')
        snap('returned')
        click(x + 8, y + h // 2)
        time.sleep(.6)
        resources('keys-start')
        for _ in range(20):
            response('key_ms', 26, (x, y, x + w, y + h), type_one)
        resources('keys-end')
        typed = snap('typed')
        report['typed'] = any('1' * 20 in row.get('value', '') for row in typed)
        report['floating_action'] = floating_action(rows, typed)
        trigger = model_trigger(typed, (width, height))
        tx, ty, tw, th = trigger['extents']
        report.update(trigger=trigger, initial_size=[width, height], popup_states=[])
        for trial in range(3):
            response('popup_ms', 250, (x, y // 3, width, ty), lambda: click(tx + tw // 2, ty + th // 2))
            opened = snap('open' if not trial else f'open-{trial}')
            report['popup_states'].append(popup_outcome(opened))
            close = picker_button(opened, '关闭模型选择', (width, height))
            cx, cy, cw, ch = close['extents']
            click(cx + cw // 2, cy + ch // 2)
            closed = snap('closed' if trial == 2 else f'closed-{trial}')
            if any(r['name'] == '关闭模型选择' for r in closed):
                raise ValueError('Model popup did not close')
            if model_trigger(closed, (width, height))['extents'] != trigger['extents']:
                raise ValueError('Model trigger moved between trials')
        report['popup_outcome'] = report['popup_states'][0]
        narrow()
        time.sleep(.7)
        rows = snap('narrow')
        report['size'] = check()[2:]
        report['draft'] = any('1' * 20 in row.get('value', '') for row in rows)
    finally:
        # Offline replay requires the post-timing Core response, even after a crash.
        save(out / 'response.json', {**report, 'catalog_required': True})
        for index, (key, image) in enumerate(frames):
            image.save(out / f'event-{index:02}-{key}.png')
    # Keep the failed trace on disk before rejecting the run.
    require_complete_run(report)


def linux(server, shell, out, scene, theme, translucency, renderer, record, *, model_fixture=False):
    import desktop_light_linux as host
    with host.native_session(server, shell, out, scene, theme, translucency=translucency,
                             gsk_renderer=renderer, model_fixture=model_fixture) as (qa, process, gateway, _):
        host._sample(qa, process, gateway, shell, out, scene)
        pid = process.pid
        wid = str(host._window(qa, pid, shell)['id'])

        def read(name):
            data = host.snapshot(qa, pid, shell)
            for row in data['rows']:
                if row['role'] == 'text' and row['name'] == '消息':
                    node = qa.observe(pid, lambda n: n.name == '消息' and n.getRoleName() == 'text', 'editor')
                    row['value'] = node.queryText().getText(0, -1)
            save(out / f'{name}.json', data)
            return data['rows']

        def bounds():
            if subprocess.check_output(['xdotool', 'getactivewindow'], text=True).strip() != wid:
                raise ValueError('Lost active X11 test window')
            win = host._window(qa, pid, shell)
            return win['x'], win['y'], win['width'], win['height']

        def move(x, y):
            qa.xdotool('mousemove', '--window', wid, str(x), str(y))

        def click(x, y):
            move(x, y)
            qa.xdotool('click', '--delay', '1', '1')

        exercise(out, pid, read, bounds, move, click,
                 lambda d: qa.xdotool('click', '--delay', '1', '4' if d > 0 else '5'),
                 lambda: qa.xdotool('key', '--delay', '1', '1'),
                 lambda: qa.xdotool('windowsize', wid, '880', '620'), record)
        if not record:
            with qa.s2.desktop_rpc(gateway.endpoint, name='glass-model-qa') as call:
                check_catalog(out, model_fixture, call)


def windows(server, shell, out, scene, theme, translucency, renderer, record, *, model_fixture=False):
    import desktop_light_windows as host
    import win32api
    import win32con
    import win32gui

    def run(pid, window, snapshot, bounds):
        def client():
            return bounds()['client']

        def read(name):
            data = snapshot(f'{name}.json')
            x, y = data['client'][:2]
            for row in data['rows']:
                left, top, w, h = row['bounds']
                row['extents'] = [left - x, top - y, w, h]
                if row['role'] == 'Edit' and row['name'] == '消息':
                    node = next(e for e in window.descendants(control_type='Edit') if e.element_info.name == '消息')
                    row['value'] = node.get_value()
            save(out / f'{name}.json', data)
            return data['rows']

        def move(x, y):
            left, top = client()[:2]
            win32api.SetCursorPos((left + x, top + y))

        def click(x, y):
            move(x, y)
            for flag in (win32con.MOUSEEVENTF_LEFTDOWN, win32con.MOUSEEVENTF_LEFTUP):
                win32api.mouse_event(flag, 0, 0, 0, 0)

        def type_one():
            client()
            for flag in (0, win32con.KEYEVENTF_KEYUP):
                win32api.keybd_event(49, 0, flag, 0)

        def narrow():
            box = bounds()
            x, y, w, h = box['outer']
            cw, ch = box['client'][2:]
            win32gui.SetWindowPos(window.handle, 0, x, y, 880 + w - cw, 620 + h - ch, 0)

        exercise(out, pid, read, client, move, click,
                 lambda d: win32api.mouse_event(win32con.MOUSEEVENTF_WHEEL, 0, 0, d * 120, 0), type_one, narrow, record)

    host.capture_raw(server, shell, out, scene, theme, exercise=run, translucency=translucency,
                     model_fixture=model_fixture,
                     check_catalog=None if record else lambda call: check_catalog(out, model_fixture, call))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    if sys.argv[1:2] == ['--verify-bundle']:
        parser.add_argument('--verify-bundle', type=Path)
        parser.add_argument('--shell', type=Path, required=True)
        args = parser.parse_args()
        print(verify_embedded_panel(args.shell, args.verify_bundle))
        return
    if sys.argv[1:2] == ['--audit']:
        parser.add_argument('--audit', type=Path)
        print(json.dumps(audit(parser.parse_args().audit)))
        return
    if sys.argv[1:2] == ['--summary']:
        parser.add_argument('--summary', nargs='+', type=Path)
        runs = [json.loads(path.read_text(encoding='utf-8')) for path in parser.parse_args().summary]
        print(json.dumps(summarize(runs), indent=2))
        return
    for flag in ('server', 'shell', 'out'):
        parser.add_argument('--' + flag, type=Path, required=True)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--record', action='store_true', help='Collect a separate interaction clip')
    mode.add_argument('--expect-floating', action='store_true', help='Require the shared desktop voice/send slot')
    parser.add_argument('--theme', choices=['light', 'dark'], default='light')
    parser.add_argument('--material', choices=['solid', 'frosted', 'clear'])
    parser.add_argument('--gsk-renderer', choices=['ngl', 'vulkan', 'cairo'])
    parser.add_argument('--model-fixture', action='store_true', help='Seed a loopback provider on Linux or Windows')
    args = parser.parse_args()
    if args.model_fixture and sys.platform not in ('linux', 'win32'):
        parser.error('--model-fixture requires Linux or Windows')
    if args.gsk_renderer and sys.platform != 'linux':
        parser.error('--gsk-renderer requires Linux')
    scene = json.loads(Path(__file__).with_name('desktop_light_scene.json').read_text(encoding='utf-8'))
    args.out.mkdir(parents=True)
    target = {'win32': windows, 'linux': linux}[sys.platform]
    options = {'model_fixture': True} if args.model_fixture else {}
    target(args.server.resolve(), args.shell.resolve(), args.out.resolve(), scene, args.theme, args.material,
           args.gsk_renderer, args.record, **options)
    if args.expect_floating and not json.loads((args.out / 'response.json').read_text(encoding='utf-8'))['floating_action']:
        raise ValueError('The floating composer was not active. Check the host shader feature and device.')


if __name__ == '__main__':
    main()
