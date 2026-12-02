#!/usr/bin/env python3
"""Exercise the original Tauri TokenWall on native macOS Remote and loopback.

The isolated Gateway uses a temporary, uniquely named QA certificate in the
current user's login keychain. Only that certificate is removed afterward;
Panel authorization tokens are stored by NSH Storage, never in Keychain.
"""

import argparse
import json
import os
from pathlib import Path
import re
import secrets
import socket
import sqlite3
import subprocess
import sys
import tempfile

import fixture_provider
from run import keys, native_input, native_text, s2, type_and_send
from tls_fixture import fixture_config

HERE = Path(__file__).resolve().parent
PLACEHOLDER = re.compile(r'aleph-bt-.* or aleph-')
CONNECTED = re.compile(r'^(?:Connection: |• )Connected$')
AUTHORIZE = re.compile(r'^Authorize$')


def security(*arguments, check=True):
    return subprocess.run(['security', *arguments], capture_output=True, text=True,
                          check=check, timeout=20)


def authorize(desktop, pid, secret):
    field = native_text(desktop, pid, 'token-wall-field', PLACEHOLDER)
    native_input(desktop, pid, 'click', field)
    keys(pid, f'  keystroke {json.dumps(secret)}')
    button = native_text(desktop, pid, 'token-wall-submit', AUTHORIZE)
    native_input(desktop, pid, 'click', button)
    native_text(desktop, pid, 'token-wall-connected', CONNECTED, timeout=30)


def open_chat_and_send(desktop, pid):
    chat = native_text(desktop, pid, 'remote-chat-entry', re.compile(r'^Chat$'))
    native_input(desktop, pid, 'click', chat)
    type_and_send(desktop, 'S5remotehello')(pid)
    # Vision sometimes transposes the adjacent S/5 glyphs in this marker.
    native_text(desktop, pid, 'remote-chat-transcript', re.compile(r'[S5]{2}remotehello', re.IGNORECASE))


def assert_connected_without_wall(desktop, pid, name):
    native_text(desktop, pid, f'{name}-connected', CONNECTED, timeout=30)
    s2.require(native_text(desktop, pid, f'{name}-no-wall', AUTHORIZE, timeout=0) is None,
               f'{name} unexpectedly displayed the TokenWall')


