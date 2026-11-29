#!/usr/bin/env python3
"""Exercise native GTK Remote pairing, Chat, and target switching over TLS."""

import argparse
import json
import os
from pathlib import Path
import sqlite3
import socket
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


def fixture_config(root, aleph, port, host):
    cert, key = root / 'gateway.crt', root / 'gateway.key'
    subprocess.run(
        ['openssl', 'req', '-new', '-x509', '-newkey', 'ec', '-pkeyopt',
         'ec_paramgen_curve:prime256v1', '-nodes', '-days', '1', '-subj', f'/CN={host}',
         '-addext', f'subjectAltName=IP:127.0.0.1,IP:{host}', '-out', str(cert), '-keyout', str(key)],
        check=True, capture_output=True, timeout=15,
    )
    s2.write_config(aleph, port, root / 'unused-web')
    config = aleph / 'config.toml'
    config.write_text(config.read_text().replace(
        '[gateway.tls]\nenabled = true',
        f'[gateway.tls]\nenabled = true\ncert_path = {json.dumps(str(cert))}\nkey_path = {json.dumps(str(key))}',
    ))
    config.write_text(config.read_text().replace('host = "127.0.0.1"', 'host = "0.0.0.0"'))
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
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        probe.connect(('192.0.2.1', 9))
        host = probe.getsockname()[0]
    origin = f'https://{host}:{port}'
    loopback_origin = f'https://127.0.0.1:{port}'
    env = os.environ | {
        'HOME': str(home), 'ALEPH_HOME': str(aleph), 'XDG_RUNTIME_DIR': str(runtime),
        'XDG_CONFIG_HOME': str(home / 'config'), 'XDG_DATA_HOME': str(home / 'data'),
        'XDG_CACHE_HOME': str(home / 'cache'), 'RUST_LOG': 'info',
        'NO_PROXY': f'127.0.0.1,localhost,{host}',
        'SSL_CERT_FILE': str(fixture_config(root, aleph, port, host)),
    }
    ready, release = root / 'reply-ready', root / 'reply-release'
    provider = fixture_provider.install(aleph, ready, release, root / 'unused-web-release', root / 'provider.log')
    with (root / 'gateway.log').open('w') as gateway_log, (root / 'wm.log').open('w') as wm_log:
        gateway = s2.Gateway(server, root, env, port, gateway_log, bind='0.0.0.0')
        wm = subprocess.Popen(['openbox'], stdout=wm_log, stderr=wm_log)
        try:
            gateway.start('gw.sock')
            ticket = s2.pairing_ticket(server, root, env)
            shell_env = env | {
                'ALEPH_SHELL_PANEL': 'tsx', 'ALEPH_SHELL_HOTKEY': 'disabled',
                'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint),
            }
            for phase in ('pair', 'restart', 'saved-target'):
                argv = [executable]
                phase_env = shell_env.copy()
                if phase != 'saved-target':
                    argv.extend(['--connect', origin])
                with (root / f'{phase}.log').open('w') as log:
                    shell = subprocess.Popen(argv, env=phase_env, stdout=log, stderr=log)
                    try:
                        if phase == 'pair':
                            enter(shell.pid, 'aleph-bt-… or aleph-…', ticket)
                            press(shell.pid, 'Authorize')
                        connected(shell.pid, f'{phase} connected')
                        if phase == 'restart':
                            exercise(shell.pid, root, ready, release)
                            switch_targets(shell.pid, home / '.aleph/.desktop-shell-target', origin)
                    finally:
                        s2.stop(shell)

            shared_token = subprocess.run(
                [server, 'bootstrap-token'], cwd=root, env=env,
                check=True, capture_output=True, text=True, timeout=30,
            ).stdout.strip()
            s2.require(shared_token and '\n' not in shared_token, 'missing shared Gateway token')
            shared_home = root / 'shared-home'
            shared_home.mkdir(mode=0o700)
            shared_env = env | {
                'HOME': str(shared_home),
                'XDG_CONFIG_HOME': str(shared_home / 'config'),
                'XDG_DATA_HOME': str(shared_home / 'data'),
                'XDG_CACHE_HOME': str(shared_home / 'cache'),
                'ALEPH_SHELL_PANEL': 'tsx', 'ALEPH_SHELL_HOTKEY': 'disabled',
                'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint),
            }
            for phase in ('shared-token', 'shared-restart'):
                with (root / f'{phase}.log').open('w') as log:
                    shell = subprocess.Popen(
                        [executable, '--connect', origin], env=shared_env,
                        stdout=log, stderr=log,
                    )
                    try:
                        if phase == 'shared-token':
                            enter(shell.pid, 'aleph-bt-… or aleph-…', shared_token)
                            press(shell.pid, 'Authorize')
                        connected(shell.pid, f'{phase} connected')
                    finally:
                        s2.stop(shell)

            loopback_home = root / 'loopback-home'
            loopback_home.mkdir(mode=0o700)
            loopback_env = shared_env | {
                'HOME': str(loopback_home),
                'XDG_CONFIG_HOME': str(loopback_home / 'config'),
                'XDG_DATA_HOME': str(loopback_home / 'data'),
                'XDG_CACHE_HOME': str(loopback_home / 'cache'),
            }
            with (root / 'loopback.log').open('w') as log:
                shell = subprocess.Popen(
                    [executable, '--connect', loopback_origin], env=loopback_env,
                    stdout=log, stderr=log,
                )
                try:
                    connected(shell.pid, 'loopback connects without a TokenWall or stored token')
                finally:
                    s2.stop(shell)
        finally:
            release.touch()
            gateway.stop()
            provider.shutdown()
            provider.server_close()
            s2.stop(wm)
    with sqlite3.connect(aleph / 'data' / 'security.db') as security:
        tokens, devices, plaintext = security.execute(
            "SELECT COUNT(*), COUNT(DISTINCT device_id), "
            "SUM(token_hash GLOB '*[^0-9a-f]*' OR length(token_hash) != 64) FROM tokens"
        ).fetchone()
    s2.require(tokens == 1 and devices == 1 and plaintext == 0,
               'ticket exchange must persist exactly one hashed device token in SQLite')
    print('PASS native GTK Remote TLS ticket/shared-token pairing, automatic reconnect, '
          'Chat, target switching, saved target and credential-free loopback; '
          'Core token remains hashed in SQLite', flush=True)


if __name__ == '__main__':
    main()
