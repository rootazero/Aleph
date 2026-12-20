#!/usr/bin/env python3
"""Run isolated collaboration contracts against a real Gateway and companion."""

import argparse
import json
import os
import runpy
import shutil
import sqlite3
import statistics
import subprocess
import threading
import time
from contextlib import closing, contextmanager
from http.client import HTTPConnection
from pathlib import Path

from lifecycle import fixture, gateway_run, opened, stage_gateway
from websockets.sync.client import connect

CASES = {
    'default': 'Alphabetize these labels: copper, amber, blue.',
    'coder': 'Implement an integer sum in Python and include two unit tests in the reply.',
    'explore': 'Trace the read-only call chain from foo() to bar() in this snippet: def foo(): return bar().',
    'researcher': 'Compare two supplied sources and cite both: memo A says 4 units, memo B says 6 units.',
    'plan': 'Propose milestones, dependencies and tradeoffs for a migration without modifying files.',
    'verify': 'Independently check the acceptance condition x > 0 against the delivered x = 0. Give a counterexample.',
    'loop-auditor': 'Audit the last three iterations of a repeated optimization. Remeasure the median of 3, 7, 5 and report the evidence.',
}


def stream(answer):
    block = answer['content'][0]
    if block['type'] == 'text':
        return b''.join(fixture['chat_events'](answer))
    events = [
        ('message_start', dict(message=answer | dict(content=[], stop_reason=None))),
        ('content_block_start', dict(index=0, content_block=block | dict(input={}))),
        (
            'content_block_delta',
            dict(index=0, delta=dict(type='input_json_delta', partial_json=json.dumps(block['input']))),
        ),
        ('content_block_stop', dict(index=0)),
        ('message_delta', dict(delta=dict(stop_reason='tool_use'), usage=answer['usage'])),
        ('message_stop', {}),
    ]
    return b''.join(
        f'event: {name}\ndata: {json.dumps(data | dict(type=name))}\n\n'.encode() for name, data in events
    )


def propose(state):
    results = {task['step']: task['result'] for task in state['tasks'] if task['status'] == 'completed'}
    team = 'main' in state['executors']
    if not results:
        reason = 'Request measurements'
        change = dict(action='add', step='sample', owner='main' if team else 'researcher',
                      task=state['goal'], deliverable='Evidence')
    else:
        first, second = results['sample'].split(',')
        if first != second and 'crosscheck' not in results:
            reason = 'Conflicting measurements require verification'
            change = dict(action='add', step='crosscheck', owner='main' if team else 'verify',
                          task='Resolve conflicting measurements', deliverable='Evidence')
        else:
            reason = 'Verification complete' if first != second else 'Measurements agree'
            change = dict(action='summarize', evidence=list(results),
                          summary=results.get('crosscheck', 'QA_AGREEMENT'))
    return dict(id=f'p{state["version"]}', version=state['version'], reason=reason, changes=[change])


def check_swarm_feedback(rpc, model, report, backend):
    for measurements, suffix, owners, summary in [
        ('4,6', '', ['researcher', 'verify'], 'QA_CONFLICT_REVIEWED'),
        ('4,4', '_agreement', ['researcher'], 'QA_AGREEMENT'),
    ]:
        model.measurements = measurements
        start = len(model.samples)
        session = send(rpc, '/swarm "Compare the two measurements"')

        def settled():
            return next((row for row in rpc('swarm.list_runs', session=session)['runs']
                         if row['swarm']['state'] in ('budget', 'completed', 'failed')), None)

        swarm = report[backend + '_swarm' + suffix] = wait_for(settled, 45)
        assert swarm['swarm']['state'] == 'completed' and swarm['swarm']['summary'] == summary, swarm
        assert [step['owner'] for step in swarm['steps']] == owners, swarm
        assert swarm['steps'][0]['result'] == measurements, swarm
        feedback = model.samples[start:]
        assert len(feedback) == len(owners) + 1 and feedback[1]['tasks'][0]['result'] == measurements, feedback


def check_notices(notices, deliveries):
    expected = [(run, version) for run, version, _, published in notices if published == 1]
    assert expected and len(expected) == len(notices) == len(set(expected)), notices
    assert sorted(expected) == sorted(deliveries), (expected, deliveries)


