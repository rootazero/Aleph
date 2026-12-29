"""Black-box MCP Provider QA against a disposable production Gateway."""

import argparse
import asyncio
import hashlib
import http.client
import json
import os
import platform
import re
import shutil
import signal
import socket
import statistics
import sys
import tempfile
import time
from contextlib import asynccontextmanager, contextmanager, suppress
from pathlib import Path
from queue import Empty, Queue
from threading import Thread

import tomllib

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE.parent / name) for name in ('terminal', 'plugins')]
import websockets
from drive_command import Conn
from fixture import (
    CATALOG_MARKER,
    CATALOG_PROMPT,
    CATALOG_RESOURCE,
    CATALOG_TOOL,
    LABEL,
    PROMPT_NAME,
    PROMPT_PREFIX,
    RESOURCE_TEXT,
    SAMPLING_MARKER,
)
from provider_lifecycle import (
    connected,
    descendants,
    eventually,
    kill_execution,
    listener,
    process_table,
)

HOST = '127.0.0.1'
SERVER_ID = 'qa_provider'
ECHO = f'{SERVER_ID}__qa_echo'
PLUGIN_SELECTOR = 'g:qa-scope'
PLUGIN_SERVER = 'plugin:qa-scope/mock'
PLUGIN_ECHO = 'plugin_qa-scope_mock__qa_echo'
PLUGIN_EXPOSE = ['agent_list', PLUGIN_ECHO]
RESOURCE_LIST, RESOURCE_READ = 'mcp_list_resources', 'mcp_read_resource'
PROMPT_LIST, PROMPT_GET = 'mcp_list_prompts', 'mcp_get_prompt'
EXPOSE = ['agent_list', ECHO, f'{SERVER_ID}__{CATALOG_TOOL}', RESOURCE_LIST, RESOURCE_READ, PROMPT_LIST, PROMPT_GET]
PSS_SAMPLES = 5


def check(condition, evidence):
    if not condition:
        raise AssertionError(evidence)


def report(stage, **evidence):
    print(json.dumps({'stage': stage, **evidence}, sort_keys=True), flush=True)


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def executable(path):
    if not path.is_file() or not os.access(path, os.X_OK):
        raise ValueError(f'expected an executable file: {path}')
    return path.resolve(strict=True)


def stage_provider(source, provider_root):
    source = executable(source)
    revision = source.parent.name
    manifest = source.with_name('manifest.json')
    fields = json.loads(manifest.read_text())
    arch = {'amd64': 'x86_64', 'arm64': 'aarch64'}.get(platform.machine(), platform.machine())
    if (source.name != 'aleph-mcp-provider'
            or not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9_.-]{0,79}', revision)
            or fields.get('revision') != revision
            or fields.get('platform') != f'linux-{arch}'
            or type(fields.get('protocol')) is not int or fields['protocol'] < 1
            or fields.get('sha256') != digest(source)):
        raise ValueError(f'invalid staged Provider or manifest: {manifest}')
    destination = provider_root / revision
    destination.mkdir(parents=True)
    shutil.copyfile(manifest, destination / manifest.name)
    provider = destination / source.name
    shutil.copyfile(source, provider)
    provider.chmod(0o755)
    return provider


def stage_gateway(source, install):
    install.mkdir(parents=True)
    target = install / 'aleph-server'
    shutil.copyfile(executable(source), target)
    target.chmod(0o755)
    return target


def fixture_config(root):
    return {'command': sys.executable, 'args': ['-B', str(HERE / 'fixture.py'),
            str(root / 'traffic.jsonl'), str(root / 'hold')], 'enabled': True,
            'timeout_seconds': 12}


def configure(root, port, provider, *, model_port=1, outbound_fixture=None, memory=False, expose=EXPOSE):
    if outbound_fixture is None:
        outbound_fixture = bool(provider)
    home = root / 'home'
    store = home / '.aleph'
    store.mkdir(parents=True)
    workspace = root / 'workspace'
    workspace.mkdir()
    config = f'''[gateway]
host = "{HOST}"
port = {port}
[general]
default_provider = "qa-local"
[agents.defaults]
workspace_root = {json.dumps(str(workspace))}
[providers.qa-local]
enabled = true
verified = true
protocol = "anthropic"
base_url = "http://{HOST}:{model_port}"
api_key = "qa-not-a-real-key"
models = ["qa-model"]
[[agents.list]]
id = "main"
name = "MCP Provider QA"
default = true
model = "qa-model"
provider = "qa-local"
[mcp_server]
enabled = true
expose = {json.dumps(expose)}
[policies.terminal]
enabled = false
[policies.browser]
enabled = false
'''
    for section in ('cron', 'heartbeat', 'acp', 'evolution', 'skills.provider'):
        config += f'\n[{section}]\nenabled = false\n'
    config += f'\n[memory]\nenabled = {str(memory).lower()}\n'
    if memory:
        config += '''[memory.dreaming]
enabled = false
[memory.profile]
enabled = false
[memory.embedding]
providers = []
active_provider_id = ""
'''
    if provider:
        config += '\n[mcp_provider]\nenabled = true\n'
    if outbound_fixture:
        config += f'\n[unified_tools.mcp.{SERVER_ID}]\n'
        for key, value in fixture_config(root).items():
            config += f'{key} = {json.dumps(value)}\n'
    (store / 'config.toml').write_text(config, encoding='utf-8')


def free_port():
    with socket.socket() as reservation:
        reservation.bind((HOST, 0))
        return reservation.getsockname()[1]


@asynccontextmanager
async def local_model(root, *, port=None, tool_spec=None):
    port = port or free_port()
    requests = root / 'model-requests.jsonl'
    mock = HERE.parent / 'busy_input/mock_anthropic.py'
    plan = 'scripted' if tool_spec else 'single-shot'
    with (root / 'model.log').open('ab') as log:
        process = await asyncio.create_subprocess_exec(
            sys.executable, '-B', str(mock), str(port), str(root / 'unused'), plan,
            str(tool_spec) if tool_spec else '', str(requests), cwd=root, stdout=log, stderr=log,
        )
        try:
            await eventually(lambda: listener(process.pid, HOST, port), 'model fixture did not listen', 5)
            yield port, requests
        finally:
            if process.returncode is None:
                process.terminate()
                await process.wait()


async def agent_demand(port, marker, exec_tier=None, *, project_root=None):
    async with websockets.connect(f'ws://{HOST}:{port}/ws', proxy=None) as ws:
        conn = Conn(ws)
        hello = await conn.call('connect', {'client_type': 'cli'})
        check('result' in hello, ('agent client connection', hello))
        turn = {'message': marker, 'session_key': marker, 'stream': True}
        if exec_tier:
            turn['exec_tier'] = exec_tier
        if project_root is not None:
            turn['project_root'] = str(project_root)
        sent = await conn.call('chat.send', turn)
        check('result' in sent and 'run_id' in sent['result'], ('run admission', sent))
        method, params = await conn.terminal(sent['result']['run_id'], seconds=45)
        check(method == 'stream.run_complete', ('run completion', method, params))


