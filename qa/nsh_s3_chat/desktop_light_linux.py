"""Capture a West Lake scene under xvfb-run + dbus-run-session, then replay its raw files."""
from contextlib import ExitStack, contextmanager
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from desktop_light_fixture import appearance_record, chat_label


def _scale(window, width, height):
    if width <= 0 or height <= 0 or window['width'] <= 0 or window['width'] * height != window['height'] * width:
        raise ValueError('X11 and AT-SPI disagree about window scale')
    return window['width'] / width


def observations(snapshot, scene):
    from desktop_light_macos import observed_layout, scene_visible

    last_turn = scene['messages'][-2:]
    rows = snapshot['rows']
    frame = rows[0]
    if frame['role'] != 'frame' or frame['name'] != 'Aleph':
        raise ValueError('Expected the AT-SPI Aleph frame')
    x, y, width, height = frame['extents']
    raw = snapshot['window']
    window = dict(raw, width=width, height=height)
    missing = {}
    roles = {'label': 'AXStaticText', 'heading': 'AXHeading'}
    controls = [dict(role=roles.get(r['role'], r['role']), labels=[r['name']]) for r in rows]
    errors = [r['name'] for r in rows if r['role'] == 'label' and r['name'] in
              ('Could not confirm execution approvals.', 'the ordinary RPC queue is full')]
    result = dict(window=window, scale=_scale(raw, width, height), missing=missing, layout={}, sources={},
                  transcript=scene_visible(controls, dict(scene, messages=last_turn)),
                  focused=False, errors=errors)
    # GTK reports negative frame origins for client-side borders. Verify both axes against the child.
    if (len(rows) < 2 or rows[1].get('extents') != [x, y, width + 2 * x, height + 2 * y] or
            not any(r.get('extents', [0, 0])[0] and r['extents'][1] for r in rows if r['role'] == 'button')):
        missing['coordinates'] = 'Unusable AT-SPI window coordinates or unknown client border'
        return result
    for control, row in zip(controls, rows):
        if 'extents' in row:
            left, top, w, h = row['extents']
            if w > 0 and h > 0:
                control['bounds'] = [left - 2 * x, top - 2 * y, w, h]

    def ancestors(name, role):
        indices = []
        for i, row in enumerate(rows):
            if row['name'] != name or row['role'] != role:
                continue
            parent = row['parent']
            if (role == 'label' and parent is not None and 0 <= parent < i
                    and rows[parent]['role'] == 'button' and rows[parent]['name'] == '跳到原消息 · ' + name):
                continue
            indices.append(i)
        if len(indices) != 1:
            return []
        i = indices[0]
        chain = []
        while i is not None:
            chain.append(i)
            parent = rows[i]['parent']
            if parent is not None and not 0 <= parent < i:
                raise ValueError('Invalid AT-SPI ancestry')
            i = parent
        return chain

    field = ancestors('消息', 'text')
    if field:
        result['focused'] = rows[field[0]].get('focused', False)
    for key, chain in [('rail', ancestors(chat_label(scene), 'button')), ('main', field)]:
        for i in chain:
            if rows[i]['role'] == 'filler':
                result['sources'][key] = i
                break
    # GTK omits test IDs. The transcript container joins both message rows but excludes the composer.
    user, reply = last_turn
    assistant = ancestors(reply['text'].replace('**', ''), 'label')
    for i in ancestors(user['text'], 'label'):
        if i in assistant and field and i not in field and rows[i]['role'] in ('panel', 'scroll pane'):
            result['sources']['viewport'] = i
            break
    buttons = [ancestors(name, 'button') for name in ('Minimize', 'Maximize', 'Close')]
    if all(chain and 'bounds' in controls[chain[0]] for chain in buttons):
        window['right_inset'] = width - min(controls[chain[0]]['bounds'][0] for chain in buttons)
    else:
        missing['right_inset'] = 'Incomplete native window button bounds'
    result['layout'] = observed_layout(controls, scene)
    for key, index in result['sources'].items():
        if 'bounds' in controls[index]:
            result['layout'][key] = controls[index]['bounds']
    return result


