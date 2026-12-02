"""Drive outbound HTTP and OAuth through a production Gateway in an isolated network."""

import argparse
import asyncio
import json
import os
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs

from drive import (
    HOST,
    Mcp,
    Tree,
    check,
    configure,
    connected,
    eventually,
    free_port,
    gateway,
    report,
    stage_gateway,
    stage_provider,
    start,
    status,
    tool_text,
)
from fixture import LABEL, answer

# This address belongs exclusively to the private namespace's loopback device.
FIXTURE_HOST = '192.0.0.8'
SERVER = 'qa_remote'
TOOL = f'{SERVER}__qa_echo'
OLD_ACCESS = 'qa-explicitly-rejected-access-token'
NEW_ACCESS = 'qa-refreshed-access-token'
REFRESH = 'qa-synthetic-refresh-token'
CLIENT = 'qa-synthetic-client'


class RemoteFixture(BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def reply(self, status, body=b'', *, media='application/json'):
        self.send_response(status)
        self.send_header('Content-Type', media)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def json_reply(self, status, body):
        self.reply(status, json.dumps(body).encode())

    def read_body(self):
        return self.rfile.read(int(self.headers.get('Content-Length', '0')))

    def do_GET(self):
        if self.path == '/mcp/.well-known/oauth-authorization-server':
            issuer = self.server.origin
            self.server.receipts.append('oauth-metadata')
            self.json_reply(200, {
                'issuer': issuer, 'authorization_endpoint': issuer + '/authorize',
                'token_endpoint': issuer + '/token',
            })
        else:
            self.reply(405)

    def do_POST(self):
        body = self.read_body()
        if self.path == '/token':
            matches = parse_qs(body.decode()) == {
                'grant_type': ['refresh_token'], 'client_id': [CLIENT], 'refresh_token': [REFRESH],
            }
            self.server.receipts.append('oauth-refresh' if matches else 'oauth-invalid-grant')
            if matches:
                self.json_reply(200, {'access_token': NEW_ACCESS, 'token_type': 'Bearer', 'expires_in': 3600})
            else:
                self.json_reply(400, {'error': 'invalid_grant'})
            return
        if self.path != '/mcp':
            self.reply(404)
            return
        request = json.loads(body)
        auth = self.headers.get('Authorization')
        if auth != f'Bearer {NEW_ACCESS}':
            self.server.receipts.append('rejected-old-bearer' if auth == f'Bearer {OLD_ACCESS}' else 'no-bearer')
            self.reply(401)
            return
        method = request.get('method')
        self.server.receipts.append(method)
        response = answer(request)
        if response is None:
            self.reply(202)
        elif method == 'tools/call':
            data = json.dumps(response)
            self.reply(200, f'event: message\ndata: {data}\n\n'.encode(), media='text/event-stream')
        else:
            self.json_reply(200, response)


def plant(root, gateway_port, provider, origin, *, issuer=None):
    configure(root, gateway_port, provider, outbound_fixture=False, expose=[TOOL])
    definition = root / 'home/.aleph/mcp_config.json'
    definition.write_text(json.dumps({'version': 1, 'servers': {SERVER: {
        'id': SERVER, 'name': 'Remote QA', 'transport': 'http',
        'url': f'{origin}/mcp', 'auto_start': True, 'timeout_seconds': 12,
    }}}))
    definition.chmod(0o600)
    credentials = root / 'home/.local/share/aleph/mcp-auth.json'
    credentials.parent.mkdir(parents=True)
    credentials.write_text(json.dumps({'entries': {SERVER: {
        'tokens': {'access_token': OLD_ACCESS, 'refresh_token': REFRESH},
        'client_info': {'client_id': CLIENT, 'issuer': issuer or origin},
    }}}))
    credentials.chmod(0o600)
    return credentials


async def run(root, gateway_binary, provider_binary, fixture, *, issuer_changed=False):
    server = stage_gateway(gateway_binary, root / 'install')
    provider_root = root / 'install/aleph-providers/mcp'
    provider = stage_provider(provider_binary, provider_root)
    (provider_root / 'default-revision').write_text(provider.parent.name + '\n')
    port = free_port()
    issuer = fixture.origin + '/previous-issuer' if issuer_changed else None
    row = plant(root, port, provider, fixture.origin, issuer=issuer)
    async with gateway(root, server, port, 'gateway.log') as pid:
        tree = Tree(root, pid, [provider])
        async with connected(HOST, port, {'client_type': 'cli'}) as owner:
            await status(owner, 'cold')
            check(not fixture.receipts and tree.cold(), 'passive start contacted remote fixture')
            await start(owner, provider)
            client = await Mcp(port).open()
            try:
                if issuer_changed:
                    check(TOOL not in await client.tools(), 'connection with a different issuer was published')
                else:
                    marker = 'qa-http-event-stream'
                    reply = await client.invoke(TOOL, {'marker': marker})
                    check(not reply.get('isError') and LABEL in tool_text(reply) and marker in tool_text(reply), reply)
            finally:
                await client.close()
            receipts = fixture.receipts.copy()
            tokens = json.loads(row.read_text())['entries'][SERVER]['tokens']
            if issuer_changed:
                check('rejected-old-bearer' in receipts and 'oauth-metadata' in receipts, receipts)
                check('oauth-refresh' not in receipts and 'tools/call' not in receipts, receipts)
                check(tokens['access_token'] == OLD_ACCESS and tokens['refresh_token'] == REFRESH,
                      'credentials changed after rejecting issuer rotation')
            else:
                required = ['rejected-old-bearer', 'oauth-metadata', 'oauth-refresh', 'initialize', 'tools/call']
                check(all(receipts.count(step) == 1 for step in required), ('remote receipts', receipts))
                check([receipts.index(step) for step in required] == sorted(receipts.index(step) for step in required),
                      ('remote action order', receipts))
                check(tokens['access_token'] == NEW_ACCESS and tokens['refresh_token'] == REFRESH,
                      'rotated credentials did not persist in Core storage')
            _, processes, stdio = tree.snapshot()
            check(len(processes) == 1 and not stdio, 'HTTP connection unexpectedly used stdio')
            stopped = await owner.result('mcp_config.provider_stop')
            check(stopped['state'] == 'stopped' and not stopped['error'], stopped)
            await eventually(lambda: tree.settled(processes), 'remote Provider process survived stop')
    if issuer_changed:
        report('outbound_oauth_issuer_changed', credential_refreshes=0, reaped_pids=sorted(processes))
    else:
        report('outbound_http_oauth', credential_refreshes=1, sse_tool_reply=True, reaped_pids=sorted(processes))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--gateway', type=Path, required=True)
    parser.add_argument('--provider', type=Path, required=True)
    parser.add_argument('--work-dir', type=Path, required=True)
    parser.add_argument('--parent-net', type=int, help=argparse.SUPPRESS)
    parser.add_argument('--prepared', action='store_true', help=argparse.SUPPRESS)
    args = parser.parse_args()
    root = args.work_dir.resolve()
    current_net = Path('/proc/self/ns/net').stat().st_ino
    if args.parent_net is None:
        root.mkdir(mode=0o700)
        command = ['bwrap', '--die-with-parent', '--unshare-user', '--unshare-net', '--cap-add', 'CAP_NET_ADMIN',
                   '--ro-bind', '/', '/', '--proc', '/proc', '--dev-bind', '/dev', '/dev',
                   '--bind', str(root), str(root), '--', sys.executable, '-B', str(Path(__file__).resolve()),
                   '--gateway', str(args.gateway.resolve()), '--provider', str(args.provider.resolve()),
                   '--work-dir', str(root), '--parent-net', str(current_net)]
        subprocess.run(command, check=True)
        return
    interfaces = json.loads(subprocess.check_output(['ip', '-j', 'link', 'show']))
    routes = subprocess.check_output(['ip', 'route', 'show', 'default'], text=True)
    check(current_net != args.parent_net and [link['ifname'] for link in interfaces] == ['lo']
          and not routes.strip(), 'remote fixture requires a disposable loopback-only network namespace')
    if not args.prepared:
        subprocess.run(['ip', 'link', 'set', 'lo', 'up'], check=True)
        subprocess.run(['ip', 'address', 'add', f'{FIXTURE_HOST}/32', 'dev', 'lo'], check=True)
        os.execvp('setpriv', ['setpriv', '--inh-caps=-all', '--ambient-caps=-all', '--no-new-privs',
                              sys.executable, '-B', *sys.argv, '--prepared'])
    proc_status = dict(line.split(':', 1) for line in Path('/proc/self/status').read_text().splitlines())
    check(not int(proc_status['CapEff'], 16), 'remote fixture must launch the Gateway without capabilities')
    with ThreadingHTTPServer((FIXTURE_HOST, 0), RemoteFixture) as fixture:
        fixture.origin = f'http://{FIXTURE_HOST}:{fixture.server_port}'
        fixture.receipts = []
        thread = threading.Thread(target=fixture.serve_forever, daemon=True)
        thread.start()
        try:
            for label, issuer_changed in (('same-issuer', False), ('changed-issuer', True)):
                case = root / label
                case.mkdir(mode=0o700)
                fixture.receipts.clear()
                try:
                    asyncio.run(run(case, args.gateway, args.provider, fixture, issuer_changed=issuer_changed))
                finally:
                    (case / 'remote-receipts.json').write_text(json.dumps(fixture.receipts) + '\n')
        finally:
            fixture.shutdown()
            thread.join()


if __name__ == '__main__':
    main()