def first_model_tools(requests, marker):
    for line in requests.read_text().splitlines():
        body = json.loads(line)['body']
        if marker in json.dumps(body.get('messages', [])) and body.get('tools'):
            return {tool['name'] for tool in body['tools']}
    raise AssertionError(('missing first model tool snapshot', marker))


def verify_model_tools(requests, markers):
    for marker in markers:
        offered = first_model_tools(requests, marker)
        check(ECHO in offered, ('first model tool snapshot', marker, offered))


def sandbox_install(install):
    identity = hashlib.sha256(os.fsencode(install.resolve())).hexdigest()[:24]
    return Path('/mnt') / f'aleph-mcp-qa-{identity}'


def provider_process_path(provider):
    provider = Path(provider)
    install = provider.parents[3]
    return str(sandbox_install(install) / provider.relative_to(install))


def gateway_sandbox(root, home, install):
    import pwd

    account = pwd.getpwuid(os.getuid())
    passwd = root / 'passwd'
    lines = []
    for line in Path('/etc/passwd').read_text().splitlines():
        fields = line.split(':')
        if len(fields) == 7 and fields[2] == str(account.pw_uid):
            fields[5] = str(home)
            line = ':'.join(fields)
        lines.append(line)
    passwd.write_text('\n'.join(lines) + '\n')
    # Bubblewrap's user namespace makes the host root owner unmapped.
    # Use its private root and an operator-owned mount for the installation.
    command = ['bwrap', '--die-with-parent', '--proc', '/proc', '--dev-bind', '/dev', '/dev']
    for name in ('bin', 'sbin', 'lib', 'lib64', 'usr', 'etc', 'home', 'opt', 'tmp', 'var', 'sys', 'nix'):
        path = Path('/') / name
        if path.is_symlink():
            command.extend(['--symlink', os.readlink(path), str(path)])
        elif path.is_dir():
            command.extend(['--ro-bind', str(path), str(path)])
    command.extend(['--bind', str(root), str(root), '--dir', '/mnt',
                    '--ro-bind', str(install), str(sandbox_install(install)),
                    '--ro-bind', str(passwd), '/etc/passwd'])
    real_home = Path(account.pw_dir)
    for name in ('.agents', '.aleph', '.claude'):
        path = real_home / name
        if path.is_dir():
            command.extend(['--tmpfs', str(path)])
    return [*command, '--']


@asynccontextmanager
async def gateway(root, server, port, log_name, *, sandbox_home=None, desktop=None, manifest=None):
    home = sandbox_home or root / 'home'
    env = {'PATH': os.environ.get('PATH', os.defpath), 'HOME': str(home),
           'USERPROFILE': str(home), 'ALEPH_HOME': str(home / '.aleph'),
           'XDG_CONFIG_HOME': str(home / '.config'), 'XDG_DATA_HOME': str(home / '.local/share'),
           'XDG_CACHE_HOME': str(home / '.cache'), 'XDG_STATE_HOME': str(home / '.local/state'),
           'XDG_RUNTIME_DIR': str(home / 'run'), 'TMPDIR': str(home / 'tmp'),
           'LANG': 'C.UTF-8', 'PYTHONDONTWRITEBYTECODE': '1', 'RUST_MIN_STACK': '268435456'}
    if manifest:
        env['ALEPH_PR_DELEGATION_QA'] = str(manifest)
    for name in ('run', 'tmp'):
        (root / 'home' / name).mkdir(mode=0o700, exist_ok=True)
    with (root / log_name).open('wb') as log:
        command = gateway_sandbox(root, home, server.parent)
        if sandbox_home:
            command[-1:-1] = ['--bind', str(root / 'home'), str(home)]
        sandbox_server = str(sandbox_install(server.parent) / server.name)
        options = ['--desktop-ipc', str(desktop)] if desktop else []
        process = await asyncio.create_subprocess_exec(*command, sandbox_server, '--port', str(port), *options, 'start',
                                                       cwd=root, env=env, stdout=log, stderr=log)

        def gateway_child():
            table = process_table()
            if process.pid not in table:
                return None
            return next(((pid, table[pid]) for pid in descendants(table, process.pid) | {process.pid}
                         if table[pid][2] == sandbox_server), None)

        try:
            def listening():
                check(process.returncode is None, f'Gateway exited {process.returncode}; see {log.name}')
                child = gateway_child()
                return child if child is not None and listener(child[0], HOST, port) else None

            pid, _ = await eventually(listening, f'Gateway did not own its loopback listener; see {log.name}', 90)
            yield pid
        finally:
            if process.returncode is None:
                child = gateway_child()
                if child is not None:
                    pid, identity = child
                    with suppress(ProcessLookupError):
                        fd = os.pidfd_open(pid)
                        try:
                            if process_table().get(pid) == identity:
                                signal.pidfd_send_signal(fd, signal.SIGTERM)
                        finally:
                            os.close(fd)
                else:
                    process.terminate()
                try:
                    await asyncio.wait_for(process.wait(), 10)
                except TimeoutError:
                    process.kill()
                    await process.wait()


class Mcp:
    def __init__(self, port):
        self.port = port
        self.session = None
        self.sequence = 0

    def headers(self, accept):
        headers = {'Accept': accept, 'Content-Type': 'application/json'}
        if self.session:
            headers['Mcp-Session-Id'] = self.session
        return headers

    def request(self, method, payload=None):
        conn = http.client.HTTPConnection(HOST, self.port, timeout=25)
        try:
            conn.request(method, '/mcp', body=json.dumps(payload) if payload is not None else None,
                         headers=self.headers('application/json, text/event-stream'))
            response = conn.getresponse()
            body = response.read()
            return response.status, dict(response.getheaders()), json.loads(body) if body else None
        finally:
            conn.close()

    async def open(self):
        status, headers, body = await self.call('initialize', {
            'protocolVersion': '2025-03-26', 'capabilities': {},
            'clientInfo': {'name': LABEL, 'version': '1'},
        })
        self.session = next((value for key, value in headers.items()
                             if key.lower() == 'mcp-session-id'), None)
        check(status == 200 and self.session and isinstance(body, dict) and body.get('result'),
              ('initialize', status, body))
        status, _, body = await asyncio.to_thread(self.request, 'POST', {
            'jsonrpc': '2.0', 'method': 'notifications/initialized',
        })
        check(status == 202, ('initialized', status, body))
        return self

    async def call(self, method, params=None):
        self.sequence += 1
        request_id = self.sequence
        response = await asyncio.to_thread(self.request, 'POST', {
            'jsonrpc': '2.0', 'id': request_id, 'method': method, 'params': params or {},
        })
        status, _, body = response
        if status == 200:
            check(isinstance(body, dict) and body.get('id') == request_id,
                  ('MCP response ID', method, request_id, body))
        return response

    async def result(self, method, params=None):
        status, _, body = await self.call(method, params)
        check(status == 200 and isinstance(body, dict) and 'result' in body, (method, status, body))
        return body['result']

    async def tools(self):
        return {tool['name'] for tool in (await self.result('tools/list'))['tools']}

    async def invoke(self, name, arguments):
        return await self.result('tools/call', {'name': name, 'arguments': arguments})

    async def close(self):
        status, _, body = await asyncio.to_thread(self.request, 'DELETE')
        check(status in (200, 204), ('close MCP session', status, body))

    @contextmanager
    def events(self, *, timeout=12):
        conn = http.client.HTTPConnection(HOST, self.port, timeout=timeout)
        try:
            conn.request('GET', '/mcp', headers=self.headers('text/event-stream'))
            with conn.getresponse() as response:
                check(response.status == 200 and 'text/event-stream' in response.getheader('Content-Type', ''),
                      ('SSE subscription', response.status, response.getheaders()))
                yield response
        finally:
            conn.close()


