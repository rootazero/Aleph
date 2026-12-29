#!/usr/bin/env python3
"""S3 chat vertical-slice receipt: one isolated Gateway with a loopback
scripted provider streaming real `stream.*` frames, the TSX Chat
module in the NSH shell over Desktop IPC (macOS) and in Chrome over Web v1.

Reuses the S2 fixture (`qa/nsh_s2_shell/run.py`): temporary HOME/ALEPH_HOME,
random port (never 18790), self-signed TLS. Never touches an installed service.
"""

import argparse
import importlib.util
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess
import sys
import tempfile
import time

import fixture_provider

HERE = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location('s2_shell', HERE.parent / 'nsh_s2_shell' / 'run.py')
s2 = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(s2)

# No spaces: the Mac this runs on may have a Chinese input method selected,
# where space picks a candidate instead of typing one.
DESKTOP_MESSAGE = 'S3desktophello'
# Write, edit, and answer are the three measured calls in the main turn.
RICH_TURN_TOKENS = 3 * (100 + 12)
OLDEST_MARKER = 'Scrollback fixture start 000'



def keys(pid, body):
    script = (
        f'tell application "System Events" to tell (first process whose unix id is {pid})\n'
        f'{body}\n'
        'end tell'
    )
    result = subprocess.run(['osascript', '-e', script], capture_output=True, text=True, timeout=20)
    if result.returncode:
        raise RuntimeError(f'Native keyboard action failed: {result.stderr.strip()}')


def native_text(desktop, pid, shot, expected, timeout=15, *, words=False, chinese=False, where=None):
    """Wait for text actually rendered in the owned native window."""
    path = desktop.out / f'{shot}.png'
    deadline = time.monotonic() + timeout
    rows = []
    capture_error = None
    while True:
        window = desktop.main_window(pid)
        if window and window['onscreen'] and window['width'] >= 400:
            try:
                subprocess.run(['screencapture', '-x', '-o', f'-l{window["id"]}', str(path)],
                               check=True, capture_output=True, timeout=20)
            except subprocess.CalledProcessError as error:
                capture_error = error
            else:
                # Vision may cold-start its text model while the fixture is building.
                mode = 'words' if words else 'read-zh' if chinese else 'read'
                scan = subprocess.check_output([str(desktop.native_view), mode, str(path)], timeout=45)
                rows = json.loads(scan)
                match = next((row for row in rows if expected.search(row['text'])
                              and (where is None or where(row))), None)
                if match:
                    return match
        elif timeout:
            desktop.bring_to_front(pid)
        if time.monotonic() >= deadline:
            if timeout == 0:
                return None
            raise RuntimeError(f'{shot}: {expected.pattern} not found in {[row["text"] for row in rows]}') from capture_error
        time.sleep(0.25)


def native_input(desktop, pid, kind, row):
    subprocess.run([str(desktop.native_view), kind, str(pid), str(row['x']), str(row['y'])],
                   check=True, timeout=15)


def seed_history(aleph, *, session_key=None, total=None):
    """Populate the isolated committed projection, with its Gateway stopped."""
    db = aleph / 'data/sessions.db'
    with sqlite3.connect(f'{db.as_uri()}?mode=rw', uri=True) as connection:
        key = session_key
        if key is None:
            matches = connection.execute(
                "SELECT DISTINCT session_key FROM messages WHERE role = 'user' AND content LIKE '%desktophello'",
            ).fetchall()
            s2.require(len(matches) == 1, f'expected one committed desktop session: {matches}')
            key = matches[0][0]
        existing = connection.execute('SELECT COUNT(*) FROM messages WHERE session_key = ?', (key,)).fetchone()[0]
        s2.require(0 < existing < 200, f'fixture should have a small initial history: {existing}')
        count = total - existing if total is not None else 205
        floor = connection.execute('SELECT MIN(id) FROM messages').fetchone()[0]
        # Insert a legacy prefix before the existing projected rows rather than
        # editing their immutable identity or reseeding the desktop send.
        connection.executemany(
            "INSERT INTO messages (id, session_key, role, content, timestamp) VALUES (?, ?, 'assistant', ?, 1)",
            ((floor - count + index, key, OLDEST_MARKER if index == 0 else f'Fixture earlier answer {index:03d}')
             for index in range(count)),
        )
        return key, f'Fixture earlier answer {count + existing - 200:03d}'


