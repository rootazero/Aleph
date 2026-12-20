#!/usr/bin/env python3
"""Probe workflow admission on Desktop IPC and a paired loopback Panel (websockets >= 15)."""
import argparse
import asyncio
import json
import os
import re
import runpy
import sqlite3
import subprocess
import tempfile
import time
from collections import Counter
from contextlib import AsyncExitStack, asynccontextmanager, closing, contextmanager
from pathlib import Path
from threading import Event, Lock
from uuid import uuid4

import websockets
from gateway_network_access import fixture_env
from auto_mode_dual import send_turn
from auto_mode_gateway import (
    desktop_rpc,
    fixture_port,
    install,
    start_desktop,
    write_config,
)
from chat_session_activity import finished
from gateway_network_access import (
    SET,
    Rpc,
    assert_rpc_error,
    assert_state,
    boot,
    edit,
    native_endpoint,
)
from gateway_network_live import wait_state

TEMPLATE = 'qa-probe'
LEGACY = 'qa-legacy'
INPUT = 'qa-input'
COMMAND = f'/workflow run {TEMPLATE} {INPUT}'
REQUEST = f'Run the workflow template {TEMPLATE} now with input {INPUT}.'
MEMBER = 'qa-reviewer'
TEAM_MARKER = 'QA_TEAM_ONLY'
TEAM_REPLY = 'QA_REGISTERED_REPLY'
DENIALS = {'ordinary_parallel': 'Send three subagents in parallel to compare these samples.',
           'negated': 'Explain Workflow without running it.'}


class Evidence:
    def __init__(self, stream, baseline):
        self.stream = stream
        self.variant = 'baseline' if baseline else 'candidate'

    @contextmanager
    def case(self, event, owner):
        row = {'seed': 1, 'variant': self.variant, 'graph': 'single_step', 'attempt': 1,
                   'event': event, 'owner': owner, 'outcome': 'passed'}
        start = time.perf_counter_ns()
        try:
            yield row
        except BaseException as error:
            row.update(outcome='failed', error=repr(error))
            raise
        finally:
            row['elapsed_ns'] = time.perf_counter_ns() - start
            print(json.dumps(row, ensure_ascii=False), file=self.stream, flush=True)


class Audit:
    """Correlate after collection. Notifications may precede their chat.send reply."""
    def __init__(self):
        self.frames = []
        self.roots = {}
        self.runs = {}
        self.markers = {}
        self.expected = set()
        self.dispatches = {}

    def track(self, side, sent):
        key, run = sent['session_key'], sent['run_id']
        private = side == 'other'
        assert self.roots.setdefault(key, private) == private and run not in self.runs, sent
        self.runs[run] = key
        self.markers[run] = key
        self.expected.add((side, run, key))

    def workflow(self, task, dispatch):
        root = dispatch['root']
        self.dispatches[task['run_id']] = dispatch
        self.runs[dispatch['turn']] = root
        for marker in (task['id'], task['run_id'], dispatch['child'], dispatch['turn']):
            assert marker and self.markers.setdefault(marker, root) == root, dispatch

    def add(self, side, frame):
        topic, data = frame.get('method'), frame.get('params') or {}
        if topic == 'event':
            topic, data = data.get('topic'), data.get('data') or {}
        if topic:
            self.frames.append((side, topic, data))

    def report(self, row):
        # The paired Panel and IPC share an account. A running-set broadcast or
        # a correctly addressed peer echo is not delivery to the wrong chat.
        counts, foreign, correlated, accepted = {}, [], {}, set()
        for side, topic, data in self.frames:
            counts.setdefault(side, Counter())[topic] += 1
            payload = json.dumps(data, ensure_ascii=False)
            roots = {root for marker, root in self.markers.items() if marker in payload}
            # Numbered session keys can be prefixes of other sessions (s1 and s10).
            roots.update(key for key in self.roots if re.search(re.escape(key) + r'(?![0-9])', payload))
            params = data if isinstance(data, dict) else {}
            run, session = params.get('run_id'), params.get('session_key')
            addressed = self.runs.get(run)
            if topic == 'stream.run_accepted':
                accepted.add((side, run, session))
            # A child can publish under either its own key or its root.
            if session:
                roots.add(self.markers.get(session, session))
            if addressed:
                roots.add(addressed)
                if topic.startswith('stream.'):
                    correlated.setdefault(side, set()).add(run)
            wrong_user = any(self.roots[key] != (side == 'other') for key in roots if key in self.roots)
            private_topic = topic.startswith(('stream.', 'sessions.', 'subagent.', 'subagents.', 'workflow.', 'chat.'))
            if private_topic and (wrong_user or (topic != 'stream.running_set_changed' and len(roots) > 1)):
                foreign.append({'side': side, 'topic': topic, 'run': run, 'session': session, 'roots': sorted(roots)})
        row.update(observed=counts, correlated={k: sorted(v) for k, v in correlated.items()},
                   foreign_events=foreign, accepted=sorted(accepted), missing=sorted(self.expected - accepted))
        assert not foreign and not row['missing'], row
        required = {'ipc', 'web', 'other'} if any(self.roots.values()) else {'ipc', 'web'}
        assert required <= correlated.keys(), row


class ObservingRpc(Rpc):
    """Keep draining notifications even between calls and while another client is busy."""
    def __init__(self, socket, audit, side):
        super().__init__(socket)
        self.audit, self.side, self.pending = audit, side, {}

    async def receive(self):
        try:
            async for raw in self.socket:
                frame = json.loads(raw)
                if 'method' in frame:
                    self.audit.add(self.side, frame)
                elif frame.get('id') in self.pending:
                    self.pending.pop(frame['id']).set_result(frame)
        except websockets.ConnectionClosed:
            # Revoking a fixture account closes its socket. Pending RPCs still fail.
            pass
        finally:
            for future in self.pending.values():
                if not future.done():
                    future.set_exception(RuntimeError('Gateway disconnected during RPC'))

    async def call(self, method, params=None):
        seq = next(self.ids)
        future = self.pending[seq] = asyncio.get_running_loop().create_future()
        try:
            await self.socket.send(json.dumps({'jsonrpc': '2.0', 'id': seq, 'method': method,
                                               'params': params or {}}))
            async with asyncio.timeout(20):
                frame = await future
            if method == 'chat.send' and 'result' in frame:
                self.audit.track(self.side, frame['result'])
            return frame
        finally:
            self.pending.pop(seq, None)