def wait_list_changed(response):
    deadline = time.monotonic() + 12
    while time.monotonic() < deadline and (line := response.readline()):
        if line.startswith(b'data:'):
            frame = json.loads(line.partition(b':')[2])
            if frame.get('method') == 'notifications/tools/list_changed':
                return
    raise AssertionError('MCP SSE ended before tools/list_changed')


def read_traffic(root):
    path = root / 'traffic.jsonl'
    return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []


def tool_dispatches(root, marker):
    return [event for event in read_traffic(root)
            if event['method'] == 'tools/call' and event['marker'] == marker]


def tool_text(result):
    return '\n'.join(part['text'] for part in result.get('content', []) if part['type'] == 'text')


def tool_json(result):
    text = tool_text(result)
    header, _, rest = text.partition('\n')
    fence = re.fullmatch(r'<<<EXTERNAL_UNTRUSTED_CONTENT id="([^"\n]+)" source="[^\n]*">', header)
    if fence:
        body, separator, footer = rest.rpartition('\n')
        check(separator and footer == f'<<<END_EXTERNAL_UNTRUSTED_CONTENT id="{fence[1]}">',
              ('untrusted content fence mismatch', result))
        text = body
    return json.loads(text)


def providers(table, paths, gateway_pid=None):
    identities = {provider_process_path(path) for path in paths}
    children = descendants(table, gateway_pid) if gateway_pid is not None else set()
    return {pid: row for pid, row in table.items()
            if row[2] in identities or (pid in children and row[2]
                                   and Path(row[2]).name == 'aleph-mcp-provider')}


def is_stdio_guardian(row):
    return row[3].split('\0')[1:2] == ['--internal-stdio-supervisor']


def fixture_processes(table, root):
    args = tuple(fixture_config(root)['args'])
    accepted = (args, (*args, '--memory'))
    return {pid: row for pid, row in table.items() if tuple(row[3].split('\0')[1:-1]) in accepted}


def exited(identities, table):
    return all(pid not in table or table[pid][1] != row[1] for pid, row in identities.items())


class Tree:
    def __init__(self, root, gateway_pid, paths=()):
        self.root = root
        self.gateway_pid = gateway_pid
        self.paths = {str(path) for path in paths}

    def snapshot(self):
        table = process_table()
        return table, providers(table, self.paths, self.gateway_pid), fixture_processes(table, self.root)

    def cold(self):
        _, sidecars, fixtures = self.snapshot()
        return not sidecars and not fixtures

    def owned(self, expected):
        table, sidecars, fixtures = self.snapshot()
        leaders = {pid: row for pid, row in sidecars.items() if not is_stdio_guardian(row)}
        guardians = set(sidecars) - set(leaders)
        if len(fixtures) != 1 or len(leaders) != bool(expected) or len(guardians) != bool(expected):
            return None
        fixture_pid = next(iter(fixtures))
        parent = self.gateway_pid
        identities = fixtures | sidecars
        if expected:
            pid, identity = next(iter(leaders.items()))
            guardian, = guardians
            expected_path = provider_process_path(expected)
            if (identity[2] != expected_path or sidecars[guardian][2] != expected_path
                    or pid not in descendants(table, parent) or guardian not in descendants(table, pid)):
                return None
            parent = guardian
        if fixture_pid not in descendants(table, parent):
            return None
        return identities

    def settled(self, identities):
        table, sidecars, fixtures = self.snapshot()
        return exited(identities, table) and not sidecars and not fixtures


def pss_kib(pid):
    with Path(f'/proc/{pid}/smaps_rollup').open() as stream:
        for line in stream:
            if line.startswith('Pss:'):
                return int(line.split()[1])
    raise ValueError(f'PSS missing for PID {pid}')


async def sample(tree, owned=None):
    values = []
    for _ in range(PSS_SAMPLES):
        table, sidecars, fixtures = tree.snapshot()
        check(set(sidecars) | set(fixtures) == set(owned or {}),
              'managed processes changed during PSS sampling')
        children = descendants(table, tree.gateway_pid)
        check(set(owned or {}) <= children, 'owned process left the Gateway tree during PSS sampling')
        identities = {pid: table[pid][1] for pid in children | {tree.gateway_pid}}
        check(all(table[pid][1] == row[1] for pid, row in (owned or {}).items()),
              'owned process identity changed during PSS sampling')
        gateway_pss = pss_kib(tree.gateway_pid)
        tree_pss = gateway_pss + sum(pss_kib(pid) for pid in children)
        after = process_table()
        check(descendants(after, tree.gateway_pid) == children
              and all(pid in after and after[pid][1] == start for pid, start in identities.items()),
              'Gateway process tree changed during PSS sampling')
        values.append({'gateway_kib': gateway_pss, 'managed_tree_kib': tree_pss,
                       'descendant_pids': sorted(children),
                       'provider_pids': sorted(pid for pid, row in sidecars.items() if not is_stdio_guardian(row)),
                       'guardian_pids': sorted(pid for pid, row in sidecars.items() if is_stdio_guardian(row)),
                       'stdio_pids': sorted(fixtures)})
        await asyncio.sleep(0.5)
    return {'samples': values, 'median': {key: statistics.median(entry[key] for entry in values)
            for key in ('gateway_kib', 'managed_tree_kib')}}


async def status(owner, expected):
    state = await owner.result('mcp_config.provider_status')
    check(state['state'] == expected, ('provider status', expected, state))
    return state


async def start(owner, provider):
    state = await owner.result('mcp_config.provider_start')
    check(state['state'] == 'ready' and state['actual_revision'] == provider.parent.name
          and not state['error'], ('provider start', state))
    return state


async def patch(owner, policy):
    result = await owner.result('config.patch', {'path': 'mcp_provider', 'patch': policy})
    check(result['reload_impact']['kind'] == 'live', ('provider policy live apply', result))
    return result


async def wait_publication(client):
    async with asyncio.timeout(15):
        while ECHO not in await client.tools():
            await asyncio.sleep(0.2)


async def model_demand(port, requests):
    markers = ('qa-mcp-first-demand-a', 'qa-mcp-first-demand-b')
    await asyncio.gather(*(agent_demand(port, marker) for marker in markers))
    verify_model_tools(requests, markers)
    return len(markers)


async def verify_echo(mcp, marker, *, name=ECHO):
    result = await mcp.invoke(name, {'marker': marker})
    text = tool_text(result)
    check(not result.get('isError') and LABEL in text and marker in text, ('echo', result))
    return result


