#!/usr/bin/env python3
"""Verify Gateway network activation against a real Core in a disposable profile."""

import argparse
import asyncio
from contextlib import contextmanager, suppress
import json
import os
from pathlib import Path
import shutil
import signal
import socket
import ssl
import subprocess
import sys
import tempfile
import time
import tomllib
from urllib.request import HTTPSHandler, ProxyHandler, build_opener

import websockets
from channels.webhook_provider_lifecycle import (
    AGENT_REPLY, DEFAULT_PATH, SECRET, SENDER, Fixtures, Rpc, http_status, owned_providers,
    select_provider, stage_provider,
)
from nsh_s2_shell.desktop_ipc import desktop_rpc
from standalone_desktop_ipc import CONFIG, await_socket, fixture_env as desktop_env, tcp_listeners


SETTING_ID = 'gateway:network'
LIST = 'capabilities.settings.list'
SET = 'capabilities.settings.set'


def fixture_env(home):
    env = {key: value for key, value in desktop_env(home).items()
           if not key.startswith('ALEPH_') and not key.lower().endswith('_proxy')}
    # Probing cargo --version in a disposable HOME must not install a toolchain.
    env.update(ALEPH_HOME=str(home), RUSTUP_AUTO_INSTALL='0', NO_PROXY='localhost,127.0.0.1,::1',
               RUST_LOG='aleph_server=info,alephcore=info')
    if sys.platform == 'win32':
        roaming, local = home / 'AppData' / 'Roaming', home / 'AppData' / 'Local'
        roaming.mkdir(parents=True, exist_ok=True)
        local.mkdir(parents=True, exist_ok=True)
        env.update(USERPROFILE=str(home), APPDATA=str(roaming), LOCALAPPDATA=str(local),
                   TEMP=str(home), TMP=str(home))
    return env


@contextmanager
def boot(binary, home, evidence, name, *options, tmpdir=None, isolate_helpers=False):
    own_group = isolate_helpers and os.name == 'posix'
    env = fixture_env(home)
    if tmpdir is not None:
        env['TMPDIR'] = str(tmpdir)
    log_path = evidence / f'{name}.log'
    with log_path.open('wb') as log, subprocess.Popen(
        [str(binary), '--bundled-content-only', *options, 'start'],
        env=env, stdin=subprocess.PIPE, stdout=log, stderr=log, start_new_session=own_group,
    ) as process:
        try:
            yield process, log_path
        finally:
            try:
                if process.poll() is None:
                    process.terminate()
                    try:
                        process.wait(timeout=15)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait(timeout=5)
                        raise
            finally:
                if own_group:
                    # A killed Core cannot drop its Linux sleep inhibitor guard.
                    with suppress(ProcessLookupError):
                        os.killpg(process.pid, signal.SIGTERM)


def status(binary, home):
    return json.loads(subprocess.check_output([str(binary), 'status', '--json'],
                                              env=fixture_env(home), timeout=8))


def native_endpoint(binary, home, process):
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline and process.poll() is None:
        record = status(binary, home)
        endpoint = record.get('desktop_ipc') or {}
        if record.get('endpoint_verified') and record['pid'] == process.pid and endpoint.get('path'):
            return Path(endpoint['path'])
        time.sleep(.05)
    raise AssertionError(f'Native endpoint discovery failed, Core exit={process.poll()}')


def setting(result):
    rows = [item for item in result['items'] if item['id'] == SETTING_ID]
    assert len(rows) == 1, rows
    return rows[0]


def edit(item, enabled):
    return {'id': SETTING_ID, 'revision': item['revision'], 'enabled': enabled}


def assert_state(item, configured, effective, runtime):
    assert (item['configured_enabled'], item['effective_enabled'], item['runtime_state']) == (
        configured, effective, runtime), item
    assert item['editable'], item
    return item


def assert_listener(binary, home, process, port, expected):
    listeners = tcp_listeners(process.pid)
    assert len(listeners) == int(expected), listeners
    record = status(binary, home)
    assert record['running'] and record['pid'] == process.pid, record
    assert bool(record.get('url')) == expected, record
    if expected:
        assert f':{port} (LISTEN)' in listeners[0], listeners
        opener = build_opener(ProxyHandler({}))
        with opener.open(f'http://127.0.0.1:{port}/ready', timeout=5) as response:
            assert response.status == 200
    else:
        try:
            with socket.create_connection(('127.0.0.1', port), timeout=1):
                raise AssertionError('Network socket still reachable')
        except ConnectionRefusedError:
            pass
    return {'listeners': listeners, 'discovery_url': record.get('url')}


