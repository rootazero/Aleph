#!/usr/bin/env python3
"""Verify Gateway credentials through a live TLS listener and private IPC."""

import argparse
import asyncio
from contextlib import closing
from http.cookies import SimpleCookie
import json
from pathlib import Path
import socket
import ssl
import subprocess
import tempfile
import time
from urllib.error import HTTPError
from urllib.request import HTTPSHandler, ProxyHandler, Request, build_opener

from websockets.asyncio.client import connect
from websockets.exceptions import InvalidStatus

from gateway_network_access import LIST, SET, boot, desktop_rpc, edit, native_endpoint, setting
from gateway_network_live import stop_core, wait_state
from standalone_desktop_ipc import CONFIG


def tls_material(home):
    certificate, key = home / 'cert.pem', home / 'key.pem'
    subprocess.run([
        'openssl', 'req', '-new', '-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1',
        '-x509', '-nodes', '-days', '1', '-subj', '/CN=127.0.0.1',
        '-addext', 'subjectAltName=IP:127.0.0.1', '-addext', 'extendedKeyUsage=serverAuth',
        '-out', str(certificate), '-keyout', str(key),
    ], check=True, capture_output=True, timeout=15)
    config = f'\n[gateway.tls]\nenabled = true\ncert_path = "{certificate}"\nkey_path = "{key}"\n'
    return ssl.create_default_context(cafile=str(certificate)), config


async def rpc(connection, method, params, framed=False):
    request = json.dumps({'jsonrpc': '2.0', 'id': 1, 'method': method, 'params': params}).encode()
    await connection.send(len(request).to_bytes(4, 'big') + request if framed else request.decode())
    while True:
        reply = await asyncio.wait_for(connection.recv(), timeout=5)
        if framed:
            assert isinstance(reply, bytes) and int.from_bytes(reply[:4], 'big') == len(reply) - 4
            reply = reply[4:]
        frame = json.loads(reply)
        if frame.get('id') == 1:
            assert 'result' in frame, (method, frame.get('error'))
            return frame['result']


class TlsGateway:
    def __init__(self, port, tls):
        self.origin = f'https://127.0.0.1:{port}'
        self.address = f'wss://127.0.0.1:{port}'
        self.tls = tls
        self.http = build_opener(ProxyHandler({}), HTTPSHandler(context=tls))
        self.forwarded = {'X-Forwarded-For': '192.0.2.19', 'X-Forwarded-Proto': 'https'}

    def exchange(self, credentials, expected=204, extra=None):
        headers = {'Content-Type': 'application/json', 'Origin': self.origin, **self.forwarded, **(extra or {})}
        request = Request(self.origin + '/v1/session', data=json.dumps(credentials).encode(), headers=headers)
        try:
            with self.http.open(request, timeout=5) as response:
                assert response.status == expected == 204
                cookie = SimpleCookie(response.headers['Set-Cookie'])
                assert len(cookie) == 1
                value = next(iter(cookie.values()))
                assert value['secure'] and value['httponly'] and value['samesite'] == 'Strict'
                return f'{value.key}={value.coded_value}'
        except HTTPError as error:
            with error:
                assert error.code == expected, (error.code, expected)
            return None

    async def web_hello(self, cookie, expected=101):
        try:
            async with connect(self.address + '/v1/ws', ssl=self.tls, origin=self.origin,
                               subprotocols=['aleph.protocol.v1'], proxy=None, open_timeout=5,
                               additional_headers={**self.forwarded, 'Cookie': cookie}) as connection:
                assert expected == 101
                hello = await rpc(connection, 'system.hello', {
                    'protocol': {'major': 1, 'minor': 0}, 'features': ['live_events'],
                    'client': {'name': 'Gateway authorization QA', 'version': '1', 'platform': 'web', 'ui_runtime': 'test'},
                }, framed=True)
                return hello['subject']
        except InvalidStatus as error:
            assert error.response.status_code == expected, (error.response.status_code, expected)

    async def classic(self, method=None, params=None, *, remote=True, **credentials):
        headers = self.forwarded if remote else None
        async with connect(self.address + '/ws', ssl=self.tls, proxy=None, open_timeout=5, close_timeout=2,
                           additional_headers=headers) as connection:
            authenticated = await rpc(connection, 'connect', {'client_type': 'panel', **credentials})
            if method:
                assert authenticated.get('authorized') is True
                return await rpc(connection, method, params or {})
            return authenticated