async def verify_consumers(mcp, root):
    resources = await mcp.invoke(RESOURCE_LIST, {'server': SERVER_ID})
    prompts = await mcp.invoke(PROMPT_LIST, {'server': SERVER_ID})
    check(not resources.get('isError') and not prompts.get('isError'), (resources, prompts))
    resource_id, = [entry['uri'] for entry in tool_json(resources)['resources']
                    if entry['server'] == SERVER_ID and entry['name'] == 'QA provider resource']
    prompt_id, = [entry['name'] for entry in tool_json(prompts)['prompts']
                  if entry['server'] == SERVER_ID and entry['name'].endswith(':' + PROMPT_NAME)]
    resource = await mcp.invoke(RESOURCE_READ, {'uri': resource_id})
    prompt = await mcp.invoke(PROMPT_GET, {'name': prompt_id, 'arguments': {'message': 'consumer'}})
    check(not resource.get('isError') and RESOURCE_TEXT in tool_text(resource), resource)
    check(not prompt.get('isError') and PROMPT_PREFIX + 'consumer' in tool_text(prompt), prompt)
    methods = {item['method'] for item in read_traffic(root)}
    check({'tools/call', 'resources/read', 'prompts/get'} <= methods, methods)
    report('tool_resource_prompt', methods=sorted(methods))


async def verify_catalog_update(mcp, root):
    updated_tool = f'{SERVER_ID}__{CATALOG_TOOL}'
    check(updated_tool not in await mcp.tools(), 'update tool was visible in the initial revision')
    with mcp.events() as events:
        await verify_echo(mcp, CATALOG_MARKER)
        (root / 'catalog-ack').touch(exist_ok=False)
        await asyncio.to_thread(wait_list_changed, events)
    check(updated_tool in await mcp.tools(), 'resource update did not publish the new tool')
    resources = tool_json(await mcp.invoke(RESOURCE_LIST, {'server': SERVER_ID}))['resources']
    prompts = tool_json(await mcp.invoke(PROMPT_LIST, {'server': SERVER_ID}))['prompts']
    check(any(item['uri'].endswith(CATALOG_RESOURCE) for item in resources), 'new resource was not published')
    check(any(item['name'].endswith(CATALOG_PROMPT) for item in prompts), 'new prompt was not published')
    report('catalog_update', facets=['tools', 'resources', 'prompts'], sse_list_changed=True)


async def verify_sampling(mcp, model_requests):
    result = await mcp.invoke(ECHO, {'marker': SAMPLING_MARKER})
    check(not result.get('isError') and 'mock turn' in tool_text(result), ('Sampling reply', result))
    bodies = [json.loads(line)['body'] for line in model_requests.read_text().splitlines()]
    matching = [body for body in bodies if SAMPLING_MARKER in json.dumps(body.get('messages', []))]
    check(len(matching) == 1, ('Sampling Model requests', len(matching)))
    body, = matching
    check(body.get('max_tokens') == 4096 and not body.get('tools'),
          ('Sampling authority', body.get('max_tokens'), body.get('tools')))
    report('sampling_callback', model_calls=len(matching), max_tokens=body['max_tokens'])


async def deny_dispatch(mcp, root, phase):
    marker = f'{phase}-must-not-dispatch'
    check(ECHO not in await mcp.tools(), ('retired tool still listed', phase))
    response, _, body = await mcp.call('tools/call', {'name': ECHO, 'arguments': {'marker': marker}})
    check(response == 200 and isinstance(body, dict)
          and ('error' in body or body.get('result', {}).get('isError')), (phase, response, body))
    check(not tool_dispatches(root, marker), ('unexpected dispatch', phase))


async def verify_live_expose(owner, mcp, root):
    with mcp.events() as events:
        result = await owner.result('config.patch', {
            'path': 'mcp_server', 'patch': {'expose': [name for name in EXPOSE if name != ECHO]},
        })
        check('mcp_server.expose' in result['live_applied'], ('live whitelist receipt', result))
        await asyncio.to_thread(wait_list_changed, events)
    await deny_dispatch(mcp, root, 'live-expose')
    with mcp.events() as events:
        exposed = [*EXPOSE, 'agent_delete']
        result = await owner.result('config.patch', {'path': 'mcp_server', 'patch': {'expose': exposed}})
        check('mcp_server.expose' in result['live_applied'], ('live whitelist restoration', result))
        await asyncio.to_thread(wait_list_changed, events)
    await verify_echo(mcp, 'live-expose-restored')
    check('agent_delete' in await mcp.tools(), 'approval fixture tool is missing from the live whitelist')
    check(not (await owner.result('exec.approvals.pending'))['pending'], 'unexpected pending approval')
    call = asyncio.create_task(mcp.invoke('agent_delete', {'agent_id': 'qa-no-such-agent'}))
    try:
        async with asyncio.timeout(8):
            while not (pending := (await owner.result('exec.approvals.pending'))['pending']):
                check(not call.done(), 'confirmation-gated call completed without an approval')
                await asyncio.sleep(0.1)
        check(len(pending) == 1 and not call.done(), ('approval state', pending, call.done()))
        resolved = await owner.result('exec.approval.resolve', {'id': pending[0]['record']['id'], 'decision': 'deny'})
        check(resolved.get('ok'), ('approval resolution', resolved))
        denied = await call
        check(denied.get('isError') and '(Denied)' in tool_text(denied), ('approval denial', denied))
    finally:
        if not call.done():
            call.cancel()
            await asyncio.gather(call, return_exceptions=True)
    report('live_expose', denied_without_dispatch=True, restored=True, sse_list_changed=True)
    report('approval_denied', rejected=True)


async def deny_controls(owner, port):
    principal = await owner.result('users.create', {'display_name': 'QA MCP Member', 'role': 'member'})
    ticket = await owner.result('gateway.ticket.create', {'user_id': principal['user']['user_id']})
    async with connected(HOST, port, {'client_type': 'panel', 'bootstrap_ticket': ticket['ticket'],
                                    'device_id': 'mcp-provider-qa-member', 'device_name': 'QA MCP Member'}) as member:
        for method in ('provider_status', 'provider_start', 'provider_stop'):
            reply = await member.call(f'mcp_config.{method}')
            error = reply.get('error', {})
            check(error.get('code') == -32000 and 'operator privileges' in error.get('message', '')
                  and 'result' not in reply, ('member control', method, reply))


async def crash_while_inflight(tree, client, identities):
    provider_paths = {provider_process_path(path) for path in tree.paths}
    providers_in_generation = [(pid, row) for pid, row in identities.items()
                               if row[2] in provider_paths and not is_stdio_guardian(row)]
    check(len(providers_in_generation) == 1, ('expected one Provider leader', providers_in_generation))
    provider_pid, identity = providers_in_generation[0]
    hold = tree.root / 'hold'
    hold.touch()
    call = asyncio.create_task(client.invoke(ECHO, {'marker': 'hold-for-provider-exit'}))
    try:
        dispatches = await eventually(lambda: tool_dispatches(tree.root, 'hold-for-provider-exit'),
                                      'fixture did not receive the held call', 8)
        check(len(dispatches) == 1 and not call.done(), ('held call state', dispatches, call.done()))
        check(process_table().get(provider_pid) == identity and os.getpgid(provider_pid) == provider_pid,
              ('Provider lost its exact process group', provider_pid))
        os.killpg(provider_pid, signal.SIGKILL)
        result = await call
        check(result.get('isError') and 'outcome unknown' in tool_text(result).lower(),
              ('post-dispatch outcome', result))
        await eventually(lambda: tree.settled(identities), 'crashed generation or stdio child survived')
        observed = tool_dispatches(tree.root, 'hold-for-provider-exit')
        check(observed == dispatches, ('held tool was dispatched again', observed))
        report('inflight_crash', provider_pid=provider_pid, retired_pids=sorted(identities),
               dispatches=len(observed), outcome='unknown')
    finally:
        hold.unlink(missing_ok=True)
        if not call.done():
            call.cancel()
            await asyncio.gather(call, return_exceptions=True)


