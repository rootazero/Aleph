#!/usr/bin/env python3
# /// script
# requires-python = ">=3.11"
# dependencies = ["websockets>=15"]
# ///
"""Drive an isolated server with its installed sandbox provider over Desktop IPC and paired WSS."""
import argparse
import asyncio
from contextlib import asynccontextmanager, closing
import json
from pathlib import Path
import re
import socket
import ssl
import sqlite3
import subprocess
import sys
import tempfile
import time

from measure import trial

QA = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(QA))
DIRECTORY = 'sessions.directory'
PROJECT_A = ('QA-LAYER-ROOT', 'QA-LAYER-A')
PROJECT_B = ('QA-LAYER-B',)
ALL_LAYERS = {*PROJECT_A, *PROJECT_B, 'QA-LAYER-SIBLING'}


def absolute_paths(value):
    if isinstance(value, dict):
        return absolute_paths([*value.keys(), *value.values()])
    if isinstance(value, list):
        return [hit for item in value for hit in absolute_paths(item)]
    if not isinstance(value, str):
        return []
    return re.findall(r'''(?<![\w/])(?:/[\w.]|[a-zA-Z]:[\\/]|\\\\)[^'"\n]*''', value)


def unsupported(reply):
    return reply.get('error', {}).get('code') == -32601


def elapsed(started):
    return round(1000 * (time.monotonic() - started), 3)


def events(request, calls, answer):
    frames = [('message_start', {'message': {
        'id': f'msg_{time.monotonic_ns()}', 'type': 'message', 'role': 'assistant',
        'model': request['model'], 'content': [], 'stop_reason': None, 'stop_sequence': None,
        'usage': {'input_tokens': 100, 'output_tokens': 0}}})]
    for index, (key, name, args) in enumerate(calls or [(None, None, None)]):
        block = {'type': 'tool_use', 'id': key, 'name': name, 'input': {}} if name else {'type': 'text', 'text': ''}
        delta = ({'type': 'input_json_delta', 'partial_json': json.dumps(args)} if name
                 else {'type': 'text_delta', 'text': answer})
        frames.extend([('content_block_start', {'index': index, 'content_block': block}),
                       ('content_block_delta', {'index': index, 'delta': delta}),
                       ('content_block_stop', {'index': index})])
    frames.extend([('message_delta', {'delta': {'stop_reason': 'tool_use' if calls else 'end_turn'},
                                      'usage': {'output_tokens': 12}}), ('message_stop', {})])
    return ''.join(f"event: {kind}\ndata: {json.dumps({'type': kind, **data})}\n\n"
                   for kind, data in frames).encode()