@asynccontextmanager
async def panel(port, ticket, audit, side):
    async with websockets.connect(f'ws://127.0.0.1:{port}/ws', proxy=None) as ws:
        client = ObservingRpc(ws, audit, side)
        reader = asyncio.create_task(client.receive())
        try:
            hello = await client.result('connect', {'client_type': 'panel', 'device_id': f'workflow-{side}',
                'device_name': f'Workflow QA {side}', 'bootstrap_ticket': ticket})
            assert hello['authorized'] and hello['user_id'], hello.keys()
            yield client, hello['user_id']
        finally:
            await ws.close()
            await reader


class Script:
    """Ask for a launch even on non-launch turns, then record Core's real tool result."""
    def __init__(self):
        self.sent = set()
        self.results = {}
        self.lock = Lock()
        self.prompts = {**DENIALS, 'zero_team': COMMAND, 'explicit': REQUEST}
        self.actions = {}
        self.blocked = Event()
        self.release = Event()
        self.hold = None

    @contextmanager
    def held_child(self, value, *, abandon=False):
        self.blocked, self.release = Event(), Event()
        self.abandon = abandon
        self.hold = f'Inspect {value} and reply with OK.'
        try:
            yield
        finally:
            self.hold = None
            self.release.set()

    def plan(self, key, action, run):
        prompt = f'Please {action} the workflow run {run}. QA reference {key}.'
        with self.lock:
            self.actions[key] = {'action': action, 'name': TEMPLATE, 'run_id': run}
            self.prompts[key] = prompt
        return prompt

    def respond(self, body):
        history = json.dumps(body.get('messages', []))
        if self.hold and self.hold in history and not self.release.is_set():
            release, abandon = self.release, self.abandon
            self.blocked.set()
            assert release.wait(45), 'workflow child was never released'
            if abandon:
                return None
        for turn in reversed(body.get('messages', [])):
            content = turn.get('content', [])
            if isinstance(content, str) and content.startswith('<system-reminder>'):
                continue
            for block in content:
                if (isinstance(block, dict) and block.get('type') == 'tool_result'
                        and block.get('tool_use_id') == 'run_inspect' and not block.get('is_error')):
                    return json.dumps(tool_output(block, 'status'), sort_keys=True)
            break
        if TEAM_MARKER in history:
            return TEAM_REPLY
        return self.reply(body)

    @staticmethod
    def reply(body):
        system = json.dumps(body.get('system', ''))
        if 'Classify ONLY this current user message.' in system:
            messages = body.get('messages', [])
            if len(messages) == 1 and messages[0]['role'] == 'user':
                content = messages[0]['content']
                if isinstance(content, list) and len(content) == 1:
                    content = content[0].get('text')
                if content == REQUEST:
                    return json.dumps({'decision': 'launch', 'template': TEMPLATE, 'input': INPUT, 'args': {}})
            return json.dumps({'decision': 'deny'})
        if 'Compare the original request to the proposed workflow.' in system:
            return json.dumps({'fit': 'match'})
        return 'QA workflow OK'

    def tool_turn(self, messages, tools):
        prompts = []
        with self.lock:
            for message in messages:
                if message['role'] != 'user':
                    continue
                content = message['content']
                if isinstance(content, str):
                    prompts.append(content)
                    continue
                for block in content:
                    if block['type'] == 'text':
                        prompts.append(block['text'])
                    elif block['type'] == 'tool_result':
                        key = block['tool_use_id']
                        if key in self.sent and key.startswith('run_'):
                            self.results[key[4:]] = block
            # The two transports may reach the Core in either order.
            for prompt in reversed(prompts):
                matches = [(prompt.rfind(text), event) for event, text in self.prompts.items() if text in prompt]
                if not matches:
                    continue
                _, event = max(matches)
                key = 'run_' + event
                if key in self.sent:
                    return None
                if 'workflow' in tools:
                    self.sent.add(key)
                    args = self.actions.get(event, {'action': 'run', 'name': TEMPLATE, 'input': INPUT})
                    return key, 'workflow', args
                search = 'search_' + event
                if 'tool_search' in tools and search not in self.sent:
                    self.sent.add(search)
                    return search, 'tool_search', {'query': 'workflow'}
        return None


@contextmanager
def profile(output, model, *, memory, candidate):
    # Use the same IPC boot and provider as auto_mode_dual, with scripted tool_use frames.
    # A provider's tool discovery must not install Rust in the temporary HOME.
    from unittest.mock import patch
    with patch.dict(os.environ, RUSTUP_AUTO_INSTALL='0'), \
            tempfile.TemporaryDirectory(prefix='aleph-workflow-') as directory:
        root = Path(directory).resolve()
        home = root / 'home'
        home.mkdir(mode=0o700)
        port = fixture_port()
        write_config(home, port, None, tls_enabled=False, memory_enabled=memory)
        config = home / 'config.toml'
        config.write_text(config.read_text().replace('[gateway]\n', '[gateway]\nnetwork_enabled = false\n'))
        (home / 'workflows').mkdir()
        for name, agent in [(LEGACY, 'main'), (TEMPLATE, 'explore')]:
            step = {'id': 'check', 'agent': agent, 'prompt': 'Inspect {input} and reply with OK.'}
            definition = {'name': name, 'steps': [step]}
            if candidate and name == TEMPLATE:
                definition['binding'] = 'roles'
            (home / 'workflows' / f'{name}.json').write_text(json.dumps(definition))
        release = root / 'release'
        release.touch()
        provider = install(home, root / 'ready', release, release, output / 'provider.log',
                           tool_turn=model.tool_turn, reply_for=model.respond)
        try:
            if candidate:
                # Mirror a registered agent's directory identity alongside its roster entry.
                (home / 'agents' / MEMBER).mkdir(parents=True)
                with config.open('a') as stream:
                    stream.write('\n[gateway.rate_limit.rpc_default]\nmax_requests = 1000\n')
                    stream.write(f'\n[[agents.list]]\nid = "{MEMBER}"\nname = "QA Reviewer"\n'
                                 'provider = "qa-s3"\nmodel = "qa-s3-model"\n')
            yield home, port
        finally:
            provider.shutdown()
            provider.server_close()


