#!/usr/bin/env python3
"""Drive the native Desktop IPC browser workspace with isolated engine data."""

import argparse
import base64
from collections import defaultdict
import contextlib
import http.server
import json
import os
from pathlib import Path
import platform
import shutil
import socket
import statistics
import struct
import subprocess
import tempfile
import threading
import time


class Fixture(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        page = '<title>Aleph browser fixture</title><h1>Browser workspace fixture</h1>'
        if self.path.startswith('/other'):
            page = '<title>Other tab</title><h1>Other tab</h1>'
        else:
            page += '<a style="position:absolute;left:20px;top:140px" href="/other">Open other page</a>'
        body = page.encode()
        self.send_response(200)
        self.send_header('Content-Type', 'text/html; charset=utf-8')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_args):
        pass


class Desktop:
    def __init__(self, endpoint):
        self.socket = socket.socket(socket.AF_UNIX)
        self.socket.settimeout(130)
        self.socket.connect(str(endpoint))
        self.stream = self.socket.makefile('rb')
        self.sequence = 0
        self.request('system.hello', {
            'protocol': {'major': 1, 'minor': 0},
            'client': {'name': 'aleph-nsh-shell-qa', 'version': '0',
                       'platform': os.uname().sysname.lower(), 'ui_runtime': 'nsh'},
            'features': [],
        })

    def close(self):
        self.stream.close()
        self.socket.close()

    def request(self, method, params, *, reject=False):
        self.sequence += 1
        payload = json.dumps({'jsonrpc': '2.0', 'id': self.sequence,
                              'method': method, 'params': params}).encode()
        self.socket.sendall(struct.pack('!I', len(payload)) + payload)
        while header := self.stream.read(4):
            size, = struct.unpack('!I', header)
            reply = json.loads(self.stream.read(size))
            if reply.get('id') != self.sequence:
                continue
            if reject:
                assert 'error' in reply, reply
                return reply['error']
            if 'error' in reply:
                raise RuntimeError(reply['error'])
            return reply['result']
        raise RuntimeError('Desktop IPC closed before its reply')

    def workspace(self, action, **params):
        return self.request('browser.workspace', {'action': action, **params})

    def tab(self, tab, action, *, reject=False, **params):
        return self.request('browser.workspace', {
            'action': 'tab', 'tab': tab['id'], 'generation': tab['generation'],
            'command': {'action': action, **params},
        }, reject=reject)


def obtain_frame(desktop, tab, expected_engine):
    deadline = time.monotonic() + 5
    while True:
        try:
            reply = desktop.tab(tab, 'frame')
            break
        except RuntimeError as error:
            changing = ('page changed during frame capture',
                        'Page.captureScreenshot failed: -32000 Not attached to an active page')
            if time.monotonic() >= deadline or not any(reason in str(error) for reason in changing):
                raise
            time.sleep(0.1)
    assert reply['tab']['engine'] == expected_engine, reply['tab']
    image = base64.b64decode(''.join(reply['frame']['jpeg_base64_chunks']), validate=True)
    assert image.startswith(b'\xff\xd8\xff') and image.endswith(b'\xff\xd9')
    assert reply['frame']['viewport'] == {'width': 1024, 'height': 640}
    return reply, image


def process_sample(server_pid):
    rows = subprocess.check_output(['ps', '-ax', '-o', 'pid=,ppid=,rss='], text=True)
    children = defaultdict(list)
    for row in rows.splitlines():
        pid, parent, rss = map(int, row.split())
        children[parent].append((pid, rss))
    pending = children[server_pid].copy()
    count = total = 0
    while pending:
        pid, rss = pending.pop()
        count += 1
        total += rss
        pending.extend(children[pid])
    return {'descendants': count, 'rss_kib': total}