class Turn:
    def __init__(self, label, *, write=False, target=None, deny=False, expected_layers=()):
        self.label = label
        self.marker = f'qa-cwd-{label}-request'
        self.answer = f'completed-{label}'
        self.filename = f'qa-{label}.txt'
        self.pwd_file = f'qa-{label}.pwd'
        self.write = write
        self.target = target
        self.deny = deny
        self.expected_layers = expected_layers
        self.done = False
        self.prompts = []
        self.sent = []
        self.received = {}
        self.started = time.monotonic()
        self.times = {}
        self.arrived = asyncio.Event()
        self.release = None

    def reply(self, request):
        self.prompts.append(str(request['system']))
        self.times.setdefault('prompt_ms', elapsed(self.started))
        tools = {tool['name'] for tool in request.get('tools', [])}
        for message in request['messages']:
            if isinstance(message['content'], list):
                for block in message['content']:
                    if block['type'] == 'tool_result' and block['tool_use_id'] in self.sent:
                        key = block['tool_use_id']
                        self.received[key] = block
                        if key.endswith(('_write', '_shell')):
                            assert not block.get('is_error'), block
                            result = json.loads(block['content'])
                            assert result.get('success') and result.get('exit_code', 0) == 0, block
                            self.times.setdefault('first_tool_result_ms', elapsed(self.started))
        calls = []

        def invoke(name, arguments, suffix):
            key = f'toolu_{self.label}_{suffix}'
            assert name in tools and key not in self.sent, (name, self.label, sorted(tools))
            self.sent.append(key)
            calls.append((key, name, arguments))

        if self.target and not self.sent:
            self.check_prompt(PROJECT_A)
            invoke('project_manage', {'action': 'switch_directory', 'path': str(self.target)}, 'switch')
            invoke('file_write', {'file_path': 'forbidden-sibling.txt', 'content': 'forbidden'}, 'sibling')
        elif self.write and not self.deny:
            layers = PROJECT_B if self.target else self.expected_layers
            if layers:
                self.check_prompt(layers)
            if f'toolu_{self.label}_write' not in self.sent:
                invoke('file_write', {'file_path': self.filename, 'content': self.marker}, 'write')
            elif f'toolu_{self.label}_shell' not in self.sent:
                assert self.sent[-1] in self.received, self.received
                invoke('bash', {'cmd': f'pwd -P > {self.pwd_file}'}, 'shell')
            else:
                assert self.sent[-1] in self.received, self.received
        self.done = not calls
        return events(request, calls, self.answer)

    def check_prompt(self, present):
        prompt = self.prompts[-1]
        absent = ALL_LAYERS.difference(present)
        positions = [prompt.find(token) for token in present]
        assert all(i >= 0 for i in positions) and positions == sorted(positions), (self.label, present, positions)
        assert not any(token in prompt for token in absent), (self.label, absent)

    def check_files(self, root, selected, *, artifact_dir=None):
        written = (artifact_dir or selected) / self.filename
        for expected, content in [(written, self.marker), (selected / self.pwd_file, str(selected))]:
            actual = list(root.rglob(expected.name))
            assert actual == [expected], (self.label, expected, actual, self.received)
            assert expected.read_text().rstrip('\n') == content, (self.label, expected, expected.read_text())
        return written


class Provider:
    def __init__(self, out):
        self.out = out
        self.turns = {}
        self.errors = []

    async def respond(self, server, writer, request):
        text = 'fixture title'
        if not request.get('stream'):
            payload = {'id': 'msg_aux', 'type': 'message', 'model': request['model'], 'role': 'assistant',
                       'content': [{'type': 'text', 'text': text}], 'stop_reason': 'end_turn',
                       'usage': {'input_tokens': 100, 'output_tokens': 10}}
            server.respond(writer, json.dumps(payload).encode(), 'application/json')
            return
        response = None
        if 'Usage mode:' in str(request.get('system')):
            messages = json.dumps(request['messages'], ensure_ascii=False)
            matches = [turn for turn in self.turns.values() if turn.marker in messages]
            try:
                assert matches, 'Unrecognized execution prompt'
                turn = max(matches, key=lambda item: messages.rfind(item.marker))
                assert not turn.done, f'Replayed completed turn {turn.label}'
                response = turn.reply(request)
                turn.arrived.set()
                if turn.release:
                    await asyncio.wait_for(turn.release.wait(), 8)
            except Exception as error:
                self.errors.append(error)
            with (self.out / 'provider.jsonl').open('a') as log:
                print(json.dumps({'system': request.get('system'), 'messages': request['messages'],
                                  'tools': [t['name'] for t in request.get('tools', [])]}), file=log)
        server.respond(writer, response or events(request, [], text), 'text/event-stream')

    def check(self):
        if self.errors:
            raise self.errors[0]