@contextmanager
def core(binary, output, model, *, memory=False):
    # Start both comparison profiles with the Gateway disabled.
    with profile(output, model, memory=memory, candidate=False) as (home, port), \
            start_desktop(binary, home, output) as (rpc, _):
        yield home, port, rpc


def snapshot(home):
    def read(name):
        return closing(sqlite3.connect((home / 'data' / name).as_uri() + '?mode=ro', uri=True))

    # Disabled or unused collaboration sources do not open their stores.
    state = {'teams': [], 'members': [], 'tasks': []}
    if (home / 'data/teams.db').exists():
        with read('teams.db') as teams:
            state['teams'] = [row[0] for row in teams.execute('SELECT id FROM teams')]
            state['members'] = teams.execute('SELECT team_id, agent_id FROM team_members ORDER BY team_id, agent_id').fetchall()
    if not (home / 'data/coord.db').exists():
        return state
    with read('coord.db') as coord:
        tasks = state['tasks']
        for task, team, owner, status, description, raw in coord.execute(
                'SELECT id, team_id, owner, status, description, metadata FROM coord_tasks ORDER BY id'):
            meta = json.loads(raw)
            tasks.append({'id': task, 'team_id': team, 'owner': owner, 'status': status,
                              'input_rendered': INPUT in description, 'workflow': meta.get('workflow'),
                              'step': meta.get('workflow_step'), 'run_id': meta.get('workflow_run_id')})
    return state


def check_no_team(state):
    assert not any(state.values()), state


def check_denial(result, *, baseline):
    assert result and result.get('is_error'), result
    text = str(result['content']).lower()
    if baseline:
        assert 'team_id' in text and ('missing' in text or 'required' in text), result
        return 'missing_team'
    assert 'team_id' not in text and any(word in text for word in (
        'unauthoriz', 'not authorized', 'denied', 'explicit user', 'user request', 'admission',
        'authenticated turn', 'verified original human turn', 'user turn', 'did not request workflow execution', '授权')), result
    return 'denied'


def check_launch(state, name, team, run, task_ids):
    assert run and len(state['tasks']) == 1, state
    task, = state['tasks']
    assert [task['id']] == task_ids and task['run_id'] == run, task
    assert task['workflow'] == name and task['step'] == 'check' and task['input_rendered'], task
    assert task['team_id'] == team, task
    if team is None:
        assert not state['teams'] and not state['members'] and task['owner'] == 'explore', state
    else:
        assert state['teams'] == [team] and state['members'] == [(team, 'main')], state
        assert task['owner'] == 'main', task


def check_receipt(task, messages, result):
    assert not result or not result.get('is_error'), result
    replies = [msg for msg in messages if msg['role'] == 'assistant']
    assert task['run_id'] and task['id'], task
    pattern = rf"(?<![\w-]){re.escape(task['run_id'])}(?![\w-])"
    assert re.search(pattern, json.dumps([replies, result])), (task, replies, result)


def check_archive(session, target, rows):
    root, owner, child, state, _ = target
    assert root == session and owner and child and child != root and state == 'saved', target
    assert len(rows) >= 2 and set(rows) == {(owner, session)}, (target, rows)
    return len(rows)


async def archived(home, run, session, count=1):
    coord = (home / 'data' / 'coord.db').as_uri() + '?mode=ro'
    async with asyncio.timeout(15):
        while True:
            with closing(sqlite3.connect(coord, uri=True)) as db:
                targets = db.execute('''SELECT t.root,t.write_id,c.child,c.state,t.generation
                    FROM workflow_archive_targets t JOIN workflow_archive_dispatches d USING(run)
                    JOIN workflow_archive_children c USING(dispatch) WHERE t.run=? AND c.direct=1''',
                                     (run,)).fetchall()
            if len(targets) == count and all(t[3] == 'saved' for t in targets):
                break
            await asyncio.sleep(.1)
    target = targets[0]
    assert len({t[2] for t in targets}) == count, targets
    assert all((t[0], t[1], t[4]) == (target[0], target[1], target[4]) for t in targets), targets
    rows = []
    for path in home.rglob('metadata.db'):
        with closing(sqlite3.connect(path.as_uri() + '?mode=ro', uri=True)) as db:
            if db.execute("SELECT 1 FROM sqlite_master WHERE name='raw_memory_index'").fetchone():
                rows.extend(db.execute('SELECT agent_id,session_id FROM raw_memory_index WHERE id GLOB ?',
                                       (f'wf:{target[4]}:*',)))
    assert len(rows) >= 2 * count, rows
    return check_archive(session, target, rows)


def invocation(action, name, **params):
    return {'tool_name': 'workflow', 'agent_id': 'main',
            'arguments': {'action': action, 'name': name, **params}}


def new_tasks(state, prior, count):
    tasks = state['tasks']
    assert all(t in tasks for t in prior), state
    assert len({task['id'] for task in tasks}) == len(tasks) == len(prior) + count, state
    assert len({task['run_id'] for task in tasks}) == len(tasks), state
    return [t for t in tasks if t not in prior]


async def settled(home, row, *, prior=(), count=1):
    async with asyncio.timeout(30):
        while True:
            row['state'] = state = snapshot(home)
            if len(state['tasks']) >= len(prior) + count:
                tasks = new_tasks(state, prior, count)
                if all(t['status'] == 'completed' for t in tasks):
                    return {**state, 'tasks': tasks}
                assert all(t['status'] not in ('failed', 'cancelled', 'skipped') for t in tasks), state
            await asyncio.sleep(.1)