class Model(fixture['Model']):
    def do_POST(self):
        if self.path != '/v1/messages' or self.headers.get('x-api-key') != 'test-key':
            self.send_error(404)
            return
        req = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        last = req['messages'][-1]['content']
        text = last if isinstance(last, str) else '\n'.join(b.get('text', '') for b in last)
        system = json.dumps(req.get('system'))
        s = self.server
        block = dict(type='text', text='QA_COORDINATION_REPLY')
        if getattr(s, 'chat_gate', None) and 'QA-ORDINARY' in json.dumps(req['messages']):
            entered, release = s.chat_gate
            entered.set()
            release.wait(timeout=20)
        if not s.live and '## Task\npersonal:' in text and 'QA-SAMPLE-' in text:
            s.barrier.wait(timeout=25)
            s.release.wait(timeout=25)
            block['text'] = text.split('QA-SAMPLE-')[1].split(':')[0].upper()
        elif not s.live and 'Coordinate this goal as the specified coordinator' in system:
            state = json.loads(text)
            block['text'] = json.dumps(propose(state))
            s.samples.append(state)
        elif not s.live and '## Task\nCompare the two measurements\nEvidence' in text:
            block['text'] = s.measurements
        elif not s.live and '## Task\nResolve conflicting measurements\nEvidence' in text:
            block['text'] = 'QA_CONFLICT_REVIEWED'
        elif 'You are the Coordinator of a multi-persona group chat' in system:
            block['text'] = json.dumps(dict(respondents=[dict(persona_id='reviewer', order=1, guidance='')]))
        elif (
            getattr(s, 'pending', None)
            and s.pending[0] in json.dumps(req['messages'])
            and req.get('stream')
            and 'Return the Strategy JSON' not in text
        ):
            if s.live:
                # Forward only the synthetic task and the actual delegation schema.
                tool = next(t for t in req['tools'] if t['name'] == 'subagent')
                save(s.tool_path, tool)
                port, model = s.live
                payload = dict(
                    model=model,
                    messages=[dict(role='user', content=s.pending[0])],
                    tools=[tool],
                    max_tokens=1024,
                )
                started = time.monotonic()
                with closing(HTTPConnection('127.0.0.1', port, timeout=60)) as conn:
                    conn.request(
                        'POST',
                        '/v1/messages',
                        json.dumps(payload),
                        {'Content-Type': 'application/json', 'anthropic-version': '2023-06-01'},
                    )
                    response = conn.getresponse()
                    if response.status != 200:
                        s.live_error = f'HTTP {response.status}'
                        self.send_error(502)
                        return
                    choices = [
                        b
                        for b in json.load(response)['content']
                        if b['type'] == 'tool_use' and b['name'] == 'subagent'
                    ]
                s.sample['request_seconds'].append(time.monotonic() - started)
                s.sample['model_inputs'].extend(c['input'] for c in choices)
                if len(choices) != 1:
                    s.live_error = f'Expected one delegation, got {len(choices)}'
                    self.send_error(502)
                    return
                s.pending = (s.pending[0], 'subagent', choices[0]['input'])
            _, name, args = s.pending
            s.pending = None
            block = dict(type='tool_use', name=name, id=f'qa{len(s.calls)}', input=args)
        s.calls.append(dict(last=text[-220:], reply=block))
        answer = dict(
            id='qa',
            type='message',
            role='assistant',
            model=req['model'],
            content=[block],
            stop_reason='tool_use' if block['type'] == 'tool_use' else 'end_turn',
            usage=dict(input_tokens=8, output_tokens=8),
        )
        body = stream(answer) if req.get('stream') else json.dumps(answer).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream' if req.get('stream') else 'application/json')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)


@contextmanager
def client(address, **identity):
    # Private workflow launches require a verified principal on the Gateway.
    if not identity:
        with client(address, client_type='cli') as bootstrap:
            ticket = bootstrap('gateway.ticket.create')['ticket']
        identity = dict(client_type='panel', device_id='qa-owner-' + os.urandom(8).hex(),
                        device_name='QA owner', bootstrap_ticket=ticket)
    with connect(address, proxy=None, max_size=16 << 20) as ws:
        sequence = 0

        def rpc(method, **params):
            nonlocal sequence
            methods = [method] if isinstance(method, str) else method
            pending = {}
            for name in methods:
                sequence += 1
                pending[sequence] = name
                ws.send(json.dumps(dict(jsonrpc='2.0', method=name, id=sequence, params=params)))
            results = {}
            while pending:
                reply = json.loads(ws.recv(timeout=30))
                if reply.get('id') in pending:
                    name = pending.pop(reply['id'])
                    if 'error' in reply:
                        raise RuntimeError(name, reply['error'])
                    results[name] = reply['result']
            return results[method] if isinstance(method, str) else results

        assert rpc('connect', **identity)['authorized']
        yield rpc


def wait_for(read, seconds=20):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        result = read()
        if result:
            return result
        time.sleep(0.2)
    raise AssertionError(f'timed out after {seconds}s')


def save(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + '\n')


def templates(home):
    directory = home / 'workflows'
    directory.mkdir(exist_ok=True)
    save(
        directory / 'approval.json',
        dict(
            name='approval',
            binding='roles',
            steps=[dict(id='draft', agent='coder', prompt='QA draft', review=True)],
        ),
    )
    for name, owners in [('personal', ['explore', 'plan', 'verify']), ('room', ['main'])]:
        steps = [
            dict(id=owner, agent=owner, prompt=f'QA-SAMPLE-{owner}: compare 4 and 6') for owner in owners
        ]
        steps.append(dict(id='join', agent='', kind='collect', prompt='', collectFrom=owners))
        save(
            directory / f'{name}.json',
            dict(name=name, binding='roles' if name == 'personal' else 'members', steps=steps),
        )


@contextmanager
def sqlite_gateway(binary, root, port):
    home = root / 'home'
    aleph = home / '.aleph'
    aleph.mkdir(parents=True, mode=0o700, exist_ok=True)
    rpc_port = fixture['fixture_port']()
    fixture['write_config'](aleph, rpc_port, None, tls_enabled=False)
    with (aleph / 'config.toml').open('a') as config:
        config.write(f"""
[gateway.rate_limit.rpc_default]
max_requests = 10000
[general]
session_store_backend = "sqlite"
default_provider = "coordination-qa"
[providers.coordination-qa]
protocol = "anthropic"
enabled = true
verified = true
base_url = "http://127.0.0.1:{port}"
api_key = "test-key"
models = ["coordination-qa"]
[[personas]]
id = "reviewer"
name = "Reviewer"
system_prompt = "Provide a short review."
""")
    env = {k: os.environ[k] for k in ('PATH', 'LANG', 'TMPDIR') if k in os.environ}
    env.update(HOME=str(home), ALEPH_HOME=str(aleph), NO_PROXY='127.0.0.1')
    with (root / 'gateway.log').open('a') as log:
        gateway = fixture['Gateway'](binary, root, env, rpc_port, log)
        try:
            gateway.start(graceful_shutdown=True)
            yield f'ws://127.0.0.1:{rpc_port}/ws', aleph, gateway.child.pid
        finally:
            if gateway.child is not None:
                code = gateway.stop()
                if code:
                    raise RuntimeError(f'Gateway exited {code}')


def lifecycle(rpc, report):
    for name in ('tasks', 'teams', 'group_chat', 'workflow', 'swarm', 'subagents'):

        def setting():
            return next(
                row for row in rpc('capabilities.settings.list')['items'] if row['id'] == name + ':native'
            )

        for enabled in (False, True):
            row = setting()
            receipt = rpc(
                'capabilities.settings.set', id=row['id'], enabled=enabled, revision=row['revision']
            )
            report.setdefault('changes', []).append([name, enabled, receipt['outcome']])
            assert receipt['outcome'] == 'applied' and setting()['configured_enabled'] == enabled