async def stop(owner, client, tree, identities):
    stopped = await owner.result('mcp_config.provider_stop')
    check(stopped['state'] == 'stopped' and stopped['enabled'] and not stopped['error'], stopped)
    await eventually(lambda: tree.settled(identities), 'stopped generation or stdio child survived')
    await deny_dispatch(client, tree.root, 'stopped')
    check(tree.cold(), 'stopped demand reactivated provider')
    report('stopped', retired_pids=sorted(identities), provider_pids=[], stdio_pids=[])


def policy_on_disk(root):
    with (root / 'home/.aleph/config.toml').open('rb') as stream:
        return tomllib.load(stream)


async def run_feature(root, server, provider, replacement, measure, model_port, requests):
    port = free_port()
    configure(root, port, provider, model_port=model_port)
    pss = {}
    paths = [path for path in (provider, replacement) if path]
    async with gateway(root, server, port, 'gateway.log') as pid:
        tree = Tree(root, pid, paths)
        async with connected(HOST, port, {'client_type': 'cli'}) as owner:
            cold = await status(owner, 'cold')
            check(cold['enabled'] and cold['actual_revision'] is None, cold)
            inventory = await owner.result('mcp_config.list')
            check(any(entry['id'] == SERVER_ID for entry in inventory['servers']), inventory)
            await owner.result('mcp_config.get', {'id': SERVER_ID})
            await owner.result('mcp.list')
            config = policy_on_disk(root)
            check(SERVER_ID not in config.get('unified_tools', {}).get('mcp', {}),
                  'legacy definition remained in config.toml after migration')
            await deny_controls(owner, port)
            client = await Mcp(port).open()
            await client.result('ping')
            await asyncio.sleep(0.5)
            check(tree.cold() and not read_traffic(root), 'passive reads or member controls activated MCP')
            report('passive_boot', gateway_pid=pid, provider_pids=[], stdio_pids=[], migrated_id=SERVER_ID)
            if measure:
                pss['cold'] = await sample(tree)

            with client.events() as events:
                check(tree.cold() and not read_traffic(root), 'passive SSE subscription activated MCP')
                await agent_demand(port, 'qa-mcp-plan-remains-cold', exec_tier='plan')
                check(tree.cold() and not read_traffic(root), 'Plan turn activated an unclassified MCP server')
                report('plan_remains_cold', gateway_pid=pid, provider_pids=[], stdio_pids=[])
                snapshots = await model_demand(port, requests)
                await asyncio.to_thread(wait_list_changed, events)
            published = await client.tools()
            check(ECHO in published and published <= set(EXPOSE), ('inbound SSE resync or exposure', published))
            identities = await eventually(lambda: tree.owned(provider), 'expected one Provider and one owned stdio child')
            ready = await status(owner, 'ready')
            check(ready['actual_revision'] == provider.parent.name, ready)
            init = [event for event in read_traffic(root) if event['method'] == 'initialize']
            check(len(init) == 1, ('concurrent demand created duplicate bindings', init))
            report('concurrent_eligible_demand', owned_pids=sorted(identities), initializations=len(init),
                   revision=ready['actual_revision'], first_model_snapshots=snapshots, sse_list_changed=True)
            await verify_echo(client, 'tool-consumer')
            await verify_consumers(client, root)
            if measure:
                pss['active'] = await sample(tree, identities)
            await stop(owner, client, tree, identities)
            if measure:
                pss['stopped'] = await sample(tree)

            await start(owner, provider)
            running = await eventually(lambda: tree.owned(provider), 'explicit start after stop did not launch')
            await verify_echo(client, 'after-explicit-start')
            report('explicit_start', owned_pids=sorted(running), revision=provider.parent.name)
            await verify_sampling(client, requests)
            await verify_catalog_update(client, root)
            await verify_live_expose(owner, client, root)
            await crash_while_inflight(tree, client, running)

            await start(owner, provider)
            recovered = await eventually(lambda: tree.owned(provider), 'explicit start did not recover Provider')
            check(exited(running, process_table()), ('retired generation returned', running))
            await verify_echo(client, 'after-crash-recovery')
            check(len(tool_dispatches(root, 'hold-for-provider-exit')) == 1,
                  'held operation was replayed into the recovered generation')
            report('crash_recovery', owned_pids=sorted(recovered), revision=provider.parent.name)
            if replacement:
                await patch(owner, {'provider_revision': replacement.parent.name})
                check(exited(recovered, process_table()), ('incumbent generation survived replacement', recovered))
                check((await status(owner, 'ready'))['actual_revision'] == replacement.parent.name,
                      'replacement status failed to settle')
                await wait_publication(client)
                changed = await eventually(lambda: tree.owned(replacement), 'replacement did not own a fresh child')
                await verify_echo(client, 'after-replacement')
                report('replacement', owned_pids=sorted(changed), retired_pids=sorted(recovered),
                       revision=replacement.parent.name)
                recovered = changed
            await patch(owner, {'enabled': False})
            check(not (await status(owner, 'disabled'))['enabled'], 'disabled status is still enabled')
            await eventually(lambda: tree.settled(recovered), 'disabled generation or stdio child survived')
            await deny_dispatch(client, root, 'disabled')
            check(policy_on_disk(root)['mcp_provider']['enabled'] is False, 'disable was not persisted')
            await client.close()
    async with gateway(root, server, port, 'gateway-restart.log') as pid:
        tree = Tree(root, pid, paths)
        async with connected(HOST, port, {'client_type': 'cli'}) as owner:
            disabled = await status(owner, 'disabled')
            refused = await owner.result('mcp_config.provider_start')
            check(not disabled['enabled'] and refused['state'] == 'disabled' and refused['error'], refused)
            client = await Mcp(port).open()
            await deny_dispatch(client, root, 'restart-disabled')
            await client.close()
            await asyncio.sleep(0.5)
            check(tree.cold(), 'disabled restart started a Provider or stdio child')
            report('persisted_disable', gateway_pid=pid, provider_pids=[], stdio_pids=[])
    return pss