def dispatch_for(home, task, session):
    uri = (home / 'data' / 'coord.db').as_uri() + '?mode=ro'
    with closing(sqlite3.connect(uri, uri=True)) as db:
        db.row_factory = sqlite3.Row
        shared = db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='coord_runs'").fetchone()
        shared = shared and db.execute('SELECT 1 FROM coord_runs WHERE run_id=?', (task['run_id'],)).fetchone()
        if shared:
            rows = [dict(r) for r in db.execute('''
                SELECT r.session AS root, s.step_id AS step, s.task_id, d.attempt,
                       c.parent AS parent_session, 'agent:'||a.agent_id||':ephemeral:sub-bg-'||a.id AS child_session,
                       CASE WHEN a.dispatch_phase='sent' AND a.status='completed' AND a.ended_at IS NOT NULL THEN 'settled'
                            WHEN a.dispatch_phase='sent' AND a.dispatch_result IS NULL AND t.status='paused' THEN 'unknown'
                            WHEN a.dispatch_phase='sent' AND a.status='running' THEN 'active' ELSE a.status END AS phase,
                       c.child,c.turn,c.state AS archive
                FROM coord_runs r JOIN coord_run_steps s USING(run_id) JOIN coord_tasks t ON t.id=s.task_id
                JOIN coord_task_runs a ON a.task_id=t.id
                LEFT JOIN workflow_archive_dispatches d ON d.dispatch=a.id AND d.run=r.run_id AND d.step=s.step_id
                LEFT JOIN workflow_archive_children c ON c.dispatch=d.dispatch AND c.direct=1
                WHERE r.run_id=?''', (task['run_id'],))]
        else:
            rows = [dict(r) for r in db.execute('''
            SELECT d.root,d.step,d.task_id,d.attempt,d.parent_session,d.child_session,d.phase,
                   c.child,c.turn,c.state AS archive
            FROM coord_workflow_dispatches d LEFT JOIN workflow_archive_children c
            ON c.dispatch=d.dispatch_id AND c.direct=1 WHERE d.run=?''', (task['run_id'],))]
    assert len(rows) == 1, rows
    d = rows[0]
    assert d['root'] == d['parent_session'] == session and d['attempt'] == 1, d
    assert d['step'] == task['step'] and d['task_id'] == task['id'], d
    assert d['child_session'] == d['child'] and d['child'] != session and d['turn'], d
    if task['status'] == 'completed':
        assert (d['phase'], d['archive']) == ('settled', 'saved'), d
    return d


def tool_output(block, action, run=None):
    assert block and not block.get('is_error'), block
    data = block['content']
    if isinstance(data, list):
        data = ''.join(part['text'] for part in data)
    for _ in range(2):
        if isinstance(data, str):
            data = json.loads(data)
    assert data['action'] == action and data['run_id'] and (run is None or data['run_id'] == run), data
    return data


def check_client_status(history, expected):
    replies = [item['content'] for item in history['messages'] if item['role'] == 'assistant']
    assert any(json.dumps(expected, sort_keys=True) in str(reply) for reply in replies), replies


def check_interruption(before, after, task):
    assert before['phase'] == 'active' and after['phase'] == 'unknown', (before, after)
    assert task['status'] == 'paused' and task['id'] == before['task_id'], task
    assert before['attempt'] == 1 and before['child'], before
    for key in ('child', 'root', 'step', 'task_id', 'turn', 'attempt'):
        assert before[key] == after[key], (before, after)


def check_status(block, task, dispatch):
    result = tool_output(block, 'status', task['run_id'])
    assert result['archive'] == dispatch['archive'] and len(result['steps']) == 1, result
    step = result['steps'][0]
    assert step['task_id'] == task['id'] and all(step[k] == task[k] for k in ('step', 'owner', 'status')), result
    return result


def check_team_chat(state, team, items, prior):
    assert state['teams'] == [team] and state['tasks'] == prior, state
    assert sorted(state['members']) == sorted([(team, 'main'), (team, MEMBER)]), state
    replies = [(m['from_agent'], m['content']) for m in items if m['kind'] == 'agent']
    assert replies == [(MEMBER, TEAM_REPLY)], items


def check_member_memory(home, team):
    expected = f'agent:{MEMBER}:team_chat:{team}'
    with closing(sqlite3.connect((home / 'metadata.db').as_uri() + '?mode=ro', uri=True)) as db:
        records = db.execute('SELECT agent_id, session_id, transcript_path FROM sessions').fetchall()
    matches = []
    for agent, session, path in records:
        transcript = home / path
        if not transcript.is_file():
            continue
        text = transcript.read_text()
        if TEAM_REPLY in text or TEAM_MARKER in text:
            assert agent == MEMBER and session == expected, (agent, session)
            if TEAM_REPLY in text and TEAM_MARKER in text:
                matches.append(session)
    return expected if matches == [expected] else None


async def team_chat(home, local, evidence):
    with evidence.case('registered_team_member', 'ipc') as row:
        prior = snapshot(home)['tasks']
        roster = (await local('agents.list', {}))['agents']
        assert MEMBER in {agent['id'] for agent in roster}, roster
        team = row['team'] = (await local('teams.create_from_roster', {
            'team_name': 'Workflow QA', 'leader_id': 'main', 'member_ids': [MEMBER],
            'idempotency_key': str(uuid4())}))['team_id']
        sent = await local('teams.chat.send', {'team_id': team, 'message': f'@{MEMBER} {TEAM_MARKER}',
                                                    'idempotency_key': str(uuid4())})
        assert sent['run_id'] and sent['observed'] is False, sent
        async with asyncio.timeout(25):
            while True:
                items = (await local('teams.chat.history', {'team_id': team}))['items']
                row['items'] = items
                assert not any(m['kind'] == 'system' and MEMBER in m['content'] for m in items), items
                if any(m['kind'] == 'agent' for m in items):
                    break
                await asyncio.sleep(.1)
        row.update(items=items, state=snapshot(home))
        check_team_chat(row['state'], team, items, prior)
        async with asyncio.timeout(10):
            while not (session := check_member_memory(home, team)):
                await asyncio.sleep(.1)
        row['memory_session'] = session


def check_race(task, session, receipt, sent, histories):
    assert receipt and len(sent) == len(histories) == 2 and sent[0]['run_id'] != sent[1]['run_id']
    for response, messages in zip(sent, histories):
        assert response['session_key'] == session and response['message_id'] == receipt, response
        check_receipt(task, [m for m in messages if m.get('run_id') == response['run_id']], None)


def check_cancel(task, blocks):
    results = [tool_output(block, 'cancel', task['run_id']) for block in blocks]
    assert len(results) == 2 and sorted(r['task_ids'] for r in results) == [[], [task['id']]], results
    return results