@asynccontextmanager
async def profile(out, provider):
    from auto_mode_gateway import fixture_port, write_config
    from memory.graph_provider_lifecycle import Model

    class Script(Model):
        async def respond_model(self, writer, request, text):
            await provider.respond(self, writer, request)

    with tempfile.TemporaryDirectory(prefix='aleph-cwd-') as folder:
        root = Path(folder).resolve()
        home = root / 'home'
        home.mkdir(mode=0o700)
        port = fixture_port()
        async with await asyncio.start_server(Script().handle, '127.0.0.1', 0) as server:
            write_config(home, port, None)
            config = home / 'config.toml'
            initial = config.read_text().replace('[gateway]\n', '[gateway]\nnetwork_enabled = false\n')
            config.write_text(initial.replace('name = "Main Agent"', '''name = "Main Agent"
provider = "qa-local"
model = "qa-model"''') + f'''
[agents.defaults]
workspace_root = {json.dumps(str(root / 'workspaces'))}
agents_root = {json.dumps(str(root / 'agents'))}
[providers.qa-local]
enabled = true
verified = true
protocol = "anthropic"
base_url = "http://127.0.0.1:{server.sockets[0].getsockname()[1]}"
api_key = "local-fixture"
models = ["qa-model"]
[policies.tool_permissions.overrides]
bash = "allow"
file_write = "allow"
project_manage = "ask"
[projects]
allowed_roots = [{json.dumps(str(root))}]
''')
            yield home, port


def make_projects(root):
    repo, b = root / 'repo', root / 'project B'
    a = repo / '目录 A'
    for folder, token in [(repo, 'ROOT'), (a, 'A'), (b, 'B'), (repo / 'sibling', 'SIBLING')]:
        folder.mkdir()
        (folder / 'AGENTS.md').write_text(f'QA-LAYER-{token}\n')
    subprocess.run(['git', 'init', '-q', str(repo)], check=True)
    return a, b


async def directory(call, key, action='inspect', **params):
    result = await call(DIRECTORY, {'session_key': key, 'action': action, **params})
    assert isinstance(result['revision'], int) and result['state'] in {
        'selected', 'default', 'restricted', 'unavailable'}, result
    return result


def selected(state, path, project=None):
    assert not state.get('error') and state['state'] == 'selected' and state.get('cwd') == str(path), state
    assert state['project_root'] == str(project or path), state


async def send(call, provider, turn, **params):
    provider.turns[turn.label] = turn
    message = turn.marker
    if turn.target:
        message += f' Switch to `{turn.target}` and write one file there.'
    turn.started = time.monotonic()
    return await call('chat.send', {'message': message, 'mode': 'code', 'stream': True, **params})


def directory_notice(frame):
    params = frame.get('params') or {}
    if frame.get('method') == 'event' and params.get('topic') == 'sessions.directory.changed':
        return params['data']
    if frame.get('method') == 'sessions.directory.changed':
        return params
    return None


def finished_run(history, run):
    if history.get('active_run'):
        return False
    # A failure without an assistant reply has no message carrying the run ID.
    outcome = history.get('outcome') or {}
    result = outcome.get('result') or {}
    return (result.get('run_id') == run or
            any(row.get('run_id') == run for row in history['messages']))


async def finish(call, provider, turn, sent, report, *, poll_interval=.03):
    key, run = sent['session_key'], sent['run_id']
    async with asyncio.timeout(35):
        while True:
            provider.check()
            history = await call('chat.history', {'session_key': key})
            rows = history['messages']
            if finished_run(history, run):
                if turn.done or turn.deny or history.get('outcome', {}).get('kind') == 'failed':
                    break
            await asyncio.sleep(poll_interval)
    provider.check()
    assert turn.arrived.is_set(), (turn.label, history.get('outcome'))
    assert sum(row['role'] == 'user' and turn.marker in str(row.get('content')) for row in rows) == 1, turn.label
    if turn.deny:
        assert history['outcome']['kind'] == 'failed' and not turn.done, history.get('outcome')
    else:
        assert turn.done and any(row['role'] == 'assistant' and turn.answer in str(row.get('content'))
                                 for row in rows), (turn.label, history.get('outcome'), turn.received)
    turn.times['complete_ms'] = elapsed(turn.started)
    report['turns'][turn.label] = {'session_key': key, 'run_id': run, 'calls': turn.sent,
                                  'results': turn.received, 'times': turn.times}
    report['samples'].update({f'{turn.label}_{k}': v for k, v in turn.times.items()})
    return key


def phase_partitions(events, phases):
    assert [row['type'] for row in events] == ['run_started'] * phases + ['run_finished'], events
    partitions = [row['envelope'].get('memory_partition') for row in events[:-1]]
    assert all(p and '__cwd-' in p for p in partitions), partitions
    assert len(set(partitions)) == phases, partitions
    return partitions