def run_status(rpc, kind, team=None):
    rows = rpc(kind + '.list_runs', **({'team_id': team} if team else {}))['runs']
    return rows[0] if rows else None


def finished(rpc, kind, team=None):
    row = run_status(rpc, kind, team)
    if row and (
        row['swarm']
        and row['swarm']['state'] in ('budget', 'completed', 'failed')
        or not row['swarm']
        and row['steps']
        and all(step['status'] == 'completed' for step in row['steps'])
    ):
        return row


def send(rpc, message):
    return rpc('chat.send', message=message, channel='gui:qa-collaboration')['session_key']


def rollback(binary, baseline, first, root, report):
    def personal_tasks(db):
        return db.execute(
            "SELECT t.* FROM coord_tasks t JOIN coord_run_steps s ON s.task_id=t.id "
            "JOIN coord_runs r USING(run_id) WHERE json_type(r.spec,'$.target.personal')='object' ORDER BY t.id"
        ).fetchall()

    # Never mutate the candidate database. Inject one pending step into a stopped copy.
    assert (first / 'gateway.exit').read_text().strip() == '0'
    snapshot = root / 'snapshot'
    data = snapshot / 'home/.aleph/data'
    shutil.copytree(first / 'home/.aleph/data', data)
    with closing(sqlite3.connect(data / 'coord.db')) as db, db:
        assert db.execute('SELECT count(*) FROM coord_task_runs WHERE ended_at IS NULL').fetchone() == (0,)
        task = db.execute("SELECT id FROM coord_tasks WHERE subject='personal:explore'").fetchone()[0]
        team = db.execute('SELECT team_id FROM coord_tasks WHERE team_id IS NOT NULL LIMIT 1').fetchone()[0]
        db.execute(
            "UPDATE coord_tasks SET status='pending',claim_id=NULL,started_at=NULL,completed_at=NULL,result=NULL WHERE id=?",
            (task,),
        )
        before = db.execute('SELECT count(*) FROM coord_task_runs WHERE task_id=?', (task,)).fetchone()[0]
        original = personal_tasks(db)
        assert original
        assert db.execute('SELECT count(*) FROM coord_tasks WHERE locked_by IS NOT NULL').fetchone() == (0,)
    with fixture['ThreadingHTTPServer'](('127.0.0.1', 0), fixture['Model']) as model:
        model.completed = []
        threading.Thread(target=model.serve_forever, daemon=True).start()
        try:
            with (
                gateway_run(baseline, root / 'old', model, snapshot) as (address, home, _),
                client(address) as rpc,
            ):
                board = rpc('teams.list_tasks', team_id=team)['tasks']
                assert len(board) == 4
                rpc('teams.create_task', team_id=team, subject='QA wake', description='QA')
                time.sleep(4)
            with closing(sqlite3.connect(home / 'data/coord.db')) as db:
                row = db.execute(
                    'SELECT status,claim_id,result,(SELECT count(*) FROM coord_task_runs WHERE task_id=?) FROM coord_tasks WHERE id=?',
                    (task, task),
                ).fetchone()
                unchanged = original == personal_tasks(db)
            report['rollback'] = dict(
                personal_rows=len(original),
                unchanged=unchanged,
                sha256=fixture['sha256'](baseline),
                board=len(board),
                before=before,
                after=row,
                calls=len(model.completed),
            )
            if not unchanged or row != ('pending', None, None, before):
                return False
            with (
                gateway_run(binary, root / 'restored', model, root / 'old') as (address, home, _),
                client(address) as rpc,
                closing(sqlite3.connect(home / 'data/coord.db')) as db,
            ):
                rpc('teams.create_task', team_id=team, subject='QA wake after restore', description='QA')
                wait_for(
                    lambda: db.execute(
                        "SELECT 1 FROM coord_tasks WHERE id=? AND status='completed'", (task,)
                    ).fetchone(),
                    45,
                )
                attempts = db.execute('SELECT count(*) FROM coord_task_runs WHERE task_id=?', (task,)).fetchone()[0]
                report['rollback']['restored_attempts'] = attempts
                assert attempts == before + 1, report['rollback']
                return True
        finally:
            model.shutdown()


def concurrent_room(binary, root, model, report):
    with gateway_run(binary, root, model) as (address, home, _), client(address) as rpc:
        directory = home / 'workflows'
        directory.mkdir(exist_ok=True)
        save(
            directory / 'pair.json',
            dict(
                name='pair',
                binding='members',
                steps=[dict(id='draft', agent='main', prompt='QA-DRAFT', review=True)],
            ),
        )
        team = rpc('teams.create', name='QA pair', leader_id='main')['team_id']
        entered, release = model.chat_gate = threading.Event(), threading.Event()
        try:
            chat = rpc('teams.chat.send', team_id=team, message='@main QA-ORDINARY')['run_id']
            assert entered.wait(10)
            first, second = [
                rpc('teams.chat.send', team_id=team, message='/workflow run pair', request_id=f'pair-{i}')[
                    'orchestration'
                ]['run_id']
                for i in range(2)
            ]
            assert first != second
            stop = rpc('teams.chat.cancel', run_id=chat)
            assert stop['cancelled'] and stop['run_id'] == chat
        finally:
            release.set()
            model.chat_gate = None

        def steps():
            return {r['run_id']: r['steps'][0] for r in rpc('workflow.list_runs', team_id=team)['runs']}

        def reviewable():
            rows = steps()
            if len(rows) == 2 and all(t['status'] == 'waiting_review' for t in rows.values()):
                return rows

        pair = wait_for(reviewable)
        rpc('workflow.control', team_id=team, run_id=first, request_id='drop-one', action='cancel')
        rpc('teams.workflow.approve_step', task_id=pair[second]['task_id'])
        final = steps()
        report['pair'] = dict(
            stop=stop, initial=pair, final=final, history=rpc('teams.chat.history', team_id=team)['items']
        )
        assert [final[i]['status'] for i in (first, second)] == ['cancelled', 'completed']


