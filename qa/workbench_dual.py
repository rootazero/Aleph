"""Verify concurrent Desktop IPC and paired Gateway v1 on one isolated Core."""
import argparse
import json
import subprocess
import tempfile
import time
from pathlib import Path
from uuid import uuid4

from auto_mode_gateway import desktop_profile, start_desktop
from gateway_network_access import SET, assert_state, edit, fixture_env, status, tcp_listeners
from gateway_network_live import wait_state
from model_usage_gateway import paired_web_rpc
from websockets.exceptions import ConnectionClosed


def require_live_peers(peers, probe):
    if (len(peers) != 2 or {p['channel'] for p in peers} != {'desktop_ipc', 'gateway:network'}
            or len({p['connection_id'] for p in peers}) != 2
            or len({p['server_id'] for p in peers}) != 1
            or len({p['subject'] for p in peers}) != 1
            or not all(p['subject'] and p['connection_id'] and p['server_id'] for p in peers)):
        raise ValueError('Expected one live IPC and one live Gateway v1 peer on the same Core and subject')
    for peer in peers:
        probe(peer['channel'])


def toggle(binary, home, pid, port, ipc, enabled):
    item = wait_state(ipc, 'disabled' if enabled else 'ready')
    update = ipc(SET, dict(edit(item, enabled), idempotency_key=str(uuid4())))
    assert update['outcome'] == 'applied'
    assert_state(wait_state(ipc, 'ready' if enabled else 'disabled'), enabled, enabled,
                 'ready' if enabled else 'disabled')
    record = status(binary, home)
    assert record['pid'] == pid and record['endpoint_verified'] and bool(record.get('url')) == enabled
    assert any(f':{port} (LISTEN)' in row for row in tcp_listeners(pid)) == enabled
    return record['pid']


def history(call, key, markers):
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        view = call('chat.history', {'session_key': key})
        messages = [m['content'] for m in view['messages'] if m['role'] == 'user']
        if not view['active_run'] and not view['pending'] and messages == markers:
            return
        time.sleep(.1)
    raise AssertionError('Unexpected shared session history')


def exercise(binary, output, receipt):
    with desktop_profile(output, lambda _: 'Fixture answer', web=True) as (home, port):
        config = home / 'config.toml'
        config.write_text(config.read_text().replace('network_enabled = true', 'network_enabled = false'))
        # Keep the generated Unix socket under macOS's 104-byte path limit.
        with (tempfile.TemporaryDirectory(dir='/tmp', prefix='wb') as runtime,
              start_desktop(binary, home, output, tmpdir=runtime) as (ipc, process)):
            receipt['server_id'] = process.pid
            sessions = {}
            for order in [('desktop_ipc', 'gateway:network'), ('gateway:network', 'desktop_ipc')]:
                run = {'order': order, 'peers': [], 'assertions': []}
                receipt['runs'].append(run)
                pid = toggle(binary, home, process.pid, port, ipc, True)
                with paired_web_rpc(binary, home.parent, fixture_env(home), home, port, 'u-owner') as web:
                    calls = {'desktop_ipc': ipc, 'gateway:network': web}
                    run['peers'] = [dict(channel=channel, server_id=pid, connection_id=call.hello['connection_id'],
                                         subject=call.hello['subject']) for channel, call in calls.items()]
                    key = None
                    markers = []
                    for channel in order:
                        call = calls[channel]
                        markers.append(f'{channel}-{uuid4()}')
                        params = {'message': markers[-1], 'mode': 'chat'}
                        if key:
                            params['session_key'] = key
                        sent = call('chat.send', params)
                        key = key or sent['session_key']
                        assert key == sent['session_key']
                        require_live_peers(run['peers'], lambda side: history(calls[side], key, markers))
                    assert key not in sessions
                    for previous, messages in sessions.items():
                        history(web, previous, messages)
                        run['assertions'].append('separate_session_unchanged')
                    sessions[key] = markers
                    run['session_key'] = key
                    run['assertions'].append('bidirectional_history')
                    toggle(binary, home, process.pid, port, ipc, False)
                    try:
                        web('chat.history', {'session_key': key})
                    except ConnectionClosed:
                        run['assertions'].append('gateway_disconnected')
                    else:
                        raise AssertionError('Gateway session survived network shutdown')
                    history(ipc, key, markers)
                    run['assertions'].append('same_ipc_survived')


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('binary', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--case', choices=['baseline'], required=True)
    args = parser.parse_args()
    output = args.output.resolve()
    output.relative_to(Path('target').resolve())
    output.mkdir(parents=True, exist_ok=True)
    tempfile.tempdir = str(Path('target').resolve())
    receipt = {'case': args.case, 'runs': [], 'passed': False}
    try:
        receipt['commit'] = subprocess.check_output(['git', 'rev-parse', 'HEAD'], text=True).strip()
        if not __debug__:
            raise RuntimeError('Workbench checks require Python assertions')
        exercise(args.binary.resolve(), output, receipt)
        receipt['passed'] = True
    except Exception as error:
        receipt['error'] = type(error).__name__
        raise
    finally:
        (output / 'result.json').write_text(json.dumps(receipt, indent=2) + '\n')


if __name__ == '__main__':
    main()
