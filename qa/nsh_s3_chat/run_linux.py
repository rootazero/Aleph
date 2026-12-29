#!/usr/bin/env python3
"""Exercise native GTK Chat against a real Gateway with a loopback provider."""

import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import re
import socket
import sqlite3
import struct
import subprocess
import sys
import tempfile
import time

import gi
import pyatspi

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from nsh_s2_shell import run as s2
from nsh_s3_chat import fixture_provider

gi.require_version('GdkPixbuf', '2.0')
from gi.repository import GdkPixbuf  # noqa: E402 - select the GI version before import


def walk(node):
    yield node
    for index in range(node.childCount):
        child = node.getChildAtIndex(index)
        if child is not None:
            yield from walk(child)


def observe(pid, predicate, label, timeout=20):
    end = time.monotonic() + timeout
    names = []
    while time.monotonic() < end:
        desktop = pyatspi.Registry.getDesktop(0)
        app = next((item for item in desktop if item.get_process_id() == pid), None)
        if app is not None:
            try:
                nodes = list(walk(app))
                found = next((node for node in nodes if predicate(node)), None)
                if found is not None:
                    print('AT-SPI', label, found.getRoleName(), repr(found.name), flush=True)
                    return found
                names = [(node.getRoleName(), node.name) for node in nodes if node.name]
            except (RuntimeError, AttributeError):
                pass
        time.sleep(0.15)
    raise RuntimeError(f'{label} missing from {names[-70:]}')


def one_window(pid):
    mapped = subprocess.check_output(['wmctrl', '-lp'], text=True, timeout=5)
    rows = [row for row in mapped.splitlines() if row.split()[2] == str(pid)]
    s2.require(len(rows) == 1 and rows[0].endswith(' Aleph'),
               f'expected one titled Aleph window, got {rows}')
    return rows[0].split()[0]


def verify_image_preview(pid, root, attachment):
    observe(pid, lambda item: item.name == f'Image preview for {attachment.name}', 'archived image preview')
    sample = GdkPixbuf.Pixbuf.new_from_file(str(attachment)).get_pixels()[:3]
    screenshot = root / 'image-preview.png'
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        subprocess.run(['scrot', '--focused', '--overwrite', str(screenshot)], check=True, timeout=5)
        image = GdkPixbuf.Pixbuf.new_from_file(str(screenshot))
        # Look for a horizontal strip in the unique fixture color, allowing JPEG rounding.
        pixels = image.get_pixels()
        channels = image.get_n_channels()
        stride = image.get_rowstride()
        for y in range(0, image.get_height(), 4):
            run = 0
            for x in range(0, image.get_width(), 4):
                pos = y * stride + x * channels
                match = all(abs(pixels[pos + i] - sample[i]) <= 3 for i in range(3))
                run = run + 1 if match else 0
                if run >= 8:
                    print('PASS rendered image pixels:', attachment.name, list(sample), x, y, flush=True)
                    return
        time.sleep(0.2)
    raise RuntimeError(f'fixture image color missing from {screenshot}')


def xdotool(*argv):
    subprocess.run(['xdotool', *argv], check=True, timeout=8)


@contextmanager
def desktop_rpc(endpoint, *, expected_pid=None):
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.settimeout(8)
        connection.connect(str(endpoint))
        if expected_pid is not None:
            layout = 'iII'
            peer = connection.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, struct.calcsize(layout))
            pid, uid, _ = struct.unpack(layout, peer)
            s2.require(pid == expected_pid and uid == os.getuid(), f'unexpected Desktop IPC peer: PID {pid}, UID {uid}')
        with connection.makefile('rwb') as stream:
            def call(request_id, method, params):
                payload = json.dumps({'jsonrpc': '2.0', 'id': request_id,
                                      'method': method, 'params': params}).encode()
                stream.write(len(payload).to_bytes(4, 'big') + payload)
                stream.flush()
                size = int.from_bytes(stream.read(4), 'big')
                s2.require(0 < size <= 1_048_576, f'invalid response for {method}')
                response = json.loads(stream.read(size))
                s2.require(response.get('id') == request_id and 'result' in response,
                           f'{method} failed: {response.get("error")}')
                return response['result']

            call(1, 'system.hello', {'protocol': {'major': 1, 'minor': 0},
                                    'client': {'name': 'linux-qa', 'version': '1',
                                               'platform': 'linux', 'ui_runtime': 'test'},
                                    'features': []})
            yield call