def assert_rpc_error(call, method, params, text):
    try:
        call(method, params)
    except RuntimeError as error:
        assert text.lower() in str(error).lower(), str(error)
        return str(error)
    raise AssertionError(f'{method} unexpectedly succeeded')


async def network_write(port, initial):
    address = f'ws://127.0.0.1:{port}/ws'
    request = edit(initial, False)
    async with websockets.connect(address, proxy=None) as unpaired:
        anonymous = await Rpc(unpaired).call(SET, request)
        assert 'error' in anonymous, anonymous
    async with websockets.connect(address, proxy=None) as socket_:
        owner = Rpc(socket_)
        await owner.result('connect', {'client_type': 'cli'})
        for generic_patch in (
            {'path': 'gateway.network_enabled', 'patch': False},
            {'path': 'gateway', 'patch': {'network_enabled': False}},
        ):
            refused = await owner.call('config.patch', generic_patch)
            assert 'capabilities.settings.set' in refused['error']['message'], refused
        catalog = await owner.result('capabilities.describe', {'namespace': 'aleph/gateway'})
        assert 'aleph/gateway' in json.dumps(catalog) and SETTING_ID in json.dumps(catalog), catalog
        principal = await owner.result('users.create', {'display_name': 'Gateway QA', 'role': 'member'})
        member_ticket = await owner.result('gateway.ticket.create', {'user_id': principal['user']['user_id']})
        async with websockets.connect(address, proxy=None) as paired:
            member = Rpc(paired)
            await member.result('connect', {'client_type': 'panel', 'bootstrap_ticket': member_ticket['ticket'],
                                           'device_id': 'gateway-network-qa', 'device_name': 'Gateway QA'})
            denied = await member.call(SET, request)
            assert 'error' in denied, denied
        keyed_request = {**request, 'idempotency_key': 'qa-network-disable'}
        receipt = await owner.result(SET, keyed_request)
        assert receipt['outcome'] == 'restart_required', receipt
        assert_state(receipt['item'], False, True, 'restart_required')
        replay = await owner.result(SET, keyed_request)
        assert replay == receipt, replay
        stale = await owner.call(SET, request)
        assert stale['error']['data']['kind'] == 'revision_conflict', stale
        duplicate = await owner.result(SET, edit(receipt['item'], False))
        assert duplicate['outcome'] == 'restart_required' and duplicate['item'] == receipt['item'], duplicate
        assert await owner.result('health')
        return {'receipt': receipt, 'denied': denied['error'], 'anonymous': anonymous['error'],
                'stale': stale['error'], 'keyed_replay': replay['outcome'], 'same_intent': duplicate['outcome']}


async def observe_process_shutdown(binary, home, process, port):
    async with websockets.connect(f'ws://127.0.0.1:{port}/ws', proxy=None, close_timeout=2) as ws:
        owner = Rpc(ws)
        await owner.result('connect', {'client_type': 'cli'})
        assert await owner.result('health')
        start = time.monotonic()

        def wait_for_exit():
            code = process.wait(timeout=20)
            return code, (time.monotonic() - start) * 1000

        exit_task = asyncio.create_task(asyncio.to_thread(wait_for_exit))
        process.stdin.write(b'\n')
        process.stdin.flush()
        try:
            await asyncio.wait_for(ws.wait_closed(), timeout=10)
            closed_ms = (time.monotonic() - start) * 1000
        except TimeoutError:
            closed_ms = None
        before_client_close = await asyncio.to_thread(status, binary, home)
        exit_before_client_close = process.poll()
        if closed_ms is None:
            await ws.close()
        exit_code, exit_ms = await exit_task
        assert exit_code == 0, exit_code
        record = status(binary, home)
        assert not record.get('running') and not record.get('url'), record
        return {'websocket_closed_ms': closed_ms, 'client_wait_timeout_ms': 10000,
                'before_client_close': before_client_close,
                'exit_before_client_close': exit_before_client_close,
                'process_exited_ms': exit_ms, 'discovery': record}


def matched_shutdown(binary, evidence, name):
    with tempfile.TemporaryDirectory(prefix='al-drain-', dir='/tmp') as folder:
        home = Path(folder)
        with socket.socket() as reservation:
            reservation.bind(('127.0.0.1', 0))
            port = reservation.getsockname()[1]
        (home / 'config.toml').write_text(CONFIG.format(port=port))
        endpoint = home / 'gw.sock'
        with boot(binary, home, evidence, name, '--desktop-shutdown-stdin', '--desktop-ipc',
                  str(endpoint)) as (process, log):
            assert await_socket(process, endpoint, log), log
            assert_listener(binary, home, process, port, True)
            return asyncio.run(observe_process_shutdown(binary, home, process, port))