async def run_base(root, server, model_port, requests):
    port = free_port()
    empty_root = root / 'unconfigured'
    configure(empty_root, port, None, model_port=model_port)
    async with gateway(empty_root, server, port, 'gateway.log') as pid:
        tree = Tree(empty_root, pid)
        async with connected(HOST, port, {'client_type': 'cli'}) as owner:
            client = await Mcp(port).open()
            await client.result('ping')
            await owner.result('mcp_config.list')
            await owner.result('mcp.list')
            cold = await sample(tree)
            await client.close()

    port = free_port()
    configure(root, port, None, model_port=model_port, outbound_fixture=True)
    async with gateway(root, server, port, 'gateway.log') as pid:
        tree = Tree(root, pid)
        async with connected(HOST, port, {'client_type': 'cli'}) as owner:
            client = await Mcp(port).open()
            await client.result('ping')
            inventory = await owner.result('mcp_config.list')
            check(any(entry['id'] == SERVER_ID for entry in inventory['servers']), inventory)
            await owner.result('mcp_config.get', {'id': SERVER_ID})
            await owner.result('mcp.list')
            identities = await eventually(lambda: tree.owned(None), 'base boot did not launch the same stdio fixture')
            await wait_publication(client)
            configured_boot = await sample(tree, identities)
            await agent_demand(port, 'qa-mcp-plan-remains-cold', exec_tier='plan')
            await model_demand(port, requests)
            await verify_echo(client, 'tool-consumer')
            await verify_consumers(client, root)
            active = await sample(tree, identities)
            await owner.result('mcp_config.delete', {'id': SERVER_ID})
            await eventually(lambda: tree.settled(identities), 'base fixture process survived deletion')
            await deny_dispatch(client, root, 'base-stopped')
            stopped = await sample(tree)
            await client.close()
            return {'cold': cold, 'configured_boot': configured_boot, 'active': active, 'stopped': stopped}


async def plant_plugin(root):
    scripts = HERE.parent / 'plugins'
    installed = root / 'home/.aleph/plugins/installed'
    factory = await asyncio.create_subprocess_exec(
        sys.executable, '-B', str(scripts / 'plant_scope.py'), str(installed),
        str(HERE / 'fixture.py'),
    )
    check(await factory.wait() == 0, 'failed to plant the MCP plugin')
    declaration = installed / 'qa-scope/.mcp.json'
    definition = fixture_config(root)
    declaration.write_text(json.dumps({'mcpServers': {'mock': {
        'command': definition['command'], 'args': definition['args'],
    }}}))


async def run_plugin(root, server, provider):
    port = free_port()
    configure(root, port, provider, outbound_fixture=False)
    await plant_plugin(root)
    scripts = HERE.parent / 'plugins'
    async with gateway(root, server, port, 'gateway.log') as pid:
        with (root / 'scope.log').open('wb') as log:
            driver = await asyncio.create_subprocess_exec(
                sys.executable, '-B', str(scripts / 'drive_scope.py'), f'ws://{HOST}:{port}/ws',
                cwd=root, stdout=log, stderr=log,
            )
            try:
                async with asyncio.timeout(150):
                    check(await driver.wait() == 0, f'plugin scope journey failed; see {log.name}')
            finally:
                if driver.returncode is None:
                    driver.kill()
                    await driver.wait()
        tree = Tree(root, pid, [provider])
        identities = await eventually(lambda: tree.owned(provider), 'remounted plugin did not own its stdio')
        initializations = [row for row in read_traffic(root) if row['method'] == 'initialize']
        check(len(initializations) == 3, ('plugin mount and remount handshakes', initializations))
    await eventually(lambda: tree.settled(identities), 'plugin processes survived Gateway shutdown')
    report('plugin_scope', initializations=len(initializations), reaped_pids=sorted(identities))


def read_list_changes(events, frames, path):
    try:
        with path.open('wb') as trace:
            while line := events.readline():
                if line.startswith(b'data:'):
                    trace.write(line)
                    trace.flush()
                    frame = json.loads(line.partition(b':')[2])
                    if frame.get('method') == 'notifications/tools/list_changed':
                        check(frame.get('jsonrpc') == '2.0' and 'id' not in frame, frame)
                        frames.put(frame)
        frames.put(EOFError('MCP SSE closed'))
    except (AssertionError, OSError, ValueError) as error:
        frames.put(error)


def expect_list_changes(frames, phase, expected):
    receipts = []
    try:
        if expected:
            receipts.append(frames.get(timeout=12))
    except Empty as error:
        raise AssertionError((phase, 'tools/list_changed timeout', expected)) from error
    deadline = time.monotonic() + 0.3
    while (remaining := deadline - time.monotonic()) > 0:
        try:
            receipts.append(frames.get(timeout=remaining))
        except Empty:
            break
    check(len(receipts) == expected and all(isinstance(frame, dict) for frame in receipts),
          (phase, 'tools/list_changed count', expected, receipts))
    return len(receipts)


async def plugin_tool_catalog(owner):
    catalog = await owner.result('tools.catalog', {'source': f'mcp:{PLUGIN_SERVER}'})
    return {tool['name'] for group in catalog['groups'] for tool in group['tools']}


def plugin_initializations(root):
    return [row['pid'] for row in read_traffic(root) if row['method'] == 'initialize']


def check_harness_echo(requests, marker):
    for line in requests.read_text().splitlines():
        messages = json.loads(line)['body'].get('messages', [])
        blocks = [block for message in messages if isinstance(message.get('content'), list)
                  for block in message['content']]
        for block in blocks:
            if (block.get('type') == 'tool_use' and block.get('name') == PLUGIN_ECHO
                    and block.get('input') == {'marker': marker}):
                for result in blocks:
                    if result.get('type') == 'tool_result' and result.get('tool_use_id') == block['id']:
                        text = json.dumps(result.get('content'))
                        check(not result.get('is_error') and marker in text and LABEL in text, result)
                        return result
    raise AssertionError(('missing Harness tool_result in model requests', marker))