async def race_turns(local, web, commands):
    # Both transports submit before either waits for completion. The Core owns
    # serialization on a busy root. Never let a follow-up fold into its peer.
    clients = (local, web.result)
    sent = await asyncio.gather(*(call('chat.send', {**params, 'queue_mode': 'queue'})
                                  for call, params in zip(clients, commands)))
    histories = await asyncio.gather(*(finished(call, response) for call, response in zip(clients, sent)))
    return sent, [history['messages'] for history in histories]


async def held_task(home, model, call, prior, value, row, audit):
    sent = await call('chat.send', {'message': f'/workflow run {TEMPLATE} {value}', 'mode': 'work', 'stream': True})
    history = await finished(call, sent)
    assert await asyncio.to_thread(model.blocked.wait, 20), 'child did not reach provider'
    row['session'] = key = sent['session_key']
    row['state'] = state = snapshot(home)
    task, = new_tasks(state, prior, 1)
    check_launch({**state, 'tasks': [task]}, TEMPLATE, None, task['run_id'], [task['id']])
    check_receipt(task, history['messages'], None)
    assert task['status'] == 'in_progress', task
    row['dispatch'] = dispatch = dispatch_for(home, task, key)
    audit.workflow(task, dispatch)
    return sent, task


async def wait_transition(home, prior, task, status, row):
    async with asyncio.timeout(15):
        while True:
            row['after'] = state = snapshot(home)
            current, = new_tasks(state, prior, 1)
            if current['status'] == status:
                assert current == dict(task, status=status), current
                if status != 'completed':
                    row['final_dispatch'] = dispatch_for(home, current, row['session'])
                return current
            assert current['status'] == 'in_progress', current
            await asyncio.sleep(.1)


async def candidate_cases(home, local, web, other, user, model, evidence, audit, foreign_session):
    with model.held_child(INPUT):
        with evidence.case('zero_team', 'web') as row:
            sent, original = await held_task(home, model, web.result, [], INPUT, row, audit)
            key, receipt = sent['session_key'], sent['message_id']
        with evidence.case('replay_same_message', 'ipc+web') as row:
            command = {'message': COMMAND, 'mode': 'work', 'stream': True, 'session_key': key, 'retry_message_id': receipt}
            replies, messages = await race_turns(local, web, [command, command])
            row.update(session=key, turns=[r['run_id'] for r in replies], run_id=original['run_id'])
            check_race(original, key, receipt, replies, messages)
            assert snapshot(home)['tasks'] == [original] and not model.release.is_set()
            row['dispatch'] = dispatch_for(home, original, key)
    with evidence.case('status_after_replay', 'ipc') as row:
        row['session'] = key
        original = await wait_transition(home, [], original, 'completed', row)
        row['archived'] = await archived(home, original['run_id'], key)
        dispatch = row['dispatch'] = dispatch_for(home, original, key)
        prompt = model.plan('inspect', 'status', original['run_id'])
        await send_turn(local, prompt, key, mode='work', baseline=False)
        row['status'] = check_status(model.results['inspect'], original, dispatch)
        check_client_status(await local('chat.history', {'session_key': key}), row['status'])
        assert await archived(home, original['run_id'], key) == row['archived']
        foreign = await local('chat.history', {'session_key': foreign_session})
        assert original['run_id'] not in json.dumps(foreign['messages'])
        assert 'error' in await other.call('chat.history', {'session_key': key})
        rejected = await web.call('chat.send', {**command, 'session_key': foreign_session})
        assert rejected['error']['code'] == -32602 and 'receipt' in rejected['error']['message'], rejected
    with evidence.case('explicit_request', 'ipc+web') as row:
        # Equal template and input do not authorize coalescing distinct turns.
        left, right = await asyncio.gather(send_turn(local, REQUEST, mode='work', baseline=False),
                                          send_turn(web.result, COMMAND, mode='work', baseline=False))
        assert len({key, left, right}) == 3
        row['tool_result'] = model.results['explicit']
        assert not row['tool_result'].get('is_error'), row
        previews = await local('workflow.pending', {'session': left})
        pending, = previews['pending']
        assert pending['name'] == TEMPLATE and pending['session'] == left and not pending.get('run_id'), pending
        with closing(sqlite3.connect(home / 'data' / 'coord.db')) as db:
            assert db.execute('SELECT count(*) FROM coord_runs WHERE session=?', (left,)).fetchone() == (0,)
        assert len(snapshot(home)['tasks']) == 2
        confirmation = {'session': left, 'pending_id': pending['pending_id'], 'accepted': True}
        assert 'error' in await other.call('workflow.confirm', confirmation)
        receipt = await local('workflow.confirm', confirmation)
        assert receipt['request_id'] == pending['request_id'], receipt
        run = receipt['run_id']
        assert run and (await local('workflow.confirm', confirmation))['run_id'] == run
        row['confirmation'] = receipt
        state = await settled(home, row, prior=[original], count=2)
        task, = [t for t in state['tasks'] if t['run_id'] == run]
        peer, = [t for t in state['tasks'] if t != task]
        history = await web.result('chat.history', {'session_key': right})
        check_receipt(peer, history['messages'], None)
        assert run not in json.dumps(history['messages'])
        row['launches'] = []
        for current, session in [(task, left), (peer, right)]:
            check_launch({**state, 'tasks': [current]}, TEMPLATE, None, current['run_id'], [current['id']])
            count = await archived(home, current['run_id'], session)
            dispatch = dispatch_for(home, current, session)
            audit.workflow(current, dispatch)
            row['launches'].append({'session': session, 'run': current['run_id'], 'archived': count, 'dispatch': dispatch})
    prior = [original, task, peer]
    value = INPUT + '-cancel'
    with evidence.case('concurrent_cancel', 'ipc+web') as row, model.held_child(value, abandon=True):
        launch, active = await held_task(home, model, local, prior, value, row, audit)
        names = ['cancel_ipc', 'cancel_web']
        commands = [{'message': model.plan(name, 'cancel', active['run_id']), 'mode': 'work', 'stream': True,
                         'session_key': launch['session_key']} for name in names]
        replies, _ = await race_turns(local, web, commands)
        row['turns'] = [r['run_id'] for r in replies]
        assert all(r['session_key'] == launch['session_key'] for r in replies), replies
        row['results'] = check_cancel(active, [model.results[name] for name in names])
        prior.append(await wait_transition(home, prior, active, 'cancelled', row))
    value = INPUT + '-revoked'
    with evidence.case('revoke_running_author', 'other') as row, model.held_child(value, abandon=True):
        launch, active = await held_task(home, model, other.result, prior, value, row, audit)
        assert 'error' in await web.call('chat.history', {'session_key': launch['session_key']})
        assert other.socket.close_code is None
        update = await web.result('users.update', {'user_id': user, 'status': 'deactivated'})
        assert update['user']['status'] == 'deactivated' and update['revoked_devices'] >= 1, update
        row['revoked_devices'] = update['revoked_devices']
        prior.append(await wait_transition(home, prior, active, 'paused', row))
    with evidence.case('stale_receipt', 'web') as row:
        definition = (await web.result('tools.invoke', invocation('describe', TEMPLATE)))['result']['definition']
        definition['steps'][0]['prompt'] += ' Revised.'
        saved = await web.result('tools.invoke', {'tool_name': 'workflow', 'agent_id': 'main',
                                            'arguments': {'action': 'save', 'definition': definition}})
        assert saved['result']['action'] == 'save', saved
        row['reply'] = reply = await web.call('chat.send', command)
        assert reply['error']['code'] == -32602 and 'receipt' in reply['error']['message'], reply
        state = row['state'] = snapshot(home)
        assert len(state['tasks']) == len(prior) and all(t in state['tasks'] for t in prior), state
    await team_chat(home, local, evidence)