def journal_partitions(home, turns, counts):
    by_run = {}
    uri = (home / 'data/sessions.db').as_uri() + '?mode=ro'
    with closing(sqlite3.connect(uri, uri=True)) as db:
        for event_type, payload in db.execute(
                "SELECT event_type,payload_json FROM session_events "
                "WHERE event_type IN ('run_started','run_finished') ORDER BY seq"):
            row = json.loads(payload)
            by_run.setdefault(row['run_id'], []).append({**row, 'type': event_type})
    return {label: phase_partitions(by_run[turns[label]['run_id']], phases)
            for label, phases in counts.items()}


def rss(process):
    status = Path(f'/proc/{process.pid}/status')
    if status.exists():
        peak = next(line for line in status.read_text().splitlines() if line.startswith('VmHWM:'))
        return int(peak.split()[1]) * 1024
    return None


@asynccontextmanager
async def panel(port, tls, name, *, remote_frames=None, local_frames=None, **credential):
    import websockets
    from gateway_network_access import Rpc

    assert local_frames is None or remote_frames is None
    frames = local_frames if local_frames is not None else remote_frames

    class Observed(websockets.ClientConnection):
        async def recv(self, *args, **kwargs):
            data = await super().recv(*args, **kwargs)
            frame = json.loads(data)
            if frames is not None and frame.get('method'):
                frames.append(frame)
            return data

    local_addr = None
    if remote_frames is not None:
        # Ask the OS for a local source address without sending a datagram.
        with socket.socket(type=socket.SOCK_DGRAM) as route:
            route.connect(('192.0.2.1', 9))
            source = route.getsockname()[0]
        assert not source.startswith('127.'), 'A non-loopback local interface is required'
        local_addr = (source, 0)
    async with websockets.connect(f'wss://127.0.0.1:{port}/ws', proxy=None, ssl=tls,
                                  local_addr=local_addr, create_connection=Observed) as ws:
        rpc = Rpc(ws)
        hello = await rpc.result('connect', {'client_type': 'panel', 'device_name': name,
                                             'device_id': name, **credential})
        assert hello['authorized'] and hello['user_id'], hello.keys()
        yield rpc, hello


async def permissions(web, local, port, tls, provider, root, owner_key, report):

    account = await web.result('users.create', {'display_name': 'CWD reader', 'role': 'member'})
    user = account['user']['user_id']
    path = root / 'private'
    path.mkdir()
    ticket = local('gateway.ticket.create', {'user_id': user})['ticket']
    async with panel(port, tls, 'local-member', bootstrap_ticket=ticket) as (member, hello):
        assert hello['user_id'] == user
        other = await member.call(DIRECTORY, {'session_key': owner_key, 'action': 'inspect'})
        assert 'error' in other or other['result']['state'] == 'restricted', other
        assert not absolute_paths(other), other
        seed = Turn('member')
        sent = await send(member.result, provider, seed, initial_directory=str(path))
        key = await finish(member.result, provider, seed, sent, report)
        state = await directory(member.result, key)
        selected(state, path)
        ticket = local('gateway.ticket.create', {'user_id': user})['ticket']
        frames = []
        audit = report['chat_only'] = {'absolute_paths': [], 'executions': 0}
        async with panel(port, tls, 'remote-cwd', remote_frames=frames, bootstrap_ticket=ticket) as (remote, guest):
            assert guest['user_id'] == user
            view = await directory(remote.result, key)
            assert view['state'] == 'restricted', view
            blocked = await remote.call(DIRECTORY, {'action': 'reset', 'session_key': key,
                                                    'expected_revision': state['revision']})
            assert 'error' in blocked or blocked['result'].get('error'), blocked
            history = await remote.result('chat.history', {'session_key': key})
            assert any(seed.marker in str(m['content']) for m in history.pop('messages'))
            listing = await remote.result('sessions.list')
            assert any(row['key'] == key for row in listing['sessions']), key
            assert not any(row['key'] == owner_key for row in listing['sessions']), owner_key
            blocked_turn = Turn('restricted', write=True)
            provider.turns[blocked_turn.label] = blocked_turn
            attempted = await remote.call('chat.send', {'session_key': key, 'message': blocked_turn.marker,
                                                         'mode': 'code', 'stream': True})
            # Generate a real invalidation while the restricted connection is subscribed.
            next_path = root / 'private-next'
            next_path.mkdir()
            changed = await directory(member.result, key, 'switch', expected_revision=state['revision'],
                                      path=str(next_path))
            selected(changed, next_path)
            after = await directory(remote.result, key)
            assert after['state'] == 'restricted', after
            audit['absolute_paths'] = absolute_paths([view, blocked, history, listing, attempted, after, frames])
            audit['executions'] = len(blocked_turn.prompts)
            audit['notifications'] = len(frames)
            audit['directory_notifications'] = sum(directory_notice(frame) is not None for frame in frames)
            assert audit['directory_notifications'] == 0, audit
            assert not audit['absolute_paths'] and not audit['executions'], audit
            assert 'error' in attempted or attempted['result'].get('error'), attempted
            assert not list(root.rglob(blocked_turn.filename))


