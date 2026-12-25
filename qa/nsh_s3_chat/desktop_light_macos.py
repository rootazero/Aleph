"""Capture the steady West Lake scene in an isolated macOS desktop process."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import time

import numpy as np
from PIL import Image

from motion_video import capture_gaps
from desktop_light_fixture import chat_label, save, seed_scene
from run import native_press, s2


HERE = Path(__file__).resolve().parent


def read_snapshot(command):
    # AX, CG and ScreenCaptureKit can briefly disagree during layout. Repeat
    # only the same read-only probe, never an input event or a different PID.
    for attempt in range(6):
        try:
            return subprocess.check_output(command, text=True, timeout=15, stderr=subprocess.PIPE)
        except subprocess.CalledProcessError as error:
            message = error.stderr or ''
            if attempt == 5 or not message.startswith((
                'No visible Aleph window:', 'Cannot match visible Aleph window to pid, executable and AX frame'
            )):
                error.add_note(message)
                raise
            time.sleep(.1)


def verify_owner(snapshot, pid, shell, window):
    if (snapshot['pid'] != pid or snapshot['window_id'] != window['id'] or
            Path(snapshot['executable']) != shell or window['name'] != 'Aleph' or
            not window['onscreen'] or window['layer'] != 0 or
            snapshot['bounds'][2:] != [window['width'], window['height']]):
        raise ValueError('AX and ScreenCaptureKit do not identify the launched NSH window')


def record_video(out, frames):
    # Keep the original pixels and capture spacing. These are steady-state samples, not display FPS.
    with (out / 'frames.ffconcat').open('w') as manifest:
        for i, row in enumerate(frames):
            print(f"file {row['file']}\noption framerate 1000", file=manifest)
            if i + 1 < len(frames):
                print('duration', (frames[i + 1]['video_ms'] - row['video_ms']) / 1000, file=manifest)
    subprocess.run(['ffmpeg', '-nostdin', '-loglevel', 'error', '-f', 'concat', '-safe', '0', '-i',
                    'frames.ffconcat', '-fps_mode', 'passthrough', '-c:v', 'png', 'window.mov'],
                   cwd=out, check=True, timeout=30)
    data = subprocess.check_output(['ffprobe', '-v', 'error', '-select_streams', 'v:0', '-show_entries',
                                    'frame=best_effort_timestamp_time', '-of', 'json', out / 'window.mov'], timeout=15)
    times = [float(row['best_effort_timestamp_time']) * 1000 for row in json.loads(data)['frames']]
    if capture_gaps(frames, times):
        raise ValueError('Incomplete native recording')
    return times


def observed_layout(rows, scene):
    labels = {label: row['bounds'] for row in rows if 'bounds' in row for label in row['labels']}
    names = dict(rail='desktop-chat-sidebar', main='panel-main-pane', viewport='chat-transcript',
                 body=scene['messages'][-1]['text'].replace('**', ''), field='消息',
                 send='发送' if '发送' in labels else '语音对话',
                 notification='通知', toggle='展开工作区')
    layout = {key: labels[label] for key, label in names.items() if label in labels}
    # The last Copy belongs to the reply. Earlier ones can belong to user messages.
    for key, first, last in [('last_action', '复制消息', '重试上一条提示'), ('tools', '添加附件', '会话操作')]:
        if first in labels and last in labels:
            x, y, _, h = labels[first]
            x2, y2, w2, h2 = labels[last]
            if x < x2 and max(y, y2) < min(y + h, y2 + h2):
                layout[key] = [x, min(y, y2), x2 + w2 - x, max(y + h, y2 + h2) - min(y, y2)]
    return layout


def scene_visible(rows, scene):
    user, reply = scene['messages'][-2:]
    labels = {label for row in rows if row['role'] in ('AXHeading', 'AXStaticText') for label in row['labels']}
    return {scene['title'], user['text'], reply['text'].replace('**', ''),
            ' → '.join(reply['map']['stops']), reply['after_map'].split('\n')[-1]} <= labels


def screenshot(desktop, pid, window, scale, path):
    size = tuple(round(window[key] * scale) for key in ('width', 'height'))
    for attempt in range(3):
        if attempt:
            desktop.bring_to_front(pid)
            time.sleep(0.4)
        if desktop.main_window(pid) != window:
            raise ValueError('Owned NSH window changed during capture')
        start = time.monotonic_ns() / 1e6
        subprocess.run(['screencapture', '-x', '-o', f'-l{window["id"]}', path], check=True, timeout=10)
        end = time.monotonic_ns() / 1e6
        with Image.open(path) as image:
            if image.size == size:
                return start, end
        path.rename(path.with_suffix(f'.invalid-{attempt}.png'))
    raise ValueError(f'Expected full NSH window, {size} pixels')


def choose_frame(out, frames, scale, field):
    # Compare only the one-point caret strip against the blank strip immediately to its left.
    choice = dict(frame=frames[-1]['frame'], hidden=False, contrast=[])
    if not field:
        return choice
    x, y, _, height = field
    cx = round(x * scale)
    width = max(1, round(scale))
    box = (cx - width, round((y + height / 4) * scale), cx + width, round((y + 3 * height / 4) * scale))
    choice['pixel_box'] = box
    for row in frames:
        with Image.open(out / row['file']) as image:
            strip = np.asarray(image.crop(box).convert('RGB'), dtype=np.int16)
        contrast = np.abs(strip[:, :width] - strip[:, width:]).max(axis=2)
        choice['contrast'].append(float(np.median(contrast)))
    # Require both a distinct stroke and a blank phase to establish that this is a blink.
    scores = choice['contrast']
    if min(scores) <= 8 and max(scores) >= 60:
        choice.update(frame=frames[scores.index(min(scores))]['frame'], hidden=True)
    return choice


def sample(desktop, gateway, pid, scene, out):
    subprocess.check_output([desktop.session_ax, 'size', str(pid), *map(str, scene['window'])], timeout=10)
    time.sleep(0.6)
    native_press(desktop, pid, chat_label(scene))
    time.sleep(2)
    window = desktop.main_window(pid)
    if not window or not window['onscreen']:
        raise ValueError('Missing visible NSH desktop window')

    def snapshot(name):
        data = json.loads(read_snapshot([desktop.root / 'desktop_light_capture', str(pid), str(window['id'])]))
        save(out / name, data)
        verify_owner(data, pid, desktop.shell, window)
        return data

    before = snapshot('before.json')
    event = dict(event='ready', monotonic_ms=time.monotonic_ns() / 1e6, shell_pid=pid, core_pid=gateway.child.pid,
                 window=window, scale=before['scale'], executable=before['executable'])
    (out / 'events.jsonl').write_text(json.dumps(event) + '\n', encoding='utf-8')
    frames = []
    with (out / 'frames.jsonl').open('w') as log:
        for index in range(8):
            if gateway.child.poll() is not None:
                raise ValueError('Gateway exited during capture')
            file = f'frame-{index}.png'
            start, end = screenshot(desktop, pid, window, before['scale'], out / file)
            frames.append(dict(frame=index, file=file, start_ms=start, end_ms=end,
                               video_ms=start - frames[0]['start_ms'] if frames else 0,
                               sha256=s2.sha256(out / file)))
            print(json.dumps(frames[-1]), file=log, flush=True)
    after = snapshot('after.json')
    return before, after, window, frames


@contextmanager
def capture_signals():
    cancelled = False

    def terminate(signum, frame):
        nonlocal cancelled
        cancelled = True

    def check_cancelled():
        if cancelled:
            raise SystemExit(128 + signal.SIGTERM)

    previous = signal.signal(signal.SIGTERM, terminate)
    try:
        yield check_cancelled
    finally:
        signal.signal(signal.SIGTERM, previous)
        check_cancelled()


def appearance_record(scene, theme, translucency):
    # The scene's numeric font_scale is a geometry multiplier, not a Rust FontScale.
    preferences = dict(version=1, revision=1, themeRevision=1, scheme=theme,
                       size=dict(kind='scale', value=scene.get('text_size', 'default')))
    if translucency is not None:
        preferences['translucency'] = translucency
    return preferences


def capture(server, shell, out, scene, theme, *, exercise=None, translucency=None):
    if shell.name != 'aleph-nsh-shell' or server.name != 'aleph-server':
        raise ValueError('Expected aleph-nsh-shell and aleph-server executables')
    if sys.platform != 'darwin':
        raise ValueError('macOS capture requires a Mac')
    for binary in (server, shell):
        if not binary.is_file() or not os.access(binary, os.X_OK):
            raise ValueError(f'Not executable: {binary}')
    for tool in ('swiftc', 'ffmpeg', 'ffprobe', 'screencapture'):
        if not shutil.which(tool):
            raise ValueError(f'Missing capture tool: {tool}')
    save(out / 'build.json', {str(path): s2.sha256(path) for path in (server, shell)})
    # An explicit IPC directory lets the data and build cache stay on a
    # workspace volume even when it cannot host trusted sockets.
    parent = os.environ.get('ALEPH_QA_DATA_DIR', '/tmp')
    with tempfile.TemporaryDirectory(prefix='aleph-scene-', dir=parent) as tmp:
        root = Path(tmp)
        home, aleph = root / 'home', root / 'aleph'
        for path in (home, aleph):
            path.mkdir(mode=0o700)
        env = dict(HOME=str(home), ALEPH_HOME=str(aleph), PATH=os.environ['PATH'],
                   RUST_LOG='info', NO_PROXY='127.0.0.1,localhost')
        for source in (HERE.parent / 'nsh_s2_shell/winlist.swift', HERE.parent / 'nsh_s2_shell/session_restart_ax.swift',
                       HERE / 'desktop_light_capture.swift'):
            subprocess.run(['swiftc', '-module-cache-path', root / 'swift-cache', source, '-o', root / source.stem],
                           check=True, timeout=120, env=env)
        port = s2.fixture_port()
        s2.write_config(aleph, port, None)
        with (aleph / 'config.toml').open('a') as config:
            config.write('\n[general]\nlanguage = "zh-Hans"\n')
        seed_scene(aleph, scene)
        appearance = aleph / 'appearance/desktop.json'
        appearance.parent.mkdir()
        preferences = appearance_record(scene, theme, translucency)
        save(appearance, preferences)
        with capture_signals() as check_cancelled, (out / 'gateway.log').open('w') as log:
            class CaptureGateway(s2.Gateway):
                def https_ready(self, certificate=None):
                    check_cancelled()
                    return super().https_ready(certificate)

            class CaptureDesktop(s2.Desktop):
                def main_window(self, pid):
                    check_cancelled()
                    window = super().main_window(pid)
                    check_cancelled()
                    return window

            desktop = CaptureDesktop(shell, root / 'winlist', root,
                                     {**env, 'ALEPH_SHELL_PANEL': 'tsx', 'ALEPH_SHELL_HOTKEY': 'disabled'}, out)
            desktop.session_ax = root / 'session_restart_ax'
            gateway = CaptureGateway(server, root, env, port, log)
            try:
                gateway.start('gw.sock', graceful_shutdown=True)
                check_cancelled()
                ipc = {'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint)}
                desktop.run('initial', ipc, settle=4, capture_screen=False)
                check_cancelled()
                key, layout = desktop.layout()
                desktop.write_layout(key, {**layout, 'active': s2.tabs('chat')[0]})

                def audit(pid):
                    nonlocal result
                    result = sample(desktop, gateway, pid, scene, out)
                    if exercise:
                        exercise(desktop, gateway, pid, result[0], result[2])

                result = None
                check_cancelled()
                desktop.run('chat', ipc, settle=4, action=audit, capture_screen=False)
                check_cancelled()
                shutil.copyfile(appearance, out / 'appearance.json')
            finally:
                exit_code = gateway.stop() if gateway.child is not None else None
            s2.require(exit_code == 0, 'Gateway did not exit cleanly')
    before, after, window, frames = result
    times = record_video(out, frames)
    layout = observed_layout(after['rows'], scene)
    stable = (before['bounds'] == after['bounds'] and before['scale'] == after['scale'] and
              observed_layout(before['rows'], scene) == layout)
    choice = choose_frame(out, frames, after['scale'], layout.get('field') if stable else None)
    selected = frames[choice['frame']]
    trace = dict(source='nsh', platform='macos', shell_pid=before['pid'], executable=before['executable'],
                 window=window, frames=frames, timestamps_ms=times, frame=selected['frame'], caret=choice,
                 sha256=selected['sha256'], intervals_ms=[b - a for a, b in zip(times, times[1:])],
                 video='window.mov', video_sha256=s2.sha256(out / 'window.mov'))
    prefs = json.loads((out / 'appearance.json').read_text())
    checks = dict(stable=stable, caret_hidden=choice['hidden'],
                  transcript=all(scene_visible(snapshot['rows'], scene) for snapshot in (before, after)),
                  appearance=(prefs['scheme'] == theme and prefs['size'] == preferences['size']
                              and (translucency is None or prefs.get('translucency') == translucency)))
    return dict(theme=theme, scale=after['scale'], trace=trace, layout=layout, scene_checks=checks)