def tls_cli_check(binary, cli, evidence):
    with tempfile.TemporaryDirectory(prefix='al-tls-', dir='/tmp') as folder:
        home = Path(folder)
        cert, key = home / 'gateway.crt', home / 'gateway.key'
        subprocess.run(['openssl', 'req', '-new', '-x509', '-newkey', 'ec', '-pkeyopt',
                        'ec_paramgen_curve:prime256v1', '-nodes', '-days', '1',
                        '-subj', '/CN=127.0.0.1', '-addext', 'subjectAltName=IP:127.0.0.1',
                        '-addext', 'keyUsage=digitalSignature', '-addext', 'extendedKeyUsage=serverAuth',
                        '-out', str(cert), '-keyout', str(key)], capture_output=True, check=True, timeout=15)
        with socket.socket() as reservation:
            reservation.bind(('127.0.0.1', 0))
            port = reservation.getsockname()[1]
        config = CONFIG.format(port=port).replace('[gateway]\n', '[gateway]\nnetwork_enabled = true\n')
        (home / 'config.toml').write_text(config + f'\n[gateway.tls]\nenabled = true\n'
            f'cert_path = {json.dumps(str(cert))}\nkey_path = {json.dumps(str(key))}\n')
        native = ('--desktop-shutdown-stdin', '--desktop-ipc-auto', '--desktop-local')
        with boot(binary, home, evidence, 'native-tls', *native) as (process, _):
            endpoint = native_endpoint(binary, home, process)
            assert len(tcp_listeners(process.pid)) == 1
            assert status(binary, home)['url'] == f'https://127.0.0.1:{port}'
            with desktop_rpc(endpoint) as rpc:
                assert_state(setting(rpc(LIST, {})), True, True, 'ready')
            context = ssl.create_default_context(cafile=str(cert))
            opener = build_opener(ProxyHandler({}), HTTPSHandler(context=context))
            with opener.open(f'https://127.0.0.1:{port}/ready', timeout=5) as response:
                assert response.status == 200
            if cli:
                result = subprocess.check_output([
                    str(cli), '--server', f'wss://127.0.0.1:{port}/ws', '--ca-cert', str(cert),
                    'config', 'capabilities', '--list', '--json',
                ], env=fixture_env(home), timeout=15, text=True)
                (evidence / 'cli-tls.json').write_text(result)
                assert SETTING_ID in result, result
            return {'https_ready': True, 'wss_cli_setting': bool(cli)}


def chat(rpc):
    message = 'Gateway network activation QA session'
    key = rpc('chat.send', {'message': message, 'mode': 'chat'})['session_key']
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        history = rpc('chat.history', {'session_key': key})
        if (not history['active_run'] and not history['pending']
                and any(row['content'] == message for row in history['messages'])):
            return key, message
        time.sleep(.05)
    raise AssertionError('IPC chat did not persist')


def run_job(rpc):
    prompt = 'Run a background task with Gateway network ingress disabled'
    job = rpc('cron.create', {'name': 'Gateway network QA', 'agent_id': 'main', 'prompt': prompt,
                             'schedule_kind': {'kind': 'every', 'every_ms': 86_400_000}})['job']
    assert any(row['id'] == job['id'] for row in rpc('cron.list', {})['jobs'])
    assert rpc('cron.run', {'job_id': job['id']})['status'] == 'queued'
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        runs = rpc('cron.runs', {'job_id': job['id']})['runs']
        if runs:
            assert runs[0]['status'] == 'ok', runs[0]
            return {'prompt': prompt, 'run': runs[0]}
        time.sleep(.1)
    raise AssertionError('IPC-triggered scheduled job did not finish')


def webhook_payload():
    return {'id': 'network-activation-inbound', 'sender_id': SENDER,
            'conversation_id': 'network-activation-qa', 'message': 'Gateway network QA Webhook'}