async def exercise(home, port, rpc, model, evidence, baseline, audit):
    lock = asyncio.Lock()

    async def local(method, params):
        async with lock:
            response = await asyncio.to_thread(rpc, method, params)
        if method == 'chat.send':
            audit.track('ipc', response)
        return response

    async def drain_ipc(stop):
        # desktop_rpc consumes notifications on reads. Drive a read barrier
        # during provider holds and WebSocket-only phases, never two readers.
        while not stop.is_set():
            await local('sessions.list', {})
            await asyncio.sleep(.2)

    def toggle(item, enabled):
        receipt = rpc(SET, {**edit(item, enabled), 'idempotency_key': f'workflow-dual-{enabled}'})
        assert receipt['outcome'] == 'applied', receipt
        state = 'ready' if enabled else 'disabled'
        return assert_state(wait_state(rpc, state), enabled, enabled, state)

    with evidence.case('ipc_before_enable', 'ipc') as row:
        disabled = assert_state(wait_state(rpc, 'disabled'), False, False, 'disabled')
        rpc('sessions.list', {})
        row['state'] = snapshot(home)
        check_no_team(row['state'])
    with evidence.case('enable_gateway', 'ipc'):
        ready = toggle(disabled, True)
        ticket = rpc('gateway.ticket.create', {})['ticket']
    async with AsyncExitStack() as stack:
        with evidence.case('pair_panel', 'web') as row:
            web, owner = await stack.enter_async_context(panel(port, ticket, audit, 'web'))
            ws = web.socket
            row['user'] = owner
            described = (await web.result('tools.invoke', invocation('describe', LEGACY)))['result']['definition']
            assert described['name'] == LEGACY and described['steps'][0]['agent'] == 'main', described

        if not baseline:
            with evidence.case('member_requires_team', 'web') as row:
                assert described.get('binding', 'members') == 'members', described
                # An agent named like a built-in role still needs a team without explicit binding.
                unbound = dict(described, name='qa-unbound')
                unbound.pop('binding', None)
                unbound['steps'][0]['agent'] = 'explore'
                (home / 'workflows' / 'qa-unbound.json').write_text(json.dumps(unbound))
                for name in (LEGACY, 'qa-unbound'):
                    sent = await web.result('chat.send', {'message': f'/workflow run {name} {INPUT}',
                                                          'mode': 'work', 'stream': True})
                    history = await finished(web.result, sent)
                    assert 'team' in json.dumps(history['messages']).lower(), history
                    row['state'] = snapshot(home)
                    check_no_team(row['state'])

        with evidence.case('zero_team' if baseline else 'untrusted_rpc', 'web') as row:
            reply = await web.call('tools.invoke', invocation('run', TEMPLATE, input=INPUT))
            row['reply'] = reply
            row['state'] = snapshot(home)
            check_no_team(row['state'])
            assert 'error' in reply, reply
            row['outcome'] = check_denial({'is_error': True, 'content': reply['error']['message']},
                                          baseline=baseline)

        async def negative(event, owner, call):
            with evidence.case(event, owner) as row:
                row['session'] = await send_turn(call, DENIALS[event], mode='work', baseline=baseline)
                with model.lock:
                    row['tool_result'] = model.results.get(event)
                    row['sent'] = sorted(model.sent)
                row['state'] = snapshot(home)
                check_no_team(row['state'])
                row['outcome'] = check_denial(row['tool_result'], baseline=baseline)
                return row['session']

        async with asyncio.TaskGroup() as group:
            ipc = group.create_task(negative('ordinary_parallel', 'ipc', local))
            remote = group.create_task(negative('negated', 'web', web.result))
        assert ipc.result() != remote.result()
        if not baseline:
            with evidence.case('private_observer', 'other') as row:
                created = await web.result('users.create', {'display_name': 'Workflow QA', 'role': 'admin'})
                user = created['user']['user_id']
                ticket = (await local('gateway.ticket.create', {'user_id': user}))['ticket']
                other, paired = await stack.enter_async_context(panel(port, ticket, audit, 'other'))
                assert paired == user != owner
                row['session'] = await send_turn(other.result, 'Private observer online.', mode='work', baseline=False)
            stop = asyncio.Event()
            pump = asyncio.create_task(drain_ipc(stop))
            try:
                await candidate_cases(home, local, web, other, user, model, evidence, audit, ipc.result())
            finally:
                stop.set()
                await pump
        else:
            with evidence.case('legacy_template', 'web') as row:
                team = (await web.result('teams.create', {'name': 'Workflow QA', 'leader_id': 'main'}))['team_id']
                args = invocation('run', LEGACY, input=INPUT, team_id=team)
                row['receipt'] = result = await web.result('tools.invoke', args)
                state = await settled(home, row)
                check_launch(state, LEGACY, team, result['result']['run_id'], result['result']['task_ids'])
        with evidence.case('disable_gateway', 'ipc'):
            assert ws.close_code is None
            await asyncio.to_thread(toggle, ready, False)
            await asyncio.wait_for(ws.wait_closed(), timeout=5)
            assert ws.close_code == 1001, ws.close_code
    with evidence.case('ipc_after_disable', 'ipc') as row:
        row['session'] = await send_turn(local, 'Confirm the local connection.', mode='work', baseline=baseline)
        history = rpc('chat.history', {'session_key': ipc.result()})
        assert DENIALS['ordinary_parallel'] in str(history['messages'])
        assert DENIALS['negated'] not in str(history['messages'])
    with evidence.case('live_event_ownership', 'ipc+web') as row:
        audit.report(row)


