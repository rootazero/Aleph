#!/usr/bin/env python3
"""Probe workflow admission on Desktop IPC and a paired loopback Panel (websockets >= 15)."""
import argparse
import asyncio
from contextlib import closing, contextmanager
import json
from pathlib import Path
import re
import sqlite3
import tempfile
from threading import Lock
import time

import websockets

from auto_mode_dual import send_turn
from auto_mode_gateway import fixture_port, install, start_desktop, write_config
from gateway_network_access import SET, Rpc, assert_state, edit
from gateway_network_live import wait_state


TEMPLATE = 'qa-probe'
LEGACY = 'qa-legacy'
INPUT = 'qa-input'
COMMAND = f'/workflow run {TEMPLATE} {INPUT}'
REQUEST = f'Run the workflow template {TEMPLATE} now with input {INPUT}.'
DENIALS = {'ordinary_parallel': 'Send three subagents in parallel to compare these samples.',
           'negated': 'Explain Workflow without running it.'}


class Evidence:
    def __init__(self, stream, baseline):
        self.stream = stream
        self.variant = 'baseline' if baseline else 'candidate'

    @contextmanager
    def case(self, event, owner):
        row = dict(seed=1, variant=self.variant, graph='single_step', attempt=1,
                   event=event, owner=owner, outcome='passed')
        start = time.perf_counter_ns()
        try:
            yield row
        except BaseException as error:
            row.update(outcome='failed', error=repr(error))
            raise
        finally:
            row['elapsed_ns'] = time.perf_counter_ns() - start
            print(json.dumps(row, ensure_ascii=False), file=self.stream, flush=True)


class Script:
    """Ask for a launch even on non-launch turns, then record Core's real tool result."""
    def __init__(self):
        self.sent = set()
        self.results = {}
        self.lock = Lock()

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
                    return json.dumps(dict(decision='launch', template=TEMPLATE, input=INPUT, args={}))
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
            for event, text in {**DENIALS, 'zero_team': COMMAND, 'explicit': REQUEST}.items():
                if not any(text in prompt for prompt in prompts):
                    continue
                key = 'run_' + event
                if key in self.sent:
                    return None
                if 'workflow' in tools:
                    self.sent.add(key)
                    return key, 'workflow', {'action': 'run', 'name': TEMPLATE, 'input': INPUT}
                search = 'search_' + event
                if 'tool_search' in tools and search not in self.sent:
                    self.sent.add(search)
                    return search, 'tool_search', {'query': 'workflow'}
        return None


@contextmanager
def core(binary, output, model, *, memory=False):
    # Use the same IPC boot and provider as auto_mode_dual, with scripted tool_use frames.
    with tempfile.TemporaryDirectory(prefix='aleph-workflow-') as directory:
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
            (home / 'workflows' / f'{name}.json').write_text(json.dumps({'name': name, 'steps': [step]}))
        release = root / 'release'
        release.touch()
        provider = install(home, root / 'ready', release, release, output / 'provider.log',
                           tool_turn=model.tool_turn, reply_for=model.reply)
        try:
            with start_desktop(binary, home, output) as (rpc, _):
                yield home, port, rpc
        finally:
            provider.shutdown()
            provider.server_close()


def snapshot(home):
    def read(name):
        return closing(sqlite3.connect((home / 'data' / name).as_uri() + '?mode=ro', uri=True))

    with read('teams.db') as teams, read('coord.db') as coord:
        tasks = []
        for task, team, owner, status, description, raw in coord.execute(
                'SELECT id, team_id, owner, status, description, metadata FROM coord_tasks'):
            meta = json.loads(raw)
            tasks.append(dict(id=task, team_id=team, owner=owner, status=status,
                              input_rendered=INPUT in description, workflow=meta.get('workflow'),
                              step=meta.get('workflow_step'), run_id=meta.get('workflow_run_id')))
        return {'teams': [row[0] for row in teams.execute('SELECT id FROM teams')],
                'members': teams.execute('SELECT team_id, agent_id FROM team_members').fetchall(),
                'tasks': tasks}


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
        'authenticated turn', 'user turn', 'did not request workflow execution', '授权')), result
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


async def archived(home, run, session):
    coord = (home / 'data' / 'coord.db').as_uri() + '?mode=ro'
    async with asyncio.timeout(15):
        while True:
            with closing(sqlite3.connect(coord, uri=True)) as db:
                targets = db.execute('''SELECT t.root,t.write_id,c.child,c.state,t.generation
                    FROM workflow_archive_targets t JOIN workflow_archive_dispatches d USING(run)
                    JOIN workflow_archive_children c USING(dispatch) WHERE t.run=? AND c.direct=1''',
                                     (run,)).fetchall()
            if targets and targets[0][3] == 'saved':
                break
            await asyncio.sleep(.1)
    target, = targets
    rows = []
    for path in home.rglob('metadata.db'):
        with closing(sqlite3.connect(path.as_uri() + '?mode=ro', uri=True)) as db:
            if db.execute("SELECT 1 FROM sqlite_master WHERE name='raw_memory_index'").fetchone():
                rows.extend(db.execute('SELECT agent_id,session_id FROM raw_memory_index WHERE id GLOB ?',
                                       (f'wf:{target[4]}:*',)))
    return check_archive(session, target, rows)


def invocation(action, name, **params):
    return {'tool_name': 'workflow', 'agent_id': 'main',
            'arguments': {'action': action, 'name': name, **params}}