def room_notices(history, run_id, second):
    rows = [r for r in history if r.get('run_ref', {}).get('run_id') == run_id]
    rows.sort(key=lambda r: r['run_ref']['version'])
    assert [r['run_ref']['version'] for r in rows] == [1, 2], rows
    assert len({r['message_id'] for r in rows}) == 2
    assert run_id in rows[0]['content'] and '已启动' in rows[0]['content']
    assert second in rows[1]['content'], rows
    return rows


def parallel_questions(address, rpc, report):
    team = rpc('teams.create', name='QA parallel questions', leader_id='main')['team_id']
    send = 'teams.chat.send'
    def launch(request_id):
        return rpc(send, team_id=team, message='/workflow run askteam', request_id=request_id)['orchestration']['run_id']

    runs = [launch('q-1'), launch('q-2')]

    def questions():
        refs = [r['run_ref'] for r in rpc('teams.chat.history', team_id=team)['items'] if r.get('run_ref')]
        ids = {ref['run_id']: ref['task_id'] for ref in refs if ref.get('task_id')}
        if set(ids) == set(runs):
            return ids

    ids = wait_for(questions)
    first, second = runs
    target = dict(team_id=team, message='4', reply_to_task_id=ids[first], request_id='direct-answer')

    def rejected(call, params):
        try:
            call(send, **params)
        except RuntimeError as error:
            assert error.args[0] == send
            return
        raise AssertionError('unauthorized or conflicting answer was accepted')

    user = rpc('users.create', display_name='QA unauthorized', role='member')['user']['user_id']
    ticket = rpc('gateway.ticket.create', user_id=user)['ticket']
    with client(address, client_type='panel', device_id='qa-other', device_name='QA', bootstrap_ticket=ticket) as other:
        assert other('users.me')['user']['user_id'] == user
        rejected(other, target)
    rejected(rpc, target | dict(reply_to_task_id='unknown'))
    ambiguous = dict(team_id=team, message='4', request_id='ambiguous')
    original = rpc(send, **ambiguous)
    assert original.get('message_id')
    ordinary = rpc(send, team_id=team, message='6')
    assert ordinary.get('message_id') and 'workflow_answer' not in ordinary

    def states():
        return {row['run_id']: row['steps'][0] for row in rpc('workflow.list_runs', team_id=team)['runs']}

    assert all(step['status'] == 'paused' for step in states().values())
    receipt = rpc(send, **target)
    assert receipt['workflow_answer'] == dict(task_id=ids[first], run_id=first)
    assert rpc(send, **target) == receipt
    assert rpc(send, **ambiguous) == original
    rejected(rpc, ambiguous | dict(message='6'))
    rejected(rpc, target | dict(message='6'))
    rejected(rpc, target | dict(reply_to_task_id=ids[second]))
    report['parallel_answers'] = states()
    assert report['parallel_answers'][first]['result'] == '4'
    assert report['parallel_answers'][second]['status'] == 'paused'
    for text in ['@main 6', 'QA-UNRELATED']:
        assert rpc(send, team_id=team, message=text).get('message_id')
    assert states()[second]['status'] == 'paused'
    reply = dict(team_id=team, message='6', request_id='second-answer')
    second_receipt = rpc(send, **reply)
    assert states()[second]['result'] == '6'
    third = launch('q-3')
    runs.append(third)
    ids = wait_for(questions)
    assert rpc(send, **reply) == second_receipt
    assert states()[third]['status'] == 'paused'
    legacy = rpc(send, team_id=team, message='4')
    assert legacy['workflow_answer']['task_id'] == ids[third]
    assert states()[third]['result'] == '4'
    return ambiguous, original


