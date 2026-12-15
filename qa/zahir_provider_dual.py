#!/usr/bin/env python3
"""Compare provider discovery on one offline-first Desktop Core and two paired Panels.

Run with Python >=3.11 and websockets >=15. Search routes use seeded, verified
connections. No query, channel start or delivery is requested by this driver.
"""
import argparse
import asyncio
import hashlib
import json
import os
import select
import socket
import subprocess
import sys
import tempfile
import time
from collections import Counter
from contextlib import ExitStack
from pathlib import Path
from unittest.mock import patch

import websockets
from auto_mode_gateway import desktop_rpc, fixture_port, install, write_config
from gateway_network_access import (
    SET,
    Rpc,
    assert_state,
    boot,
    edit,
    native_endpoint,
    status,
)
from gateway_network_live import stop_core, wait_state
from websockets.asyncio.client import ClientConnection

HOST = '127.0.0.1'
SEARCH = 'aleph/search/providers'
SEARCH_TYPES = 'aleph/search/types'
CHANNELS = 'aleph/gateway/channels'
CHANNEL_TYPES = 'aleph/gateway/channel-types'
GATEWAY = 'aleph/gateway'
SCOPES = (SEARCH, SEARCH_TYPES, CHANNELS, CHANNEL_TYPES, GATEWAY)
CHANNEL_FIRST = (CHANNELS, *(scope for scope in SCOPES if scope != CHANNELS))
SEARCH_KEY = 'qa-zahir-search-key-75b88a'
CHANNEL_KEY = 'qa-zahir-webhook-key-c65a76'


def check_redaction(data, source):
    for marker in (SEARCH_KEY, CHANNEL_KEY):
        assert marker not in data, f'credential sentinel in {source}'


class ObservedPanel(ClientConnection):
    async def recv(self, *args, **kwargs):
        raw = await super().recv(*args, **kwargs)
        frame = json.loads(raw)
        check_redaction(json.dumps(frame), 'Gateway frame')
        if 'method' in frame:
            self.events[frame['method']] += 1
        return raw


def configure(home, port, upstream):
    write_config(home, port, None, tls_enabled=False)
    path = home / 'config.toml'
    subprocess.run([sys.executable, Path(__file__).parent / 'web_search/patch_search.py', path,
                    '--default', 'alpha', '--searxng', f'alpha={upstream[0]}',
                    '--searxng', f'beta={upstream[1]}'], check=True)
    config = path.read_text().replace('[gateway]\n', '[gateway]\nnetwork_enabled = false\n')
    # The default selector requires a verified saved connection. Seed it without any HTTP traffic.
    config = config.replace('[search.backends.beta]\n', '[search.backends.beta]\nverified = true\n')
    config = config.replace('[search.backends.alpha]\n', f'[search.backends.alpha]\napi_key = "{SEARCH_KEY}"\n')
    path.write_text(config + f'''
[policies.terminal]
enabled = false
[channels.qa-cold]
type = "webhook"
enabled = false
secret = "{CHANNEL_KEY}"
''')


def channel_id(name):
    return CHANNELS + '/' + hashlib.sha256(f'{CHANNELS}\0{name}'.encode()).hexdigest()


def channels_match(descriptors, channels):
    expected = {channel_id(name): name for name in channels}
    return (len(descriptors) == len(expected)
            and {desc['id'] for desc in descriptors} == expected.keys()
            and all(desc['provider_status']['channel_id'] == expected[desc['id']]
                    and desc['provider_status']['state'] == 'disabled' for desc in descriptors))


async def first_channels(ipc, gateway, member, channels):
    args = ('capabilities.describe', {'namespace': CHANNELS})

    async def read(call):
        start = time.perf_counter_ns()
        try:
            result = await call(*args)
        except (AssertionError, RuntimeError, TimeoutError) as error:
            return None, {'elapsed_ns': time.perf_counter_ns() - start, 'ok': False,
                          'error': type(error).__name__}
        elapsed = time.perf_counter_ns() - start
        descriptors = [entry['descriptor'] for entry in result['capabilities']]
        return result, {'elapsed_ns': elapsed, 'ids': [desc['id'] for desc in descriptors],
                        'ok': channels_match(descriptors, channels)}

    (local, left), (remote, right), restricted = await asyncio.gather(read(ipc), read(gateway), member(*args))
    equal = local is not None and local == remote
    receipt = {'ipc': left, 'gateway': right, 'equal': equal, 'ok': equal and left['ok'] and right['ok']}
    return local, restricted, receipt