def native_scrollback(desktop, key, first_tail_marker, reply_marker, evidence):
    def action(pid):
        # The isolated fixture owns exactly one conversation in the Chat sidebar.
        rows = json.loads(subprocess.check_output([str(desktop.session_ax), 'list', str(pid)], timeout=10))
        sessions = {label for row in rows for label in row['labels']
                    if label.startswith(('Open chat ', '打开聊天 '))}
        s2.require(len(sessions) == 1, f'Expected a single chat in the sidebar, found {sessions}')
        native_press(desktop, pid, *sessions)
        oldest = re.compile(re.escape(OLDEST_MARKER), re.IGNORECASE)
        def in_transcript(row):
            return 0.2 < row['x'] < 0.98 and 0.18 < row['y'] < 0.86

        tail = native_text(desktop, pid, 'desktop-tail', reply_marker, where=in_transcript)
        anchor = re.compile(f'^{re.escape(first_tail_marker)}$')
        for _ in range(12):
            native_input(desktop, pid, 'up', tail)
            time.sleep(0.3)
            if native_text(desktop, pid, 'desktop-first-tail-row', anchor, timeout=0):
                break
        else:
            raise RuntimeError('first row of the loaded native tail never reached the viewport')
        native_input(desktop, pid, 'up', tail)
        time.sleep(0.4)
        before = native_text(desktop, pid, 'desktop-before-prepend', anchor)
        s2.require(native_text(desktop, pid, 'desktop-oldest-absent', oldest, timeout=0) is None,
                   'native oldest marker was already visible')
        native_press(desktop, pid, 'Load older messages', '加载更早的消息')
        # The header scrolls away with the prepended page. Wait for the page
        # result in the accessibility tree before measuring the same visible row.
        page_end = re.compile('No earlier messages|没有更早的消息')
        deadline = time.monotonic() + 15
        while True:
            rows = json.loads(subprocess.check_output([str(desktop.session_ax), 'list', str(pid)], timeout=10))
            if any(page_end.search(label) for row in rows for label in row['labels']):
                break
            s2.require(time.monotonic() < deadline, f'No completed page in native transcript: {rows[:12]}')
            time.sleep(0.2)
        # Let the native list finish correcting its estimated row heights.
        time.sleep(0.4)
        after = native_text(desktop, pid, 'desktop-after-prepend', anchor)
        height = desktop.main_window(pid)['height']
        delta = abs(before['y'] - after['y']) * height
        s2.require(delta <= 3, f'native prepend moved anchor by {delta:.2f} points')
        for _ in range(12):
            native_input(desktop, pid, 'up', after)
            time.sleep(0.3)
            if native_text(desktop, pid, 'desktop-oldest-marker', oldest, timeout=0):
                break
        else:
            raise RuntimeError('oldest fixture marker did not appear in the native list')
        # Vision sometimes drops 的 from the small label already verified via AX.
        native_text(desktop, pid, 'desktop-page-end', re.compile('No earlier messages|没有更早的?消息'), chinese=True)
        evidence['scrollback'] = {'session_key': key, 'anchor': before['text'], 'before_y': before['y'] * height,
                                  'after_y': after['y'] * height, 'oldest_marker': OLDEST_MARKER}
    return action