def read_run_observation(endpoint, session=None, cursor=None):
    with desktop_rpc(endpoint) as call:
        if session is None:
            sessions = call(2, 'sessions.list', {})['sessions']
            s2.require(len(sessions) == 1, 'expected exactly one Chat session')
            session = sessions[0]['key']
        history = call(3, 'chat.history', {'session_key': session,
                                           'run_observation': {'cursor': cursor} if cursor else {}})
        return session, history['run_observation']


def is_connected(item):
    return item.name in ('Connected', 'Connection: Connected') or bool(
        re.fullmatch(r'Connected · [0-9]+ active sessions?', item.name or ''))


def exercise(pid, root, ready, release, observation_endpoint=None, attachment=None, ime=False):
    observe(pid, is_connected, 'connected')
    window = one_window(pid)
    window_decimal = str(int(window, 16))
    xdotool('windowactivate', '--sync', window_decimal)
    entry = observe(pid, lambda item: item.name in ('Message', 'Open Chat', 'More: Chat'), 'Chat entry')
    if entry.name != 'Message':
        action = entry.queryAction()
        s2.require(action.nActions > 0 and action.doAction(0), 'could not activate the Chat tab')
    if attachment is not None:
        attach = observe(pid, lambda item: item.name == 'Attach files', 'attachment button')
        action = attach.queryAction()
        s2.require(action.nActions > 0 and action.doAction(0), 'could not open the native picker')
        observe(pid, lambda item: item.name == 'Open' and is_button(item), 'native Open panel')
        xdotool('key', 'ctrl+l')
        xdotool('type', '--clearmodifiers', str(attachment.parent) + '/')
        xdotool('key', 'Return')
        # GTK can complete the only filename while it opens the directory.
        selection = observe(pid, lambda item: item.name == f'Remove {attachment.name}' and is_button(item)
                            or (item.name or '').startswith(attachment.name) and item.getRoleName() == 'table row',
                            'fixture in picker or attached draft')
        if selection.getRoleName() == 'table row':
            bounds = selection.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
            s2.require(bounds.width > 0 and bounds.height > 0, f'invalid picker row bounds: {bounds}')
            xdotool('mousemove', str(bounds.x + min(60, bounds.width // 2)), str(bounds.y + bounds.height // 2),
                    'click', '1')
            open_button = observe(pid, lambda item: item.name == 'Open' and is_button(item)
                                  and item.getState().contains(pyatspi.STATE_SENSITIVE), 'open selected file')
            action = open_button.queryAction()
            s2.require(action.nActions > 0 and action.doAction(0), 'could not confirm the selected file')
        observe(pid, lambda item: item.name == attachment.name and item.getRoleName() == 'label'
                and item.parent.getRoleName() != 'table cell', 'attachment draft')
        xdotool('windowactivate', '--sync', window_decimal)
    composer = observe(pid, lambda item: item.name == 'Message', 'composer')
    bounds = composer.queryComponent().getExtents(pyatspi.WINDOW_COORDS)
    s2.require(bounds.width > 0 and bounds.height > 0, f'invalid composer bounds: {bounds}')
    xdotool('mousemove', '--window', window_decimal,
            str(bounds.x + bounds.width // 2), str(bounds.y + bounds.height // 2), 'click', '1')
    if attachment is not None:
        xdotool('type', '--clearmodifiers', 'Read the fixture attachment')
        send = observe(pid, lambda item: item.name == 'Send' and is_button(item)
                       and item.getState().contains(pyatspi.STATE_SENSITIVE), 'send attachment', 8)
        action = send.queryAction()
        s2.require(action.nActions > 0 and action.doAction(0), 'could not send the attachment')
        observe(pid, lambda item: fixture_provider.ATTACHMENT_REPLY in (item.name or ''),
                'attachment reply', 20)
        return window
    if ime:
        exercise_ime(pid, root)
        return window
    xdotool('type', '--clearmodifiers', 'desktophello')
    xdotool('key', 'Return')
    deadline = time.monotonic() + 22
    while not ready.exists() and time.monotonic() < deadline:
        time.sleep(0.1)
    s2.require(ready.exists() and not release.exists(), 'provider did not reach the held reply')

    def reply(item):
        return fixture_provider.REPLY in (item.name or '')

    observe(pid, reply, 'streaming reply before the provider closes', 5)
    if observation_endpoint:
        session, baseline = read_run_observation(observation_endpoint)
        s2.require(baseline['status'] == 'snapshot', 'expected a run snapshot')
        active = [marker['run_id'] for marker in baseline['markers'] if marker['phase'] == 'started']
        s2.require(len(active) == 1 and not any(marker['phase'] == 'finished' for marker in baseline['markers']),
                   'the held run must have one durable start and no durable finish')
    release.touch()
    observe(pid, lambda item: 'desktophello' in (item.name or '').lower(), 'user message', 12)
    observe(pid, reply, 'provider reply', 12)
    if observation_endpoint:
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            _, resumed = read_run_observation(observation_endpoint, session, baseline['cursor'])
            s2.require(resumed['status'] == 'changes', 'expected observation of the same prefix')
            if any(marker['phase'] == 'finished' and marker['run_id'] == active[0]
                   for marker in resumed['markers']):
                print('PASS native IPC run observation across two connections', flush=True)
                break
            time.sleep(0.2)
        else:
            raise RuntimeError('missing durable finish for the held run')
    written = list(root.rglob(fixture_provider.FILE))
    s2.require(len(written) == 1 and written[0].read_text() == 's3 edited line\n',
               f'unexpected tool output at {written}')
    s2.require(one_window(pid) == window, 'Chat moved to another window')
    return window


def exercise_observation(pid, aleph):
    coord = s2.seed_observation(aleph)

    def activate(label):
        button = observe(pid, lambda item: item.name == label, label)
        action = button.queryAction()
        s2.require(action.nActions > 0 and action.doAction(0), f'could not activate {label}')

    def state(label):
        observe(pid, lambda item: item.name == label, label)

    activate('Open Teams')
    activate('Open team S4 Release')
    state('S4 publish notes')
    state('pending')
    with sqlite3.connect(coord) as tasks:
        for _ in range(257):
            tasks.execute("UPDATE coord_tasks SET status = 'paused' WHERE id = 's4-visible-task'")
    activate('Refresh tasks')
    state('paused')
    state('S4 publish notes')
    print('PASS native GTK task board after observation retention expired', flush=True)


def exercise_team_details(pid, aleph):
    description = 'Publish the reviewed release checklist'
    result = 'Release checklist approved'
    replacement = 'S5 Native Release'

    def expect(name):
        return observe(pid, lambda item: item.name == name, name)

    def require_absent(*names):
        app = next(item for item in pyatspi.Registry.getDesktop(0) if item.get_process_id() == pid)
        s2.require(not any(item.name in names for item in walk(app)), f'unexpected Teams fields: {names}')

    activate(pid, 'Open Teams')
    expect('Open team S4 Release')
    require_absent('Open team S4 Private')
    activate(pid, 'Open team S4 Release')
    activate(pid, 'Open task S4 publish notes')
    expect(description)
    expect(result)
    activate(pid, 'Back to tasks')
    activate(pid, 'Open task Review next milestone')
    expect('Priority · normal')
    require_absent(description, result)

    activate(pid, 'Team details')
    activate(pid, 'Rename team')
    field = expect('Team name')
    bounds = field.queryComponent().getExtents(pyatspi.WINDOW_COORDS)
    window = str(int(one_window(pid), 16))
    xdotool('mousemove', '--window', window,
            str(bounds.x + bounds.width // 2), str(bounds.y + bounds.height // 2), 'click', '1')
    xdotool('key', 'ctrl+a')
    xdotool('type', '--clearmodifiers', replacement)
    activate(pid, 'Save team name')
    expect(replacement)
    activate(pid, 'All teams')
    expect(f'Open team {replacement}')
    require_absent('Open team S4 Private', 'Open team S4 Release')
    database = aleph / 'data' / 'teams.db'
    with sqlite3.connect(f'{database.as_uri()}?mode=ro', uri=True) as db:
        names = dict(db.execute('SELECT id, name FROM teams'))
    s2.require(names.get('s4-owned') == replacement and names.get('s4-foreign') == 'S4 Private',
               'Core did not persist the expected team names')
    print('PASS native GTK Teams details, task selection cleanup and scoped rename', flush=True)


def exercise_ime(pid, root):
    text = '中国'
    provider_log = root / 'provider.log'
    database = root / 'aleph' / 'data' / 'sessions.db'

    def user_messages():
        with sqlite3.connect(f'{database.as_uri()}?mode=ro', uri=True) as connection:
            rows = connection.execute(
                "SELECT payload_json FROM session_events WHERE event_type = 'user_message'"
            )
            return [json.loads(payload)['content']['text'] for (payload,) in rows]

    def draft_is(expected):
        def matches(item):
            if item.name != 'Message' and item.getRoleName() != 'text':
                return False
            try:
                actual = item.queryText().getText(0, -1)
            except (NotImplementedError, RuntimeError):
                return False
            return actual == expected
        return matches

    def require_unsent():
        s2.require(not user_messages(), 'Committing preedit sent a Core message')
        s2.require(not provider_log.exists() or not provider_log.stat().st_size,
                   'Committing preedit reached the fixture provider')

    engine = subprocess.check_output(['ibus', 'engine'], text=True, timeout=5).strip()
    s2.require(engine == 'libpinyin', f'expected the isolated IBus Pinyin engine, got {engine}')
    pinyin = ('z', 'h', 'o', 'n', 'g', 'g', 'u', 'o')
    xdotool('key', '--delay', '100', *pinyin, '1')
    observe(pid, draft_is(text), 'committed Chinese text in the composer', 8)
    require_unsent()
    xdotool('key', 'Return')
    observe(pid, lambda item: fixture_provider.REPLY in (item.name or ''), 'provider reply', 12)
    s2.require(user_messages() == [text], 'Core did not persist exactly one committed message')
    s2.require(provider_log.stat().st_size > 0, 'the committed message did not reach the provider')
    print('PASS native GTK Pinyin candidate selection and single persisted Chat message', flush=True)


def is_button(item):
    return item.getRoleName() in ('button', 'push button')


def activate(pid, name):
    button = observe(pid, lambda item: item.name == name and is_button(item), name)
    action = button.queryAction()
    s2.require(action.nActions > 0 and action.doAction(0), f'could not activate {name}')


def exercise_agent_file(pid, workspace_file):
    activate(pid, 'Open Agents')
    label = 'Open agent Main Agent'
    activate(pid, label)
    observe(pid, lambda item: item.name.startswith('Workspace files · '), 'Agent overview')
    activate(pid, 'Agent workspace files')
    activate(pid, 'Open file S5-native.md')
    observe(pid, lambda item: item.name == 'Synthetic native persona', 'file opened')
    activate(pid, 'Edit')
    field = observe(pid, lambda item: item.name == 'Workspace file contents', 'workspace file editor')
    bounds = field.queryComponent().getExtents(pyatspi.WINDOW_COORDS)
    window = str(int(one_window(pid), 16))
    xdotool('mousemove', '--window', window,
            str(bounds.x + bounds.width // 2), str(bounds.y + bounds.height // 2), 'click', '1')
    xdotool('key', 'ctrl+a')
    replacement = 'Updated native persona'
    xdotool('type', '--clearmodifiers', replacement)
    activate(pid, 'Save')
    observe(pid, lambda item: item.name == 'File saved.', 'saved after reread')
    observe(pid, lambda item: item.name == replacement, 'persisted file shown')
    s2.require(workspace_file.read_text(encoding='utf-8') == replacement, 'native edit did not reach disk')
    print('PASS native GTK Agent directory, detail and workspace write', flush=True)


def exercise_project_workspace(pid, aleph, folder):
    preview = 'S5 scoped workspace preview'
    activate(pid, 'Open Projects')
    observe(pid, lambda item: item.name == 'Open project S5 shared project room', 'visible project')
    app = next(item for item in pyatspi.Registry.getDesktop(0) if item.get_process_id() == pid)
    s2.require(not any(item.name == 'Open project S5 foreign project room' for item in walk(app)),
               'foreign project appeared in the directory')
    activate(pid, 'Open project S5 shared project room')
    activate(pid, 'Open workspace')
    activate(pid, 'Open folder empty')
    observe(pid, lambda item: item.name == 'This folder is empty.', 'empty folder')
    activate(pid, 'Parent folder')
    activate(pid, 'Open folder docs')
    activate(pid, 'Open file sample.txt')
    observe(pid, lambda item: (item.name or '').strip() == preview, 'workspace preview')
    activate(pid, 'Project overview')
    observe(pid, lambda item: item.name == 'Members · 1', 'project overview')
    app = next(item for item in pyatspi.Registry.getDesktop(0) if item.get_process_id() == pid)
    names = [(item.name or '').strip() for item in walk(app)]
    s2.require(preview not in names, 'workspace text remained visible after returning to the overview')
    print('PASS native GTK project workspace', flush=True)

    def workspace_path():
        with sqlite3.connect(aleph / 'data' / 'projects.db') as db:
            return db.execute('SELECT workspace_path FROM projects WHERE id = ?', ('p-s5-visible',)).fetchone()[0]

    activate(pid, 'Workspace settings')
    field = observe(pid, lambda item: item.name == 'Gateway folder path', 'workspace path field')
    bounds = field.queryComponent().getExtents(pyatspi.WINDOW_COORDS)
    window = str(int(one_window(pid), 16))
    xdotool('mousemove', '--window', window,
            str(bounds.x + bounds.width // 2), str(bounds.y + bounds.height // 2), 'click', '1')
    xdotool('key', 'ctrl+a')
    xdotool('type', '--clearmodifiers', f'{folder}/.')
    activate(pid, 'Save workspace folder')
    observe(pid, lambda item: item.name == 'Workspace folder saved.', 'bind confirmation')
    s2.require(workspace_path() == str(folder), 'Core did not store the canonical bound path')

    activate(pid, 'Workspace settings')
    activate(pid, 'Unbind workspace folder')
    activate(pid, 'Cancel unbind')
    s2.require(workspace_path() == str(folder), 'cancelling unbind removed the Core binding')
    activate(pid, 'Unbind workspace folder')
    activate(pid, 'Confirm unbind')
    observe(pid, lambda item: item.name == 'No workspace bound', 'workspace unbound')
    s2.require(workspace_path() is None, 'Core kept the workspace binding after confirmation')
    print('PASS native GTK project workspace binding', flush=True)


def verify_close(shell, window):
    subprocess.run(['wmctrl', '-ic', window], check=True, timeout=5)
    for _ in range(25):
        s2.require(shell.poll() is None, 'closing the window terminated the shell')
        visible = subprocess.run(['xdotool', 'search', '--onlyvisible', '--name', '^Aleph$'],
                                 text=True, capture_output=True, timeout=5)
        if not visible.stdout.split():
            return
        time.sleep(0.2)
    raise RuntimeError('window-manager close did not hide Aleph')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', required=True, type=Path)
    parser.add_argument('--shell', required=True, type=Path)
    parser.add_argument('--packaged', action='store_true',
                        help='run an intact app bundle through its default Local connection')
    parser.add_argument('--observation', action='store_true', help='also verify native task recovery')
    parser.add_argument('--team-details', action='store_true', help='verify scoped Teams detail and rename in GTK')
    parser.add_argument('--agent-file', action='store_true', help='also verify an Agent workspace edit on disk')
    parser.add_argument('--attachment', nargs='?', const='text', choices=['text', 'png', 'jpeg'],
                        help='verify GTK file selection, exact Core archive bytes and the rendered preview')
    parser.add_argument('--ime', action='store_true', help='verify Pinyin input through an isolated IBus session')
    parser.add_argument('--project-workspace', action='store_true', help='also verify a scoped project workspace')
    args = parser.parse_args()
    if args.observation and args.team_details:
        parser.error('--observation and --team-details use different Teams fixtures')
    if args.attachment and args.observation:
        parser.error('--attachment cannot be combined with the held-reply --observation fixture')
    if args.ime and (args.attachment or args.observation):
        parser.error('--ime cannot be combined with attachment or held-reply observation')
    server_path, shell_path = args.server.resolve(strict=True), args.shell.resolve(strict=True)
    root = Path(tempfile.mkdtemp(prefix='aleph-linux-chat-'))
    print('Evidence directory:', root, flush=True)
    home, aleph = root / 'home', root / 'aleph'
    home.mkdir(mode=0o700)
    aleph.mkdir(mode=0o700)
    port = 18790 if args.packaged else s2.fixture_port()
    s2.write_config(aleph, port, root / 'unused-web', tls_enabled=not args.packaged)
    workspace_file = root / 'agents' / 'main' / 'S5-native.md'
    if args.agent_file:
        workspace_file.parent.mkdir(parents=True)
        workspace_file.write_text('Synthetic native persona', encoding='utf-8')
    attachment = None
    if args.attachment:
        suffix = 'txt' if args.attachment == 'text' else args.attachment
        attachment = root / 'picker' / f'native-fixture.{suffix}'
        attachment.parent.mkdir()
        if args.attachment == 'text':
            attachment.write_bytes(b'NSH desktop attachment QA\n')
        else:
            image = GdkPixbuf.Pixbuf.new(GdkPixbuf.Colorspace.RGB, False, 8, 96, 72)
            image.fill(0xDC317AFF)
            image.savev(str(attachment), args.attachment, [], [])
    ready, release = root / 'reply-ready', root / 'reply-release'
    provider = fixture_provider.install(aleph, ready, release, root / 'unused-web-release',
                                       root / 'provider.log')
    env = os.environ | {
        'HOME': str(home),
        'ALEPH_HOME': str(aleph),
        'XDG_CONFIG_HOME': str(home / 'config'),
        'XDG_DATA_HOME': str(home / 'share'),
        'XDG_CACHE_HOME': str(home / 'cache'),
        'RUST_LOG': 'info',
        'NO_PROXY': '127.0.0.1,localhost',
    }
    for name in ('XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'XDG_CACHE_HOME'):
        Path(env[name]).mkdir(mode=0o700)
    try:
        with (root / 'gateway.log').open('w') as gateway_log, \
                (root / 'panel.log').open('w') as panel_log, (root / 'wm.log').open('w') as wm_log:
            gateway = s2.Gateway(server_path, root, env, port, gateway_log)
            wm = subprocess.Popen(['openbox'], stdout=wm_log, stderr=wm_log)
            shell = None
            try:
                deadline = time.monotonic() + 8
                while True:
                    if subprocess.run(['wmctrl', '-m'], stdout=subprocess.DEVNULL,
                                      stderr=subprocess.DEVNULL, timeout=2).returncode == 0:
                        break
                    s2.require(wm.poll() is None and time.monotonic() < deadline,
                               'Openbox did not become ready')
                    time.sleep(0.2)
                if args.packaged:
                    s2.require(not gateway.https_ready(), 'the packaged Local port is already occupied')
                    gateway.start(discover_desktop=True)
                else:
                    gateway.start('gw.sock')
                if args.project_workspace:
                    s2.require(gateway.stop() == 0, 'Gateway did not stop before workspace seeding')
                    s2.seed_project_directory(aleph, with_workspace=True)
                    if args.packaged:
                        gateway.start(discover_desktop=True)
                    else:
                        gateway.start('gw-workspace.sock')
                if args.team_details:
                    coord = s2.seed_observation(aleph, task_activity=True)
                    with sqlite3.connect(coord) as db:
                        db.execute('''INSERT INTO coord_tasks (id, team_id, subject, priority, created_at)
                            VALUES ('s5-native-second', 's4-owned', 'Review next milestone', 'normal', 2)''')
                endpoint = str(gateway.endpoint)
                if not args.packaged:
                    health = subprocess.check_output([str(shell_path), '--desktop-ipc-status', endpoint],
                                                     env=env, text=True, timeout=12)
                    s2.require(json.loads(health)['status'] == 'healthy', f'IPC health failed: {health}')
                shell_env = env | {
                    'ALEPH_SHELL_PANEL': 'tsx',
                    'ALEPH_SHELL_HOTKEY': 'disabled',
                    **({'GTK_IM_MODULE': 'ibus', 'XMODIFIERS': '@im=ibus'} if args.ime else {}),
                }
                shell_env.pop('ALEPH_SHELL_PANEL_IPC', None)
                if not args.packaged:
                    shell_env['ALEPH_SHELL_PANEL_IPC'] = endpoint
                shell = subprocess.Popen([shell_path], env=shell_env, stdout=panel_log, stderr=panel_log)
                try:
                    window = exercise(shell.pid, root, ready, release,
                                      observation_endpoint=endpoint if args.observation else None,
                                      attachment=attachment, ime=args.ime)
                except (RuntimeError, AssertionError):
                    if shell.poll() is None:
                        with (root / 'mapped-windows.log').open('w') as log:
                            subprocess.run(['wmctrl', '-lp'], stdout=log, stderr=log,
                                           timeout=5, check=False)
                        subprocess.run(['scrot', '-o', str(root / 'failure.png')],
                                       timeout=5, check=False)
                    raise
                if attachment is not None:
                    evidence = fixture_provider.verify_archived_attachment(aleph, attachment)
                    print('PASS GTK attachment:', json.dumps(evidence), flush=True)
                    activate(shell.pid, 'Open workspace')
                    activate(shell.pid, 'Files')
                    activate(shell.pid, f'Preview {attachment.name}')
                    if args.attachment == 'text':
                        content = attachment.read_text(encoding='utf-8').strip()
                        observe(shell.pid, lambda item: (item.name or '').strip() == content,
                                'archived text preview')
                    else:
                        verify_image_preview(shell.pid, root, attachment)
                    activate(shell.pid, 'Back to files')
                    observe(shell.pid, lambda item: item.name == f'Preview {attachment.name}',
                            'archived file after leaving preview')
                    activate(shell.pid, 'Close workspace')
                    observe(shell.pid, lambda item: item.name == 'Message', 'composer after closing files')
                if args.observation:
                    exercise_observation(shell.pid, aleph)
                if args.team_details:
                    exercise_team_details(shell.pid, aleph)
                if args.agent_file:
                    exercise_agent_file(shell.pid, workspace_file)
                if args.project_workspace:
                    folder = root / 'alternate-workspace'
                    folder.mkdir()
                    exercise_project_workspace(shell.pid, aleph, folder.resolve())
                verify_close(shell, window)
            finally:
                release.touch()
                for child in (shell, wm):
                    if child is not None and child.poll() is None:
                        child.terminate()
                        try:
                            child.wait(timeout=5)
                        except subprocess.TimeoutExpired:
                            child.kill()
                            child.wait()
                if shell is not None:
                    print(f'Native GTK child exit: {shell.returncode}', flush=True)
                if gateway.child is not None:
                    gateway_exit = gateway.stop()
                    print(f'Gateway child exit: {gateway_exit}', flush=True)
                    s2.require(gateway_exit == 0 and not gateway.https_ready(),
                               'Gateway did not exit cleanly and close its listener')
    finally:
        provider.shutdown()
    print('PASS native GTK Local Chat', flush=True)


if __name__ == '__main__':
    main()