def verify_restart(home, rpc, prior, audit, row):
    # Check persisted history and dispatch identity after a graceful IPC stop.
    # No public RPC can interrupt the scheduler between reservation and send.
    original = next(iter(audit.dispatches))
    root = audit.dispatches[original]['root']
    history = rpc('chat.history', {'session_key': root})
    state = row['state'] = snapshot(home)
    # All live sessions have stopped before the restart comparison.
    assert state == prior and len(state['tasks']) == len(audit.dispatches), state
    row['dispatches'] = {}
    for task in state['tasks']:
        run = task['run_id']
        if run == original:
            check_receipt(task, history['messages'], None)
        old = audit.dispatches[run]
        current = row['dispatches'][run] = dispatch_for(home, task, old['root'])
        assert (current['child'], current['turn']) == (old['child'], old['turn']), current


class ReviewScript(Script):
    def tool_turn(self, messages, tools):
        with self.lock:
            if not self.actions:
                return None
            key, args = next(reversed(self.actions.items()))
            for msg in messages:
                for block in msg.get('content', []):
                    if isinstance(block, dict) and block.get('tool_use_id') == key:
                        self.results[key] = block
            if key in self.sent:
                return None
            if 'workflow_step_review' in tools:
                self.sent.add(key)
                return key, 'workflow_step_review', args
            if 'tool_search' in tools and 'search_' + key not in self.sent:
                self.sent.add('search_' + key)
                return 'search_' + key, 'tool_search', {'query': 'workflow_step_review'}
        return None


def exercise_review(binary, output, evidence):
    model = ReviewScript()
    with profile(output, model, memory=True, candidate=True) as (home, _), \
            evidence.case('human_only_review', 'ipc') as row:
        step = {'id': 'check', 'agent': 'explore', 'prompt': 'QA_REVIEW',
                'review': True, 'humanApprovalRequired': True}
        (home / 'workflows' / 'qa-review.json').write_text(json.dumps({'name': 'qa-review', 'binding': 'roles', 'steps': [step]}))
        with start_desktop(binary, home, output, name='review') as (rpc, _):
            async def call(method, params):
                return await asyncio.to_thread(rpc, method, params)

            def send(text, **params):
                sent = rpc('chat.send', {'message': text, 'mode': 'work', 'stream': True, **params})
                asyncio.run(finished(call, sent))
                return sent['session_key']

            session = send('/workflow run qa-review verify')
            deadline = time.monotonic() + 25
            while True:
                row['state'] = state = snapshot(home)
                if state['tasks'] and state['tasks'][0]['status'] == 'waiting_review':
                    break
                assert time.monotonic() < deadline, state
                time.sleep(.1)
            task, = state['tasks']
            for key, text, expected in [('agent', 'Inspect the step for me.', 'waiting_review'),
                                        ('user', f"approve {task['run_id']} {task['id']}", 'completed')]:
                model.actions[key] = {'action': 'approve', 'task_id': task['id']}
                send(text, session_key=session)
                row[key] = model.results.get(key)
                assert row[key] and bool(row[key].get('is_error')) == (key == 'agent'), row
                if key == 'agent':
                    assert 'requires user approval' in str(row[key]), row
                assert snapshot(home)['tasks'][0]['status'] == expected, row


class ParallelScript(Script):
    """A serial executor cannot pass the two-way rendezvous."""
    def __init__(self):
        super().__init__()
        self.arrivals = {}
        self.both = Event()
        self.joined = []

    def respond(self, body):
        history = json.dumps(body.get('messages', []))
        if 'QA_JOIN' in history:
            self.joined.append(all(f'QA_RESULT_{side}' in history for side in ('LEFT', 'RIGHT')))
            return 'QA_MERGED'
        for side in ('LEFT', 'RIGHT'):
            if f'QA_START_{side}' in history:
                with self.lock:
                    self.arrivals.setdefault(side, []).append(time.perf_counter_ns())
                    if len(self.arrivals) == 2:
                        self.both.set()
                if not self.both.wait(12):
                    return 'QA_SERIAL'
                return f'QA_RESULT_{side}'
        return super().respond(body)

    def verify(self):
        assert self.joined == [True], self.joined
        assert self.both.is_set() and all(len(times) == 1 for times in self.arrivals.values()), self.arrivals


def exercise_parallel(binary, output, evidence):
    model = ParallelScript()
    steps = [{'id': side.lower(), 'agent': 'explore', 'prompt': f'QA_START_{side}'} for side in ('LEFT', 'RIGHT')]
    steps.append({'id': 'join', 'agent': 'explore', 'prompt': 'QA_JOIN', 'dependsOn': ['left', 'right']})
    with profile(output, model, memory=True, candidate=True) as (home, _), \
            evidence.case('parallel_join', 'ipc') as row:
        row.update(graph='fork_join', arrivals=model.arrivals, joined=model.joined)
        (home / 'workflows' / 'qa-parallel.json').write_text(json.dumps({'name': 'qa-parallel', 'binding': 'roles', 'steps': steps}))
        with start_desktop(binary, home, output, name='parallel') as (rpc, _):
            sent = rpc('chat.send', {'message': '/workflow run qa-parallel graph', 'mode': 'work', 'stream': True})
            deadline = time.monotonic() + 30
            while True:
                row['state'] = state = snapshot(home)
                tasks = state['tasks']
                if len(tasks) == 3 and all(t['status'] == 'completed' for t in tasks):
                    break
                assert time.monotonic() < deadline, state
                time.sleep(.1)
            assert {t['step'] for t in tasks} == {'left', 'right', 'join'}, tasks
            assert all(t['team_id'] is None for t in tasks) and not state['members'], state
            run, = {t['run_id'] for t in tasks}
            model.verify()
            row['archived'] = asyncio.run(archived(home, run, sent['session_key'], 3))