def native_control(desktop, pid, action, *names, roles=None, value=None, require_any=()):
    deadline = time.monotonic() + 12
    while True:
        tree = subprocess.check_output([str(desktop.session_ax), 'list', str(pid)], timeout=10)
        labels = {label for row in json.loads(tree)
                  if roles is None or row['role'] in roles for label in row['labels']}
        name = next((name for name in names if name in labels), None)
        if name is not None and (not require_any or labels.intersection(require_any)):
            break
        s2.require(time.monotonic() < deadline,
                   f'Expected {action} on {names} with {require_any}; available labels: {sorted(labels)}')
        if not labels:
            desktop.bring_to_front(pid)
        time.sleep(0.25)
    command = [str(desktop.session_ax), action, str(pid), name]
    if value is not None:
        command.append(value)
    subprocess.run(command, check=True, timeout=10)


def open_completed_workspace(desktop, pid):
    # TranscriptList exposes retry only on the non-streaming assistant tail.
    native_control(desktop, pid, 'press', 'Open workspace', '展开工作区',
                   require_any=('Retry last prompt', '重试上一条提示'))


def native_press(desktop, pid, *names):
    native_control(desktop, pid, 'press', *names)


def focus_composer(desktop, pid):
    native_control(desktop, pid, 'focus-text', 'Message', '消息', roles={'AXTextField', 'AXTextArea'})


def pick_attachment(desktop, pid, path):
    native_press(desktop, pid, 'Attach files', '添加附件')
    keys(pid, '''
      repeat 30 times
        if exists sheet 1 of window 1 then exit repeat
        delay 0.2
      end repeat
      if not (exists sheet 1 of window 1) then error "Open panel did not appear"
      delay 0.5
      key code 5 using {command down, shift down}
    ''')
    keys(pid, f'''
      repeat 25 times
        set focusedField to value of attribute "AXFocusedUIElement"
        if role of focusedField is "AXTextField" or role of focusedField is "AXComboBox" then exit repeat
        delay 0.2
      end repeat
      if role of focusedField is not "AXTextField" and role of focusedField is not "AXComboBox" then error "Folder path field is not focused: " & role of focusedField
      set value of focusedField to {json.dumps(str(path.parent) + '/')}
      key code 36
      delay 0.5
      key code 19 using {{command down}}
    ''')
    choice = native_text(desktop, pid, 'desktop-attachment-choice', re.compile(re.escape(path.stem), re.I))
    native_input(desktop, pid, 'click', choice)
    button = native_text(desktop, pid, 'desktop-attachment-open', re.compile(r'^Open$'))
    native_input(desktop, pid, 'click', button)
    keys(pid, '''
      repeat 30 times
        if not (exists sheet 1 of window 1) then exit repeat
        delay 0.2
      end repeat
      if exists sheet 1 of window 1 then error "Open panel remained open after selection"
    ''')
    native_text(desktop, pid, 'desktop-attachment-draft', re.compile(re.escape(path.name), re.I))
    focus_composer(desktop, pid)