def replay(out, scene, theme):
    from PIL import Image
    from desktop_light_macos import choose_frame, record_video, s2

    def load(name):
        return json.loads((out / name).read_text(encoding='utf-8'))

    if not (out / 'scene.json').is_file() or load('scene.json') != scene:
        raise ValueError('Missing or mismatched native capture scene')
    event = load('events.jsonl')
    before, after = load('before.json'), load('after.json')
    for snapshot in (before, after):
        if (snapshot['pid'] != event['shell_pid'] or snapshot['executable'] != event['executable'] or
                snapshot['window']['id'] != event['window_id']):
            raise ValueError('NSH process or window changed during capture')
    first, last = (observations(snapshot, scene) for snapshot in (before, after))
    stable = first == last and bool(last['layout'])
    frames = [json.loads(line) for line in (out / 'frames.jsonl').read_text().splitlines()]
    if len(frames) < 2:
        raise ValueError('Missing native samples')
    if not (before['monotonic_ns'] / 1e6 <= event['monotonic_ms'] <= frames[0]['start_ms'] and
            frames[-1]['end_ms'] <= after['monotonic_ns'] / 1e6):
        raise ValueError('Frame outside AT-SPI snapshots')
    size = tuple(before['window'][key] for key in ('width', 'height'))
    for i, row in enumerate(frames):
        path = out / f'frame-{i}.png'
        if (row['frame'] != i or row['file'] != path.name or row['sha256'] != s2.sha256(path) or
                not 0 <= row['start_ms'] < row['end_ms'] or
                (i and row['start_ms'] < frames[i - 1]['end_ms']) or
                row['video_ms'] != row['start_ms'] - frames[0]['start_ms']):
            raise ValueError('Invalid native frame, digest or capture time')
        with Image.open(path) as image:
            if image.size != size:
                raise ValueError('Screenshot does not cover the X11 window')
    layout, scale = last['layout'], last['scale']
    field = layout.get('field') if stable and last['focused'] else None
    choice = choose_frame(out, frames, scale, field)
    times = record_video(out, frames)
    trace = dict(source='nsh', platform='linux', shell_pid=event['shell_pid'], executable=event['executable'],
                 window=last['window'], frames=frames, timestamps_ms=times, frame=choice['frame'], caret=choice,
                 sha256=frames[choice['frame']]['sha256'], intervals_ms=[b - a for a, b in zip(times, times[1:])],
                 video='window.mov', video_sha256=s2.sha256(out / 'window.mov'))
    prefs = load('appearance.json')
    errors = sorted(set(first['errors'] + last['errors']))
    checks = dict(stable=stable, caret_hidden=choice['hidden'], no_scene_errors=not errors,
                  local_gateway=type(event['core_pid']) is int and event['core_pid'] > 0,
                  transcript=first['transcript'] and last['transcript'],
                  appearance=prefs['scheme'] == theme and prefs['size'] == dict(kind='scale', value='default'))
    missing = last['missing']
    for name in ('rail', 'main', 'viewport', 'body', 'field', 'send', 'tools', 'last_action', 'notification', 'toggle'):
        if name not in layout:
            missing[name] = 'No identifiable AT-SPI control or container with measured bounds'
    if not choice['hidden']:
        missing['caret'] = 'No measured blink' if field else 'Missing stable focused message field'
    if not checks['local_gateway']:
        missing['local_gateway'] = 'Forwarded fixture socket, layout only'
    return dict(theme=theme, scale=scale, trace=trace, layout=layout, scene_checks=checks,
                missing=missing, errors=errors, container_rows=last['sources'])


def capture(server, shell, out, scene, theme):
    from desktop_light_macos import capture_signals

    with capture_signals() as check_cancelled:
        capture_native(server, shell, out, scene, theme, check_cancelled=check_cancelled)
    return replay(out, scene, theme)


def _window(qa, pid, shell):
    win = qa.one_window(pid)
    if Path(f'/proc/{pid}/exe').readlink() != shell:
        raise ValueError('Unexpected NSH executable')
    geometry = subprocess.check_output(['xdotool', 'getwindowgeometry', '--shell', win], text=True, timeout=8)
    fields = dict(line.split('=') for line in geometry.splitlines())
    if int(fields['WINDOW']) != int(win, 0):
        raise ValueError('Unexpected X11 window')
    return dict(id=int(win, 0), **{key.lower(): int(fields[key]) for key in ('X', 'Y', 'WIDTH', 'HEIGHT')})


