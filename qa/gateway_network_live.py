#!/usr/bin/env python3
"""Exercise Gateway network changes through a resident Core's private IPC."""

import argparse
import asyncio
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import http.client
import json
import shutil
import socket
import tempfile
from threading import Barrier, Event
import time
from urllib.error import HTTPError
from urllib.request import Request, build_opener, ProxyHandler

import websockets
from gateway_network_access import (
    LIST, SET, assert_listener, assert_rpc_error, assert_state, boot, chat, desktop_rpc, edit,
    native_endpoint, run_job, setting, status, webhook_payload,
)
from channels.webhook_provider_lifecycle import (
    AGENT_REPLY, DEFAULT_PATH, SECRET, SENDER, Fixtures, Rpc, http_status,
    owned_providers, select_provider, stage_provider,
)
from standalone_desktop_ipc import CONFIG


def wait_state(rpc, state, timeout=8):
    deadline = time.monotonic() + timeout
    while True:
        item = setting(rpc(LIST, {}))
        if item['runtime_state'] == state:
            return item
        if time.monotonic() >= deadline:
            raise AssertionError(f'Expected network state {state}, observed {item}')
        time.sleep(.15)


def expect_conflict_recovery(binary, evidence):
    with tempfile.TemporaryDirectory(prefix='al-live-', dir='/tmp') as directory:
        home = Path(directory)
        with socket.socket() as occupied:
            occupied.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            occupied.bind(('127.0.0.1', 0))
            occupied.listen()
            port = occupied.getsockname()[1]
            config = CONFIG.format(port=port).replace('[gateway]\n', '[gateway]\nnetwork_enabled = true\n')
            (home / 'config.toml').write_text(config)
            options = ('--desktop-ipc-auto', '--desktop-local', '--desktop-shutdown-stdin')
            with boot(binary, home, evidence, 'live-conflict', *options) as (process, _):
                endpoint = native_endpoint(binary, home, process)
                with desktop_rpc(endpoint) as rpc:
                    initial = status(binary, home)
                    failed = assert_state(wait_state(rpc, 'retryable_error'), True, False, 'retryable_error')
                    assert 'Address already in use' in failed['blocked_reason'], failed
                    assert initial['pid'] == process.pid and not initial.get('url'), initial
                    assert rpc('health', {})
                    occupied.close()
                    rpc(SET, edit(failed, True))
                    assert_state(wait_state(rpc, 'ready'), True, True, 'ready')
                    rebound = status(binary, home)
                    assert rebound['url'] == f'http://127.0.0.1:{port}', rebound
                    assert rebound['pid'] == initial['pid'], rebound
                    assert rebound['desktop_ipc'] == initial['desktop_ipc'], rebound
                    assert rpc('health', {})
                stop_core(process)
                return {'pid': process.pid, 'endpoint': str(endpoint), 'exit': process.returncode}


def stop_core(process):
    process.stdin.write(b'\n')
    process.stdin.flush()
    exit_code = process.wait(timeout=10)
    assert exit_code == 0, exit_code


async def remote_disable(port, item, ticket):
    address = f'ws://127.0.0.1:{port}/ws'
    async with (websockets.connect(address, proxy=None) as caller,
                websockets.connect(address, proxy=None) as idle):
        owner = Rpc(caller)
        connected = await owner.result('connect', {
            'client_type': 'panel', 'bootstrap_ticket': ticket,
            'device_id': 'gateway-live-qa', 'device_name': 'Gateway Live QA',
        })
        assert connected.get('authorized') and connected['role'] == 'operator'
        assert await Rpc(idle).result('connect', {'client_type': 'cli'})
        start = time.monotonic()
        receipt = await owner.result(SET, {**edit(item, False), 'idempotency_key': 'gateway-live-off'})
        acknowledged = time.monotonic()
        assert receipt['outcome'] == 'applied', receipt
        assert not receipt['item']['effective_enabled'], receipt
        await asyncio.wait_for(asyncio.gather(caller.wait_closed(), idle.wait_closed()), timeout=5)
        assert (caller.close_code, idle.close_code) == (1001, 1001)
        return {
            'receipt_ms': (acknowledged - start) * 1000,
            'close_ms': (time.monotonic() - start) * 1000,
            'close_codes': [caller.close_code, idle.close_code],
        }, connected['device_token']


async def reject_revoked(port, token):
    async with websockets.connect(f'ws://127.0.0.1:{port}/ws', proxy=None) as socket_:
        reply = await Rpc(socket_).result('connect', {
            'client_type': 'panel', 'device_id': 'gateway-live-qa', 'device_token': token,
        })
        assert reply.get('authorized') is False, 'Revoked device reauthenticated'


def http_completion(port, token):
    body = json.dumps({'model': 'aleph/main', 'stream': True,
                       'messages': [{'role': 'user', 'content': 'QA held HTTP'}]}).encode()
    request = Request(f'http://127.0.0.1:{port}/v1/chat/completions', data=body, headers={
        'Authorization': f'Bearer {token}', 'Content-Type': 'application/json',
    })
    try:
        with build_opener(ProxyHandler({})).open(request, timeout=9) as response:
            return response.status, response.read().decode()
    except HTTPError as error:
        raise AssertionError((error.code, error.read().decode())) from error