async def exercise_room(web, provider, root, report):
    path = root / 'room'
    path.mkdir()
    project = (await web.result('projects.create', {'name': 'CWD room'}))['project']['id']
    await web.result('projects.bind_workspace', {'id': project, 'path': str(path)})
    room = await web.result('projects.room_session', {'id': project, 'agent_id': 'main'})
    key = room['session_key']
    blocked = await web.call(DIRECTORY, {'session_key': key, 'action': 'switch', 'path': str(root),
                                         'expected_revision': 0})
    assert 'error' in blocked or blocked['result'].get('error'), blocked
    turn = Turn('room', write=True)
    sent = await send(web.result, provider, turn, session_key=key, project_id=project)
    assert await finish(web.result, provider, turn, sent, report) == key
    turn.check_files(root, path, artifact_dir=path / 'output/documents')
    report['room'] = str(path)


async def corrections(web, provider, key, root, report):
    before = await directory(web.result, key)
    existing = await directory(web.result, key, 'check_create', path=str(root), expected_revision=before['revision'])
    assert existing.get('error') == 'already_exists' and await directory(web.result, key) == before, existing
    missing = root / 'project C'
    attempt = await directory(web.result, key, 'switch', path=str(missing), expected_revision=before['revision'])
    assert attempt['error'] and attempt['revision'] == before['revision'] and not missing.exists(), attempt
    assert 0 < len(attempt['suggestions']) <= 5 and attempt['confirmation'], attempt
    created = await directory(web.result, key, 'create', path=str(missing), expected_revision=before['revision'],
                              confirmation=attempt['confirmation'])
    selected(created, missing)
    assert missing.is_dir() and created['revision'] > before['revision']
    stale = await web.call(DIRECTORY, {'action': 'reset', 'session_key': key, 'expected_revision': before['revision']})
    assert 'error' in stale or stale['result'].get('error'), stale
    selected(await directory(web.result, key), missing)
    missing.rename(root / 'moved')
    unavailable = await directory(web.result, key)
    assert unavailable['state'] == 'unavailable', unavailable
    turn = Turn('vanished', write=True)
    provider.turns[turn.label] = turn
    failed = await web.call('chat.send', {'message': turn.marker, 'session_key': key, 'mode': 'code', 'stream': True})
    assert 'error' in failed or failed['result'].get('error'), failed
    reset = await directory(web.result, key, 'reset', expected_revision=unavailable['revision'])
    assert reset['state'] == 'default' and reset['revision'] > created['revision'], reset
    assert not turn.prompts and not list(root.rglob(turn.filename))
    report['corrections'] = {'suggestions': attempt['suggestions'], 'created': created,
                             'vanished': unavailable, 'reset': reset}


