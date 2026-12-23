"""Capture an isolated Windows NSH window and replay its raw evidence offline."""
import ctypes
from ctypes import wintypes
import json
import os
from pathlib import Path, PureWindowsPath
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import uuid

from run import s2


def save(path, data):
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')


def seed_scene(profile, scene):
    # Windows session directories have underscores, but the metadata key retains colons.
    s2.seed_session_history(profile, index=False)
    key = 'agent:main:main:s120'
    folder = profile / 'data/sessions' / (key.replace(':', '_') if os.name == 'nt' else key)
    metadata = folder / 'metadata.json'
    meta = json.loads(metadata.read_text(encoding='utf-8'))
    now = int(time.time())
    meta.update(topic=scene['title'], last_active_at=now, message_count=len(scene['messages']))
    save(metadata, meta)
    with (folder / 'transcript.jsonl').open('w', encoding='utf-8') as transcript:
        for index, row in enumerate(scene['messages']):
            text = row['text']
            if 'map' in row:
                route = row['map']
                text += (f"\n\n**{route['title']}**　{route['summary']}\n\n" +
                         ' → '.join(route['stops']) + '\n\n' + row['after_map'])
            message = dict(id=f'west-lake-{index}', role=row['role'], content=text,
                           timestamp=now - len(scene['messages']) + index, metadata=None,
                           input_tokens=0, output_tokens=0, tool_call_id=None, tool_name=None)
            print(json.dumps(message, ensure_ascii=False), file=transcript)


def wait_for(child, probe, timeout):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if child.poll() is not None:
            raise RuntimeError(f'Process {child.pid} exited with {child.returncode}')
        value = probe()
        if value:
            return value
        time.sleep(0.2)
    raise TimeoutError(f'Timed out waiting for {probe.__name__}')


