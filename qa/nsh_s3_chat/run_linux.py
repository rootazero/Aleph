#!/usr/bin/env python3
"""Exercise native GTK Chat against a real Gateway with a loopback provider."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

import pyatspi

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'nsh_s2_shell'))
import run as s2

import fixture_provider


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


def xdotool(*argv):
    subprocess.run(['xdotool', *argv], check=True, timeout=8)


def exercise(pid, root, ready, release):
    observe(pid, lambda item: item.name == 'Connection: Connected', 'connected')
    window = one_window(pid)
    window_decimal = str(int(window, 16))
    xdotool('windowactivate', '--sync', window_decimal)
    tab = observe(pid, lambda item: item.name == 'Open Chat', 'Chat tab')
    action = tab.queryAction()
    s2.require(action.nActions > 0 and action.doAction(0), 'could not activate the Chat tab')
    composer = observe(pid, lambda item: item.name == 'Message', 'composer')
    bounds = composer.queryComponent().getExtents(pyatspi.WINDOW_COORDS)
    s2.require(bounds.width > 0 and bounds.height > 0, f'invalid composer bounds: {bounds}')
    xdotool('mousemove', '--window', window_decimal,
            str(bounds.x + bounds.width // 2), str(bounds.y + bounds.height // 2), 'click', '1')
    xdotool('type', '--clearmodifiers', 'desktophello')
    xdotool('key', 'Return')
    deadline = time.monotonic() + 22
    while not ready.exists() and time.monotonic() < deadline:
        time.sleep(0.1)
    s2.require(ready.exists() and not release.exists(), 'provider did not reach the held reply')

    def reply(item):
        return fixture_provider.REPLY in (item.name or '')

    observe(pid, reply, 'streaming reply before the provider closes', 5)
    release.touch()
    observe(pid, lambda item: 'desktophello' in (item.name or '').lower(), 'user message', 12)
    observe(pid, reply, 'provider reply', 12)
    written = list(root.rglob(fixture_provider.FILE))
    s2.require(len(written) == 1 and written[0].read_text() == 's3 edited line\n',
               f'unexpected tool output at {written}')
    s2.require(one_window(pid) == window, 'Chat moved to another window')
    return window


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
    args = parser.parse_args()
    server_path, shell_path = args.server.resolve(strict=True), args.shell.resolve(strict=True)
    root = Path(tempfile.mkdtemp(prefix='aleph-linux-chat-'))
    print('Evidence directory:', root, flush=True)
    home, aleph = root / 'home', root / 'aleph'
    home.mkdir(mode=0o700)
    aleph.mkdir(mode=0o700)
    port = s2.fixture_port()
    s2.write_config(aleph, port, root / 'unused-web')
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
    try:
        with (root / 'gateway.log').open('w') as gateway_log, \
                (root / 'panel.log').open('w') as panel_log, (root / 'wm.log').open('w') as wm_log:
            gateway = s2.Gateway(server_path, root, env, port, gateway_log)
            wm = subprocess.Popen(['openbox'], stdout=wm_log, stderr=wm_log)
            shell = None
            try:
                gateway.start('gw.sock')
                endpoint = str(gateway.endpoint)
                health = subprocess.check_output([str(shell_path), '--desktop-ipc-status', endpoint],
                                                 env=env, text=True, timeout=12)
                s2.require(json.loads(health)['status'] == 'healthy', f'IPC health failed: {health}')
                shell = subprocess.Popen([shell_path], env=env | {
                    'ALEPH_SHELL_PANEL': 'tsx',
                    'ALEPH_SHELL_PANEL_IPC': endpoint,
                    'ALEPH_SHELL_HOTKEY': 'disabled',
                }, stdout=panel_log, stderr=panel_log)
                window = exercise(shell.pid, root, ready, release)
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
                gateway.stop()
    finally:
        provider.shutdown()
    print('PASS native GTK Local Chat', flush=True)


if __name__ == '__main__':
    main()
