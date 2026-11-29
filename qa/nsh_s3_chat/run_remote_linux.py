#!/usr/bin/env python3
"""Exercise native GTK Remote pairing, Chat, and target switching over TLS."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

from gi.repository import Gio, GLib
import pyatspi

from run_linux import exercise, fixture_provider, observe, one_window, s2, xdotool


def connect_menu(pid):
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    (names,) = bus.call_sync('org.freedesktop.DBus', '/org/freedesktop/DBus',
                             'org.freedesktop.DBus', 'ListNames', None, None,
                             Gio.DBusCallFlags.NONE, 2000, None).unpack()
    destination, = [name for name in names if name.startswith(f'org.kde.StatusNotifierItem-{pid}-')]

    def call(method, value):
        return bus.call_sync(destination, '/MenuBar', 'com.canonical.dbusmenu', method, value,
                             None, Gio.DBusCallFlags.NONE, 3000, None)

    _, menu = call('GetLayout', GLib.Variant('(iias)', (0, -1, ['label']))).unpack()
    command, = [item[0] for item in menu[2] if item[1].get('label') == 'Connect to Server…']
    call('Event', GLib.Variant('(isvu)', (command, 'clicked', GLib.Variant('i', 0), 0)))


def press(pid, name):
    button = observe(pid, lambda node: node.name == name and node.getRoleName() == 'push button', name)
    s2.require(button.queryAction().doAction(0), f'could not invoke {name}')


def enter(pid, label, value):
    field = observe(pid, lambda node: node.name == label, label)
    bounds = field.queryComponent().getExtents(pyatspi.WINDOW_COORDS)
    window = str(int(one_window(pid), 16))
    xdotool('windowactivate', '--sync', window)
    xdotool('mousemove', '--window', window,
            str(bounds.x + bounds.width // 2), str(bounds.y + bounds.height // 2), 'click', '1')
    subprocess.run(['xdotool', 'type', '--clearmodifiers', '--file', '-'], input=value,
                   text=True, check=True, timeout=8)


def connected(pid, label):
    observe(pid, lambda node: node.name == 'Connection: Connected', label)


def switch_targets(pid, marker, origin):
    connect_menu(pid)
    press(pid, '取消')
    connected(pid, 'cancel retains Remote')
    connect_menu(pid)
    press(pid, '使用本机服务')
    connected(pid, 'switch to Local')
    s2.require(not marker.exists(), 'Local choice did not clear the saved Remote')
    connect_menu(pid)
    enter(pid, 'https://aleph.example.com', origin)
    xdotool('key', 'Return')
    connected(pid, 'switch back to credentialed Remote')
    s2.require(marker.read_text().strip().rstrip('/') == origin, 'Remote choice was not saved')


def fixture_config(root, aleph, port):
    cert, key = root / 'gateway.crt', root / 'gateway.key'
    subprocess.run(
        ['openssl', 'req', '-new', '-x509', '-newkey', 'ec', '-pkeyopt',
         'ec_paramgen_curve:prime256v1', '-nodes', '-days', '1', '-subj', '/CN=127.0.0.1',
         '-addext', 'subjectAltName=IP:127.0.0.1', '-out', str(cert), '-keyout', str(key)],
        check=True, capture_output=True, timeout=15,
    )
    s2.write_config(aleph, port, root / 'unused-web')
    config = aleph / 'config.toml'
    config.write_text(config.read_text().replace(
        '[gateway.tls]\nenabled = true',
        f'[gateway.tls]\nenabled = true\ncert_path = {json.dumps(str(cert))}\nkey_path = {json.dumps(str(key))}',
    ))
    return cert


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', required=True, type=Path)
    parser.add_argument('--shell', required=True, type=Path)
    args = parser.parse_args()
    server, executable = args.server.resolve(strict=True), args.shell.resolve(strict=True)
    root = Path(tempfile.mkdtemp(prefix='aleph-linux-remote-'))
    print('Evidence directory:', root, flush=True)
    home, aleph, runtime = (root / name for name in ('home', 'aleph', 'runtime'))
    for private in (home, aleph, runtime):
        private.mkdir(mode=0o700)
    port = s2.fixture_port()
    origin = f'https://127.0.0.1:{port}'
    env = os.environ | {
        'HOME': str(home), 'ALEPH_HOME': str(aleph), 'XDG_RUNTIME_DIR': str(runtime),
        'XDG_CONFIG_HOME': str(home / 'config'), 'XDG_DATA_HOME': str(home / 'data'),
        'XDG_CACHE_HOME': str(home / 'cache'), 'RUST_LOG': 'info', 'NO_PROXY': '127.0.0.1,localhost',
        'SSL_CERT_FILE': str(fixture_config(root, aleph, port)),
    }
    subprocess.run(['gnome-keyring-daemon', '--unlock', '--components=secrets'],
                   input='aleph-qa-fixture', text=True, check=True, capture_output=True, env=env, timeout=15)
    ready, release = root / 'reply-ready', root / 'reply-release'
    provider = fixture_provider.install(aleph, ready, release, root / 'unused-web-release', root / 'provider.log')
    with (root / 'gateway.log').open('w') as gateway_log, (root / 'wm.log').open('w') as wm_log:
        gateway = s2.Gateway(server, root, env, port, gateway_log)
        wm = subprocess.Popen(['openbox'], stdout=wm_log, stderr=wm_log)
        try:
            gateway.start('gw.sock')
            ticket = s2.pairing_ticket(server, root, env)
            shell_env = env | {'ALEPH_SHELL_PANEL': 'tsx', 'ALEPH_SHELL_HOTKEY': 'disabled'}
            shell_env.pop('ALEPH_SHELL_PANEL_IPC', None)
            for phase in ('pair', 'restart', 'saved-target'):
                argv = [executable]
                phase_env = shell_env.copy()
                if phase != 'saved-target':
                    argv.extend(['--connect', origin])
                    phase_env['ALEPH_SHELL_PANEL_IPC'] = str(gateway.endpoint)
                with (root / f'{phase}.log').open('w') as log:
                    shell = subprocess.Popen(argv, env=phase_env, stdout=log, stderr=log)
                    try:
                        if phase == 'pair':
                            enter(shell.pid, 'Pairing ticket or device token', ticket)
                            press(shell.pid, 'Pair with ticket')
                        connected(shell.pid, f'{phase} connected')
                        if phase == 'restart':
                            exercise(shell.pid, root, ready, release)
                            switch_targets(shell.pid, home / '.aleph/.desktop-shell-target', origin)
                    finally:
                        s2.stop(shell)
        finally:
            release.touch()
            gateway.stop()
            provider.shutdown()
            provider.server_close()
            s2.stop(wm)
    print('PASS native GTK Remote TLS pairing, Chat, target switching and saved target', flush=True)


if __name__ == '__main__':
    main()