class HeldHttpFixture(Fixtures):
    def __init__(self):
        super().__init__()
        self.admitted = Event()
        self.release = Event()

    async def respond_model(self, writer, request, text):
        if 'QA held HTTP' in str(request['messages']):
            self.admitted.set()
            await asyncio.to_thread(self.release.wait, 8)
        await super().respond_model(writer, request, text)


def disable_with_http(binary, home, process, rpc, port, item, ticket, model):
    token = rpc('gateway.token.current', {})['token']
    with ThreadPoolExecutor(max_workers=1) as client:
        admitted = client.submit(http_completion, port, token)
        try:
            assert model.admitted.wait(timeout=5), (
                admitted.result() if admitted.done() else 'Model did not observe admitted HTTP request'
            )
            remote, device_token = asyncio.run(remote_disable(port, item, ticket))
            assert not admitted.done(), 'HTTP request should still be in flight after WS closure'
            deadline = time.monotonic() + 2
            while time.monotonic() < deadline:
                try:
                    with socket.create_connection(('127.0.0.1', port), timeout=.1):
                        time.sleep(.02)
                except ConnectionRefusedError:
                    break
            else:
                raise AssertionError('New TCP connections were not refused during drain')
            record = status(binary, home)
            assert record['pid'] == process.pid and not record.get('url'), record
            assert rpc('health', {})
            model.release.set()
            code, reply = admitted.result(timeout=4)
            assert code == 200 and AGENT_REPLY in reply, (code, reply)
            return remote | {'drained_http_status': code}, device_token
        finally:
            model.release.set()


def reenable_during_drain(rpc, port, fixtures):
    fixtures.admitted.clear()
    fixtures.release.clear()
    item = setting(rpc(LIST, {}))
    token = rpc('gateway.token.current', {})['token']
    with ThreadPoolExecutor(max_workers=1) as client:
        held = client.submit(http_completion, port, token)
        try:
            assert fixtures.admitted.wait(timeout=5), 'HTTP fixture did not reach the model'
            started = time.monotonic()
            disabled = rpc(SET, edit(item, False))
            assert disabled['item']['runtime_state'] == 'stopping', disabled
            reopened = rpc(SET, edit(disabled['item'], True))
            assert reopened['outcome'] == 'applied', reopened
            assert_state(reopened['item'], True, True, 'ready')
            try:
                held.result(timeout=5)
            except (http.client.HTTPException, ConnectionError):
                pass
            else:
                raise AssertionError('The held HTTP request arrived after the drain deadline')
            elapsed = (time.monotonic() - started) * 1000
            assert 2000 < elapsed < 6000, elapsed
            return elapsed
        finally:
            fixtures.release.set()


def shutdown_during_drain(binary, home, process, endpoint, rpc, port, fixtures):
    fixtures.admitted.clear()
    fixtures.release.clear()
    item = setting(rpc(LIST, {}))
    token = rpc('gateway.token.current', {})['token']
    start_writes = Barrier(2, timeout=5)

    def disable(call):
        start_writes.wait()
        try:
            return call(SET, edit(item, False)), None
        except RuntimeError as error:
            return None, str(error)

    def competing_write():
        with desktop_rpc(endpoint) as other:
            return disable(other)

    with ThreadPoolExecutor(max_workers=2) as clients:
        held = clients.submit(http_completion, port, token)
        try:
            assert fixtures.admitted.wait(timeout=5), 'HTTP fixture did not reach the model'
            competing = clients.submit(competing_write)
            outcomes = [disable(rpc), competing.result(timeout=5)]
            accepted = [result for result, _ in outcomes if result is not None]
            rejected = [error for _, error in outcomes if error is not None]
            assert len(accepted) == 1 and len(rejected) == 1, outcomes
            assert 'revision_conflict' in rejected[0].lower(), outcomes
            assert_state(accepted[0]['item'], False, False, 'stopping')
            assert not held.done(), 'The admitted request completed before Core shutdown'
            assert rpc('health', {})
            started = time.monotonic()
            stop_core(process)
            elapsed = (time.monotonic() - started) * 1000
            try:
                held.result(timeout=5)
            except (http.client.HTTPException, ConnectionError):
                pass
            else:
                raise AssertionError('The held HTTP request completed after Core shutdown')
            assert not endpoint.exists(), endpoint
            record = status(binary, home)
            assert not record['running'] and not record.get('url'), record
            return elapsed
        finally:
            fixtures.release.set()


async def cycle(binary, evidence, companion):
    fixtures = HeldHttpFixture()
    model = await asyncio.start_server(fixtures.handle, '127.0.0.1', 0)
    async with model:
        return await asyncio.to_thread(cycle_with_model, binary, evidence, model.sockets[0].getsockname()[1], fixtures, companion)


