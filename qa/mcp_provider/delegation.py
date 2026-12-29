"""Run and replay the isolated, real-process PR delegation matrix."""

import argparse
import asyncio
import http.client
import json
import math
import os
import re
import shlex
import shutil
import signal
import socket
import ssl
import sys
from contextlib import AsyncExitStack, asynccontextmanager
from pathlib import Path
from uuid import uuid4

import drive
from baseline import MESSAGE
from baseline_evidence import ARGS, check
from baseline_fixture import request_role
from delegation_fixture import Ledger, append, capture
from delegation_scenarios import GOAL_OBJECTIVE, GOAL_REQUEST, PROBE, START, lines, matrix, run_scenario, replay

sys.path.insert(0, str(drive.HERE.parent / 'nsh_s2_shell'))
from verify_loop_wakeups import Gateway, desktop_peer

HOME = Path('/qa')
STORE = HOME / '.aleph'
IPC = HOME / 'run/desktop.sock'


def save(path, data):
    path.write_text(json.dumps(data, sort_keys=True) + '\n')


def prepare(root, provider, port, model_port, instance, *, panel=None, language=None):
    drive.configure(root, port, provider, model_port=model_port, outbound_fixture=False,
                    expose=['checks__pr_checks'])
    store = root / 'home/.aleph'
    (store / 'data').mkdir()
    if panel is not None:
        shutil.copytree(panel, root / 'home/panel')
    else:
        (root / 'home/panel').mkdir()
        (root / 'home/panel/index.html').touch()
    config = store / 'config.toml'
    config.write_text(config.read_text().replace('[gateway]', '[gateway]\npanel_web_dir = "/qa/panel"') + '''
[[agents.list]]
id = "other"
name = "QA second agent"
model = "qa-model"
provider = "qa-local"
[tools]
core = ["*"]
defer_mcp_tools = false
[policies.tool_permissions.overrides]
checks__pr_checks = "allow"
''')
    if language:
        config.write_text(config.read_text().replace('[general]', '[general]\nlanguage = ' + json.dumps(language)))
    for name, mode in [('checks', 'service'), ('receiver', 'sink')]:
        script = store / name
        argv = ['/usr/bin/python3', '-B', str(drive.HERE / 'delegation_fixture.py'), mode, str(STORE), instance]
        script.write_text('#!/bin/sh\nexec ' + shlex.join(argv) + '\n')
        script.chmod(0o700)
    definition = dict(id='checks', name='checks', command=str(STORE / 'checks'), auto_start=False)
    generation = str(uuid4())
    save(store / 'mcp_config.json', dict(servers={'checks': definition}, definition_instances={'checks': generation}))
    source = dict(root=str(STORE), definition=definition, definition_instance=generation,
                  source_instance=str(uuid4()), source_version=1, provider_revision=provider.parent.name,
                  account='A', recipient='u-owner', receiver=str(STORE / 'receiver'),
                  destination_instance=instance, destination_version=1, locations=['inbox'])
    save(store / 'delegation.json', dict(agents={a: str(uuid4()) for a in ('main', 'other')},
                                         sources=[source], clock=True, barriers=True))
    (store / 'clock').write_text(str(START))
    return store


def secondary(store):
    directory = store / 'second'
    directory.mkdir()
    source = store / 'checks'
    program = store / 'other'
    program.write_text(source.read_text().replace('service /qa/.aleph', 'service /qa/.aleph/second'))
    program.chmod(0o700)
    config = store / 'config.toml'
    text = config.read_text().replace('[cron]\nenabled = false', '[cron]\nenabled = true')
    text = text.replace('expose = ["checks__pr_checks"]', 'expose = ["checks__pr_checks", "other__pr_checks"]')
    config.write_text(text + 'other__pr_checks = "allow"\n')
    mcp = store / 'mcp_config.json'
    data = json.loads(mcp.read_text())
    data['servers']['other'] = dict(id='other', name='other', command=str(STORE / 'other'), auto_start=True)
    data['definition_instances']['other'] = str(uuid4())
    save(mcp, data)


