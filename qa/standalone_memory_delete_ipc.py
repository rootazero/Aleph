#!/usr/bin/env python3
"""Verify bound memory deletion using a real Gateway and disposable Unix IPC data."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import select
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
from uuid import UUID, uuid4

from nsh_s2_shell.desktop_ipc import desktop_rpc
from standalone_desktop_ipc import CONFIG, await_socket, launch, tcp_listeners


CONTENT = 'Disposable raw memory deletion fixture'
OWNER = 'main__u-owner'


def seed_record(home, record_id, partition):
    # Seed the disposable Markdown store after Gateway creates its schema.
    file_id = uuid4()
    created_at = int(time.time())
    body = home / 'raw' / 'memories' / hashlib.sha256(partition.encode()).hexdigest()
    body.mkdir(parents=True, exist_ok=True)
    body = body / f'{file_id.hex}.md'
    header = {
        'id': record_id, 'agent_id': partition, 'source': 'transcript',
        'created_at': created_at, 'session_id': None, 'path': None,
        'attachment_text': None,
    }
    fields = ''.join(f'{key}: {json.dumps(value)}\n' for key, value in header.items())
    body.write_text(f'---\n{fields}---\n{CONTENT}', encoding='utf-8')
    with closing(sqlite3.connect(home / 'metadata.db')) as db, db:
        db.execute(
            'INSERT INTO raw_memory_index '
            '(id, file_id, agent_id, source, is_processed, created_at) VALUES (?, ?, ?, ?, ?, ?)',
            (record_id, str(file_id), partition, 'transcript', 0, created_at),
        )
    return body


def run_cli(cli, env, config, record_id, *, target=None, endpoint=None):
    args = [str(cli), '--config', str(config), '--json']
    if target:
        args += ['--server', target]
    args += ['memory', 'delete', record_id]
    if endpoint:
        args += ['--desktop-ipc', str(endpoint)]
    return subprocess.run(args, env=env, capture_output=True, text=True, timeout=15)


def read_frame(stream):
    header = stream.read(4)
    size = int.from_bytes(header, 'big')
    assert len(header) == 4 and 0 < size <= 8_388_608, 'invalid IPC header'
    payload = stream.read(size)
    assert len(payload) == size, 'truncated IPC frame'
    return header + payload, json.loads(payload)


def suppress_committed_reply(listener, gateway, record_id):
    with closing(listener.accept()[0]) as cli, socket.socket(socket.AF_UNIX) as server:
        cli.settimeout(10)
        server.settimeout(10)
        server.connect(str(gateway))
        with cli.makefile('rb') as cli_input, server.makefile('rb') as server_input:
            frame, hello = read_frame(cli_input)
            assert hello['method'] == 'system.hello', hello
            server.sendall(frame)
            frame, response = read_frame(server_input)
            assert response['id'] == hello['id'] and 'result' in response, response
            cli.sendall(frame)

            frame, request = read_frame(cli_input)
            assert request['method'] == 'memory.delete', request
            assert request['params']['id'] == record_id, request
            assert UUID(request['params']['idempotency_key']).version == 4, request
            server.sendall(frame)
            _, committed = read_frame(server_input)
            assert committed['id'] == request['id'] and committed.get('result') == {'ok': True}, committed
            cli.shutdown(socket.SHUT_WR)
            assert not cli_input.read(1), 'a second frame followed the deletion'


def probe(server_binary, cli, home, log):
    gateway, relay = home / 'gateway.sock', home / 'relay.sock'
    env = {'PATH': os.environ.get('PATH', os.defpath)}
    env.update({key: str(home) for key in ('HOME', 'ALEPH_HOME', 'TMPDIR', 'USERPROFILE',
                                           'XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'XDG_CACHE_HOME')})
    with socket.socket() as reservation:
        reservation.bind(('127.0.0.1', 0))
        port = reservation.getsockname()[1]
    (home / 'config.toml').write_text(CONFIG.format(port=port), encoding='utf-8')
    url = f'ws://127.0.0.1:{port}/ws'
    cli_config = home / 'cli.toml'
    cli_config.write_text(f'server = {json.dumps(url)}\n', encoding='utf-8')
    record, lost = str(uuid4()), str(uuid4())

    with launch(server_binary, gateway, env, log, ipc_only=False) as (server, _):
        assert await_socket(server, gateway, log), 'Desktop IPC did not start'
        body = seed_record(home, record, OWNER)
        lost_body = seed_record(home, lost, OWNER)
        with desktop_rpc(gateway, name='memory-delete-qa') as rpc:
            def records():
                rows = rpc('memory.search', {'agent_id': OWNER})['memories']
                return {row['id']: row['content'] for row in rows}

            assert records() == {record: CONTENT, lost: CONTENT}
            assert any(f'127.0.0.1:{port} (LISTEN)' in row for row in tcp_listeners(server.pid)), (
                f'The disposable Gateway is not listening on {url}'
            )
            denied = run_cli(cli, env, cli_config, record)
            assert denied.returncode != 0 and 'RPC error (-32008)' in denied.stderr, denied
            conflict = run_cli(cli, env, cli_config, record, target=url, endpoint=gateway)
            assert conflict.returncode != 0 and '--server conflicts with --desktop-ipc' in conflict.stderr, conflict
            missing = run_cli(cli, env, cli_config, record, endpoint=home / 'missing.sock')
            assert missing.returncode != 0 and 'Desktop IPC' in missing.stderr, missing
            assert 'outcome unknown' not in missing.stderr, missing
            assert records() == {record: CONTENT, lost: CONTENT} and body.is_file()

            deleted = run_cli(cli, env, cli_config, record, endpoint=gateway)
            assert deleted.returncode == 0 and json.loads(deleted.stdout) == {'ok': True}, deleted
            assert records() == {lost: CONTENT} and not body.exists()

            with socket.socket(socket.AF_UNIX) as listener, ThreadPoolExecutor(max_workers=1) as pool:
                listener.bind(str(relay))
                listener.listen()
                listener.settimeout(10)
                commit = pool.submit(suppress_committed_reply, listener, gateway, lost)
                lost_reply = run_cli(cli, env, cli_config, lost, endpoint=relay)
                commit.result(timeout=10)
                assert lost_reply.returncode != 0 and 'outcome unknown' in lost_reply.stderr, lost_reply
                assert 'same instance' in lost_reply.stderr, lost_reply
                assert not select.select([listener], [], [], 0)[0], 'CLI reconnected to resend the delete'
            assert records() == {} and not lost_body.exists()

    print(json.dumps({'unbound': 'denied', 'conflicting_targets': 'denied',
                      'missing_endpoint': 'failed_before_send', 'bound': 'deleted',
                      'lost_reply': 'committed_once_and_reported_unknown'}))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--cli', type=Path, required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix='al-delete-', dir='/tmp') as folder:
        home = Path(folder)
        log = home / 'gateway.log'
        try:
            probe(args.server.resolve(strict=True), args.cli.resolve(strict=True), home, log)
        except Exception:
            if log.is_file():
                print(log.read_text(errors='replace')[-8000:], file=sys.stderr)
            raise


if __name__ == '__main__':
    main()