async def continuation(web, local, provider, key, root, target, report, *, deny):
    start = await directory(web.result, key)
    turn = Turn('deny' if deny else 'continue', write=True, target=target, deny=deny)
    sent = await send(web.result, provider, turn, session_key=key)
    async with asyncio.timeout(15):
        while True:
            provider.check()
            pending = local('exec.approvals.pending', {})['pending']
            matching = [p['record'] for p in pending if p['record'].get('session_key') == key]
            if matching:
                record, = matching
                assert record['cwd'] == str(target.resolve()) and record['cwd'] in record['command'], record.keys()
                assert record['operator_only'] and not record.get('grant_key'), record.keys()
                assert record['allowed_decisions'] == ['allow-once', 'deny'], record['allowed_decisions']
                assert not list(root.rglob('forbidden-sibling.txt')) and not list(root.rglob(turn.filename))
                result = local('exec.approval.resolve', {'id': record['id'],
                                                         'decision': 'deny' if deny else 'allow-once'})
                assert result['ok'], result
                break
            assert not turn.done, f'{turn.label} completed before consent'
            await asyncio.sleep(.03)
    await finish(web.result, provider, turn, sent, report)
    state = await directory(web.result, key)
    assert not list(root.rglob('forbidden-sibling.txt')), turn.label
    if deny:
        assert not list(root.rglob(turn.filename)) and state == start, state
    else:
        selected(state, target)
        assert state['revision'] == start['revision'] + 1, state
        turn.check_files(root, target)
    return state


async def concurrent(ipc, web, provider, root, a, b, report, legacy):
    left = Turn('ipc', write=True, expected_layers=() if legacy else PROJECT_A)
    right = Turn('web', write=True, expected_layers=() if legacy else PROJECT_B)
    left.release = right.release = asyncio.Event()
    field = 'project_root' if legacy else 'initial_directory'
    started = time.monotonic()
    try:
        first, second = await asyncio.gather(send(ipc, provider, left, **{field: str(a)}),
                                             send(web.result, provider, right, **{field: str(b)}))
        assert first['session_key'] != second['session_key'] and first['run_id'] != second['run_id']
        await asyncio.wait_for(asyncio.gather(left.arrived.wait(), right.arrived.wait()), 7)
        report['concurrent_web'] = True
    finally:
        left.release.set()
        provider.check()
    keys = await asyncio.gather(finish(ipc, provider, left, first, report),
                                finish(web.result, provider, right, second, report))
    report['samples']['concurrent_ms'] = elapsed(started)
    for turn, path in [(left, a), (right, b)]:
        written = turn.check_files(root, path, artifact_dir=path / 'output/documents' if legacy else None)
        report['turns'][turn.label]['actual_file'] = str(written)
    if not legacy:
        selected(await directory(web.result, keys[0]), a, a.parent)
        selected(await directory(ipc, keys[1]), b)
    return keys