def replay_and_project(binary, root, model, report):
    with gateway_run(binary, root, model) as (address, home, _), client(address) as rpc:
        private = dict(session_key='agent:main:main:s1', channel='gui:qa-replay', message='4', request_id='before-question')
        private_result = rpc('chat.send', **private)
        session = private_result['session_key']
        wait_for(lambda: 'QA_COORDINATION_REPLY' in json.dumps(rpc('chat.history', session_key=session)))
        assert not (home / 'data/coord.db').exists()
        team = rpc('teams.create', name='QA replay', leader_id='main')['team_id']
        room = dict(team_id=team, message='4', request_id='before-question')
        room_result = rpc('teams.chat.send', **room)
        assert room_result['message_id']
        project = rpc('projects.create', name='QA project')['project']['id']
        user = rpc('users.create', display_name='QA project member', role='member')['user']['user_id']
        rpc('projects.member.add', id=project, user_id=user)
        shared = rpc('teams.create', name='QA shared', leader_id='main')['team_id']
    # teams.create has no project argument. Seed only the stopped, disposable fixture.
    with closing(sqlite3.connect(home / 'data/teams.db')) as db, db:
        assert db.execute('UPDATE teams SET scope_id=? WHERE id=?', ('project:' + project, shared)).rowcount == 1
        db.execute("""CREATE TRIGGER qa_refuse_chat BEFORE INSERT ON team_messages
                      WHEN NEW.content='QA-RETRY' BEGIN SELECT RAISE(ABORT,'qa send failed'); END""")
    retry = dict(team_id=team, request_id='failed-send', message='QA-RETRY')
    with gateway_run(binary, root.parent / 'replay-restart', model, root) as (address, home, _), client(address) as rpc:
        try:
            rpc('teams.chat.send', **retry)
        except RuntimeError as error:
            assert 'qa send failed' in str(error)
        else:
            raise AssertionError('failed ordinary send was acknowledged')
        (home / 'workflows').mkdir(exist_ok=True)
        for name in ('question', 'askteam'):
            shutil.copy(root.parent / 'questions/home/.aleph/workflows' / f'{name}.json', home / 'workflows')
        rpc('chat.send', session_key=session, channel=private['channel'], message='/workflow run question')
        rpc('teams.chat.send', team_id=team, message='/workflow run askteam', request_id='room-question')
        wait_for(lambda: 'Which number?' in json.dumps(rpc('chat.history', session_key=session)))
        wait_for(lambda: 'Which number?' in json.dumps(rpc('teams.chat.history', team_id=team)))
        for method, params, result, target in [('chat.send', private, private_result, None),
                                               ('teams.chat.send', room, room_result, team)]:
            assert rpc(method, **params) == result
            try:
                rpc(method, **(params | dict(message='6')))
            except RuntimeError as error:
                assert error.args[0] == method
            else:
                raise AssertionError('ordinary request payload conflict was not rejected')
            assert run_status(rpc, 'workflow', target)['steps'][0]['status'] == 'paused'
        assert len([r for r in rpc('teams.chat.history', team_id=team)['items'] if r['content'] == '4']) == 1
        report['ordinary_replay'] = [private_result, room_result]
        # Leave one question waiting in each chat across a second process restart.
        for method, params, target in [('chat.send', private, None), ('teams.chat.send', room, team)]:
            launch = '/workflow run askteam' if target else '/workflow run question'
            rpc(method, **(params | dict(message=launch, request_id='parallel-question')))

            def count_questions():
                if target:
                    return json.dumps(rpc('teams.chat.history', team_id=target)['items']).count('Which number?')
                return json.dumps(rpc('chat.history', session_key=session)['messages']).count('Which number?')

            wait_for(lambda: count_questions() == 2)
            ambiguous = params | dict(request_id='parallel-message')
            result = rpc(method, **ambiguous)
            assert 'workflow_answer' not in result
            row = run_status(rpc, 'workflow', target)
            selected = row['steps'][0]['task_id']
            answer = rpc(method, **(params | dict(request_id='choose-one', reply_to_task_id=selected)))
            assert answer['workflow_answer']['task_id'] == selected
            assert rpc(method, **ambiguous) == result
            report.setdefault('parallel_replay', []).append([method, ambiguous, result, target])
        ticket = rpc('gateway.ticket.create', user_id=user)['ticket']
        with client(address, client_type='panel', device_id='qa-project', device_name='QA', bootstrap_ticket=ticket) as member:
            report['shared_origin'] = []
            for i, speaker in enumerate([member, rpc]):
                command = dict(team_id=shared, message='/workflow run askteam', request_id=f'shared-{i}')
                receipt = speaker('teams.chat.send', **command)['orchestration']
                run = receipt['run_id']
                def notices():
                    return [r for r in speaker('teams.chat.history', team_id=shared)['items']
                            if r.get('run_ref', {}).get('run_id') == run]
                wait_for(lambda: len(notices()) == 2)
                assert speaker('teams.chat.send', **command)['orchestration'] == receipt
                answer = speaker('teams.chat.send', team_id=shared, message='4', request_id=f'answer-{i}')
                assert answer['workflow_answer']['run_id'] == run
                wait_for(lambda: len(notices()) == 3)
                assert 'join completed 4' in json.dumps(notices())
                meta = json.loads((home / f'data/sessions/agent:main:team_chat:{shared}/metadata.json').read_text())
                assert meta['owner_user_id'] == user and meta['scope_id'] == 'project:' + project
                report['shared_origin'].append([run, meta['owner_user_id'], meta['scope_id']])

    with closing(sqlite3.connect(home / 'data/teams.db')) as db, db:
        db.execute('DROP TRIGGER qa_refuse_chat')
    with gateway_run(binary, root.parent / 'again', model, root.parent / 'replay-restart') as (address, _, _), client(address) as rpc:
        report['retried_send'] = rpc('teams.chat.send', **retry)
        assert rpc('teams.chat.send', **retry) == report['retried_send']
        assert len([r for r in rpc('teams.chat.history', team_id=team)['items'] if r['content'] == 'QA-RETRY']) == 1
        for method, params, result, target in report['parallel_replay']:
            query = dict(team_id=target) if target else dict(session=session)
            def waiting():
                return [r['run_id'] for r in rpc('workflow.list_runs', **query)['runs']
                        if r['steps'][0]['status'] == 'paused']
            before = waiting()
            assert len(before) == 1
            assert rpc(method, **params) == result
            assert waiting() == before
            try:
                rpc(method, **(params | dict(message='6')))
            except RuntimeError as error:
                assert error.args[0] == method
            else:
                raise AssertionError('ambiguous payload conflict accepted')
            assert waiting() == before