def snapshot(qa, pid, shell):
    import pyatspi

    frame = qa.observe(pid, lambda node: node.name == 'Aleph' and node.getRoleName() == 'frame', 'window')
    rows = []

    def visit(node, parent):
        row = dict(name=node.name, role=node.getRoleName(), parent=parent)
        if row['role'] == 'text':
            row['focused'] = node.getState().contains(pyatspi.STATE_FOCUSED)
        try:
            box = node.queryComponent().getExtents(pyatspi.WINDOW_COORDS)
            row['extents'] = [box.x, box.y, box.width, box.height]
        except NotImplementedError:
            pass
        index = len(rows)
        rows.append(row)
        for child in node:
            if child is not None:
                visit(child, index)

    visit(frame, None)
    window = _window(qa, pid, shell)
    return dict(pid=pid, executable=str(shell), window=window, rows=rows, monotonic_ns=time.monotonic_ns())


def _snapshot(qa, pid, shell, out):
    data = snapshot(qa, pid, shell)
    out.write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding='utf-8')
    return data['window']


def _sample(qa, process, gateway, shell, out, scene):
    import pyatspi

    pid = process.pid
    chat = qa.observe(pid, lambda node: node.name == chat_label(scene), 'chat', timeout=35)
    win = _window(qa, pid, shell)
    frame = qa.observe(pid, lambda node: node.name == 'Aleph' and node.getRoleName() == 'frame', 'window')
    box = frame.queryComponent().getExtents(pyatspi.WINDOW_COORDS)
    scale = _scale(win, box.width, box.height)
    size = [str(round(v * scale)) for v in scene['window']]
    wid = str(win['id'])
    qa.xdotool('windowactivate', '--sync', wid, 'windowsize', wid, *size, 'windowmove', wid, '40', '40')
    time.sleep(4)
    if not chat.queryAction().doAction(0):
        raise ValueError('Cannot open West Lake chat')
    qa.observe(pid, lambda node: node.name == scene['messages'][-2]['text'], 'user message')
    time.sleep(2)
    window = _snapshot(qa, pid, shell, out / 'before.json')
    if window['id'] != win['id']:
        raise ValueError('Window changed while opening chat')
    event = dict(event='ready', shell_pid=pid, executable=str(shell), window_id=window['id'],
                 core_pid=gateway.child.pid if gateway.child else None, monotonic_ms=time.monotonic_ns() / 1e6)
    (out / 'events.jsonl').write_text(json.dumps(event) + '\n')
    with (out / 'frames.jsonl').open('w') as log:
        for i in range(8):
            if gateway.child and gateway.child.poll() is not None:
                raise ValueError('Gateway exited during capture')
            if _window(qa, pid, shell) != window:
                raise ValueError('Window changed during capture')
            path = out / f'frame-{i}.png'
            start = time.monotonic_ns() / 1e6
            subprocess.run(['import', '-window', wid, path], check=True, timeout=10)
            end = time.monotonic_ns() / 1e6
            if not i:
                origin = start
            row = dict(frame=i, file=path.name, start_ms=start, end_ms=end,
                       video_ms=start - origin, sha256=qa.s2.sha256(path))
            print(json.dumps(row), file=log, flush=True)
            time.sleep(0.12)
    _snapshot(qa, pid, shell, out / 'after.json')


def capture_native(server, shell, out, scene, theme, *, fixture_socket=None, check_cancelled=None):
    with native_session(server, shell, out, scene, theme, fixture_socket=fixture_socket,
                        check_cancelled=check_cancelled) as (qa, process, gateway, _):
        _sample(qa, process, gateway, shell, out, scene)