def validate(rows, baseline, providers, channels):
    assert set(rows[SEARCH]) == {f'{SEARCH}/{name}' for name in providers}
    assert all(d['provider_status']['provider_type'] == 'searxng' for d in rows[SEARCH].values())
    assert CHANNELS in rows[GATEWAY]
    if channels is not None:
        assert channels_match(rows[CHANNELS].values(), channels)
    if baseline:
        assert not rows[SEARCH_TYPES] and not rows[CHANNEL_TYPES]
        return
    assert len(rows[SEARCH_TYPES]) == 9 and f'{SEARCH_TYPES}/searxng' in rows[SEARCH_TYPES]
    for key, desc in rows[SEARCH_TYPES].items():
        assert key == f"{SEARCH_TYPES}/{desc['provider_status']['provider_type']}"
    assert len(rows[CHANNEL_TYPES]) == 19 and f'{CHANNEL_TYPES}/telegram' in rows[CHANNEL_TYPES]
    for namespace in (SEARCH_TYPES, CHANNEL_TYPES):
        assert all(d['provider_status']['configurable'] for d in rows[namespace].values())
    for name, transports in [('webhook', ['http']), ('feishu', ['websocket', 'webhook']),
                             ('imessage', ['bluebubbles'] + (['local'] if sys.platform == 'darwin' else []))]:
        assert rows[CHANNEL_TYPES][f'{CHANNEL_TYPES}/{name}']['provider_status']['transports'] == transports


def check_search_edit(before, during, after, baseline):
    alpha, beta = (f'{SEARCH}/{name}' for name in ('alpha', 'beta'))
    assert after[alpha] > before[alpha], 'first paired read retained the old alpha binding'
    if not baseline:
        assert after[beta] == before[beta], 'edit replaced the untouched provider'
    expected = [{key: state[key] for key in (alpha, beta)} for state in (before, after)]
    assert during in expected, ('partial search projection during replacement', during, expected)


async def concurrent_edit(local, gateway, change):
    async def timed(call, method, params):
        start = time.monotonic_ns()
        result = await call(method, params)
        return result, start, time.monotonic_ns()

    update, read = await asyncio.gather(
        timed(local, 'search_config.update', {'patch': change}),
        timed(gateway, 'capabilities.describe', {'namespace': SEARCH}),
    )
    overlap = min(update[2], read[2]) - max(update[1], read[1])
    assert overlap > 0, 'client calls did not overlap'
    entries = read[0]['capabilities']
    assert len(entries) == 2
    revisions = {row['descriptor']['id']: row['descriptor']['revision'] for row in entries}
    return update[0], {'client_overlap_ns': overlap, 'revisions': revisions}


