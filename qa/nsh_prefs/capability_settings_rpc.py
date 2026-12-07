#!/usr/bin/env python3
"""Exercise capability settings against an isolated Gateway over Desktop IPC."""

import argparse
from collections import Counter
from contextlib import contextmanager
import json
import math
import os
from pathlib import Path
from statistics import median
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'nsh_s2_shell'))
from session_restart import Gateway, desktop_rpc, fixture_port, require, write_config

LIST = 'capabilities.settings.list'
SET = 'capabilities.settings.set'
GROUP = 'group:local-work'


@contextmanager
def legacy_rpc(port):
    from websockets.sync.client import connect

    with connect(f'ws://127.0.0.1:{port}/ws', proxy=None) as socket:
        request_id = 0

        def call(method, params):
            nonlocal request_id
            request_id += 1
            socket.send(json.dumps({'jsonrpc': '2.0', 'id': request_id, 'method': method, 'params': params}))
            deadline = time.monotonic() + 8
            while (remaining := deadline - time.monotonic()) > 0:
                frame = json.loads(socket.recv(timeout=remaining))
                if frame.get('id') == request_id:
                    require('result' in frame, f'{method} failed: {frame.get("error")}')
                    return frame['result']
            raise RuntimeError(f'no legacy WebSocket response to {method}')

        call('connect', {'client_type': 'cli'})
        yield call


def check_outcome(receipt, expected, enabled):
    require(receipt['outcome'] == expected, f'expected {expected}, got {receipt}')
    require(receipt['item']['configured_enabled'] is enabled, f'wrong saved intent: {receipt}')
    return receipt['item']