async def plugin_tool_round_trip(root, port, provider, model_port):
    harness_marker, mcp_marker = 'qa-cross-harness', 'qa-cross-mcp'
    denied_marker, restored_marker = 'qa-cross-withdrawn', 'qa-cross-restored'
    spec = root / 'tool-spec.json'
    spec.write_text(json.dumps([{'name': PLUGIN_ECHO, 'input': {'marker': harness_marker}}, None]))

    async with connected(HOST, port, {'client_type': 'cli'}) as owner:
        inventory = await owner.result('plugins.list')
        plugin, = [row for row in inventory['plugins'] if row['selector'] == PLUGIN_SELECTOR]
        check(plugin['status'] == 'loaded' and plugin['mcp_servers_count'] == 1, plugin)
        await status(owner, 'cold')
        client = await Mcp(port).open()

        async def snapshot(phase, requests, marker, *, visible, notices, initializations):
            offered = first_model_tools(requests, marker)
            listed = await client.tools()
            catalog = await plugin_tool_catalog(owner)
            pids = plugin_initializations(root)
            report('plugin_tool_surface', phase=phase, source=PLUGIN_SERVER, tool=PLUGIN_ECHO,
                   catalog_tools=sorted(catalog), first_model_tools=sorted(offered),
                   mcp_tools=sorted(listed), notices=notices, stdio_initializations=pids)
            expected_mcp = set(PLUGIN_EXPOSE) if visible else {'agent_list'}
            check((PLUGIN_ECHO in offered) == visible and listed == expected_mcp
                  and catalog == ({PLUGIN_ECHO} if visible else set())
                  and len(pids) == initializations, phase)
            return pids

        def dispatch(marker, pid, result):
            calls = tool_dispatches(root, marker)
            report('plugin_tool_dispatch', marker=marker, dispatches=calls, result=result)
            check([row['pid'] for row in calls] == ([pid] if pid is not None else []), (marker, calls))

        subscribed = False
        try:
            frames = Queue()
            with client.events(timeout=120) as events:
                subscribed = True
                reader = Thread(target=read_list_changes, args=(events, frames, root / 'sse.log'), daemon=True)
                reader.start()
                try:
                    async with local_model(root, port=model_port) as (_, requests):
                        await agent_demand(port, 'qa-cross-cold', exec_tier='plan')
                        offered = first_model_tools(requests, 'qa-cross-cold')
                    catalog = await plugin_tool_catalog(owner)
                    pids = plugin_initializations(root)
                    quiet = await asyncio.to_thread(expect_list_changes, frames, 'cold subscription', 0)
                    report('plugin_tool_cold', catalog_tools=sorted(catalog), first_model_tools=sorted(offered),
                           notices=quiet, stdio_initializations=pids)
                    check(PLUGIN_ECHO not in offered and not catalog and not read_traffic(root), 'cold plugin warmed')
                    await status(owner, 'cold')
                    # The first allowlisted tools/list is an explicit discovery request.
                    initial_list = await client.tools()
                    report('plugin_tool_first_mcp_list', mcp_tools=sorted(initial_list),
                           expected_mcp_tools=sorted(PLUGIN_EXPOSE))
                    check(initial_list == set(PLUGIN_EXPOSE), ('first MCP list after cold demand', initial_list))
                    notices = await asyncio.to_thread(expect_list_changes, frames, 'discovered', 1)
                    async with local_model(root, port=model_port, tool_spec=spec) as (_, requests):
                        await agent_demand(port, harness_marker)
                        first_pid, = await snapshot('discovered', requests, harness_marker, visible=True,
                                                    notices=notices, initializations=1)
                        dispatch(harness_marker, first_pid, check_harness_echo(requests, harness_marker))
                    dispatch(mcp_marker, first_pid, await verify_echo(client, mcp_marker, name=PLUGIN_ECHO))

                    disabled = await owner.result('plugins.disable', {'selector': PLUGIN_SELECTOR})
                    check(disabled.get('ok'), disabled)
                    notices = await asyncio.to_thread(expect_list_changes, frames, 'disabled', 1)
                    async with local_model(root, port=model_port) as (_, requests):
                        await agent_demand(port, 'qa-cross-disabled')
                        await snapshot('disabled', requests, 'qa-cross-disabled', visible=False,
                                       notices=notices, initializations=1)
                        status_code, _, denied = await client.call('tools/call', {
                            'name': PLUGIN_ECHO, 'arguments': {'marker': denied_marker},
                        })
                        check(status_code == 200 and ('error' in denied or denied.get('result', {}).get('isError')),
                              ('withdrawn tool', status_code, denied))
                        dispatch(denied_marker, None, denied)
                        enabled = await owner.result('plugins.enable', {'selector': PLUGIN_SELECTOR})
                        check(enabled.get('ok'), enabled)
                        quiet = await asyncio.to_thread(expect_list_changes, frames, 'cold remount', 0)
                        remount_pids = plugin_initializations(root)
                        check(not await plugin_tool_catalog(owner) and remount_pids == [first_pid],
                              ('remount must stay cold', remount_pids))
                        report('plugin_tool_cold_remount', notices=quiet, stdio_initializations=remount_pids)
                        await start(owner, provider)
                        notices = await asyncio.to_thread(expect_list_changes, frames, 'restored', 1)
                        await agent_demand(port, 'qa-cross-recovered')
                        _, restored_pid = await snapshot('restored', requests, 'qa-cross-recovered', visible=True,
                                                         notices=notices, initializations=2)
                        check(first_pid != restored_pid, ('stdio instance reused', first_pid, restored_pid))
                        dispatch(restored_marker, restored_pid,
                                       await verify_echo(client, restored_marker, name=PLUGIN_ECHO))
                    await asyncio.to_thread(expect_list_changes, frames, 'steady state', 0)
                    check([row['marker'] for row in read_traffic(root) if row['method'] == 'tools/call']
                          == [harness_marker, mcp_marker, restored_marker], 'unexpected stdio dispatch sequence')
                    return first_pid, restored_pid
                finally:
                    await client.close()
                    await asyncio.to_thread(reader.join, 3)
        finally:
            if not subscribed:
                await client.close()


async def run_plugin_cross_interface(root, server, provider):
    port = free_port()
    model_port = free_port()
    configure(root, port, provider, model_port=model_port, outbound_fixture=False, expose=PLUGIN_EXPOSE)
    await plant_plugin(root)
    async with gateway(root, server, port, 'gateway.log') as pid:
        retired, restored = await plugin_tool_round_trip(root, port, provider, model_port)
        tree = Tree(root, pid, [provider])
        identities = await eventually(lambda: tree.owned(provider), 'restored plugin did not own its stdio')
        check(restored in identities and retired not in fixture_processes(process_table(), root),
              ('retired or restored stdio process', retired, restored, identities))
    await eventually(lambda: tree.settled(identities), 'cross-interface plugin survived Gateway shutdown')
    report('plugin_tool_reaped', retired_stdio=retired, reaped_pids=sorted(identities))


async def run_memory(root, server, provider):
    marker = 'qa-memory-mcp-retrieve'
    port = free_port()
    root.mkdir()
    async with local_model(root) as (model_port, _):
        configure(root, port, provider, model_port=model_port, outbound_fixture=False, memory=True)
        plugin = root / 'home/.aleph/plugins/installed/qa-memory-mcp'
        plugin.mkdir(parents=True)
        (plugin / 'aleph.plugin.toml').write_text('''[plugin]
id = "qa-memory-mcp"
name = "qa-memory-mcp"
kind = "mcp"

[memory]
hooks = ["on_retrieve"]
priority = 50
''')
        definition = fixture_config(root)
        (plugin / '.mcp.json').write_text(json.dumps({'mcpServers': {'mock': {
            'command': definition['command'], 'args': [*definition['args'], '--memory'],
        }}}))
        async with gateway(root, server, port, 'gateway.log') as pid:
            tree = Tree(root, pid, [provider] if provider else [])
            await agent_demand(port, marker)
            binding = [row for row in read_traffic(root) if row['method'] == 'tools/call'
                       and marker in (row['marker'] or '')]
            check(len(binding) == 1, ('Memory retrieval did not dispatch through its MCP binding', binding))
            identities = await eventually(lambda: tree.owned(provider), 'Memory binding process was not owned')
            check(binding[0]['pid'] in identities, ('Memory hook used an unexpected process', binding))
        await eventually(lambda: tree.settled(identities), 'Memory hook processes survived Gateway shutdown')
    report('memory_extension_consumer', calls=len(binding), reaped_pids=sorted(identities))