def verify_image_preview(attachment, screenshot):
    from io import BytesIO
    from PIL import Image, ImageChops, ImageCms

    with Image.open(attachment) as source, Image.open(screenshot) as captured:
        frame = captured.convert('RGB')
        if profile := captured.info.get('icc_profile'):
            frame = ImageCms.profileToProfile(frame, BytesIO(profile), ImageCms.createProfile('sRGB'))
        for x in (source.width // 4, 3 * source.width // 4):
            sample = source.convert('RGB').getpixel((x, source.height // 2))
            delta = ImageChops.difference(frame, Image.new('RGB', frame.size, sample))
            red, green, blue = delta.split()
            worst = ImageChops.lighter(ImageChops.lighter(red, green), blue)
            count = sum(worst.histogram()[:6])
            s2.require(count >= 256, f'{attachment.name}: only {count} pixels match {sample}')
            print(f'{attachment.name}: {count} preview pixels match {sample}', flush=True)


def replay_composer(desktop, pid, mode):
    evidence = {'directory_menu_ms': []}
    choose = ('Choose working directory', '选择工作目录')
    existing = ('Use an existing folder', '使用现有目录')
    for _ in range(7):
        start = time.monotonic_ns()
        native_press(desktop, pid, *choose)
        deadline = time.monotonic() + 4
        while True:
            rows = json.loads(subprocess.check_output([str(desktop.session_ax), 'list', str(pid)], timeout=5))
            labels = {label for row in rows for label in row['labels']}
            if labels.intersection(existing):
                break
            s2.require(time.monotonic() < deadline, 'Working directory choices did not open')
            time.sleep(0.025)
        evidence['directory_menu_ms'].append(round((time.monotonic_ns() - start) / 1e6, 2))
        if mode == 'restored':
            s2.require(bool(labels.intersection(('Open projects', '打开项目'))), 'Project navigation is missing from the directory menu')
        keys(pid, '  key code 53')
    if mode == 'restored':
        focus_composer(desktop, pid)
        keys(pid, '  keystroke "discardqa"')
        native_press(desktop, pid, 'Conversation actions', '会话操作')
        native_press(desktop, pid, 'Clear draft', '清除草稿')
        keys(pid, '  key code 53')
    return evidence


def native_restoration(desktop, pid):
    native_press(desktop, pid, 'Team chats', '团队群聊')
    native_text(desktop, pid, 'desktop-team-roster', re.compile(r'QA Reviewer', re.I))
    native_control(desktop, pid, 'replace-text', 'Group name (optional)', '群聊名称（可选）',
                   roles={'AXTextField', 'AXTextArea'}, value='Native QA group')
    native_press(desktop, pid, 'QA Reviewer')
    native_press(desktop, pid, 'Create group chat', '创建群聊')
    native_text(desktop, pid, 'desktop-team-open', re.compile(r'No team messages yet', re.I))
    native_press(desktop, pid, 'Team tasks', '团队任务')
    native_press(desktop, pid, 'Deliverables', '交付物')
    native_text(desktop, pid, 'desktop-team-deliverables',
                re.compile(r'No team deliverables|暂无团队交付物', re.I), chinese=True)
    native_press(desktop, pid, 'Aleph Hub')
    native_text(desktop, pid, 'desktop-hub', re.compile(r'\bRefresh extensions\b', re.I))
    native_press(desktop, pid, 'Back to Chat', '返回聊天')
    return {'group_chat': True, 'team_deliverables': True, 'aleph_hub': True}


def send_accessible(desktop, pid, text):
    native_control(desktop, pid, 'replace-text', 'Message', '消息', roles={'AXTextField', 'AXTextArea'}, value=text)
    native_press(desktop, pid, 'Send', '发送')


def type_and_send(desktop, text, live_capture=None, continuity=None, attachment=None, reply_marker=None,
                  *, use_accessibility=False):
    """Keystrokes into the frontmost shell window (the Chat composer has
    focus). Under an input method the first Return commits the composition
    and must not send; the second sends. With a plain layout the first Return
    sends and the second lands in an empty composer: either way the web phase
    asserts the message reached Core exactly once."""

    def action(pid):
        if attachment is not None:
            pick_attachment(desktop, pid, attachment)
        if use_accessibility:
            send_accessible(desktop, pid, text)
        else:
            keys(pid, f'  keystroke {json.dumps(text)}')
            time.sleep(1)
            keys(pid, '  key code 36')
        time.sleep(1.5)
        window = desktop.main_window(pid)
        subprocess.run(['screencapture', '-x', '-o', f'-l{window["id"]}',
                        str(desktop.out / 'desktop-first-return.png')], check=True, timeout=20)
        if not use_accessibility:
            keys(pid, '  key code 36')
        if live_capture:
            ready, release = live_capture
            try:
                deadline = time.monotonic() + 20
                while not ready.exists() and time.monotonic() < deadline:
                    time.sleep(0.1)
                if not ready.exists():
                    window = desktop.main_window(pid)
                    subprocess.run(['screencapture', '-x', '-o', f'-l{window["id"]}',
                                    str(desktop.out / 'desktop-unobserved-reply.png')], check=True, timeout=15)
                    s2.require(False, 'provider did not reach the held desktop reply')
                time.sleep(0.6)
                window = desktop.main_window(pid)
                subprocess.run(['screencapture', '-x', '-o', f'-l{window["id"]}',
                                str(desktop.out / 'desktop-live-tools.png')], check=True, timeout=15)
            finally:
                release.touch()
        # Let the transcript refetch committed history after the run closes.
        time.sleep(4)
        if attachment is not None:
            native_press(desktop, pid, 'Open workspace', '展开工作区')
            native_press(desktop, pid, 'Files', '文件')
            native_press(desktop, pid, f'Preview {attachment.name}', f'预览 {attachment.name}')
            if attachment.suffix == '.txt':
                expected_content = attachment.read_text(encoding='utf-8').strip()
                native_text(desktop, pid, 'desktop-file-content', re.compile(re.escape(expected_content), re.I))
            else:
                native_text(desktop, pid, 'desktop-file-content', re.compile(r'Back to files|返回文件列表', re.I), chinese=True)
                verify_image_preview(attachment, desktop.out / 'desktop-file-content.png')
            native_press(desktop, pid, 'Back to files', '返回文件列表')
            native_press(desktop, pid, 'Close workspace', '关闭工作区', 'Back to Chat', '返回对话')
            focus_composer(desktop, pid)
        if continuity is not None:
            native_text(desktop, pid, 'desktop-before-settings', reply_marker)
            native_press(desktop, pid, '外观与设置', 'Settings')
            native_text(desktop, pid, 'desktop-settings-open', re.compile(r'^(Appearance|外观)$'), chinese=True)
            native_press(desktop, pid, '外观与设置', '设置', 'Settings')
            restored = native_text(desktop, pid, 'desktop-after-settings', reply_marker)
            continuity['settings_restore'] = {'pid': pid, 'restored_marker': restored['text']}

    return action


def input_source():
    result = subprocess.run(
        ['defaults', 'read', str(Path.home() / 'Library/Preferences/com.apple.HIToolbox.plist'),
         'AppleSelectedInputSources'],
        capture_output=True, text=True, timeout=10,
    )
    return result.stdout.strip()


def web_phase(args, gateway, root, env, port, aleph, out, web_release, first_tail_marker):
    """Runs the Chrome driver; restarts the Gateway when the driver asks."""
    fixture = {
        'origin': f'https://127.0.0.1:{port}',
        'certificate': (aleph / 'data/tls/cert.pem').read_text(encoding='utf-8'),
        'ticket': s2.pairing_ticket(args.server, root, env),
        'desktop_marker': 'desktophello',
        'rich': args.rich,
        'desktop_turn_tokens': RICH_TURN_TOKENS if args.rich else None,
        'restoration': {'hold_prompt': fixture_provider.QUEUE_PROMPT, 'release': str(web_release)} if args.restoration else None,
        'continuity': args.continuity,
        'oldest_marker': OLDEST_MARKER,
        'first_tail_marker': first_tail_marker,
        'reply': fixture_provider.REPLY,
        'file': fixture_provider.FILE if args.rich else None,
        'live_tool': {
            'file': fixture_provider.WEB_FILE,
            'before': fixture_provider.WEB_BEFORE,
            'after': fixture_provider.WEB_AFTER,
            'release': str(web_release),
        } if args.rich else None,
        'out': str(out),
    }
    fixture_path = root / 'web-fixture.json'
    fixture_path.write_text(json.dumps(fixture), encoding='utf-8')
    driver = subprocess.Popen(
        ['node', str(HERE / 'web-chat.cjs'), str(fixture_path)],
        env={**os.environ, 'NODE_PATH': str(args.node_modules)},
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
    )
    lines = []
    restarts = 0
    for line in driver.stdout:
        lines.append(line)
        if line.strip() == 'RESTART_GATEWAY':
            restarts += 1
            s2.require(gateway.stop() == 0, 'Gateway did not stop cleanly for the restart')
            gateway.start(f'gw-web-{restarts}.sock', graceful_shutdown=True)
            driver.stdin.write(s2.pairing_ticket(args.server, root, env) + '\n')
            driver.stdin.flush()
    code = driver.wait(timeout=600)
    (out / 'web.log').write_text(''.join(lines), encoding='utf-8')
    s2.require(code == 0, 'web driver failed; see web.log')
    return json.loads((out / 'web-report.json').read_text(encoding='utf-8'))


def receipt(args):
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    report = {
        'platform': sys.platform,
        'server_sha256': s2.sha256(args.server),
        'shell_sha256': s2.sha256(args.shell),
        'web_index_sha256': s2.sha256(args.web / 'index.html') if args.web else None,
        'input_source': input_source(),
    }
    with tempfile.TemporaryDirectory(prefix='aleph-s3-', dir=os.getenv('ALEPH_QA_TMPDIR', '/tmp')) as directory:
        root = Path(directory)
        home, aleph = root / 'home', root / 'aleph'
        home.mkdir(mode=0o700)
        aleph.mkdir(mode=0o700)
        port = s2.fixture_port()
        s2.write_config(aleph, port, args.web)
        if args.continuity or args.motion == 'history':
            subprocess.run([sys.executable, str(HERE.parent / 'session_order/patch_backend.py'),
                            str(aleph / 'config.toml'), 'sqlite'], check=True, timeout=15)
        desktop_ready = root / 'desktop-reply-ready'
        desktop_release = root / 'release-desktop-reply'
        web_release = root / 'release-web-reply'
        motion = None
        if args.motion:
            import motion_native_macos
            motion = motion_native_macos.Replay(args, out)
            with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
                config.write('\n[gateway.rate_limit.rpc_default]\nmax_requests = 1000\n')
        provider = fixture_provider.install(
            aleph, desktop_ready, desktop_release, web_release, out / 'provider.log', motion=motion,
            rich_chat=args.rich,
        )
        if args.restoration:
            with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
                config.write('\n[gateway.rate_limit.rpc_default]\nmax_requests = 1000\n')
                config.write('\n[[agents.list]]\nid = "qa-reviewer"\nname = "QA Reviewer"\nprovider = "qa-s3"\nmodel = "qa-s3-model"\n')
        if args.attachment or args.restoration:
            desktop_release.touch()
        env = {
            'PATH': os.environ['PATH'],
            'HOME': str(home),
            'TMPDIR': str(root),
            'ALEPH_HOME': str(aleph),
            'RUST_LOG': 'info',
            'NO_PROXY': '127.0.0.1,localhost',
        }
        shell_env = {**env, 'ALEPH_SHELL_PANEL': 'tsx', 'ALEPH_SHELL_HOTKEY': 'disabled'}
        attachment = None
        if args.attachment:
            if args.attachment == 'text':
                attachment = root / 'native-fixture.txt'
                attachment.write_bytes(b'NSH desktop attachment QA\n')
            else:
                from PIL import Image
                attachment = root / f'native-fixture.{args.attachment}'
                image = Image.new('RGB', (96, 72), (220, 49, 122))
                image.paste((35, 179, 96), (48, 0, 96, 72))
                image.save(attachment)
        desktop = s2.Desktop(args.shell, args.winlist, root, shell_env, out)
        if args.continuity or attachment is not None or args.restoration or args.rich:
            desktop.native_view = root / 'native-view'
            subprocess.run(['swiftc', str(HERE / 'native-view.swift'), '-o', str(desktop.native_view)],
                           check=True, timeout=90)
        if args.continuity or attachment is not None or args.native_composer or args.restoration or args.rich:
            desktop.session_ax = root / 'session-ax'
            subprocess.run(['swiftc', str(HERE.parent / 'nsh_s2_shell/session_restart_ax.swift'),
                            '-o', str(desktop.session_ax)], check=True, timeout=90)
        with (out / 'gateway.log').open('w', encoding='utf-8') as log:
            gateway = s2.Gateway(args.server, root, env, port, log)
            try:
                if motion:
                    motion.prepare(desktop)
                gateway.start('gw-1.sock', graceful_shutdown=True)
                ipc = {'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint)}
                phases = [desktop.run('connected', ipc, settle=6, capture_screen=not motion)]
                key, first = desktop.layout()
                expected = s2.tabs('overview', 'chat')
                s2.require([tab for tab in first['order'] if tab in expected] == expected,
                           f'default layout lacks the Chat module: {first}')

                # Open Chat through the stored layout, type a message, Return.
                desktop.write_layout(key, {**first, 'active': s2.tabs('chat')[0]})
                if motion:
                    motion.run(desktop, gateway, ipc, report, phases, key, first)
                    return
                capture = (desktop_ready, desktop_release) if args.rich else None
                reply_marker = re.compile(r'^S3 Finish$' if args.rich else r'desktophello$', re.I)
                continuity = {} if args.continuity else None
                send = type_and_send(desktop, DESKTOP_MESSAGE, capture, continuity, attachment, reply_marker,
                                     use_accessibility=args.continuity or args.restoration or args.rich)
                composer = {}
                restoration = {}

                def action(pid):
                    send(pid)
                    if args.rich:
                        native_text(desktop, pid, 'desktop-rich-complete', reply_marker)
                        open_completed_workspace(desktop, pid)
                        native_press(desktop, pid, 'Context', '上下文')
                        total = native_text(desktop, pid, 'desktop-context-usage', re.compile(
                            rf'^(Last completed turn\s*[·•]\s*{RICH_TURN_TOKENS} tokens|'
                            rf'最近完成的?回合累计\s*[·•]\s*{RICH_TURN_TOKENS}\s*个\s*token)$', re.I),
                            chinese=True)
                        report['desktop_turn_usage'] = total['text']
                        native_press(desktop, pid, 'Close workspace', '关闭工作区', 'Back to Chat', '返回对话')
                    if args.native_composer:
                        composer.update(replay_composer(desktop, pid, args.native_composer))
                    if args.restoration:
                        restoration.update(native_restoration(desktop, pid))

                phases.append(desktop.run('chat-sent', ipc, settle=6, action=action))
                report['desktop'] = {'phases': phases, 'layout_key': key}
                if args.restoration:
                    report['desktop']['restoration'] = restoration
                if args.native_composer:
                    report['desktop']['composer'] = composer
                if attachment is not None:
                    report['desktop']['attachment'] = fixture_provider.verify_archived_attachment(aleph, attachment)
                print('PASS desktop: Chat opened, message typed and sent over Desktop IPC', flush=True)
                if args.rich:
                    files = list(root.rglob(fixture_provider.FILE))
                    s2.require(len(files) == 1 and files[0].read_text(encoding='utf-8') == 's3 edited line\n',
                               f'real Write/Edit did not produce the expected fixture file: {files}')
                    report['desktop']['updated_fixture'] = str(files[0].relative_to(root))

                first_tail_marker = None
                if args.continuity:
                    s2.require(gateway.stop() == 0, 'Gateway did not stop cleanly for the fixture seed')
                    session_key, first_tail_marker = seed_history(aleph)
                    gateway.start('gw-history.sock', graceful_shutdown=True)
                    ipc = {'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint)}
                    desktop.write_layout(key, {**first, 'active': s2.tabs('chat')[0]})
                    phases.append(desktop.run('scrollback', ipc, settle=6,
                                              action=native_scrollback(desktop, session_key, first_tail_marker, reply_marker, continuity)))
                    report['desktop']['continuity'] = continuity

                if attachment is None and not args.native_composer:
                    web = web_phase(args, gateway, root, env, port, aleph, out, web_release, first_tail_marker)
                    report['web'] = web
                    if args.rich:
                        files = list(root.rglob(fixture_provider.WEB_FILE))
                        s2.require(len(files) == 1 and files[0].read_text(encoding='utf-8') == 's3 web line\n',
                                   f'real Web Write did not produce the expected fixture file: {files}')
                        report['web']['updated_fixture'] = str(files[0].relative_to(root))
                    if args.restoration:
                        print('PASS web: roster creation, clipboard, and waiting-draft recovery', flush=True)
                    else:
                        print('PASS web: cross-surface history, IME hold, live stream, Gateway restart', flush=True)
            finally:
                if gateway.child is not None:
                    report['gateway_exit'] = gateway.stop()
                provider.shutdown()
                provider.server_close()
                if motion:
                    motion.finish(report)
    if args.attachment:
        s2.require(report.get('gateway_exit') == 0, 'Gateway did not stop cleanly after attachment QA')
        print('PASS desktop attachment: native picker and exact Core archive bytes', flush=True)
    (out / 'report.json').write_text(f'{json.dumps(report, indent=2, ensure_ascii=False)}\n', encoding='utf-8')
    print(json.dumps(report, ensure_ascii=False), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--shell', type=Path, required=True, help='aleph-nsh-shell built with --features tsx-panel')
    parser.add_argument('--web', type=Path, help='interfaces/panel/out-web/Aleph Panel')
    parser.add_argument('--winlist', type=Path, help='compiled qa/nsh_s2_shell/winlist.swift')
    parser.add_argument('--node-modules', type=Path, help='node_modules holding playwright, required for Web QA')
    parser.add_argument('--out', type=Path, required=True, help='new directory for evidence')
    parser.add_argument('--rich', action='store_true', help='exercise actual Write/Edit via a loopback scripted provider')
    parser.add_argument('--restoration', action='store_true', help='exercise roster creation and queue recovery against Core')
    parser.add_argument('--continuity', action='store_true', help='verify Chat survives reconnect and preserves the selected session without a send')
    parser.add_argument('--attachment', nargs='?', const='text', choices=['text', 'png', 'jpeg'],
                        help='run native picker, archive and preview QA (image modes require Pillow)')
    parser.add_argument('--native-composer', choices=['baseline', 'restored'],
                        help='measure the native directory menu and verify restored actions')
    import motion_native_macos
    motion_native_macos.add_options(parser)
    args = parser.parse_args()
    if args.motion and (not 1 <= args.fps <= 240 or args.tail < 0 or (args.timeout is not None and args.timeout <= 0)):
        parser.error('--fps must be 1..240, --timeout positive and --tail nonnegative')
    if not args.motion and not (args.web and args.winlist):
        parser.error('--web and --winlist are required outside motion QA')
    if args.motion and (args.rich or args.continuity or args.attachment or args.native_composer or args.restoration):
        parser.error('--motion uses its own Desktop IPC fixture')
    if args.restoration and (args.rich or args.continuity or args.attachment or args.native_composer):
        parser.error('--restoration uses its own provider fixture')
    if args.native_composer and (args.rich or args.continuity or args.attachment):
        parser.error('--native-composer uses the default Desktop IPC fixture')
    if args.attachment and (args.rich or args.continuity):
        parser.error('--attachment has its own fixture and cannot be combined with --rich or --continuity')
    if not args.motion and not args.attachment and not args.native_composer and args.node_modules is None:
        parser.error('--node-modules is required for Web QA')
    if sys.platform != 'darwin':
        parser.error('the desktop surface is macOS-only')
    for name in ('server', 'shell', 'web', 'winlist', 'node_modules'):
        path = getattr(args, name)
        if path is not None:
            setattr(args, name, path.resolve(strict=True))
    receipt(args)


if __name__ == '__main__':
    main()
