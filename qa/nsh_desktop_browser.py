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
            subprocess.run([helper, 'click', str(pid), str(row['x']), str(row['y'])], check=True, timeout=10)

        def keys(command):
            subprocess.run(['osascript', '-e', 'tell application "System Events"', '-e',
                            f'tell first process whose unix id is {pid}', '-e', command,
                            '-e', 'end tell', '-e', 'end tell'], check=True, timeout=15)

        keys('keystroke "3" using command down')
        click('Browser', 'chat')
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
        find('Browser', 'returned-chat')

    ipc = {'ALEPH_SHELL_PANEL': 'tsx', 'ALEPH_SHELL_PANEL_IPC': str(endpoint),
           'ALEPH_SHELL_HOTKEY': 'disabled'}
    shell.run('browser-workspace', ipc, settle=6, action=action)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('obscura', type=Path)
    parser.add_argument('evidence', type=Path)
    parser.add_argument('--samples', type=int, default=5)
    parser.add_argument('--shell', type=Path, help='Optional macOS native NSH shell binary')
    parser.add_argument('--winlist', type=Path, help='Compiled qa/nsh_s2_shell/winlist.swift')
    parser.add_argument('--native-view', type=Path, help='Compiled qa/nsh_s3_chat/native-view.swift')
    args = parser.parse_args()
    if args.samples < 1:
        parser.error('--samples requires a positive count')
    if any((args.shell, args.winlist, args.native_view)) and not all((args.shell, args.winlist, args.native_view)):
        parser.error('macOS window QA requires --shell, --winlist and --native-view together')
    args.evidence.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='aleph-ws-', dir='/tmp') as temporary, \
         http.server.ThreadingHTTPServer(('127.0.0.1', 0), Fixture) as fixture:
        root = Path(temporary).resolve()
        # The real provider verifier trusts an operator-owned bundle, including its parents.
        server_binary = root / 'aleph-server'
        shutil.copy2(args.server.resolve(), server_binary)
        source_provider = args.server.resolve().with_name('aleph-browser-provider')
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
''', 'stage-browser', str(repo / 'scripts/install.sh'), str(root), str(source_provider),
                        f'{system}-{arch}', revision, protocol], check=True, timeout=30)
        endpoint = root / 'gw.sock'
        home, aleph = root / 'home', root / 'aleph'
        home.mkdir(mode=0o700)
        aleph.mkdir(mode=0o700)
        origin = f'http://127.0.0.1:{fixture.server_port}'
        with socket.socket() as available:
            available.bind(('127.0.0.1', 0))
            port = available.getsockname()[1]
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
        env = {'PATH': os.environ['PATH'], 'HOME': str(home), 'ALEPH_HOME': str(aleph),
               'RUST_LOG': 'info', 'NO_PROXY': '127.0.0.1,localhost'}
        thread = threading.Thread(target=fixture.serve_forever, daemon=True)
        thread.start()
        with (args.evidence / 'gateway.log').open('w') as log:
            server = subprocess.Popen([str(server_binary), '--bind', '127.0.0.1',
                                       '--port', str(port), '--bundled-content-only',
                                       '--desktop-ipc', str(endpoint), 'start'],
                                      env=env, stdout=log, stderr=subprocess.STDOUT)
            try:
                for _ in range(200):
                    if endpoint.exists():
                        break
                    assert server.poll() is None, 'Gateway exited during startup'
                    time.sleep(0.1)
                with contextlib.closing(Desktop(endpoint)) as desktop:
                    exercise(desktop, origin, args.evidence, args.samples, server.pid)
                if args.shell:
                    exercise_native_shell(args, root, env, endpoint, origin)
            finally:
                if server.poll() is None:
                    server.terminate()
                try:
                    server.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    server.kill()
                    server.wait()
                fixture.shutdown()


if __name__ == '__main__':
    main()