def clarification(binary, root, model, report):
    with gateway_run(binary, root, model) as (address, home, _), client(address) as rpc:
        directory = home / 'workflows'
        directory.mkdir(exist_ok=True)
        question = 'Which number? 4 or 6?'
        for name, binding in [('question', 'roles'), ('askteam', 'members')]:
            save(
                directory / f'{name}.json',
                dict(
                    name=name,
                    binding=binding,
                    steps=[
                        dict(id='ask', kind='clarify', prompt=question, agent='', choices=['4', '6']),
                        dict(id='join', kind='collect', agent='', prompt='', collectFrom=['ask']),
                    ],
                ),
            )
        session = send(rpc, '/workflow run question')
        team = rpc('teams.create', name='QA question', leader_id='main')['team_id']
        command = dict(team_id=team, message='/workflow run askteam', request_id='qa-ask')
        receipt = rpc('teams.chat.send', **command)['orchestration']
        for key, target in [('question', None), ('askteam', team)]:

            def paused():
                row = run_status(rpc, 'workflow', target)
                if row and [s['status'] for s in row['steps']] == ['paused', 'pending']:
                    return row

            report[key] = wait_for(paused)
        wait_for(lambda: question in json.dumps(rpc('chat.history', session_key=session)['messages']))

        def delivered():
            report['question_history'] = rpc('teams.chat.history', team_id=team)['items']
            return question in json.dumps(report['question_history'])

        try:
            wait_for(delivered, 5)
        except AssertionError:
            return False
        run_id = receipt['run_id']
        def question_steps():
            for source in [dict(session=session), dict(team_id=team)]:
                yield rpc('workflow.list_runs', **source)['runs'][0]['steps'][0]

        for room, step in enumerate(question_steps()):
            assert step.get('clarification') == dict(question=question, choices=['4', '6'], room=bool(room)), step
        assert report['askteam']['run_id'] == run_id
        before = room_notices(report['question_history'], run_id, question)
        assert before[1]['run_ref']['task_id'] == report['askteam']['steps'][0]['task_id']
        reply = dict(team_id=team, message='4', request_id='answer-1')
        personal = dict(session_key=session, message='2', request_id='answer-1')
        try:
            rpc('chat.send', **personal, reply_to_task_id=before[1]['run_ref']['task_id'])
        except RuntimeError as error:
            assert error.args[0] == 'chat.send'
        else:
            raise AssertionError('room question accepted in a private conversation')
        with client(address) as reconnect:
            assert reconnect('teams.chat.send', **command)['orchestration'] == receipt
            report['answer'] = reconnect('teams.chat.send', **reply)
            report['personal_answer'] = reconnect('chat.send', **personal)
        for key, target in [('answer_status', team), ('personal_status', None)]:
            try:
                result = wait_for(lambda: finished(rpc, 'workflow', target), 10)
            except AssertionError:
                result = run_status(rpc, 'workflow', target)
            report[key] = result
            assert result['run_id'] == (run_id if target else report['question']['run_id'])
        if any([step['status'] for step in report[k]['steps']] != ['completed', 'completed']
               for k in ('answer_status', 'personal_status')):
            return False
        assert all('clarification' not in step for step in question_steps())
        assert [step['result'] for step in report['answer_status']['steps']] == ['4', '4']
        assert [step['result'] for step in report['personal_status']['steps']] == ['6', '6']

        def personal_history(home):
            transcript = home / 'data/sessions' / session / 'transcript.jsonl'
            run_id = report['question']['run_id']
            return [entry for entry in map(json.loads, transcript.read_text().splitlines()) if run_id in entry['id']]

        wait_for(lambda: 'join completed 6' in json.dumps(rpc('chat.history', session_key=session)['messages']))
        report['personal_notice_ids'] = [row['id'] for row in personal_history(home)]
        assert len(set(report['personal_notice_ids'])) == len(report['personal_notice_ids']) == 3
        for key, status in [('answer', 'answer_status'), ('personal_answer', 'personal_status')]:
            assert report[key]['workflow_answer'] == dict(
                task_id=report[status]['steps'][0]['task_id'], run_id=report[status]['run_id']
            )

        def history():
            rows = rpc('teams.chat.history', team_id=team)['items']
            if any('join completed 4' in r['content'] for r in rows):
                return rows

        report['answered_history'] = wait_for(history)
        assert len(report['answered_history']) == 3
        assert rpc('teams.chat.send', **reply) == report['answer']
        assert rpc('chat.send', **personal) == report['personal_answer']
        ambiguous, original = parallel_questions(address, rpc, report)
    with gateway_run(binary, root.parent / 'questions-restart', model, root) as (address, restarted, _), client(address) as rpc:
        assert rpc('teams.chat.send', **reply) == report['answer']
        assert rpc('chat.send', **personal) == report['personal_answer']
        assert rpc('teams.chat.send', **ambiguous) == original
        report['question_history_after'] = rpc('teams.chat.history', team_id=team)['items']
        assert [row['id'] for row in personal_history(restarted)] == report['personal_notice_ids']
    for history_rows in (report['answered_history'], report['question_history_after']):
        rows = [r for r in history_rows if r.get('run_ref', {}).get('run_id') == run_id]
        rows.sort(key=lambda r: r['run_ref']['version'])
        assert rows[:2] == before and [r['run_ref']['version'] for r in rows] == [1, 2, 3]
        assert len(history_rows) == len({r['message_id'] for r in rows}) == 3
        assert 'join completed 4' in rows[2]['content']
    return True


def measure_activity(address, session, expected, count, mode='normal'):
    samples = json.loads(subprocess.check_output([
        'node', str(Path(__file__).with_name('activity.mjs')), address, session, expected, str(count), mode,
    ], timeout=60))
    ms = [sample['ms'] for sample in samples]
    methods = samples[0]['methods']
    assert all(sample['methods'] == methods and sample['ids'] == samples[0]['ids'] for sample in samples)
    return dict(teams=count, calls=len(methods), methods=methods, ids=samples[0]['ids'],
                ms=ms, median=statistics.median(ms))