async def exercise(binary, home, process, rpc, port, replacement, report):
    baseline = report['baseline']

    def network(enabled):
        state = 'ready' if enabled else 'disabled'
        item = assert_state(wait_state(rpc, state), enabled, enabled, state)
        record = status(binary, home)
        check_redaction(json.dumps(record), 'Core status')
        assert record['pid'] == process.pid and bool(record.get('url')) == enabled
        with socket.socket() as sock:
            sock.settimeout(1)
            assert (sock.connect_ex((HOST, port)) == 0) == enabled
        report['network'].append(state)
        return item

    def toggle(item, enabled):
        result = rpc(SET, {**edit(item, enabled), 'idempotency_key': f'zahir-dual-{enabled}'})
        assert result['outcome'] == 'applied'
        return network(enabled)

    async def local(method, params):
        return await asyncio.to_thread(rpc, method, params)

    async def snapshot(stage, *, providers=('alpha', 'beta'), channels=('qa-cold',), paired=True, unchanged=None):
        rows = {}
        immediate = unchanged is not None
        # Use the standard comparison itself as the first read. Never poll to replace it.
        for namespace in CHANNEL_FIRST if immediate else SCOPES:
            args = ('capabilities.describe', {'namespace': namespace})
            if paired:
                if immediate and namespace == CHANNELS:
                    ipc, restricted, receipt = await first_channels(local, owner.result, member.result, channels)
                    report['immediate_reads'][stage] = receipt
                else:
                    ipc, gateway, restricted = await asyncio.gather(local(*args), owner.result(*args), member.result(*args))
                    assert ipc == gateway, (stage, namespace, 'transport mismatch')
                report['member_rows'] += len(restricted['capabilities'])
                assert restricted['capabilities'] == [], (stage, namespace, 'member visibility')
                report['concurrent_reads'] += 1
                if ipc is None:
                    continue
            else:
                ipc = await local(*args)
            serialized = json.dumps(ipc)
            assert f'http://{HOST}:' not in serialized, 'private upstream in discovery'
            rows[namespace] = {}
            for entry in ipc['capabilities']:
                desc = entry['descriptor']
                assert desc['namespace'] == namespace and desc['kind'] == 'Resource'
                assert desc['id'] not in rows[namespace]
                rows[namespace][desc['id']] = desc
        validate(rows, baseline, providers, None if immediate else channels)
        revisions = {key: entry['revision'] for scope in rows.values() for key, entry in scope.items()}
        report['snapshots'][stage] = revisions
        outcome = 'PASS'
        if immediate:
            peer = channel_id('qa-peer')
            receipt['others_unchanged'] = {k: v for k, v in revisions.items() if k != peer} == unchanged
            if not receipt['others_unchanged'] or not receipt['ok']:
                receipt['ok'] = False
                outcome = 'FAIL'
        print(f'{outcome} {stage}: {len(revisions)} operator resources', flush=True)
        return revisions

    disabled = network(False)
    initial = await snapshot('offline', paired=False)
    settings = rpc('search_config.get', {})
    assert settings['default_provider'] == 'alpha'
    assert next(row for row in settings['backends'] if row['name'] == 'alpha')['has_api_key']
    ready = toggle(disabled, True)
    uri = f'ws://{HOST}:{port}/ws'
    async with (websockets.connect(uri, proxy=None, create_connection=ObservedPanel) as operator_ws,
                websockets.connect(uri, proxy=None, create_connection=ObservedPanel) as member_ws):
        owner, member = Rpc(operator_ws), Rpc(member_ws)
        for ws, client, role in [(operator_ws, owner, 'operator'), (member_ws, member, 'member')]:
            ws.events = Counter()
            params = {}
            if role == 'member':
                principal = await owner.result('users.create', {'display_name': 'Provider QA Member', 'role': role})
                params['user_id'] = principal['user']['user_id']
            ticket = rpc('gateway.ticket.create', params)['ticket']
            await client.result('connect', {'client_type': 'panel', 'bootstrap_ticket': ticket,
                                            'device_id': f'zahir-{role}', 'device_name': f'QA {role}'})
        before = await snapshot('paired')
        assert initial == before
        alpha, beta = f'{SEARCH}/alpha', f'{SEARCH}/beta'
        for stage, call, change in [
            ('route', local, {'default_provider': 'beta'}),
            ('replay', owner.result, {'default_provider': 'beta'}),
            ('edit', local, {'backends': [{'name': 'alpha', 'base_url': f'http://{HOST}:{replacement}'}]}),
            ('delete', owner.result, None),
        ]:
            if stage == 'edit':
                reply, report['edit'] = await concurrent_edit(call, owner.result, change)
            elif change:
                reply = await call('search_config.update', {'patch': change})
            else:
                reply = await call('search_config.deleteBackend', {'name': 'alpha'})
            assert reply['success'], stage
            after = await snapshot(stage, providers=('alpha', 'beta') if change else ('beta',))
            saved = rpc('search_config.get', {})
            assert saved['default_provider'] == 'beta'
            if stage == 'edit':
                edited = next(row for row in saved['backends'] if row['name'] == 'alpha')
                assert edited['base_url'] == f'http://{HOST}:{replacement}'
                check_search_edit(before, report['edit']['revisions'], after, baseline)
            expected = {alpha} if stage == 'edit' else set()
            if baseline:
                expected = {alpha, beta} if change else {beta}
            changed = {key for key in after if after[key] != before[key]}
            assert changed == expected and all(after[k] > before[k] for k in changed), (stage, changed)
            before = after

        created = await owner.result('channel.create', {'id': 'qa-peer', 'type': 'telegram',
                                                        'config': {'enabled': False}})
        assert created['status'] == 'disabled'
        await snapshot('channel-create', providers=('beta',), channels=('qa-cold', 'qa-peer'), unchanged=before)
        deleted = rpc('channel.delete', {'id': 'qa-peer'})
        assert deleted['status'] == 'deleted'
        await snapshot('channel-delete', providers=('beta',), unchanged=before)
        # Search and Channel persist outside ConfigPatcher. Refresh its mtime before editing Gateway.
        reloaded = await owner.result('config.reload')
        assert reloaded['ok'], reloaded['failed']
        # A live patch must not apply a sibling provider's policy.
        for path, change, target in [
            ('policies.browser', {'enabled': False}, 'policies.browser'),
            ('policies.terminal.idle_timeout_seconds', 111, 'policies.terminal'),
        ]:
            result = await owner.result('config.patch', {'path': path, 'patch': change})
            expected = ['policies.spend', target] if baseline else [target]
            assert result['success'] and result['live_applied'] == expected, (path, result['live_applied'])
            report.setdefault('policy_targets', {})[path] = result['live_applied']
        refreshed = await snapshot('reload', providers=('beta',))
        assert refreshed.keys() == before.keys()
        assert {key for key in refreshed if refreshed[key] != before[key]} == ({beta} if baseline else set())
        toggle(ready, False)
        for ws, role in [(operator_ws, 'operator'), (member_ws, 'member')]:
            async with asyncio.timeout(5):
                async for _ in ws:
                    pass  # Drain and check events queued before the close handshake.
            assert ws.close_code == 1001, ws.close_code
            report['events'][role] = ws.events
    assert await snapshot('offline-again', providers=('beta',), paired=False) == refreshed