def sample(gateway, child, server, shell, scene, out):
    from PIL import ImageGrab
    from pywinauto import Desktop
    import win32api
    import win32gui
    import win32process

    user = ctypes.windll.user32
    desktop = Desktop(backend='uia')

    def owned_window():
        return next((w for w in desktop.windows(process=child.pid) if w.window_text() == 'Aleph'), None)

    window = wait_for(child, owned_window, 35)
    hwnd = window.handle
    window.set_focus()
    work = win32api.GetMonitorInfo(win32api.MonitorFromWindow(hwnd))['Work']

    def bounds():
        if (child.poll() is not None or gateway.poll() is not None or
                win32process.GetWindowThreadProcessId(hwnd)[1] != child.pid or
                win32gui.GetForegroundWindow() != hwnd or win32gui.IsIconic(hwnd) or
                not win32gui.IsWindowVisible(hwnd) or win32gui.GetWindowText(hwnd) != 'Aleph'):
            raise ValueError('Lost the foreground NSH window or its Gateway')
        x, y, r, b = win32gui.GetWindowRect(hwnd)
        cx, cy = win32gui.ClientToScreen(hwnd, (0, 0))
        _, _, w, h = win32gui.GetClientRect(hwnd)
        dpi = user.GetDpiForWindow(wintypes.HWND(hwnd))
        if not dpi or not (x <= cx < cx + w <= r and y <= cy < cy + h <= b):
            raise ValueError('Invalid NSH client bounds or DPI')
        return dict(outer=[x, y, r - x, b - y], client=[cx, cy, w, h], dpi=dpi)

    def snapshot(name):
        data = bounds()
        rows = []
        for node in window.descendants():
            info = node.element_info
            if info.name or info.automation_id:
                box = node.rectangle()
                rows.append(dict(role=info.control_type, name=info.name, automation_id=info.automation_id,
                                 bounds=[box.left, box.top, box.width(), box.height()]))
        # DWMWA_CAPTION_BUTTON_BOUNDS is relative to the outer window.
        box = wintypes.RECT()
        status = ctypes.windll.dwmapi.DwmGetWindowAttribute(wintypes.HWND(hwnd), 5, ctypes.byref(box),
                                                            ctypes.sizeof(box))
        caption = None
        x, y, _, _ = data['outer']
        if status == 0 and box.right > box.left and box.bottom > box.top:
            caption = [x + box.left, y + box.top, box.right - box.left, box.bottom - box.top]
        data.update(pid=child.pid, hwnd=hwnd, executable=str(shell), work=list(work), rows=rows,
                    caption=caption, caption_status=status, monotonic_ms=time.monotonic_ns() / 1e6)
        save(out / name, data)
        return data

    initial = bounds()
    _, _, ow, oh = initial['outer']
    _, _, cw, ch = initial['client']
    left, top, right, bottom = work
    width, height = [round(n * initial['dpi'] / 96) for n in scene['window']]
    ow, oh = min(width + ow - cw, right - left), min(height + oh - ch, bottom - top)
    win32gui.SetWindowPos(hwnd, 0, (left + right - ow) // 2, (top + bottom - oh) // 2, ow, oh, 0)

    def open_chat():
        return next((node for node in window.descendants()
                     if node.element_info.name == 'Open chat ' + scene['title']), None)

    time.sleep(1)
    try:
        node = wait_for(child, open_chat, 15)
    except TimeoutError:
        snapshot('unopened.json')
        raise
    rect = node.rectangle().mid_point()
    bounds()
    if win32gui.GetAncestor(win32gui.WindowFromPoint((rect.x, rect.y)), 2) != hwnd:
        raise ValueError('An unrelated window covers the chat row')
    node.click_input()
    cx, cy, cw, _ = bounds()['client']
    win32api.SetCursorPos((cx + cw // 2, cy + 2))
    time.sleep(2)
    before = snapshot('before.json')
    x, y, w, h = before['outer']
    cx, cy, cw, ch = before['client']
    if not (left <= x and top <= y and x + w <= right and y + h <= bottom):
        raise ValueError('NSH window is outside the work area')
    event = dict(event='ready', shell_pid=child.pid, core_pid=gateway.pid, hwnd=hwnd,
                 executable=str(shell), server=str(server), monotonic_ms=time.monotonic_ns() / 1e6)
    (out / 'events.jsonl').write_text(json.dumps(event) + '\n', encoding='utf-8')
    with (out / 'frames.jsonl').open('w', encoding='utf-8') as log:
        for index in range(8):
            if any(before[k] != v for k, v in bounds().items()):
                raise ValueError('NSH window moved during capture')
            start = time.monotonic_ns() / 1e6
            image = ImageGrab.grab((x, y, x + w, y + h), all_screens=True)
            end = time.monotonic_ns() / 1e6
            if index == 0:
                first = start
            if image.size != (w, h) or any(before[k] != v for k, v in bounds().items()):
                raise ValueError('Incomplete or unstable NSH capture')
            outer, file = f'outer-{index}.png', f'frame-{index}.png'
            image.save(out / outer)
            image.crop((cx - x, cy - y, cx - x + cw, cy - y + ch)).save(out / file)
            row = dict(frame=index, file=file, start_ms=start, end_ms=end, video_ms=start - first,
                       sha256=s2.sha256(out / file), outer_sha256=s2.sha256(out / outer))
            print(json.dumps(row), file=log, flush=True)
            time.sleep(0.12)
    snapshot('after.json')


def capture_raw(server, shell, out, scene, theme):
    if sys.platform != 'win32' or shell.name != 'aleph-nsh-shell.exe' or server.name != 'aleph-server.exe':
        raise ValueError('Expected Windows with aleph-nsh-shell.exe and aleph-server.exe')
    import win32ts
    session = win32ts.ProcessIdToSessionId(os.getpid())
    if not session or session != win32ts.WTSGetActiveConsoleSessionId():
        raise ValueError('Expected the interactive test console session')
    digests = {str(path): s2.sha256(path) for path in (server, shell)}
    save(out / 'build.json', digests)
    save(out / 'scene.json', scene)
    active = ctypes.windll.user32.SetThreadDpiAwarenessContext
    active.restype = wintypes.HANDLE
    previous = active(wintypes.HANDLE(-4))
    if not previous:
        raise OSError('Unable to select per-monitor DPI coordinates')
    try:
        run_isolated(server, shell, scene, theme, out, digests)
    finally:
        active(wintypes.HANDLE(previous))


def run_isolated(server, shell, scene, theme, out, digests):
    import win32api
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    try:
        from nsh_desktop_ipc_windows import check_windows_image, established_peer
    finally:
        sys.path.pop(0)

    with tempfile.TemporaryDirectory(prefix='winqa-', dir=out) as tmp, (out / 'shell.log').open('w') as log:
        root = Path(tmp)
        home, profile = root / 'home', root / 'profile'
        for path in (home, profile, home / 'roaming', home / 'local', home / 'tmp'):
            path.mkdir()
        port = s2.fixture_port()
        s2.write_config(profile, port, None)
        with (profile / 'config.toml').open('a', encoding='utf-8') as config:
            config.write('\n[general]\nlanguage = "zh-Hans"\n')
        seed_scene(profile, scene)
        appearance = profile / 'appearance/desktop.json'
        appearance.parent.mkdir()
        save(appearance, dict(version=1, revision=1, themeRevision=1, scheme=theme,
                              size=dict(kind='scale', value='default')))
        pipe = r'\\.\pipe\winqa-' + uuid.uuid4().hex
        env = {k: v for k, v in os.environ.items() if not k.startswith('ALEPH_')}
        env.update(ALEPH_HOME=str(profile), USERPROFILE=str(home), HOME=str(home), APPDATA=str(home / 'roaming'),
                   LOCALAPPDATA=str(home / 'local'), TEMP=str(home / 'tmp'), TMP=str(home / 'tmp'),
                   ALEPH_SHELL_PANEL='tsx', ALEPH_SHELL_HOTKEY='disabled', NO_PROXY='127.0.0.1,localhost')

        def listening():
            try:
                with socket.create_connection(('127.0.0.1', port), timeout=1):
                    return True
            except OSError:
                return False

        pointer = win32api.GetCursorPos()
        gateway = subprocess.Popen([server, '--bind', '127.0.0.1', '--port', str(port), '--bundled-content-only',
                                    '--desktop-ipc', pipe, '--desktop-shutdown-stdin', 'start'],
                                   cwd=root, env=env, stdin=subprocess.PIPE, stdout=log, stderr=subprocess.STDOUT,
                                   creationflags=subprocess.CREATE_NO_WINDOW)
        try:
            wait_for(gateway, listening, 100)
            with established_peer(pipe, gateway, digests[str(server)]):
                pass
            child = subprocess.Popen([shell], cwd=root, env={**env, 'ALEPH_SHELL_PANEL_IPC': pipe},
                                     stdout=log, stderr=subprocess.STDOUT)
            try:
                check_windows_image(ctypes.WinDLL('kernel32', use_last_error=True), child, digests[str(shell)])
                sample(gateway, child, server, shell, scene, out)
                shutil.copyfile(appearance, out / 'appearance.json')
            finally:
                s2.stop(child)
        finally:
            try:
                # The desktop shutdown protocol ignores EOF and requires this byte.
                gateway.communicate(input=b'\n', timeout=90)
            finally:
                s2.stop(gateway)
                win32api.SetCursorPos(pointer)
        if gateway.returncode:
            raise RuntimeError(f'Gateway exited with {gateway.returncode}')


def capture(server, shell, out, scene, theme):
    try:
        capture_raw(server, shell, out, scene, theme)
        return replay(out, scene, theme)
    except ImportError as exc:
        raise RuntimeError(f'Missing Windows capture dependency: {exc}') from exc


def verify_frames(out, before, frames):
    from PIL import Image

    x, y, w, h = before['outer']
    cx, cy, cw, ch = before['client']
    if len(frames) < 2 or not (x <= cx < cx + cw <= x + w and y <= cy < cy + ch <= y + h):
        raise ValueError('Missing frames or invalid NSH client bounds')
    previous = -1
    for index, row in enumerate(frames):
        start, end = row['start_ms'], row['end_ms']
        file, outer = out / f'frame-{index}.png', out / f'outer-{index}.png'
        if (row['frame'] != index or row['file'] != file.name or not previous < start <= end or
                row['video_ms'] != start - frames[0]['start_ms'] or row['sha256'] != s2.sha256(file) or
                row['outer_sha256'] != s2.sha256(outer)):
            raise ValueError(f'Invalid frame identity, digest or timing at {index}')
        previous = end
        with Image.open(outer) as full, Image.open(file) as shot:
            crop = (cx - x, cy - y, cx - x + cw, cy - y + ch)
            if (full.size != (w, h) or shot.size != (cw, ch) or
                    full.crop(crop).tobytes() != shot.tobytes()):
                raise ValueError('Shot does not contain the complete NSH client')


def replay(out, scene, theme):
    """Reconstruct geometry without access to a desktop or to the Windows executables."""
    from desktop_light_macos import choose_frame, observed_layout, record_video, scene_visible

    def load(name):
        return json.loads((out / name).read_text(encoding='utf-8'))

    if load('scene.json') != scene:
        raise ValueError('Windows capture does not match the declared scene')
    event, build = load('events.jsonl'), load('build.json')
    before, after = load('before.json'), load('after.json')
    for key, name in [('executable', 'aleph-nsh-shell.exe'), ('server', 'aleph-server.exe')]:
        path = PureWindowsPath(event[key])
        if not path.is_absolute() or path.name != name or event[key] not in build:
            raise ValueError('Missing Windows executable identity')
    identity = ('pid', 'hwnd', 'executable', 'dpi', 'outer', 'client', 'caption')
    if (event['event'] != 'ready' or before['pid'] != event['shell_pid'] or before['hwnd'] != event['hwnd'] or
            before['executable'] != event['executable'] or before['dpi'] <= 0 or
            any(before[key] != after[key] for key in identity)):
        raise ValueError('Windows capture does not identify a single stable NSH window')
    frames = [json.loads(line) for line in (out / 'frames.jsonl').read_text(encoding='utf-8').splitlines()]
    verify_frames(out, before, frames)
    if not (before['monotonic_ms'] <= event['monotonic_ms'] <= frames[0]['start_ms'] and
            frames[-1]['end_ms'] <= after['monotonic_ms']):
        raise ValueError('Frames outside the UI Automation snapshots')
    scale = before['dpi'] / 96
    cx, cy, cw, ch = before['client']
    window = dict(id=before['hwnd'], width=cw / scale, height=ch / scale,
                  outer=before['outer'], client=before['client'], dpi=before['dpi'])
    caption = before['caption']
    if caption and cx <= caption[0] < cx + cw and caption[1] < cy + ch and caption[1] + caption[3] > cy:
        window['right_inset'] = (cx + cw - caption[0]) / scale

    def controls(snapshot):
        rows = []
        for node in snapshot['rows']:
            x, y, w, h = node['bounds']
            labels = [node['name'], node.get('automation_id', '')]
            role = 'AXStaticText' if node['role'] == 'Text' else node['role']
            logical = [(x - cx) / scale, (y - cy) / scale, w / scale, h / scale]
            rows.append(dict(role=role, labels=labels, bounds=logical))
        return rows

    first, last = controls(before), controls(after)
    layout = observed_layout(last, scene)
    stable = observed_layout(first, scene) == layout
    choice = choose_frame(out, frames, scale, layout.get('field') if stable else None)
    selected = frames[choice['frame']]
    # Replaying a second time must not ask ffmpeg to overwrite an earlier recording.
    with tempfile.TemporaryDirectory(dir=out) as tmp:
        folder = Path(tmp)
        for frame in frames:
            shutil.copyfile(out / frame['file'], folder / frame['file'])
        times = record_video(folder, frames)
        for name in ('frames.ffconcat', 'window.mov'):
            (folder / name).replace(out / name)
    trace = dict(source='nsh', platform='windows', shell_pid=before['pid'], executable=before['executable'],
                 window=window, frames=frames, timestamps_ms=times, frame=selected['frame'], caret=choice,
                 sha256=selected['sha256'], intervals_ms=[b - a for a, b in zip(times, times[1:])],
                 video='window.mov', video_sha256=s2.sha256(out / 'window.mov'))
    prefs = load('appearance.json')
    last_turn = {**scene, 'messages': scene['messages'][-2:]}
    checks = dict(stable=stable, caret_hidden=choice['hidden'],
                  transcript=all(scene_visible(rows, last_turn) for rows in (first, last)),
                  appearance=(prefs['scheme'] == theme and prefs['size'] == dict(kind='scale', value='default')))
    unavailable = {}
    if 'right_inset' not in window:
        unavailable['right_inset'] = 'DWM did not expose caption buttons inside this client'
    if not choice['hidden']:
        unavailable['caret'] = 'No stable field with both blank and visible caret samples'
    return dict(theme=theme, scale=scale, trace=trace, layout=layout, scene_checks=checks, unavailable=unavailable)