async def drive(binary, out, report):
    from auto_mode_gateway import start_desktop
    from chat_session_activity import network

    provider = Provider(out)
    report.update(turns={}, notifications=[])

    def observe(frame):
        if (notice := directory_notice(frame)) is not None:
            report['notifications'].append(notice)

    async with profile(out, provider) as (home, port):
        root = home.parent
        a, b = make_projects(root)
        started = time.monotonic()
        with start_desktop(binary, home, out, observe) as (local, process):
            report['samples']['startup_ms'] = elapsed(started)

            async def ipc(method, params):
                return await asyncio.to_thread(local, method, params)

            seed = Turn('offline')
            offline_key = await finish(ipc, provider, seed, await send(ipc, provider, seed), report)
            report['offline_ipc'] = True
            network(local, True, 'cwd')
            ticket = local('gateway.ticket.create', {})['ticket']
            tls = ssl.create_default_context(cafile=str(home / 'data/tls/cert.pem'))
            async with panel(port, tls, 'cwd-owner', bootstrap_ticket=ticket) as (web, owner):
                probe = await web.call(DIRECTORY, {'session_key': offline_key, 'action': 'inspect'})
                legacy = unsupported(probe)
                if legacy:
                    report['unsupported'].append(DIRECTORY)
                    report['missing_rpc'] = probe['error']
                else:
                    assert probe['result']['state'] == 'default', probe
                key, other = await concurrent(ipc, web, provider, root, a, b, report, legacy)
                if (peak := rss(process)) is not None:
                    report['samples']['peak_rss_bytes'] = peak
            async with panel(port, tls, 'cwd-owner', device_token=owner['device_token']) as (web, reconnected):
                assert reconnected['user_id'] == owner['user_id']
                history = await web.result('chat.history', {'session_key': key})
                assert any('completed-ipc' in str(m['content']) for m in history['messages'])
                report['reconnected'] = True
                if not legacy:
                    state = await directory(web.result, key)
                    selected(state, a, a.parent)
                    for index, path in enumerate([b, a]):
                        started = time.monotonic()
                        state = await directory(web.result, key, 'switch', path=str(path),
                                                expected_revision=state['revision'])
                        report['samples'][('first_switch_ms', 'warm_switch_ms')[index]] = elapsed(started)
                        selected(state, path, a.parent if path == a else b)
                        assert await directory(ipc, key) == state
                    await corrections(web, provider, other, root, report)
                    await permissions(web, local, port, tls, provider, root, key, report)
                    await exercise_room(web, provider, root, report)
                    await continuation(web, local, provider, key, root, b, report, deny=True)
                    state = await continuation(web, local, provider, key, root, b, report, deny=False)
                    report['selected'] = state['cwd']
                network(local, False, 'cwd')
                await asyncio.wait_for(web.socket.wait_closed(), 5)
                assert web.socket.close_code == 1001
            assert local('chat.history', {'session_key': key})['session_key'] == key
            report['ipc_after_disable'] = True
            if not legacy:
                selected(await directory(ipc, key), b)
                assert any(event['session_key'] == key for event in report['notifications']), report['notifications']
                assert not absolute_paths(report['notifications'])
            if not legacy and (peak := rss(process)) is not None:
                report['samples']['extended_peak_rss_bytes'] = peak
        started = time.monotonic()
        with start_desktop(binary, home, out, name='restart') as (local, _):
            report['samples']['legacy_restart_ms' if legacy else 'extended_restart_ms'] = elapsed(started)
            history = local('chat.history', {'session_key': key})
            assert any('completed-ipc' in str(m['content']) for m in history['messages'])
            report['restart_history'] = True
            if not legacy:
                restored = await directory(ipc, key)
                selected(restored, b)
                assert restored['revision'] == state['revision']
                report['restored'] = restored['cwd']
                again = Turn('restored', write=True, expected_layers=PROJECT_B)
                await finish(ipc, provider, again, await send(ipc, provider, again, session_key=key), report)
                again.check_files(root, b)
                parts = journal_partitions(home, report['turns'], {
                    'ipc': 1, 'deny': 1, 'continue': 2, 'web': 1, 'restored': 1,
                })
                assert parts['ipc'] == parts['deny'] == parts['continue'][:1], parts
                assert parts['web'] == parts['restored'] == parts['continue'][1:], parts
                report['phase_counts'] = {name: len(rows) for name, rows in parts.items()}
                for label in ('vanished', 'restricted'):
                    assert not provider.turns[label].prompts, label
                assert not list(root.rglob('forbidden-sibling.txt'))
            provider.check()


def run(binary, out, report):
    if not __debug__:
        raise RuntimeError('Run without Python optimization to enable verification')
    asyncio.run(drive(binary, out, report))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__, epilog=(
        'For a Cargo release build, also build aleph-sandbox-provider with --release and run '
        'bash scripts/stage_dev_provider.sh release sandbox in the same target directory.'))
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--baseline', action='store_true', help='Allow a missing sessions.directory RPC')
    args = parser.parse_args()
    result = trial(args.binary.resolve(), args.out, run)
    print(args.out / 'run.json', result['errors'] or result['unsupported'] or 'ok')
    sys.exit(int(bool(result['errors'] or (result['unsupported'] and not args.baseline))))