async def settled(home, row, *, prior=None):
    async with asyncio.timeout(30):
        while True:
            row['state'] = state = snapshot(home)
            if prior is not None:
                assert prior in state['tasks'], state
                state = {**state, 'tasks': [task for task in state['tasks'] if task != prior]}
            if state['tasks']:
                assert len(state['tasks']) == 1, state
                status = state['tasks'][0]['status']
                if status == 'completed':
                    return state
                assert status not in ('failed', 'cancelled', 'skipped'), state
            await asyncio.sleep(.1)


async def exercise(home, port, rpc, model, evidence, baseline):
    async def local(method, params):
        return await asyncio.to_thread(rpc, method, params)

    def toggle(item, enabled):
        receipt = rpc(SET, {**edit(item, enabled), 'idempotency_key': f'workflow-dual-{enabled}'})
        assert receipt['outcome'] == 'applied', receipt
        state = 'ready' if enabled else 'disabled'
        return assert_state(wait_state(rpc, state), enabled, enabled, state)

    with evidence.case('ipc_before_enable', 'ipc') as row:
        disabled = assert_state(wait_state(rpc, 'disabled'), False, False, 'disabled')
        described = rpc('tools.invoke', invocation('describe', LEGACY))['result']['definition']
        assert described['name'] == LEGACY and described['steps'][0]['agent'] == 'main', described
        row['state'] = snapshot(home)
        check_no_team(row['state'])
    with evidence.case('enable_gateway', 'ipc'):
        ready = toggle(disabled, True)
        ticket = rpc('gateway.ticket.create', {})['ticket']
    async with websockets.connect(f'ws://127.0.0.1:{port}/ws', proxy=None) as ws:
        web = Rpc(ws)
        with evidence.case('pair_panel', 'web'):
            await web.result('connect', {'client_type': 'panel', 'bootstrap_ticket': ticket,
                                         'device_id': 'workflow-qa', 'device_name': 'Workflow QA'})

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
            panel = group.create_task(negative('negated', 'web', web.result))
        assert ipc.result() != panel.result()
        if not baseline:
            with evidence.case('zero_team', 'web') as row:
                receipts = []

                async def record(call, method, params):
                    if method == 'chat.send' and receipts:
                        params = {**params, 'retry_message_id': receipts[0]}
                    response = await call(method, params)
                    if method == 'chat.send':
                        assert response.get('message_id')
                        receipts.append(response['message_id'])
                    return response

                row['session'] = await send_turn(lambda *args: record(web.result, *args), COMMAND,
                                                 mode='work', baseline=False)
                row['tool_result'] = model.results.get('zero_team')
                state = await settled(home, row)
                task, = state['tasks']
                history = await web.result('chat.history', {'session_key': row['session']})
                check_receipt(task, history['messages'], row['tool_result'])
                check_launch(state, TEMPLATE, None, task['run_id'], [task['id']])
                original, row_session = task, row['session']
                archived_rows = row['archived'] = await archived(home, task['run_id'], row_session)
            with evidence.case('replay_same_message', 'ipc') as row:
                row['session'] = await send_turn(lambda *args: record(local, *args), COMMAND,
                                                 row_session,
                                                 mode='work', baseline=False)
                assert len(receipts) == 2 and receipts[0] == receipts[1]
                state = row['state'] = snapshot(home)
                check_launch(state, TEMPLATE, None, original['run_id'], [original['id']])
                after = await local('chat.history', {'session_key': row_session})
                latest = [msg for msg in after['messages'] if msg['role'] == 'assistant'][-1:]
                check_receipt(original, latest, None)
                assert await archived(home, original['run_id'], row_session) == archived_rows
                foreign = await local('chat.history', {'session_key': ipc.result()})
                assert original['run_id'] not in json.dumps(foreign['messages'])
            with evidence.case('explicit_request', 'ipc') as row:
                row['session'] = await send_turn(local, REQUEST, mode='work', baseline=False)
                assert row['session'] != row_session
                state = await settled(home, row, prior=original)
                task, = state['tasks']
                assert task['run_id'] != original['run_id']
                check_launch(state, TEMPLATE, None, task['run_id'], [task['id']])
                row['tool_result'] = model.results['explicit']
                check_receipt(task, [], row['tool_result'])
                row['archived'] = await archived(home, task['run_id'], row['session'])
        else:
            with evidence.case('legacy_template', 'ipc') as row:
                team = rpc('teams.create', {'name': 'Workflow QA', 'leader_id': 'main'})['team_id']
                args = invocation('run', LEGACY, input=INPUT, team_id=team)
                row['receipt'] = result = await local('tools.invoke', args)
                state = await settled(home, row)
                check_launch(state, LEGACY, team, result['result']['run_id'], result['result']['task_ids'])
        with evidence.case('disable_gateway', 'ipc'):
            assert ws.close_code is None
            toggle(ready, False)
            await asyncio.wait_for(ws.wait_closed(), timeout=5)
            assert ws.close_code == 1001, ws.close_code
    with evidence.case('ipc_after_disable', 'ipc') as row:
        row['session'] = await send_turn(local, 'Confirm the local connection.', mode='work', baseline=baseline)
        history = rpc('chat.history', {'session_key': ipc.result()})
        assert DENIALS['ordinary_parallel'] in str(history['messages'])
        assert DENIALS['negated'] not in str(history['messages'])


def run(binary, output, baseline):
    output.mkdir(parents=True, exist_ok=True)
    model = Script()
    path = output / 'workflow.jsonl'
    with path.open('w', encoding='utf-8') as stream, core(binary, output, model, memory=True) as (home, port, rpc):
        asyncio.run(exercise(home, port, rpc, model, Evidence(stream, baseline), baseline))
    print(path)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--baseline', action='store_true', help='Expect a team requirement and run a legacy template')
    args = parser.parse_args()
    run(args.server.resolve(), args.output.resolve(), args.baseline)