async def exercise_webhook(port, fixtures):
    payload = webhook_payload()
    async with websockets.connect(f'ws://127.0.0.1:{port}/ws', proxy=None) as ws:
        owner = Rpc(ws)
        await owner.result('connect', {'client_type': 'cli'})
        assert await asyncio.to_thread(http_status, port, DEFAULT_PATH, payload, False) == 403
        request = {**payload, 'id': 'network-activation-pairing'}
        assert await asyncio.to_thread(http_status, port, DEFAULT_PATH, request) == 200
        async with asyncio.timeout(8):
            while True:
                pending = (await owner.result('channel.pairing.list', {}))['requests']
                match = next((row for row in pending if row['channel'] == 'webhook'
                              and row['sender_id'] == SENDER), None)
                if match:
                    await owner.result('channel.pairing.approve', {'channel': 'webhook', 'code': match['code']})
                    break
                await asyncio.sleep(.05)
        response = await asyncio.to_thread(http_status, port, DEFAULT_PATH, payload)
        assert response == 200, response
        await fixtures.expect_callback('/callback/default', payload['conversation_id'], AGENT_REPLY)
    return {'bad_hmac': 403, 'valid_hmac': response, 'signed_callback': True}


def run(binary, evidence, fixture_port, companion, webhook_check):
    observations = {}
    native = ('--desktop-shutdown-stdin', '--desktop-ipc-auto', '--desktop-local')
    with tempfile.TemporaryDirectory(prefix='al-net-', dir='/tmp') as folder:
        home = Path(folder)
        if companion:
            install = home / 'install'
            install.mkdir()
            binary = Path(shutil.copy2(binary, install / binary.name))
            providers = install / 'aleph-providers' / 'webhook'
            stage_provider(providers, companion, 'qa-v1')
            select_provider(providers, 'qa-v1')
        with socket.socket() as reservation:
            reservation.bind(('127.0.0.1', 0))
            port = reservation.getsockname()[1]
        config = home / 'config.toml'
        model_url = f'http://127.0.0.1:{fixture_port}'
        original = (CONFIG.format(port=port)
                    .replace('[gateway]\n', '[gateway]\ncustom_future_key = "keep-me"\n')
                    .replace('name = "Main Agent"', 'name = "Main Agent"\nprovider = "qa-local"\nmodel = "qa-model"')
                    .replace('[cron]\nenabled = false', '[cron]\nenabled = true\ncheck_interval_secs = 1'))
        original += f'''
[providers.qa-local]
enabled = true
protocol = "anthropic"
base_url = "{model_url}"
api_key = "qa-not-a-real-key"
models = ["qa-model"]
'''
        if companion:
            original += f'''
[channels.webhook]
secret = "{SECRET}"
callback_url = "{model_url}/callback/default"
allowed_senders = ["{SENDER}"]
'''
        config.write_text(original)
        with boot(binary, home, evidence, 'native-unset', *native) as (process, _):
            endpoint = native_endpoint(binary, home, process)
            observations['unset_native'] = assert_listener(binary, home, process, port, False)
            with desktop_rpc(endpoint) as rpc:
                item = assert_state(setting(rpc(LIST, {})), False, False, 'disabled')
                observations['unset_native']['activation'] = item
        initialized = tomllib.loads(config.read_text())
        assert initialized['gateway'] == tomllib.loads(original)['gateway']

        endpoint = home / 'legacy.sock'
        with boot(binary, home, evidence, 'legacy-dual', '--desktop-ipc', str(endpoint)) as (process, log):
            assert await_socket(process, endpoint, log), log
            with desktop_rpc(endpoint) as rpc:
                item = assert_state(setting(rpc(LIST, {})), True, True, 'ready')
            observations['disable'] = asyncio.run(network_write(port, item))
            observations['pending_disable'] = assert_listener(binary, home, process, port, True)
            saved = tomllib.loads(config.read_text())['gateway']
            assert saved == {**tomllib.loads(original)['gateway'], 'network_enabled': False}, saved
            observations['saved_disable'] = saved

        with boot(binary, home, evidence, 'no-private-endpoint') as (process, log):
            assert process.wait(timeout=20) != 0
            assert 'this start has no Desktop IPC endpoint' in log.read_text(), log
        observations['no_private_endpoint'] = 'clear failure with local recovery instructions'

        with boot(binary, home, evidence, 'native-disabled', *native) as (process, _):
            endpoint = native_endpoint(binary, home, process)
            observations['disabled'] = assert_listener(binary, home, process, port, False)
            with desktop_rpc(endpoint) as rpc:
                item = assert_state(setting(rpc(LIST, {})), False, False, 'disabled')
                session, message = chat(rpc)
                assert any(row['key'] == session for row in rpc('sessions.list', {})['sessions'])
                observations['background_job'] = run_job(rpc)
                if companion:
                    assert len(owned_providers(process.pid)) == 1
                    try:
                        http_status(port, DEFAULT_PATH, webhook_payload())
                        raise AssertionError('Webhook unexpectedly reachable with IPC only')
                    except OSError as error:
                        assert isinstance(getattr(error, 'reason', error), ConnectionRefusedError), error
                    observations['disabled']['webhook'] = 'listener unavailable, configured child running'
                assert_rpc_error(rpc, 'gateway.ticket.create', {}, 'Enable the Gateway network listener')
                assert_rpc_error(rpc, 'cluster.enroll', {'node_name': 'Gateway QA'}, 'Enable the Gateway network listener')
                before = config.read_bytes()
                receipt = rpc(SET, edit(item, True))
                assert receipt['outcome'] == 'restart_required', receipt
                assert_state(receipt['item'], True, False, 'restart_required')
                assert config.read_bytes() != before
                assert tomllib.loads(config.read_text())['gateway'] == {**saved, 'network_enabled': True}
                observations['enable'] = receipt
            observations['pending_enable'] = assert_listener(binary, home, process, port, False)

        with socket.socket() as reserved:
            reserved.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            reserved.bind(('127.0.0.1', port))
            reserved.listen()
            with boot(binary, home, evidence, 'native-conflict', *native) as (process, log):
                assert process.wait(timeout=20) != 0
                assert 'Address already in use' in log.read_text(), log
            assert not status(binary, home).get('running')
            endpoint = home / 'forced.sock'
            with boot(binary, home, evidence, 'forced-recovery', '--desktop-ipc', str(endpoint),
                      '--desktop-ipc-only') as (process, log):
                assert await_socket(process, endpoint, log), log
                assert not tcp_listeners(process.pid)
                with desktop_rpc(endpoint) as rpc:
                    item = assert_state(setting(rpc(LIST, {})), True, False, 'disabled')
                    assert '--desktop-ipc-only' in item['blocked_reason'], item
                    assert any(row['content'] == message for row in rpc('chat.history', {'session_key': session})['messages'])
                observations['forced_recovery'] = item

        with boot(binary, home, evidence, 'native-enabled', *native) as (process, _):
            endpoint = native_endpoint(binary, home, process)
            observations['enabled'] = assert_listener(binary, home, process, port, True)
            with desktop_rpc(endpoint) as rpc:
                observations['enabled']['activation'] = assert_state(setting(rpc(LIST, {})), True, True, 'ready')
                assert any(row['content'] == message for row in rpc('chat.history', {'session_key': session})['messages'])
                assert 'ticket' in rpc('gateway.ticket.create', {})
            if companion:
                assert len(owned_providers(process.pid)) == 1
                observations['enabled']['webhook'] = webhook_check(port)
            observations['process_shutdown'] = asyncio.run(observe_process_shutdown(binary, home, process, port))
        if companion:
            channels = tomllib.loads(config.read_text())['channels']
            assert channels == initialized['channels'], (initialized['channels'], channels)
            observations['channel_settings_preserved'] = True
    return observations