def exercise_collect(binary, output, evidence):
    model = ParallelScript()
    with profile(output, model, memory=True, candidate=True) as (home, _), \
            evidence.case('collect_dependencies', 'ipc') as row:
        row['graph'] = 'collect'
        sources = [{'id': side.lower(), 'agent': 'explore', 'prompt': f'QA_START_{side}'}
                   for side in ('LEFT', 'RIGHT')]
        collect = {'id': 'join', 'kind': 'collect', 'agent': '', 'prompt': '',
                   'collectFrom': ['right', 'left'], 'dependsOn': ['left']}
        for name, first in [('qa-cycle', dict(sources[0], dependsOn=['join'])), ('qa-collect', sources[0])]:
            join = dict(collect, dependsOn=[]) if name == 'qa-cycle' else collect
            (home / 'workflows' / f'{name}.json').write_text(json.dumps({
                'name': name, 'binding': 'roles', 'steps': [first, sources[1], join]}))
        with start_desktop(binary, home, output, name='collect') as (rpc, _):
            async def call(method, params):
                return await asyncio.to_thread(rpc, method, params)

            row['rejection'] = assert_rpc_error(rpc, 'chat.send', {
                'message': '/workflow run qa-cycle graph', 'mode': 'work', 'stream': True,
            }, 'Workflow template is unavailable or invalid')
            check_no_team(snapshot(home))
            sent = rpc('chat.send', {'message': '/workflow run qa-collect graph', 'mode': 'work', 'stream': True})
            asyncio.run(finished(call, sent))
            deadline = time.monotonic() + 30
            while True:
                tasks = snapshot(home)['tasks']
                if len(tasks) == 3 and all(t['status'] == 'completed' for t in tasks):
                    break
                assert time.monotonic() < deadline, tasks
                time.sleep(.1)
            ids = {task['step']: task['id'] for task in tasks}
            with closing(sqlite3.connect((home / 'data' / 'coord.db').as_uri() + '?mode=ro', uri=True)) as db:
                deps = db.execute('SELECT depends_on FROM coord_task_dependencies WHERE task_id=?',
                                  (ids['join'],)).fetchall()
                row['edges'] = len(deps)
                assert sorted(d[0] for d in deps) == sorted([ids['left'], ids['right']]), deps
                result, = db.execute('SELECT result FROM coord_tasks WHERE id=?', (ids['join'],)).fetchone()
                assert result == 'QA_RESULT_RIGHT\n\nQA_RESULT_LEFT', result
                row['result'] = result


def exercise_interruption(binary, output, model, evidence):
    value = INPUT + '-interrupted'
    with profile(output, model, memory=True, candidate=True) as (home, _), \
            evidence.case('interrupt_active_child', 'ipc') as row:
        with model.held_child(value, abandon=True), boot(
                binary, home, output, 'interrupted', '--desktop-ipc-auto', '--desktop-local',
                '--desktop-shutdown-stdin', isolate_helpers=True) as (process, _):
            endpoint = native_endpoint(binary, home, process)
            with desktop_rpc(endpoint, name='workflow-interrupt') as rpc:
                wait_state(rpc, 'disabled')

                async def local(method, params):
                    return await asyncio.to_thread(rpc, method, params)

                sent, task = asyncio.run(held_task(home, model, local, [], value, row, Audit()))
                before = row['dispatch']
                assert before['phase'] == 'active', before
                process.kill()
                assert process.wait(timeout=10) < 0
        with start_desktop(binary, home, output, name='recovered') as (rpc, _):
            deadline = time.monotonic() + 30
            while True:
                current, = snapshot(home)['tasks']
                assert current['id'] == task['id'], current
                after = dispatch_for(home, current, sent['session_key'])
                if after['phase'] == 'unknown' or time.monotonic() >= deadline:
                    break
                time.sleep(0.2)
            check_interruption(before, after, current)
            history = rpc('chat.history', {'session_key': sent['session_key']})
            check_receipt(current, history['messages'], None)
            row['recovered'] = after


def run(binary, output, baseline):
    output.mkdir(parents=True, exist_ok=True)
    if not baseline:
        lifecycle = runpy.run_path(str(Path(__file__).parent / "team_coordination/lifecycle.py"))
        binary = lifecycle["stage_gateway"](binary, output / "install")
    model = Script()
    path = output / 'workflow.jsonl'
    audit = Audit()
    with path.open('w', encoding='utf-8') as stream, profile(
            output, model, memory=True, candidate=not baseline) as (home, port):
        if not baseline:
            # Complete first-open verification of the packaged binary before racing IPC discovery.
            subprocess.run([str(binary), '--version'], env=fixture_env(home), check=True, timeout=60)
        evidence = Evidence(stream, baseline)
        with start_desktop(binary, home, output, lambda frame: audit.add('ipc', frame)) as (rpc, _):
            asyncio.run(exercise(home, port, rpc, model, evidence, baseline, audit))
            if not baseline:
                prior = snapshot(home)
        if not baseline:
            with evidence.case('graceful_restart', 'ipc') as row, \
                    start_desktop(binary, home, output, name='restarted') as (rpc, _):
                verify_restart(home, rpc, prior, audit, row)
            exercise_interruption(binary, output, Script(), evidence)
            exercise_parallel(binary, output, evidence)
            exercise_collect(binary, output, evidence)
            exercise_review(binary, output, evidence)
    print(path)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--baseline', action='store_true', help='Expect a team requirement and run a legacy template')
    args = parser.parse_args()
    run(args.server.resolve(), args.output.resolve(), args.baseline)