async def run_project_scope(root, server, provider):
    from plant_visibility import plant

    port = free_port()
    root.mkdir()
    project = root / 'project'
    async with local_model(root) as (model_port, requests):
        configure(root, port, provider, model_port=model_port, outbound_fixture=False)
        definition = fixture_config(root)
        for directory, scope in [(project / '.aleph/plugins', 'project'),
                                 (root / 'home/.aleph/plugins/installed', 'global')]:
            plugin = plant(directory, scope, HERE / 'fixture.py')
            (plugin / '.mcp.json').write_text(json.dumps({'mcpServers': {'vis': {
                'command': definition['command'], 'args': definition['args'],
            }}}))

        instance = hashlib.sha256(b'aleph/plugin-instance/v1\0')
        for part in (os.fsencode(project.resolve(strict=True)), b'qa-vis'):
            instance.update(len(part).to_bytes(8, 'little'))
            instance.update(part)
        state = root / 'home/.aleph/data/plugins.toml'
        state.parent.mkdir()
        with state.open('x', encoding='utf-8') as file:
            file.write('[trust]\nenforce = true\n[entries.qa-vis]\ntrusted = true\n'
                       f'[instances."p:{instance.hexdigest()}"]\ntrusted = true\n')

        async with (gateway(root, server, port, 'gateway-register.log'),
                    connected(HOST, port, {'client_type': 'cli'}) as owner):
            registered = await owner.result('projects.add', {'path': str(project), 'name': 'qa-vis'})
            check(Path(registered['project']['workspace_path']).resolve() == project.resolve(), registered)

        async with gateway(root, server, port, 'gateway.log') as pid:
            tree = Tree(root, pid, [provider] if provider else [])
            async with connected(HOST, port, {'client_type': 'cli'}) as owner:
                inventory = await owner.result('plugins.list')
                selectors = {row['scope_kind']: row['selector'] for row in inventory['plugins']
                             if row['name'] == 'qa-vis' and row['status'] == 'loaded'}
                check(set(selectors) == {'project', 'global'}, ('exact project and global instances', selectors))
                server_id = f'plugin:p_{selectors["project"].removeprefix("p:")}_qa-vis/vis'
                server_hash = hashlib.sha256(b'mcp-server\0' + server_id.encode()).hexdigest()[:30]
                tool_hash = hashlib.sha256(b'mcp-tool\0qa_echo').hexdigest()[:32]
                global_tool, project_tool = 'plugin_qa-vis_vis__qa_echo', f'p_{server_hash}{tool_hash}'
                known = {global_tool, project_tool}
                for marker, scope, expected in [('inside', project, {project_tool}),
                                                ('outside', None, {global_tool})]:
                    marker = 'qa-mcp-scope-' + marker
                    await agent_demand(port, marker, project_root=scope)
                    observed = first_model_tools(requests, marker) & known
                    check(observed == expected, (marker, observed, expected))
                _, sidecars, fixtures = tree.snapshot()
                check(len(fixtures) == 2, ('expected separate project and global stdio', fixtures))
                await owner.result('plugins.disable', {'selector': selectors['project']})
                marker = 'qa-mcp-scope-disabled'
                await agent_demand(port, marker, project_root=project)
                check(not (first_model_tools(requests, marker) & known), 'disabled project exposed a sibling MCP tool')
        await eventually(lambda: tree.settled(sidecars | fixtures), 'project fixture processes survived shutdown')
    report('project_scope', isolated_first_snapshots=2, disabled_project_has_no_tool=True)


async def clean_orphans(trees):
    async with asyncio.timeout(5):
        while True:
            table = process_table()
            remaining = {}
            for root, paths in trees:
                remaining.update(providers(table, paths) | fixture_processes(table, root))
            if not remaining:
                return
            for pid, row in remaining.items():
                # Install paths and argv still identify our processes after reparenting.
                with suppress(ProcessLookupError, AssertionError):
                    kill_execution(pid, row)
            await asyncio.sleep(0.1)


async def run(args, root):
    trees = []
    try:
        feature = root / 'feature'
        install = feature / 'install'
        server = stage_gateway(args.gateway, install)
        provider_root = install / 'aleph-providers/mcp'
        provider = stage_provider(args.provider, provider_root)
        replacement = stage_provider(args.replacement_provider, provider_root) if args.replacement_provider else None
        (provider_root / 'default-revision').write_text(provider.parent.name + '\n')
        trees.append((feature, {str(path) for path in (provider, replacement) if path}))
        if args.base_gateway and digest(executable(args.base_gateway)) == digest(server):
            raise ValueError('--base-gateway must differ from the feature Gateway')
        report('artifacts', gateway_sha256=digest(server), provider_sha256=digest(provider),
               provider_revision=provider.parent.name, root=str(root))
        async with local_model(feature) as (model_port, requests):
            feature_pss = await run_feature(feature, server, provider, replacement, bool(args.base_gateway),
                                            model_port, requests)
        if args.base_gateway:
            base = root / 'base'
            baseline = stage_gateway(args.base_gateway, base / 'install')
            trees.append((base, set()))
            async with local_model(base) as (model_port, requests):
                base_pss = await run_base(base, baseline, model_port, requests)
            delta = {phase: {key: value - base_pss[phase]['median'][key]
                             for key, value in measurement['median'].items()}
                     for phase, measurement in feature_pss.items()}
            configured_boot_delta = {key: value - base_pss['configured_boot']['median'][key]
                                     for key, value in feature_pss['cold']['median'].items()}
            report('pss_comparison', base_gateway_sha256=digest(baseline), base=base_pss,
                   feature=feature_pss, delta_kib=delta, configured_boot_delta_kib=configured_boot_delta,
                   samples_per_phase=PSS_SAMPLES)
        plugin = root / 'plugin'
        trees.append((plugin, {str(provider)}))
        await run_plugin(plugin, server, provider)
        cross_interface = root / 'plugin-cross-interface'
        trees.append((cross_interface, {str(provider)}))
        await run_plugin_cross_interface(cross_interface, server, provider)
        memory = root / 'memory'
        trees.append((memory, {str(provider)}))
        await run_memory(memory, server, provider)
        project = root / 'project'
        trees.append((project, {str(provider)}))
        await run_project_scope(project, server, provider)
    finally:
        await clean_orphans(trees)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--gateway', required=True, type=Path, help='built feature aleph-server')
    parser.add_argument('--provider', required=True, type=Path,
                        help='staged aleph-mcp-provider with its adjacent manifest.json')
    parser.add_argument('--replacement-provider', type=Path,
                        help='optional second staged Provider with a distinct revision')
    parser.add_argument('--base-gateway', type=Path, help='optional pre-cutover release for Linux PSS comparison')
    parser.add_argument('--work-dir', type=Path, default=Path.home() / '.cache',
                        help='parent for disposable directories, subject to Provider trust checks')
    parser.add_argument('--keep', action='store_true', help='retain successful run logs and isolated HOME')
    args = parser.parse_args()
    if platform.system() != 'Linux' or not hasattr(os, 'pidfd_open') or not hasattr(signal, 'pidfd_send_signal'):
        parser.error('requires Linux procfs and pidfd for verified process identity')
    if shutil.which('bwrap') is None:
        parser.error('requires bubblewrap to isolate installed account state')
    args.work_dir.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix='aleph-mcp-provider-qa-', dir=args.work_dir.resolve()))
    try:
        asyncio.run(run(args, root))
    except BaseException:
        print(f'QA failed; inspect {root}', file=sys.stderr)
        raise
    else:
        if args.keep:
            print(f'QA evidence retained at {root}', file=sys.stderr)
        else:
            shutil.rmtree(root)


if __name__ == '__main__':
    main()