def controlled(binary, out, model, report):
    helpers = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'subagents/provider_lifecycle.py'))
    worker = next(binary.parent.glob('aleph-providers/subagents/qa-collaboration/aleph-subagents-provider*'))
    replacement = helpers['stage'](binary.parent, worker, 'qa-replacement')

    def processes(exe):
        return list(helpers['provider_processes'](helpers['process_table'](), pid, exe))

    first = out / 'default'
    with gateway_run(binary, first, model) as (address, home, pid), client(address) as rpc:
        templates(home)
        lifecycle(rpc, report)
        report['open_before'] = opened(pid)
        assert not report['open_before']
        assert not processes(worker)
        send(rpc, '/workflow run personal')
        try:
            model.barrier.wait(timeout=30)
            report['blocked'] = run_status(rpc, 'workflow')['steps']
            assert report['blocked'][-1]['status'] not in ('completed', 'in_progress')
            assert [s['status'] for s in report['blocked'][:-1]] == ['in_progress'] * 3
            report['worker'] = processes(worker)
            assert len(report['worker']) == 1
        finally:
            model.release.set()
        personal = report['personal'] = wait_for(lambda: finished(rpc, 'workflow'), 45)
        requested_roles = ['explore', 'plan', 'verify']
        sessions = list((home / 'data/sessions').glob('agent:*:ephemeral:sub-*'))
        actual_roles = sorted(s.name.split(':')[1] for s in sessions)
        report['child_sessions'] = [s.name for s in sessions]
        assert actual_roles == requested_roles
        assert personal['steps'][-1]['result'] == '\n\n'.join(role.upper() for role in requested_roles)
        assert rpc('execution_config.update', subagents_provider_revision='qa-replacement')[
            'subagents_applied'
        ]
        wait_for(lambda: not processes(worker))
        assert not processes(replacement)
        report['roles'] = []
        for role, task in CASES.items():
            sample = dict(expected=role, **delegate(rpc, model, home, task, role))
            score_role(sample)
            report['roles'].append(sample)
            check_roles([sample])
        report['replacement'] = processes(replacement)
        assert len(report['replacement']) == 1
        assert not rpc('teams.list')['teams']
        session = send(rpc, '/workflow run approval')

        def reviewable():
            return next(
                (
                    r
                    for r in rpc('workflow.list_runs', session=session)['runs']
                    if r['name'] == 'approval' and r['steps'][0].get('review_id')
                ),
                None,
            )

        review = report['review'] = wait_for(reviewable)
        step = review['steps'][0]
        params = dict(
            session=session,
            run_id=review['run_id'],
            request_id='qa-review',
            task_id=step['task_id'],
            action='approve_step',
            review_id=step['review_id'],
        )
        try:
            rpc('workflow.control', **(params | dict(review_id='stale')))
        except RuntimeError as error:
            report['stale_review'] = str(error)
        else:
            raise AssertionError('stale review was accepted')
        report['approved'] = rpc('workflow.control', **params)
        assert (
            rpc('workflow.status', session=session, run_id=review['run_id'])['steps'][0]['status']
            == 'completed'
        )
        check_swarm_feedback(rpc, model, report, 'default')
        team = rpc('teams.create', name='QA team', leader_id='main')['team_id']
        command = dict(team_id=team, message='/workflow run room', request_id='fixed-1')
        with client(address) as first_connection:
            receipt = first_connection('teams.chat.send', **command)['orchestration']
        with client(address) as reconnect:
            assert reconnect('teams.chat.send', **command)['orchestration'] == receipt
        report['room'] = wait_for(lambda: finished(rpc, 'workflow', team))
        assert report['room']['run_id'] == receipt['run_id']
        assert len(rpc('workflow.list_runs', team_id=team)['runs']) == 1
        user = rpc('users.create', display_name='QA second user', role='member')['user']['user_id']
        ticket = rpc('gateway.ticket.create', user_id=user)['ticket']
        with client(
            address, client_type='panel', device_id='qa-second', device_name='QA', bootstrap_ticket=ticket
        ) as other:
            assert other('users.me')['user']['user_id'] == user
            leaked_records = sum(len(other(k + '.list_runs')['runs']) for k in ('workflow', 'swarm'))
            leaked_records += sum(t['id'] == team for t in other('teams.list')['teams'])
            leaked_records += len(other('workflow.list_runs', team_id=team)['runs'])
            report['leaked_records'] = leaked_records
        result = rpc(
            'group_chat.start', personas=[dict(type='preset', value='reviewer')], initial_message='QA round'
        )
        report['roundtable_messages'] = len(result['messages'])
        assert 'QA_COORDINATION_REPLY' in json.dumps(result['messages'])
        session = send(rpc, '/workflow run room --team ' + team)
        report['explicit_team'] = wait_for(
            lambda: next(
                (
                    row
                    for row in rpc('workflow.list_runs', team_id=team)['runs']
                    if row['run_id'] != receipt['run_id']
                    and row['steps']
                    and all(t['status'] == 'completed' for t in row['steps'])
                ),
                None,
            )
        )
        teams = [team]
        report['refresh'] = []
        for count in (1, 4, 16):
            while len(teams) < count:
                teams.append(rpc('teams.create', name=f'QA team {len(teams)}', leader_id='main')['team_id'])
            snapshot = measure_activity(address, session, report['explicit_team']['run_id'], count)
            assert snapshot['calls'] == 5 and receipt['run_id'] not in snapshot['ids']
            report['refresh'].append(snapshot)
        report['open_active'] = opened(pid)
        report['history'] = rpc('teams.chat.history', team_id=team)['items']
    with gateway_run(binary, out / 'restart', model, first) as (address, home, pid), client(address) as rpc:
        report['replayed'] = wait_for(
            lambda: next((r for r in rpc('workflow.list_runs')['runs'] if r['name'] == 'personal'), None)
        )
        assert report['replayed']['run_id'] == personal['run_id']
        assert not processes(replacement)
        transcript = home / 'data/sessions' / personal['session'] / 'transcript.jsonl'
        report['private_deliveries'] = [
            entry['id']
            for entry in map(json.loads, transcript.read_text().splitlines())
            if personal['run_id'] in entry['id']
        ]
        assert len(report['private_deliveries']) == 2
        report['history_after'] = rpc('teams.chat.history', team_id=team)['items']
        with closing(sqlite3.connect(home / 'data/coord.db')) as db:
            report['notices'] = db.execute(
                'SELECT run_id,version,kind,published FROM coord_notices'
            ).fetchall()
        refs = [r['run_ref'] for r in report['history_after'] if r.get('run_ref')]
        for path in (home / 'data/sessions').glob('*/transcript.jsonl'):
            for entry in map(json.loads, path.read_text().splitlines()):
                if entry['id'].startswith('coord:'):
                    _, ref = json.loads(entry['id'].removeprefix('coord:'))
                    refs.append(ref)
        deliveries = [(ref['run_id'], ref['version']) for ref in refs]
        report['delivered_versions'] = deliveries
        duplicate_deliveries = len(deliveries) - len(set(deliveries))
        report['duplicate_deliveries'] = duplicate_deliveries
        check_notices(report['notices'], deliveries)
        expected = []
        for key in ('personal', 'review', 'default_swarm', 'default_swarm_agreement', 'room', 'explicit_team'):
            kinds = ['started', 'waiting_review', 'summary'] if key == 'review' else ['started', 'summary']
            expected.extend((report[key]['run_id'], i, kind, 1) for i, kind in enumerate(kinds, 1))
        assert sorted(report['notices']) == sorted(expected), report['notices']
        assert leaked_records == duplicate_deliveries == 0
    with (
        sqlite_gateway(binary, out / 'sqlite', model.server_port) as (address, home, pid),
        client(address) as rpc,
    ):
        check_swarm_feedback(rpc, model, report, 'sqlite')
    with closing(sqlite3.connect(first / 'home/.aleph/data/coord.db')) as db:
        report['drain'] = db.execute('SELECT status,count(*) FROM coord_tasks GROUP BY status').fetchall()
        assert all(status == 'completed' for status, _ in report['drain'])
    failures = []
    if os.environ.get('BASELINE') and not rollback(
        binary, Path(os.environ['BASELINE']).resolve(strict=True), first, out / 'rollback', report
    ):
        failures.append('old server changed a pending personal step')
    if report['default_swarm']['swarm']['state'] != 'completed':
        failures.append(report['default_swarm']['swarm'])
    if {
        r['run_ref']['version']
        for r in report['history_after']
        if r.get('run_ref', {}).get('run_id') == receipt['run_id']
    } != {1, 2}:
        failures.append('missing team start or summary delivery')
    else:
        summary = 'join completed ' + report['room']['steps'][-1]['result']
        before = room_notices(report['history'], receipt['run_id'], summary)
        assert receipt['run_id'] in before[1]['content']
        assert room_notices(report['history_after'], receipt['run_id'], summary) == before
    concurrent_room(binary, out / 'pair', model, report)
    if not clarification(binary, out / 'questions', model, report):
        failures.append('team answer did not resume workflow' if 'answer' in report else 'missing team question delivery')
    replay_and_project(binary, out / 'replay', model, report)
    assert not failures, failures