async def verify(server, evidence):
    with tempfile.TemporaryDirectory(prefix='al-auth-', dir='/tmp') as directory:
        home = Path(directory)
        tls, configuration = tls_material(home)
        with closing(socket.socket()) as reserve:
            reserve.bind(('127.0.0.1', 0))
            port = reserve.getsockname()[1]
        gateway = TlsGateway(port, tls)
        (home / 'config.toml').write_text(CONFIG.format(port=port) + configuration + '''
[gateway.trusted_proxy]
enabled = true
trusted_ips = ["127.0.0.1"]

[gateway.rate_limit.auth]
max_requests = 60
''')
        options = ('--desktop-ipc-auto', '--desktop-local', '--desktop-shutdown-stdin')
        with boot(server, home, evidence, 'authorization', *options) as (process, _):
            endpoint = native_endpoint(server, home, process)
            with desktop_rpc(endpoint) as local:
                local(SET, edit(setting(local(LIST, {})), True))
                ready = wait_state(local, 'ready')
                legacy = local('gateway.token.current', {})['token']
                member = await gateway.classic('users.create', {'display_name': 'TLS browser QA', 'role': 'member'},
                                               token=legacy)
                expired = local('gateway.ticket.create', {'ttl_seconds': 60})
                ticket = local('gateway.ticket.create', {'user_id': member['user']['user_id']})['ticket']
                cookie = gateway.exchange({'bootstrap_ticket': ticket})
                subject = await gateway.web_hello(cookie)
                gateway.exchange({'bootstrap_ticket': ticket}, 401)
                gateway.exchange({'device_token': 'invalid-qa-device'}, 401)
                gateway.exchange({'device_token': 'invalid-qa-device'}, 403, {'Origin': 'https://invalid.example'})
                assert (await gateway.classic()).get('authorized') is False
                assert (await gateway.classic(token='invalid-qa-token')).get('authorized') is False
                assert (await gateway.classic(token=legacy)).get('authorized') is True
                assert (await gateway.classic(device_token='invalid-qa-device')).get('authorized') is False
                assert (await gateway.classic(token=legacy, device_token='invalid-qa-device')).get('authorized') is True
                assert (await gateway.classic(remote=False)).get('authorized') is False

                secondary = await gateway.classic('users.create', {'display_name': 'TLS role QA', 'role': 'admin'},
                                                  token=legacy)
                secondary_id = secondary['user']['user_id']
                enrollment = local('gateway.ticket.create', {'user_id': secondary_id})['ticket']
                enrolled = await gateway.classic(bootstrap_ticket=enrollment)
                device = enrolled['device_token']
                assert enrolled['role'] == 'operator'
                assert (await gateway.classic(bootstrap_ticket=enrollment)).get('authorized') is False
                assert (await gateway.classic(device_token=device)).get('authorized') is True
                secondary_cookie = gateway.exchange({'device_token': device})
                await gateway.web_hello(secondary_cookie)
                await gateway.classic('users.update', {'user_id': secondary_id, 'role': 'member'}, token=legacy)
                assert (await gateway.classic(device_token=device))['role'] == 'member'
                await gateway.classic('users.update', {'user_id': secondary_id, 'status': 'deactivated'}, token=legacy)
                assert (await gateway.classic(device_token=device)).get('authorized') is False
                await gateway.web_hello(secondary_cookie, 401)

                async def ticket_ids():
                    inventory = await gateway.classic('gateway.ticket.list', {}, token=legacy)
                    return {row['ticket_id'] for row in inventory['tickets']}

                previously_issued = await ticket_ids()
                cancelled_ticket = local('gateway.ticket.create', {})['ticket']
                cancelled_id, = await ticket_ids() - previously_issued
                revoke_params = {'ticket_id': cancelled_id}
                assert (await gateway.classic('gateway.ticket.revoke', revoke_params, token=legacy))['revoked'] is True
                assert (await gateway.classic('gateway.ticket.revoke', revoke_params, token=legacy))['revoked'] is False
                disabled = local(SET, edit(ready, False))
                try:
                    local('gateway.ticket.create', {})
                except RuntimeError as error:
                    assert 'Enable the Gateway network listener' in str(error)
                else:
                    raise AssertionError('The offline listener issued a pairing ticket')
                local(SET, edit(disabled['item'], True))
                gateway.exchange({'bootstrap_ticket': cancelled_ticket}, 401)
                assert await gateway.web_hello(cookie) == subject
                catalog = await gateway.classic('capabilities.describe', {'namespace': 'aleph/gateway'}, token=legacy)
                assert 'gateway.token.rotate' in json.dumps(catalog), catalog
                rotation_request = {'idempotency_key': 'authorization-fixture-rotate'}
                rotated = local('gateway.token.rotate', rotation_request)
                assert local('gateway.token.rotate', rotation_request) == rotated
                assert rotated['revoked_devices'] >= 1 and rotated['token'] != legacy
                await gateway.web_hello(cookie, 401)
                assert (await gateway.classic(token=legacy)).get('authorized') is False
                assert (await gateway.classic(token=rotated['token'])).get('authorized') is True
                # The compatibility API accepts a minimum TTL of 60 seconds.
                await asyncio.sleep(max(0, expired['expires_at'] / 1000 - time.time() + 0.05))
                gateway.exchange({'bootstrap_ticket': expired['ticket']}, 401)
            stop_core(process)
            remote_pid, remote_exit = process.pid, process.returncode
        (home / 'config.toml').write_text(CONFIG.format(port=port) + configuration)
        with boot(server, home, evidence, 'authorization-literal-loopback', *options) as (process, _):
            endpoint = native_endpoint(server, home, process)
            with desktop_rpc(endpoint) as local:
                local(SET, edit(setting(local(LIST, {})), True))
                wait_state(local, 'ready')
                assert (await gateway.classic(remote=False)).get('authorized') is True
                assert (await gateway.classic(remote=False, device_token='invalid-qa-device')).get('authorized') is False
            stop_core(process)
            return {'pid': remote_pid, 'exit': remote_exit, 'cookie_survived_rebind': True,
                    'rotation_revoked_cookie_and_shared_token': True, 'bootstrap_replay_status': 401,
                    'expired_ticket_status': 401, 'device_role_demotion_and_deactivation': True,
                    'ticket_revocation_persisted_across_rebind': True,
                    'literal_loopback': {'pid': process.pid, 'exit': process.returncode,
                                         'explicit_invalid_device_denied': True}}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--evidence', type=Path, required=True)
    args = parser.parse_args()
    args.evidence.mkdir(parents=True, exist_ok=True)
    report = json.dumps(asyncio.run(verify(args.server.resolve(), args.evidence)))
    (args.evidence / 'report.json').write_text(report + '\n')
    print(report)


if __name__ == '__main__':
    main()