def exercise(desktop, origin, evidence, samples, server_pid):
    assert desktop.workspace('list')['tabs'] == []
    invalid = desktop.request('browser.workspace', {
        'action': 'open', 'url': 'file:///ignored',
    }, reject=True)
    assert 'HTTP(S)' in invalid['message'], invalid
    timings = defaultdict(list)
    started = time.perf_counter()
    keep = desktop.workspace('open', url=origin + '/other')['tab']
    obtain_frame(desktop, keep, 'obscura')
    timings['obscura_cold_first_frame_ms'].append(round((time.perf_counter() - started) * 1000, 1))
    processes = {'obscura_only': process_sample(server_pid)}
    for index in range(samples):
        started = time.perf_counter()
        source = desktop.workspace('open', url=origin + '/')['tab']
        painted, image = obtain_frame(desktop, source, 'obscura')
        timings['obscura_first_frame_ms'].append(round((time.perf_counter() - started) * 1000, 1))
        (evidence / 'obscura.jpg').write_bytes(image)
        started = time.perf_counter()
        source = desktop.tab(source, 'navigate', url=origin + '/')['tab']
        painted, _ = obtain_frame(desktop, source, 'obscura')
        timings['obscura_warm_navigation_ms'].append(round((time.perf_counter() - started) * 1000, 1))
        started = time.perf_counter()
        recovered = desktop.tab(source, 'recover_chromium')
        timing = 'chromium_cold_handoff_ms' if index == 0 else 'chromium_warm_handoff_ms'
        timings[timing].append(round((time.perf_counter() - started) * 1000, 1))
        assert recovered['type'] == 'frame', recovered.get('type')
        target = recovered['tab']
        assert target['id'] == source['id'] and target['generation'] == source['generation'] + 1
        assert target['engine'] == 'chromium' and target['url'] == origin + '/', target
        started = time.perf_counter()
        target_frame, image = obtain_frame(desktop, target, 'chromium')
        timings['chromium_frame_ms'].append(round((time.perf_counter() - started) * 1000, 1))
        (evidence / 'chromium.jpg').write_bytes(image)
        if index == 0:
            processes['both_engines'] = process_sample(server_pid)
        rejected = desktop.tab(source, 'input', reject=True,
                               document_epoch=painted['frame']['document_epoch'],
                               event={'action': 'key_down', 'key': 'a', 'code': 'KeyA', 'modifiers': 0})
        assert 'generation' in rejected['message'], rejected
        if index == 0:
            epoch = target_frame['frame']['document_epoch']
            pointer = {'x_css_px': 60, 'y_css_px': 148, 'button': 'left', 'modifiers': 0, 'click_count': 1}
            for action in ('pointer_down', 'pointer_up'):
                desktop.tab(target, 'input', document_epoch=epoch, event={'action': action, **pointer})
            observed = None
            for _ in range(20):
                after_click, image = obtain_frame(desktop, target, 'chromium')
                observed = after_click['tab']['url']
                (evidence / 'chromium-after-click.jpg').write_bytes(image)
                if observed == origin + '/other':
                    break
                time.sleep(0.1)
            else:
                raise AssertionError(f'Pointer input did not navigate the Chromium tab, last URL {observed!r}')
        started = time.perf_counter()
        target = desktop.tab(target, 'navigate', url=origin + '/')['tab']
        obtain_frame(desktop, target, 'chromium')
        timings['chromium_warm_navigation_ms'].append(round((time.perf_counter() - started) * 1000, 1))
        started = time.perf_counter()
        obtain_frame(desktop, keep, 'obscura')
        timings['obscura_frame_ms'].append(round((time.perf_counter() - started) * 1000, 1))
        assert desktop.tab(target, 'close')['type'] == 'closed'
    assert [tab['id'] for tab in desktop.workspace('list')['tabs']] == [keep['id']]
    assert desktop.tab(keep, 'close')['type'] == 'closed'
    assert desktop.workspace('list')['tabs'] == []
    results = {'processes': processes, 'timings_ms': {}}
    for label, values in timings.items():
        ordered = sorted(values)
        p95 = ordered[(95 * len(values) + 99) // 100 - 1]
        results['timings_ms'][label] = {'samples': values, 'p50': statistics.median(values), 'p95': p95}
    report = json.dumps(results, indent=2)
    (evidence / 'metrics.json').write_text(report + '\n')
    print(report, flush=True)


def exercise_native_shell(args, root, env, endpoint, origin):
    from nsh_s2_shell.run import Desktop as NativeShell

    shell = NativeShell(args.shell.resolve(), args.winlist.resolve(), root, env, args.evidence)
    helper = str(args.native_view.resolve())
    accessibility = root / 'native-accessibility'
    source = Path(__file__).with_name('nsh_s2_shell') / 'session_restart_ax.swift'
    subprocess.run(['swiftc', str(source), '-o', str(accessibility)], check=True, timeout=25)

    def action(pid):
        def find(text, name, exact=False, timeout=25):
            screenshot = args.evidence / f'native-{name}.png'
            deadline = time.monotonic() + timeout
            rows = []
            while time.monotonic() < deadline:
                window = shell.main_window(pid)
                if window and window['onscreen']:
                    try:
                        captured = subprocess.run(
                            ['screencapture', '-x', '-o', f'-l{window["id"]}', str(screenshot)],
                            capture_output=True, timeout=4)
                    except subprocess.TimeoutExpired:
                        shell.bring_to_front(pid)
                        continue
                    if captured.returncode == 0:
                        mode = 'words' if exact and ' ' not in text else 'read'
                        rows = json.loads(subprocess.check_output([helper, mode, str(screenshot)], timeout=10))
                        for row in rows:
                            actual = row['text'].casefold()
                            if (exact and actual == text.casefold()) or (not exact and text.casefold() in actual):
                                return row
                time.sleep(0.3)
            raise AssertionError(f'Expected {text!r} in native window, saw {rows}')

        def click(text, name, exact=True):
            row = find(text, name, exact)
            command = [helper, 'click', str(pid), str(row['x']), str(row['y'])]
            result = subprocess.run(command, capture_output=True, timeout=10)
            if result.returncode == 2:
                # The helper found no visible window and sent no mouse events.
                shell.bring_to_front(pid)
                row = find(text, name, exact)
                command[-2:] = [str(row['x']), str(row['y'])]
                result = subprocess.run(command, capture_output=True, timeout=10)
            result.check_returncode()

        def keys(command):
            subprocess.run(['osascript', '-e', 'tell application "System Events"', '-e',
                            f'tell first process whose unix id is {pid}', '-e', command,
                            '-e', 'end tell', '-e', 'end tell'], check=True, timeout=15)

        def browser_button(operation):
            deadline = time.monotonic() + 25
            while time.monotonic() < deadline:
                if operation == 'press':
                    for label in ('Browser', '打开浏览器'):
                        result = subprocess.run([str(accessibility), 'press', str(pid), label],
                                                capture_output=True, timeout=5)
                        if result.returncode == 0:
                            return
                else:
                    tree = json.loads(subprocess.check_output(
                        [str(accessibility), 'list', str(pid)], timeout=5))
                    if any({'Browser', '打开浏览器'}.intersection(row['labels']) for row in tree):
                        return
                time.sleep(0.3)
            raise AssertionError('Expected the Browser button in the native Chat toolbar')

        if args.packaged:
            find('Overview', 'overview', timeout=50)
        keys('keystroke "3" using command down')
        browser_button('press')
        click('example.com', 'address', exact=False)
        # System Events' text keystroke can misencode ':' under the host input source.
        segments = (origin + '/').split(':')
        commands = 'key code 41 using shift down\n'.join(
            f'keystroke {json.dumps(segment)}\n' for segment in segments)
        keys(commands)
        find(origin, 'typed', exact=False)
        keys('key code 36')
        try:
            find('Obscura', 'obscura', exact=True, timeout=4)
        except AssertionError:
            # The first Return can commit text in the macOS input method.
            click('Go', 'navigate')
            find('Obscura', 'obscura', exact=True)
        find('Browser workspace fixture', 'obscura-page')
        click('Reopen', 'recover')
        find('Chromium', 'chromium', exact=True)
        click('Open other page', 'page', exact=False)
        find('Other tab', 'click')
        click('Back', 'workspace')
        browser_button('list')

    shell.run('browser-workspace', shell_environment(endpoint), settle=6, action=action)


def shell_environment(endpoint):
    env = {'ALEPH_SHELL_PANEL': 'tsx', 'ALEPH_SHELL_HOTKEY': 'disabled'}
    if endpoint is not None:
        env['ALEPH_SHELL_PANEL_IPC'] = str(endpoint)
    return env


def exercise_gtk_shell(args, env, endpoint, origin):
    from nsh_s3_chat.run_linux import activate, observe, one_window, xdotool
    import pyatspi

    shell_env = env | shell_environment(endpoint)
    with (args.evidence / 'desktop-browser-workspace.log').open('w') as log:
        shell = subprocess.Popen([str(args.shell.resolve())], env=shell_env,
                                 stdout=log, stderr=subprocess.STDOUT)
        try:
            observe(shell.pid, lambda item: item.name == 'Connection: Connected', 'connected')
            activate(shell.pid, 'Open Chat')
            activate(shell.pid, 'Browser')
            window = str(int(one_window(shell.pid), 16))
            address = observe(shell.pid, lambda item: item.name == 'Browser address', 'address')
            bounds = address.queryComponent().getExtents(pyatspi.WINDOW_COORDS)
            assert bounds.width > 0 and bounds.height > 0, bounds
            xdotool('windowactivate', '--sync', window)
            assert subprocess.check_output(['xdotool', 'getactivewindow'], text=True).strip() == window
            xdotool('mousemove', '--window', window, str(bounds.x + bounds.width // 2),
                    str(bounds.y + bounds.height // 2), 'click', '1')
            xdotool('type', '--clearmodifiers', origin + '/')
            activate(shell.pid, 'Go')
            observe(shell.pid, lambda item: item.name == 'Obscura', 'Obscura tab')
            observe(shell.pid, lambda item: item.name == 'Browser page', 'Obscura frame')
            subprocess.run(['scrot', '-o', str(args.evidence / 'gtk-obscura.png')],
                           timeout=10, check=True)
            activate(shell.pid, 'Reopen in Chromium')
            observe(shell.pid, lambda item: item.name == 'Chromium', 'Chromium tab')
            observe(shell.pid, lambda item: item.name == 'Browser page', 'Chromium frame')
            subprocess.run(['scrot', '-o', str(args.evidence / 'gtk-chromium.png')],
                           timeout=10, check=True)
            activate(shell.pid, 'Back to Chat')
            observe(shell.pid, lambda item: item.name == 'Browser', 'returned to Chat')
            subprocess.run(['wmctrl', '-ic', hex(int(window))], timeout=5, check=True)
            try:
                shell.wait(timeout=5)
            except subprocess.TimeoutExpired:
                remaining = subprocess.check_output(['wmctrl', '-lp'], text=True, timeout=5)
                assert all(row.split()[0] != f'0x{int(window):08x}' for row in remaining.splitlines())
            assert shell.poll() in (None, 0), f'Shell exited with status {shell.returncode}'
            print('PASS native GTK browser workspace, two engines and Back to Chat', flush=True)
        finally:
            if shell.poll() is None:
                shell.terminate()
            try:
                shell.wait(timeout=10)
            except subprocess.TimeoutExpired:
                shell.kill()
                shell.wait()
            print(f'Native GTK child exit: {shell.returncode}', flush=True)


def stage_development_server(source, root):
    # Provider startup trusts the bundle location and verifies its manifest.
    server = root / 'aleph-server'
    shutil.copy2(source, server)
    provider = source.with_name('aleph-browser-provider')
    repo = Path(__file__).resolve().parent.parent
    revision = (repo / 'VERSION').read_text().strip()
    protocol_source = (repo / 'crates/aleph-browser-provider-ipc/src/lib.rs').read_text()
    protocol = protocol_source.split('pub const PROTOCOL_VERSION: u16 = ', 1)[1].split(';', 1)[0]
    system = {'Darwin': 'macos', 'Linux': 'linux'}[platform.system()]
    arch = {'arm64': 'aarch64', 'aarch64': 'aarch64', 'x86_64': 'x86_64'}[platform.machine()]
    subprocess.run(['bash', '-ec', '''
source "$1"
provider_sha=$(sha256_file "$3")
stage_provider "$2" "$2" "$3" "$4" "$5" "$6" "$provider_sha" browser
select_provider "$2" "$2" browser
''', 'stage-browser', str(repo / 'scripts/install.sh'), str(root), str(provider),
                    f'{system}-{arch}', revision, protocol], check=True, timeout=30)
    return server


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('obscura', type=Path)
    parser.add_argument('evidence', type=Path)
    parser.add_argument('--samples', type=int, default=5)
    parser.add_argument('--shell', type=Path, help='Optional native NSH shell binary on macOS or GTK')
    parser.add_argument('--packaged', action='store_true', help='Run the intact release package instead of staging a development Provider')
    parser.add_argument('--winlist', type=Path, help='Compiled qa/nsh_s2_shell/winlist.swift')
    parser.add_argument('--native-view', type=Path, help='Compiled qa/nsh_s3_chat/native-view.swift')
    args = parser.parse_args()
    if args.samples < 1:
        parser.error('--samples requires a positive count')
    if platform.system() == 'Darwin' and any((args.shell, args.winlist, args.native_view)) and not all((args.shell, args.winlist, args.native_view)):
        parser.error('macOS window QA requires --shell, --winlist and --native-view together')
    args.evidence.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='aleph-ws-', dir='/tmp') as temporary, \
         http.server.ThreadingHTTPServer(('127.0.0.1', 0), Fixture) as fixture:
        root = Path(temporary).resolve()
        server_binary = args.server.resolve(strict=True)
        if not args.packaged:
            server_binary = stage_development_server(server_binary, root)
        endpoint = root / 'gw.sock'
        home, aleph = root / 'home', root / 'aleph'
        home.mkdir(mode=0o700)
        aleph.mkdir(mode=0o700)
        origin = f'http://127.0.0.1:{fixture.server_port}'
        bundled_shell = args.packaged and args.shell is not None
        with socket.socket() as available:
            available.bind(('127.0.0.1', 18790 if bundled_shell else 0))
            port = available.getsockname()[1]
        ipc_args = (['--desktop-shutdown-stdin', '--desktop-ipc-auto'] if bundled_shell
                    else ['--desktop-ipc', str(endpoint)])
        (aleph / 'config.toml').write_text(f'''[gateway]
host = "127.0.0.1"
port = {port}
[general.browser.obscura]
binary_path = {json.dumps(str(args.obscura.resolve()))}
[general.browser.policy]
block_private = false
[agents]
[[agents.list]]
id = "main"
default = true
name = "Main Agent"
[memory]
enabled = false
[memory.dreaming]
enabled = false
[memory.profile]
enabled = false
[memory.embedding]
providers = []
active_provider_id = ""
[cron]
enabled = false
[heartbeat]
enabled = false
[mcp]
enabled = false
[acp]
enabled = false
[evolution]
enabled = false
''', encoding='utf-8')
        env = os.environ | {
            'HOME': str(home), 'ALEPH_HOME': str(aleph), 'XDG_CONFIG_HOME': str(home / 'config'),
            'XDG_DATA_HOME': str(home / 'share'), 'XDG_CACHE_HOME': str(home / 'cache'),
            'RUST_LOG': 'info', 'NO_PROXY': '127.0.0.1,localhost',
        }
        thread = threading.Thread(target=fixture.serve_forever, daemon=True)
        thread.start()
        with (args.evidence / 'gateway.log').open('w') as log:
            server = subprocess.Popen([str(server_binary), '--bind', '127.0.0.1',
                                       '--port', str(port), '--bundled-content-only',
                                       *ipc_args, 'start'],
                                      env=env, stdout=log, stderr=subprocess.STDOUT,
                                      stdin=subprocess.PIPE if bundled_shell else None)
            try:
                deadline = time.monotonic() + 40
                while time.monotonic() < deadline:
                    assert server.poll() is None, 'Gateway exited during startup'
                    if bundled_shell:
                        status = subprocess.run([str(server_binary), 'status', '--json'],
                                                env=env, capture_output=True, timeout=5)
                        if status.returncode == 0:
                            advertised = json.loads(status.stdout).get('desktop_ipc')
                            if advertised:
                                endpoint = Path(advertised['path'])
                    if endpoint.exists():
                        break
                    time.sleep(0.25)
                else:
                    raise AssertionError('Gateway did not advertise a Desktop IPC endpoint')
                with contextlib.closing(Desktop(endpoint)) as desktop:
                    exercise(desktop, origin, args.evidence, args.samples, server.pid)
                shell_endpoint = None if bundled_shell else endpoint
                if args.shell and platform.system() == 'Darwin':
                    exercise_native_shell(args, root, env, shell_endpoint, origin)
                elif args.shell:
                    exercise_gtk_shell(args, env, shell_endpoint, origin)
            finally:
                shutdown = time.monotonic()
                if server.poll() is None:
                    if server.stdin:
                        with contextlib.suppress(BrokenPipeError):
                            with server.stdin:
                                server.stdin.write(b'\n')
                    else:
                        server.terminate()
                listener_closed = None
                deadline = shutdown + (80 if args.packaged else 15)
                while time.monotonic() < deadline:
                    with socket.socket() as probe:
                        probe.settimeout(0.1)
                        if listener_closed is None and probe.connect_ex(('127.0.0.1', port)) != 0:
                            listener_closed = round(time.monotonic() - shutdown, 3)
                    if server.poll() is not None and listener_closed is not None:
                        break
                    time.sleep(0.05)
                if server.poll() is None:
                    server.kill()
                    server.wait()
                elapsed = round(time.monotonic() - shutdown, 3)
                (args.evidence / 'shutdown.json').write_text(json.dumps({
                    'listener_closed_seconds': listener_closed,
                    'child_exit_seconds': elapsed,
                    'child_exit': server.returncode,
                }, indent=2) + '\n')
                print(f'Gateway child exit: {server.returncode}', flush=True)
                fixture.shutdown()
            assert server.returncode == 0, f'Gateway did not shut down cleanly: {server.returncode}'
            assert listener_closed is not None, 'Gateway listener stayed open after process exit'


if __name__ == '__main__':
    main()