def stored_tokens(desktop):
    entries = json.loads(desktop.storage.read_text(encoding='utf-8'))
    return {
        'device_token': bool(entries.get('aleph_device_token')),
        'gateway_token': bool(entries.get('aleph_gateway_token')),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', required=True, type=Path)
    parser.add_argument('--shell', required=True, type=Path)
    parser.add_argument('--winlist', required=True, type=Path)
    parser.add_argument('--out', required=True, type=Path)
    args = parser.parse_args()
    if sys.platform != 'darwin':
        parser.error('this QA surface is macOS-only')
    server = args.server.resolve(strict=True)
    shell = args.shell.resolve(strict=True)
    winlist = args.winlist.resolve(strict=True)
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    root = Path(tempfile.mkdtemp(prefix='aleph-macos-remote-'))
    home, aleph = root / 'home', root / 'aleph'
    home.mkdir(mode=0o700)
    aleph.mkdir(mode=0o700)
    port = s2.fixture_port()
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        probe.connect(('192.0.2.1', 9))
        host = probe.getsockname()[0]
    origin = f'https://{host}:{port}'
    loopback_origin = f'https://127.0.0.1:{port}'
    common_name = f'aleph-qa-remote-{secrets.token_hex(16)}'
    cert = fixture_config(root, aleph, port, host, common_name=common_name)
    login_keychain = Path.home() / 'Library/Keychains/login.keychain-db'
    s2.require(security('find-certificate', '-c', common_name, str(login_keychain), check=False).returncode != 0,
               'unique QA certificate name already exists')
    env = os.environ | {
        'HOME': str(home), 'ALEPH_HOME': str(aleph), 'RUST_LOG': 'info',
        'NO_PROXY': f'127.0.0.1,localhost,{host}', 'SSL_CERT_FILE': str(cert),
    }
    shell_env = env | {
        'ALEPH_SHELL_PANEL': 'tsx', 'ALEPH_SHELL_HOTKEY': 'disabled',
    }
    ready, release = root / 'reply-ready', root / 'reply-release'
    provider = fixture_provider.install(aleph, ready, release, root / 'unused-web-release', out / 'provider.log')
    desktop = s2.Desktop(shell, winlist, root, shell_env, out)
    desktop.native_view = root / 'native-view'
    subprocess.run(['swiftc', str(HERE / 'native-view.swift'), '-o', str(desktop.native_view)],
                   check=True, timeout=90)
    report = {'origin': origin, 'loopback_origin': loopback_origin, 'phases': []}
    try:
        security('add-trusted-cert', '-k', str(login_keychain), str(cert))
        with (out / 'gateway.log').open('w', encoding='utf-8') as gateway_log:
            gateway = s2.Gateway(server, root, env, port, gateway_log, bind='0.0.0.0')
            try:
                gateway.start('gw.sock')
                ticket = s2.pairing_ticket(server, root, env)
                ipc = {'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint)}

                def pair_action(pid):
                    authorize(desktop, pid, ticket)
                    open_chat_and_send(desktop, pid)

                report['phases'].append(desktop.run(
                    'ticket-tokenwall-chat', ipc, settle=4, action=pair_action, args=('--connect', origin),
                ))
                pair_storage = stored_tokens(desktop)
                s2.require(pair_storage == {'device_token': True, 'gateway_token': False},
                           f'unexpected ticket persistence: {pair_storage}')
                s2.require(ticket not in desktop.storage.read_text(encoding='utf-8'),
                           'pairing ticket was persisted')
                report['ticket_storage'] = pair_storage

                def restart_action(pid):
                    assert_connected_without_wall(desktop, pid, 'restart')

                report['phases'].append(desktop.run(
                    'automatic-reconnect', ipc, settle=4, action=restart_action, args=('--connect', origin),
                ))

                shared_token = subprocess.run(
                    [server, 'bootstrap-token'], cwd=root, env=env,
                    check=True, capture_output=True, text=True, timeout=30,
                ).stdout.strip()
                shared_home = root / 'shared-home'
                shared_home.mkdir(mode=0o700)
                shared_desktop = s2.Desktop(shell, winlist, root, shell_env | {'HOME': str(shared_home)}, out)
                shared_desktop.native_view = desktop.native_view

                def shared_action(pid):
                    authorize(shared_desktop, pid, shared_token)

                report['phases'].append(shared_desktop.run(
                    'shared-tokenwall', ipc, settle=4, action=shared_action, args=('--connect', origin),
                ))
                s2.require(stored_tokens(shared_desktop) == {'device_token': False, 'gateway_token': True},
                           'shared token did not use the original Tauri storage key')

                def shared_restart_action(pid):
                    assert_connected_without_wall(shared_desktop, pid, 'shared-restart')

                report['phases'].append(shared_desktop.run(
                    'shared-automatic-reconnect', ipc, settle=4,
                    action=shared_restart_action, args=('--connect', origin),
                ))

                loopback_home = root / 'loopback-home'
                loopback_home.mkdir(mode=0o700)
                loopback_desktop = s2.Desktop(shell, winlist, root, shell_env | {'HOME': str(loopback_home)}, out)
                loopback_desktop.native_view = desktop.native_view

                def loopback_action(pid):
                    assert_connected_without_wall(loopback_desktop, pid, 'loopback')

                report['phases'].append(loopback_desktop.run(
                    'credential-free-loopback', ipc, settle=4,
                    action=loopback_action, args=('--connect', loopback_origin),
                ))
                s2.require(not loopback_desktop.storage.exists() or stored_tokens(loopback_desktop) == {
                    'device_token': False, 'gateway_token': False,
                }, 'loopback unexpectedly persisted an authorization token')
            finally:
                release.touch()
                gateway.stop()
    finally:
        provider.shutdown()
        provider.server_close()
        # macOS can import the certificate before asking for trust approval.
        if security('find-certificate', '-c', common_name, str(login_keychain), check=False).returncode == 0:
            security('delete-certificate', '-c', common_name, str(login_keychain))
        s2.require(security('find-certificate', '-c', common_name, str(login_keychain), check=False).returncode != 0,
                   'temporary QA certificate was not removed')
    with sqlite3.connect(aleph / 'data/security.db') as security_db:
        tokens, devices, plaintext = security_db.execute(
            "SELECT COUNT(*), COUNT(DISTINCT device_id), "
            "SUM(token_hash GLOB '*[^0-9a-f]*' OR length(token_hash) != 64) FROM tokens"
        ).fetchone()
    s2.require(tokens == 1 and devices == 1 and plaintext == 0,
               'Core must persist exactly one hashed device token in SQLite')
    report['core_sqlite'] = {'tokens': tokens, 'devices': devices, 'invalid_hashes': plaintext}
    (out / 'report.json').write_text(json.dumps(report, indent=2) + '\n', encoding='utf-8')
    print('PASS native macOS TokenWall, ticket/shared token, automatic reconnect, Chat, '
          'credential-free loopback and unchanged hashed Core SQLite token storage', flush=True)
    print('Evidence directory:', out, flush=True)


if __name__ == '__main__':
    main()