@asynccontextmanager
async def web(owner, port, context, user='u-owner', *, notifications=None):
    origin = f'https://{drive.HOST}:{port}'
    ticket = await owner.result('gateway.ticket.create', {'user_id': user})

    def pair():
        conn = http.client.HTTPSConnection(drive.HOST, port, context=context, timeout=10)
        try:
            conn.request('POST', '/v1/session', json.dumps({'bootstrap_ticket': ticket['ticket']}),
                         {'Origin': origin, 'Content-Type': 'application/json'})
            with conn.getresponse() as reply:
                check(reply.status == 204, ('pairing', reply.status))
                return reply.getheader('Set-Cookie').split(';')[0]
        finally:
            conn.close()

    cookie = await asyncio.to_thread(pair)
    async with drive.websockets.connect(f'wss://{drive.HOST}:{port}/v1/ws', proxy=None, ssl=context,
                                        origin=origin, additional_headers={'Cookie': cookie},
                                        subprotocols=['aleph.protocol.v1']) as ws:
        async def call(method, params, *, expected_error=None):
            identifier = str(uuid4())
            data = json.dumps(dict(jsonrpc='2.0', id=identifier, method=method, params=params)).encode()
            await ws.send(len(data).to_bytes(4, 'big') + data)
            async with asyncio.timeout(10):
                while True:
                    data = await ws.recv()
                    check(int.from_bytes(data[:4], 'big') == len(data) - 4, 'Web frame length')
                    row = json.loads(data[4:])
                    if 'method' in row:
                        if notifications is not None:
                            notifications.append(row['params']['topic'] if row['method'] == 'event' else row['method'])
                        continue
                    if expected_error is not None:
                        check(row.get('id') == identifier and 'result' not in row
                              and row['error']['code'] == expected_error, 'unexpected Web result')
                        return row['error']
                    check(row.get('id') == identifier and 'result' in row, (method, row.get('error')))
                    return row['result']

        client = dict(name='aleph-panel', version='0.1.0', platform='web', ui_runtime='nsh')
        await call('system.hello', dict(protocol=dict(major=1, minor=0), features=['live_events'], client=client))
        yield call