def cycle_with_model(binary, evidence, model_port, fixtures, companion):
    with tempfile.TemporaryDirectory(prefix='al-live-', dir='/tmp') as directory:
        home = Path(directory)
        with socket.socket() as reservation:
            reservation.bind(('127.0.0.1', 0))
            port = reservation.getsockname()[1]
        config = (CONFIG.format(port=port)
                  .replace('name = "Main Agent"', 'name = "Main Agent"\nprovider = "qa-local"\nmodel = "qa-model"')
                  .replace('[cron]\nenabled = false', '[cron]\nenabled = true\ncheck_interval_secs = 1'))
        config += f'''
[providers.qa-local]
enabled = true
protocol = "anthropic"
base_url = "http://127.0.0.1:{model_port}"
api_key = "qa-not-a-real-key"
models = ["qa-model"]
'''
        if companion:
            install = home / 'install'
            install.mkdir()
            binary = Path(shutil.copy2(binary, install / binary.name))
            providers = install / 'aleph-providers' / 'webhook'
            stage_provider(providers, companion, 'qa-v1')
            select_provider(providers, 'qa-v1')
            config += f'''
[channels.webhook]
secret = "{SECRET}"
callback_url = "http://127.0.0.1:{model_port}/callback/default"
allowed_senders = ["{SENDER}"]
'''
        (home / 'config.toml').write_text(config)
        options = ('--desktop-ipc-auto', '--desktop-local', '--desktop-shutdown-stdin')
        with boot(binary, home, evidence, 'live-cycle', *options) as (process, _):
            endpoint = native_endpoint(binary, home, process)
            with desktop_rpc(endpoint) as rpc:
                initial = status(binary, home)
                disabled = assert_state(setting(rpc(LIST, {})), False, False, 'disabled')
                assert_listener(binary, home, process, port, False)
                provider_identity = owned_providers(process.pid) if companion else None
                if companion:
                    assert len(provider_identity) == 1
                session, message = chat(rpc)
                history = rpc('chat.history', {'session_key': session})
                assert any(row['content'] == message for row in history['messages'])
                enable_request = {**edit(disabled, True), 'idempotency_key': 'gateway-live-on'}
                enabled = rpc(SET, enable_request)
                assert enabled['outcome'] == 'applied', enabled
                assert rpc(SET, enable_request) == enabled
                assert_rpc_error(rpc, SET, edit(disabled, False), 'revision_conflict')
                ready = assert_state(wait_state(rpc, 'ready'), True, True, 'ready')
                assert_listener(binary, home, process, port, True)
                ticket = rpc('gateway.ticket.create', {})['ticket']
                remote, token = disable_with_http(binary, home, process, rpc, port, ready, ticket, fixtures)
                disabled = assert_state(wait_state(rpc, 'disabled'), False, False, 'disabled')
                assert_listener(binary, home, process, port, False)
                assert status(binary, home)['desktop_ipc'] == initial['desktop_ipc']
                if companion:
                    assert owned_providers(process.pid) == provider_identity
                assert any(row['key'] == session for row in rpc('sessions.list', {})['sessions'])
                task = run_job(rpc)
                assert any(device['device_id'] == 'gateway-live-qa'
                           for device in rpc('gateway.devices.list', {})['devices'])
                assert rpc('gateway.devices.revoke', {'device_id': 'gateway-live-qa'})['revoked']
                rpc(SET, edit(disabled, True))
                assert_state(wait_state(rpc, 'ready'), True, True, 'ready')
                final = status(binary, home)
                assert final['pid'] == initial['pid'] == process.pid, final
                assert final['desktop_ipc'] == initial['desktop_ipc'], final
                assert_listener(binary, home, process, port, True)
                asyncio.run(reject_revoked(port, token))
                deadline = reenable_during_drain(rpc, port, fixtures)
                assert status(binary, home)['desktop_ipc'] == initial['desktop_ipc']
                if companion:
                    assert owned_providers(process.pid) == provider_identity
                    assert http_status(port, DEFAULT_PATH, webhook_payload()) == 200
                assert rpc('health', {})
                shutdown = shutdown_during_drain(binary, home, process, endpoint, rpc, port, fixtures)
            return {'pid': process.pid, 'exit': process.returncode, 'remote_disable': remote,
                    'cron': task, 'ipc_instance': initial['desktop_ipc']['instance_id'],
                    'bounded_http_drain_and_rebind_ms': deadline, 'shutdown_during_drain_ms': shutdown}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--evidence', type=Path, required=True)
    parser.add_argument('--companion', type=Path, help='Path to the Webhook Provider fixture binary')
    args = parser.parse_args()
    args.evidence.mkdir(parents=True, exist_ok=True)
    report = {'conflict': expect_conflict_recovery(args.server.resolve(), args.evidence)}
    report['cycle'] = asyncio.run(cycle(args.server.resolve(), args.evidence, args.companion))
    (args.evidence / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps(report))


if __name__ == '__main__':
    main()