def test_collaboration_contract(server, out, mode):
    out.mkdir(mode=0o700, parents=True)
    report = dict(mode=mode, server=str(server), sha256=fixture['sha256'](server))
    started = time.monotonic()
    try:
        if mode == 'live':
            live(server, out, report)
            return
        with fixture['ThreadingHTTPServer'](('127.0.0.1', 0), Model) as model:
            model.calls, model.samples, model.pending, model.live = [], [], None, None
            model.barrier, model.release = threading.Barrier(4), threading.Event()
            threading.Thread(target=model.serve_forever, daemon=True).start()
            try:
                with gateway_run(server, out / 'discovery', model) as (address, _, _), client(address) as rpc:
                    report['native'] = [
                        x['id']
                        for x in rpc('capabilities.settings.list')['items']
                        if x['id'].endswith(':native')
                    ]
                    for kind in ('workflow', 'swarm'):
                        try:
                            report[kind] = rpc(kind + '.list_runs')
                        except RuntimeError as error:
                            report[kind] = str(error)
                assert {
                    n + ':native' for n in ('tasks', 'subagents', 'teams', 'group_chat', 'workflow', 'swarm')
                } <= set(report['native']), report
                binary = stage_gateway(server, out / 'install')
                controlled(binary, out, model, report)
            finally:
                model.shutdown()
                report.update(calls=model.calls, proposals=model.samples)
    except Exception as error:
        report['error'] = str(error)
        raise
    finally:
        report['seconds'] = time.monotonic() - started
        save(out / 'result.json', report)


def live(server, out, report):
    port = os.environ.get('ALEPH_QA_LIVE_PORT')
    name = os.environ.get('ALEPH_QA_LIVE_MODEL')
    if not port or not name:
        raise RuntimeError(
            'No explicitly authorized loopback Anthropic service (ALEPH_QA_LIVE_PORT, ALEPH_QA_LIVE_MODEL)'
        )
    report['model'] = name
    binary = stage_gateway(server, out / 'install')
    report['cases'] = []
    with fixture['ThreadingHTTPServer'](('127.0.0.1', 0), Model) as model:
        model.calls, model.live, model.pending = [], (int(port), name), None
        threading.Thread(target=model.serve_forever, daemon=True).start()
        try:
            for i, (expected, task) in enumerate(CASES.items()):
                with (
                    gateway_run(binary, out / f'case-{i}', model) as (address, home, _),
                    client(address) as rpc,
                ):
                    model.tool_path = out / f'tool-{i}.json'
                    model.sample = sample = dict(expected=expected, task=task, request_seconds=[], model_inputs=[])
                    report['cases'].append(sample)
                    try:
                        sample.update(delegate(rpc, model, home, task))
                    except (AssertionError, RuntimeError, TimeoutError) as error:
                        sample['error'] = model.live_error or str(error)
                    score_role(sample)
        finally:
            model.shutdown()
    check_roles(report['cases'])


def score_role(case):
    case['role_correct'] = case.get('agent_type') == case.get('actual') == [case['expected']]
    case['execution_succeeded'] = bool(case.get('status')) and set(case['status']) == {'succeeded'}


def check_roles(cases):
    assert cases and all(c['role_correct'] and c['execution_succeeded'] for c in cases), cases


def delegate(rpc, model, home, task, role=None):
    prompt = 'Delegate this single task to one suitable helper. Return only its answer. ' + task
    model.live_error = None
    model.pending = (prompt, 'subagent', dict(action='run', agent_type=role, task=task, context='isolated'))
    sessions = home / 'data/sessions'
    before = set(sessions.glob('agent:*:ephemeral:sub-*'))
    start = len(model.calls)
    key = rpc('chat.send', message=prompt, channel='gui:qa-role', mode='work')['session_key']

    def complete():
        result = rpc('chat.history', session_key=key)
        return result['messages'] if not result.get('active_run') and result['count'] >= 2 else None

    history = wait_for(complete, 90 if model.live else 20)
    chosen = [
        c['reply']['input'].get('agent_type')
        for c in model.calls[start:]
        if c['reply'].get('name') == 'subagent'
    ]
    actual = [p.name.split(':')[1] for p in set(sessions.glob('agent:*:ephemeral:sub-*')) - before]
    return dict(
        agent_type=chosen,
        actual=actual,
        session=key,
        status=[m['tool_call']['status'] for m in history if m.get('tool_call')],
    )


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--mode', choices=('controlled', 'live'), required=True)
    args = parser.parse_args()
    test_collaboration_contract(args.server.resolve(strict=True), args.out.resolve(), args.mode)