class Runtime:
    def __init__(self, gateway, default, provider):
        self.gateway, self.default, self.provider = gateway, default, provider
        self.terminals = {}
        self.boots = 0
        self.stack = None
        self.id = None

    def event(self, event, **data):
        if self.id is not None:
            data['delegation_id'] = self.id
        append(self.store, 'events', event=event, instance=self.instance, **data)

    @asynccontextmanager
    async def setup(self, case, root, *, panel=None, language=None):
        self.case, self.root = case, root
        self.instance = str(uuid4())
        async with AsyncExitStack() as stack:
            other = self.default.parent / self.provider.relative_to(self.gateway.parent)
            paths = {str(other), str(self.provider)}
            stack.push_async_callback(self.reap, paths)
            tasks = await stack.enter_async_context(asyncio.TaskGroup())

            def handle(reader, writer):
                tasks.create_task(capture(reader, writer, self.ledger))

            server = await stack.enter_async_context(await asyncio.start_server(handle, drive.HOST, 0))
            self.port = drive.free_port()
            self.store = prepare(root, self.provider, self.port, server.sockets[0].getsockname()[1], self.instance,
                                 panel=panel, language=language)
            if case.name in ('ipc', 'web'):
                (self.store / 'clock').write_text(str(START - 300_000))
            if case.name == 'coexist':
                secondary(self.store)
            if case.web:
                with (self.store / 'config.toml').open('a') as stream:
                    stream.write('[gateway.tls]\nenabled = true\n')
            self.ledger = Ledger(self.store, self.instance, case.phases(), respond=self.respond,
                                 message=GOAL_REQUEST if case.name == 'coexist' else MESSAGE)
            source, = json.loads((self.store / 'delegation.json').read_text())['sources']
            self.event('setup', source=source,
                       gateway='default' if case.name == 'default' else 'qa', manifest=case.name != 'no-manifest',
                       channel='web_v1' if case.web else 'ipc')
            stack.push_async_callback(self.stop)
            await self.start()
            yield self.store

    async def reap(self, paths):
        await drive.clean_orphans([(self.root, paths)])

        def gone():
            table = drive.process_table()
            return not drive.providers(table, paths) and not any(
                self.instance in row[3].split('\0') for row in table.values())

        await drive.eventually(gone, 'surviving service or sink', timeout=5)
        self.event('reaped')

    async def start(self):
        self.stack = AsyncExitStack()
        gateway = self.default if self.case.name == 'default' else self.gateway
        self.manifest = None if self.case.name == 'no-manifest' else STORE / 'delegation.json'
        self.boots += 1
        self.pid = None
        self.event('starting', boot=self.boots)
        self.pid = await self.stack.enter_async_context(drive.gateway(
            self.root, gateway, self.port, f'gateway-{self.boots}.log', sandbox_home=HOME,
            desktop=IPC.with_name(f'ipc-{self.boots}'), manifest=self.manifest))
        if self.case.web:
            cert = self.store / 'data/tls/cert.pem'
            await drive.eventually(lambda: cert.exists() and 'END CERTIFICATE' in cert.read_text(), 'TLS not ready')
            self.context = ssl.create_default_context(cafile=str(cert))
            ws = await drive.websockets.connect(f'wss://{drive.HOST}:{self.port}/ws', proxy=None, ssl=self.context)
            self.owner = Gateway(await self.stack.enter_async_context(ws))
            await self.owner.result('connect', {'client_type': 'cli'})
        else:
            connection = drive.connected(drive.HOST, self.port, {'client_type': 'cli'})
            self.owner = await self.stack.enter_async_context(connection)
        await drive.start(self.owner, self.provider)
        await drive.eventually((self.root / f'home/run/ipc-{self.boots}').is_socket, 'desktop IPC not ready')
        self.peer = await self.stack.enter_async_context(self.connection())
        self.event('boot', pid=self.pid, boot=self.boots)

    def service_calls(self):
        return sum(r['method'] == 'tools/call' for r in lines(self.store, 'service'))

    async def stop(self, crash=False):
        if self.stack:
            if crash:
                fd = os.pidfd_open(self.pid)
                try:
                    signal.pidfd_send_signal(fd, signal.SIGKILL)
                finally:
                    os.close(fd)
                await drive.eventually(lambda: self.pid not in drive.process_table(), 'Gateway survived SIGKILL')
            await self.stack.aclose()
            self.stack = None
            if self.pid is not None:
                self.event('kill' if crash else 'stop', boot=self.boots, pid=self.pid)

    @asynccontextmanager
    async def connection(self):
        if self.case.web:
            async with web(self.owner, self.port, self.context) as rpc:
                yield rpc
        else:
            fd = os.open(self.root / 'home/run', os.O_DIRECTORY)
            try:
                async with desktop_peer(f'/proc/self/fd/{fd}/ipc-{self.boots}', terminals=self.terminals) as (rpc, _):
                    yield rpc
            finally:
                os.close(fd)

    async def manage(self, action, expected, *, peer=None, **params):
        result = await (peer or self.peer)(PROBE, dict(version=1, action=action, **params))
        check(result['result'] == expected, (action, result.get('reason'), result['result']))
        return result

    async def respond(self, body):
        if self.case.name == 'coexist' and self.ledger.phase == 'create':
            if request_role(body, GOAL_REQUEST) == 'decision' and self.ledger.roles['decision'] == 1:
                return dict(type='tool_use', id='qa_goal', name='goal',
                            input=dict(action='set', objective=GOAL_OBJECTIVE))
            return None
        check(self.ledger.phase == 'query', 'unexpected model traffic')
        if request_role(body) != 'decision':
            return None
        if self.ledger.roles['decision'] == 1:
            check('pr_delegation' in {t['name'] for t in body['tools']}, 'missing query tool')
            return dict(type='tool_use', id='qa_get', name='pr_delegation',
                        input=dict(action='get', delegation_id=self.id))
        results = [b for m in body['messages'] if isinstance(m['content'], list) for b in m['content']
                   if b.get('type') == 'tool_result' and b.get('tool_use_id') == 'qa_get']
        result, = results
        text = json.dumps(result, ensure_ascii=False)
        check(self.id in text and 'completed' in text and 'delivered' in text and 'unit-test' not in text,
              'expected redacted status')
        self.event('status')

    async def chat(self, message):
        sent = await self.peer('chat.send', dict(message=message, session_key=self.session, stream=True))
        async with asyncio.timeout(45):
            while sent['run_id'] not in self.terminals:
                await self.manage('list', 'list')
                await asyncio.sleep(.2)
        frame = self.terminals[sent['run_id']]
        result = frame['params']
        check(frame['method'] == 'stream.run_complete' and sent['session_key'] == self.session
              and result.get('session_key', self.session) == self.session, (frame['method'], list(result)))
        self.event('goal-request' if message == GOAL_REQUEST else 'query', session=self.session, run_id=sent['run_id'],
                   terminal=frame['method'], terminal_id=result['run_id'])

    async def reject_impostors(self):
        local = await self.owner.result(PROBE, dict(action='list', version=1))
        check(local.get('reason') == 'forbidden', ('local owner', local))
        self.event('local', reason=local['reason'])
        if self.case.web:
            principal = await self.owner.result('users.create', {'display_name': 'QA member', 'role': 'member'})
            user = principal['user']['user_id']
            async with web(self.owner, self.port, self.context, user) as member:
                own = await self.manage('list', 'list', peer=member)
                check(not own['views'], 'other user saw the owner grant')
                result = await self.manage('get', 'error', peer=member, delegation_id=self.id)
                check(result['reason'] == 'forbidden', 'unexpected member authorization')
                self.event('member', reason=result['reason'])

    async def contend(self):
        try:
            async with drive.gateway(self.root, self.gateway, drive.free_port(), 'contender.log',
                                     sandbox_home=HOME, manifest=self.manifest):
                raise RuntimeError('two Gateways acquired the same home')
        except AssertionError:
            message = (self.root / 'contender.log').read_text()
            check(f'Another Aleph instance is already running (PID {self.pid})' in message, 'unrelated contender failure')
            self.event('contender', holder=self.pid)

    async def manual(self, tool='checks__pr_checks'):
        client = await drive.Mcp(self.port).open()
        try:
            reply = await client.invoke(tool, ARGS)
            check(not reply.get('isError'), reply)
            result = json.loads(reply['content'][0]['text'])
            block, = result['content']
            header, payload, footer = block['text'].split('\n')
            fence = re.fullmatch(r'<<<EXTERNAL_UNTRUSTED_CONTENT id="([0-9a-f]{16})" '
                                 r'source="mcp_tool server="([^"]+)" tool="([^"]+)"">', header)
            check(fence and fence[2] == tool.split('__')[0] and fence[3] == tool
                  and footer == f'<<<END_EXTERNAL_UNTRUSTED_CONTENT id="{fence[1]}">', 'invalid manual response')
            return json.loads(payload)
        finally:
            await client.close()