def run(binary, evidence, baseline=False):
    evidence.mkdir(parents=True, exist_ok=True)
    report = {'baseline': baseline, 'immediate_reads': {}, 'network': [], 'snapshots': {}, 'events': {'ipc': Counter()},
              'concurrent_reads': 0, 'member_rows': 0}

    def observe(frame):
        check_redaction(json.dumps(frame), 'Desktop event')
        report['events']['ipc'][frame['method']] += 1

    # Core canonicalizes the private socket parent before binding. Reserve room for gw.sock.
    with tempfile.TemporaryDirectory(prefix='z') as folder, ExitStack() as stack:
        root = Path(folder)
        home = root / 'home'
        home.mkdir(mode=0o700)
        stack.enter_context(patch.dict(os.environ, {'PATH': os.environ['PATH'], 'HOME': str(home),
                                                    'QA_SEARX_HOST': HOST}, clear=True))
        # Keep all three destinations bound until Core exits. Any attempted connection is an effect.
        listeners = [stack.enter_context(socket.socket()) for _ in range(3)]
        for listener in listeners:
            listener.bind((HOST, 0))
            listener.listen()
        upstream = [s.getsockname()[1] for s in listeners]
        port = fixture_port()
        configure(home, port, upstream)
        # Core mounts Search during agent initialization, which requires a configured model.
        release = root / 'release'
        release.touch()
        model_log = root / 'model.log'
        model = install(home, root / 'ready', release, release, model_log)
        stack.callback(model.server_close)
        stack.callback(model.shutdown)
        with boot(binary, home, evidence, 'desktop', '--desktop-ipc-auto', '--desktop-local',
                  '--desktop-shutdown-stdin') as (process, log):
            endpoint = native_endpoint(binary, home, process)
            with desktop_rpc(endpoint, name='zahir-qa', observe_event=observe) as call:
                def checked(method, params):
                    result = call(method, params)
                    check_redaction(json.dumps(result), method)
                    return result

                asyncio.run(exercise(binary, home, process, checked, port, upstream[-1], report))
            stop_core(process)
        assert not select.select(listeners, [], [], 0)[0], 'unexpected upstream connection'
        assert not model_log.exists() or not model_log.stat().st_size, 'unexpected model call'
        for path in [log, *home.rglob('*.log*')]:
            if path.is_file():
                check_redaction(path.read_text(errors='replace'), 'Core logs')
    report['upstream_connections'] = 0
    finish(evidence, report)


def finish(evidence, report):
    # Preserve both failed and successful first reads before enforcing the same checks on each arm.
    (evidence / 'receipt.json').write_text(json.dumps(report, indent=2, sort_keys=True) + '\n')
    assert report['concurrent_reads'] == 40
    assert report['member_rows'] == 0
    for stage in ('channel-create', 'channel-delete'):
        assert report['immediate_reads'][stage]['ok'], (stage, report['immediate_reads'][stage])
    print('PASS dual discovery, member filtering, redaction, zero upstream connections and clean shutdown')


if __name__ == '__main__':
    if not __debug__:
        raise SystemExit('Run without -O so the fixture assertions are active')
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('evidence', type=Path)
    parser.add_argument('--baseline', action='store_true', help='Use only for pre-pass-2 provider semantics')
    args = parser.parse_args()
    run(args.binary.resolve(strict=True), args.evidence.resolve(), args.baseline)