def verify(call, group_events, aleph, has_detail, legacy):
    def rows():
        return {item['id']: item for item in call(LIST, {})['items']}

    def set_item(item, enabled):
        return call(SET, {'id': item['id'], 'enabled': enabled, 'revision': item['revision']})

    def wait_for_group(expected):
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            current = rows()[GROUP]
            if current['runtime_state'] != 'pending':
                require(current['runtime_state'] == expected, f'unexpected group state: {current}')
                return current
            time.sleep(0.025)
        raise RuntimeError('capability group never settled')

    original = rows()
    command = original['builtin:cron_manage']
    recovery = original['builtin:help']
    require(recovery['configured_enabled'] and not recovery['editable'], 'recovery command is mutable')
    require(bool(command.get('description')) is has_detail, 'wrong command description shape')
    require(command.get('group') == ('cron' if has_detail else None), 'wrong command namespace')
    require(bool(original[GROUP].get('members')) is has_detail, 'wrong group member shape')

    command_on = command['configured_enabled']
    saved = check_outcome(set_item(command, not command_on), 'applied', not command_on)
    require(saved['revision'] != command['revision'], 'command revision did not change')
    require(rows()[command['id']] == saved, 'command readback differs from saved receipt')
    check_outcome(set_item(saved, not command_on), 'unchanged', not command_on)
    try:
        set_item(command, command_on)
    except RuntimeError as error:
        require('revision_conflict' in str(error), f'unexpected stale-write error: {error}')
    else:
        raise RuntimeError('Gateway accepted stale command revision')
    check_outcome(set_item(saved, command_on), 'applied', command_on)

    group = original[GROUP]
    check_outcome(set_item(group, False), 'unchanged', False)
    check_outcome(set_item(group, True), 'applied', True)
    enabled = wait_for_group('enabled')
    if has_detail:
        members = {member['id']: member for member in enabled['members']}
        require(set(members) == {'memory', 'terminal'}, f'unexpected group members: {members}')
        terminal, memory = members['terminal'], members['memory']
        require(terminal['native_enabled'] and terminal['effective_enabled'], f'wrong Terminal intent: {terminal}')
        require(terminal['provider'] == 'terminal' and terminal['status'] == 'cold', f'wrong Terminal state: {terminal}')
        require(terminal['outcome'] == 'applied', f'wrong Terminal outcome: {terminal}')
        require(not memory['native_enabled'] and not memory['effective_enabled'], f'group overrode Memory: {memory}')
        require(memory['provider'] == 'memory' and memory['status'] == 'off', f'wrong Memory state: {memory}')
    check_outcome(set_item(enabled, False), 'applied', False)
    disabled = wait_for_group('disabled')
    if has_detail:
        terminal = next(member for member in disabled['members'] if member['id'] == 'terminal')
        require(terminal['native_enabled'] and not terminal['effective_enabled'], f'group overwrote Terminal intent: {terminal}')
        require(terminal['outcome'] == 'applied', f'Terminal stop did not apply: {terminal}')

    for _ in range(20):
        rows()
    samples = []
    for _ in range(150):
        started = time.perf_counter_ns()
        response = call(LIST, {})
        samples.append((time.perf_counter_ns() - started) / 1_000_000)
        require(len(response['items']) == len(original), 'settings catalog changed during the sample')
    # Force a filesystem error on start while leaving the Gateway's config writable.
    notes = aleph / 'memory' / 'note'
    notes.parent.mkdir(exist_ok=True)
    if notes.exists():
        notes.rename(notes.with_name('note-before-failure'))
    notes.touch()
    memory_intent = set_item(rows()['memory:native'], True)['item']
    require(memory_intent['configured_enabled'], 'Gateway did not save Memory intent')
    receipt = set_item(rows()[GROUP], True)
    require(receipt['outcome'] in ('applied', 'apply_failed'), f'unexpected failure setup result: {receipt}')
    failed = wait_for_group('failed')
    require(failed.get('blocked_reason'), 'group failure hid the runtime error')
    check_outcome(set_item(failed, True), 'apply_failed', True)
    if has_detail:
        memory = next(member for member in failed['members'] if member['id'] == 'memory')
        require(memory['outcome'] == 'failed' and memory.get('error'), f'wrong Memory failure: {memory}')

    if not legacy:
        require(any(event.get('member') == 'terminal' for event in group_events),
                'Desktop IPC did not deliver a Terminal group transition')
    ordered = sorted(samples)
    return {
        'transport': 'legacy-ws' if legacy else 'desktop-ipc', 'has_detail': has_detail,
        'group_events': len(group_events),
        'rows': dict(Counter(item['kind'] for item in original.values())),
        'list_result_json_bytes': len(json.dumps(
            {'items': list(original.values())}, ensure_ascii=False, separators=(',', ':'),
        ).encode('utf-8')),
        'list_median_ms': median(samples), 'list_p95_ms': ordered[math.ceil(0.95 * len(samples)) - 1],
        'list_samples_ms': samples,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--detail', action='store_true', help='require the optional capability fields')
    parser.add_argument('--legacy', action='store_true', help='use loopback WebSocket for a like-for-like comparison')
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory(prefix='aleph-capability-settings-', dir='/tmp') as directory:
        root = Path(directory)
        home, aleph = (root / 'home', root / 'aleph')
        home.mkdir(mode=0o700)
        aleph.mkdir(mode=0o700)
        port = fixture_port()
        write_config(aleph, port, None, tls_enabled=False)
        with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
            config.write('''
[gateway.rate_limit.rpc_default]
max_requests = 300
[policies.terminal]
enabled = true
[capability_groups.local-work]
enabled = false
members = ["terminal", "memory"]
''')
        env = {'PATH': os.environ['PATH'], 'HOME': str(home), 'ALEPH_HOME': str(aleph),
               'RUST_LOG': 'info', 'NO_PROXY': '127.0.0.1,localhost'}
        with (args.out / 'gateway.log').open('w', encoding='utf-8') as log:
            gateway = Gateway(args.server.resolve(), root, env, port, log)
            group_events = []

            def on_notification(frame):
                params = frame.get('params') or {}
                if frame['method'] == 'event' and params.get('topic') == 'capability.group.changed':
                    data = params.get('data') or {}
                    if data.get('id') == 'local-work':
                        group_events.append(data)

            try:
                gateway.start('desktop.sock')
                connection = legacy_rpc(port) if args.legacy else desktop_rpc(
                    gateway.endpoint, on_notification=on_notification)
                with connection as call:
                    report = verify(call, group_events, aleph, args.detail, args.legacy)
            finally:
                if gateway.child is not None:
                    gateway.stop()
        (args.out / 'result.json').write_text(json.dumps(report, indent=2) + '\n', encoding='utf-8')
        print(json.dumps({key: value for key, value in report.items() if key != 'list_samples_ms'}))


if __name__ == '__main__':
    main()