def report(root):
    rows = replay(root)
    times = sorted(ms for row in rows for ms in row.get('timings_ms', []))
    keys = ('create_http', 'wait_http', 'hit_http', 'query_http', 'boots', 'business', 'protocol',
            'other_business', 'other_protocol', 'manual', 'reads', 'sends', 'received', 'growth')
    totals = {key: sum(row.get(key, 0) for row in rows) for key in keys}
    totals.update(cases=len(rows), step_ms={f'p{p}': times[math.ceil(len(times) * p / 100) - 1] for p in (50, 95, 100)})
    return dict(totals=totals, cases=rows)


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ('gateway', 'default-gateway', 'provider'):
        parser.add_argument('--' + key, type=Path)
    parser.add_argument('--work-dir', required=True, type=Path)
    parser.add_argument('--replay', action='store_true')
    parser.add_argument('--keep', action='store_true')
    args = parser.parse_args()
    root = args.work_dir.resolve()
    if args.replay:
        print(json.dumps(report(root)))
        return
    if not all([args.gateway, args.default_gateway, args.provider]):
        parser.error('requires --gateway --default-gateway --provider')
    check({name for _, name in socket.if_nameindex()} == {'lo'}, 'run in a private network namespace')
    root.mkdir(parents=True, exist_ok=False)
    gateway = drive.stage_gateway(args.gateway, root / 'qa')
    default = drive.stage_gateway(args.default_gateway, root / 'default')
    check(drive.digest(gateway) != drive.digest(default), 'identical builds')
    provider = drive.stage_provider(args.provider, gateway.parent / 'aleph-providers/mcp')
    (provider.parents[1] / 'default-revision').write_text(provider.parent.name + '\n')
    shutil.copytree(provider.parents[1], default.parent / 'aleph-providers/mcp')
    save(root / 'artifacts.json', {path.name + '-' + path.parent.name: drive.digest(path)
                                  for path in (gateway, default, provider, provider.with_name('manifest.json'))})
    for case in matrix():
        print('start', case.name, flush=True)
        result = await run_scenario(case, Runtime(gateway, default, provider), root / case.name)
        print(json.dumps(result), flush=True)
    summary = report(root)
    save(root / 'summary.json', summary)
    print(json.dumps(summary['totals']), flush=True)
    if not args.keep:
        shutil.rmtree(root)


if __name__ == '__main__':
    os.umask(0o077)
    asyncio.run(main())