async def exercise(args, evidence):
    fixtures = Fixtures()
    async with await asyncio.start_server(fixtures.handle, '127.0.0.1', 0) as server:
        port = server.sockets[0].getsockname()[1]
        loop = asyncio.get_running_loop()

        def webhook_check(gateway_port):
            return asyncio.run_coroutine_threadsafe(exercise_webhook(gateway_port, fixtures), loop).result(timeout=42)

        observations = await asyncio.to_thread(run, args.server.resolve(strict=True), evidence,
                                               port, args.companion, webhook_check)
        assert any(observations['background_job']['prompt'] in str(turn['messages'])
                   for turn in fixtures.turns), fixtures.paths
        return observations


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--evidence', type=Path, required=True)
    parser.add_argument('--companion', type=Path, help='Trusted Webhook Provider fixture')
    parser.add_argument('--baseline', type=Path, help='Compare shutdown with identical launch options')
    parser.add_argument('--cli', type=Path, help='Existing Aleph CLI for the WSS compatibility check')
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    observations = asyncio.run(exercise(args, evidence))
    server = args.server.resolve(strict=True)
    observations['tls'] = tls_cli_check(server, args.cli.resolve(strict=True) if args.cli else None, evidence)
    if args.baseline:
        observations['matched_shutdown'] = {
            'baseline': matched_shutdown(args.baseline.resolve(strict=True), evidence, 'baseline-shutdown'),
            'candidate': matched_shutdown(server, evidence, 'candidate-shutdown'),
        }
    (evidence / 'report.json').write_text(json.dumps(observations, indent=2) + '\n')
    print(json.dumps(list(observations)))


if __name__ == '__main__':
    main()