@contextmanager
def native_session(server, shell, out, scene, theme, *, fixture_socket=None, check_cancelled=None, live_fixture=None,
                   translucency=None, gsk_renderer=None, model_fixture=False):
    """Use LIGHT_XVFB=1 in a private Xvfb and D-Bus session. A forwarded socket is layout-only."""
    if sys.platform != 'linux' or os.getenv('LIGHT_XVFB') != '1' or not all(
            os.getenv(k) for k in ('DISPLAY', 'DBUS_SESSION_BUS_ADDRESS')):
        raise ValueError('Use LIGHT_XVFB=1 xvfb-run -a dbus-run-session on an isolated Linux machine')
    if not out.is_dir() or any(out.iterdir()):
        raise ValueError('Native capture requires an empty output directory')
    if (server is None) != (fixture_socket is not None) or (fixture_socket and not fixture_socket.is_socket()):
        raise ValueError('Provide a local Gateway or a private fixture socket')
    if model_fixture and (live_fixture is not None or server is None):
        raise ValueError('Model choices require the seeded local Gateway')
    if live_fixture is not None and server is None:
        raise ValueError('A live fixture requires a local Gateway')
    for binary, name in ((shell, 'aleph-nsh-shell'), (server, 'aleph-server')):
        if binary is not None and (binary.name != name or not binary.is_file() or not os.access(binary, os.X_OK)):
            raise ValueError(f'Expected executable {name}')
    try:
        import run_linux as qa
    except ImportError as error:
        raise ValueError(f'Missing Linux capture dependency: {error}') from error

    build = {str(p): qa.s2.sha256(p) for p in (shell, server) if p}
    with (out / 'scene.json').open('x', encoding='utf-8') as recorded:
        json.dump(scene, recorded, ensure_ascii=False, indent=2)
    (out / 'build.json').write_text(json.dumps(build, indent=2))
    with tempfile.TemporaryDirectory(prefix='linuxqa-') as tmp, (out / 'process.log').open('w') as log:
        root = Path(tmp)
        home, aleph = root / 'home', root / 'aleph'
        home.mkdir(mode=0o700)
        aleph.mkdir(mode=0o700)
        env = {k: os.environ[k] for k in ('PATH', 'DISPLAY', 'DBUS_SESSION_BUS_ADDRESS', 'XAUTHORITY',
                                        'XDG_RUNTIME_DIR', 'TMPDIR', 'GDK_SCALE') if k in os.environ}
        env.update(HOME=str(home), ALEPH_HOME=str(aleph), NO_PROXY='127.0.0.1,localhost',
                   LANG='C.UTF-8', RUST_LOG='warn', GDK_BACKEND='x11', GTK_A11Y='atspi')
        if gsk_renderer:
            env['GSK_RENDERER'] = gsk_renderer
        port = qa.s2.fixture_port()
        qa.s2.write_config(aleph, port, None)
        with (aleph / 'config.toml').open('a') as config:
            config.write('\n[general]\nlanguage = "zh-Hans"\n')
        appearance = aleph / 'appearance/desktop.json'
        appearance.parent.mkdir()
        appearance.write_text(json.dumps(appearance_record(scene, theme, translucency)))
        model = None

        def stop_gateway():
            if gateway.child:
                qa.s2.require(gateway.stop() == 0, 'Gateway did not exit cleanly')

        with ExitStack() as cleanup:
            if live_fixture is not None:
                gateway, model = cleanup.enter_context(live_fixture)
            else:
                gateway = qa.s2.Gateway(server, root, env, port, log)
            if server and live_fixture is None:
                from desktop_light_fixture import seed_scene
                seed_scene(aleph, scene)
                if model_fixture:
                    from fixture_provider import install
                    provider = install(aleph, root / 'ready', root / 'release', root / 'web-release',
                                       out / 'provider.log', alternate_model='qa-s3-alt')
                    cleanup.callback(provider.server_close)
                    cleanup.callback(provider.shutdown)
                cleanup.callback(stop_gateway)
                gateway.start('gw.sock', graceful_shutdown=True)
            if check_cancelled:
                check_cancelled()
            manager = subprocess.Popen(['openbox'], env=env, cwd=root, stdout=log, stderr=log)
            cleanup.callback(qa.s2.stop, manager)
            deadline = time.monotonic() + 6
            while subprocess.run(['wmctrl', '-m'], env=env, stdout=log, stderr=log, timeout=5).returncode:
                if manager.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError('Openbox did not become ready')
                time.sleep(0.05)
            env.update(ALEPH_SHELL_PANEL='tsx', ALEPH_SHELL_HOTKEY='disabled',
                       ALEPH_SHELL_PANEL_IPC=str(fixture_socket or gateway.endpoint))
            if check_cancelled:
                check_cancelled()
            process = subprocess.Popen([shell], env=env, cwd=root, stdout=log, stderr=log)
            cleanup.callback(qa.s2.stop, process)
            if check_cancelled:
                check_cancelled()
            yield qa, process, gateway, model
            (out / 'appearance.json').write_bytes(appearance.read_bytes())
