"""Exercise v4 evidence selection against an isolated Desktop profile."""

import ast
from contextlib import closing
import hashlib
import json
import sqlite3
import time
from uuid import uuid4

from model_usage_gateway import Refused

PEERS = ('ipc', 'web', 'legacy_ipc', 'legacy_web')

# Count both transports against one 100/minute allowance, reserving room for setup.
RPC_BUDGET = 85
WINDOW_GAP = 62


def budgeted_hosts(hosts, step):
    batches = step['rpc_batches'] = [0]

    def wrap(host):
        def call(method, params):
            assert batches[-1] < RPC_BUDGET, 'Research RPC batch budget exceeded'
            batches[-1] += 1
            return host(method, params)

        return call

    return [wrap(host) for host in hosts]


def next_batch(step):
    time.sleep(WINDOW_GAP)
    step['rpc_batches'].append(0)


def failure_summary(error, receipt):
    runs = receipt['runs']
    stage = runs[-1].get('stage', 'connect') if runs else 'setup'
    summary = dict(error=type(error).__name__, stage=stage)
    detail = error.args[0] if error.args else None
    if isinstance(error, RuntimeError) and isinstance(detail, str) and ' failed: ' in detail:
        try:
            detail = ast.literal_eval(detail.split(' failed: ', 1)[1])
        except (ValueError, SyntaxError, RecursionError, TypeError):
            detail = None
    if isinstance(detail, dict):
        code = detail.get('code')
        if type(code) is int and -32768 <= code <= -32000:
            summary['rpc_code'] = code
    return summary


def history_summary(view, marker, text):
    labels = {marker: 'marker', text: 'feedback'}
    return dict(
        users=[labels.get(m['content'], 'other') for m in view['messages'] if m['role'] == 'user'],
        active=bool(view['active_run']),
        pending=len(view['pending']),
    )


def send_feedback(history, hosts, step, request, marker, captured, mark):
    room = request['session_key']
    text = request['message']['text']
    side = PEERS.index(step['origin'])

    def record_poll(view):
        step['last_poll'] = history_summary(view, marker, text)

    step['stage'] = 'feedback_send'
    step['same_session'] = None
    try:
        receipt = hosts[side]('chat.send', request)
        step['same_session'] = receipt.get('session_key') == room
        assert step['same_session'] and receipt['run_id']
        step['stage'] = 'feedback_history'
        history(hosts[1 - side], room, [marker, text], check=record_poll)
        return receipt
    finally:
        step['model_calls'] = len(captured) - mark
        peers = step['peers'] = {}
        for name, host in zip(PEERS, hosts):
            try:
                view = host('chat.history', dict(session_key=room))
                peers[name] = history_summary(view, marker, text)
            except Exception:
                # A disconnected observer must not mask the original failure.
                peers[name] = dict(unavailable=True)


def exercise(history, home, hosts, step, captured):
    side = PEERS.index(step['origin'])
    # 39 fixed RPCs plus at most 13 reads in each 20-second history poll.
    hosts = budgeted_hosts(hosts, step)
    step['stage'] = 'initial_send'
    send, read, old = hosts[side], hosts[1 - side], hosts[2:]
    example = 'research-' + uuid4().hex
    room = send('chat.send', dict(message=example, mode='work'))['session_key']

    def check_initial(view):
        step['initial_poll'] = history_summary(view, example, None)

    step['stage'] = 'initial_history'
    history(read, room, [example], check=check_initial)
    step['stage'] = 'projection'
    instance = send('workbench.list', dict(session=room, presentation='editor'))['session_instance']

    args = dict(session_key=room)
    send('research.list', args)
    [db] = home.rglob('research.sqlite')
    study = str(uuid4())
    title = 'Sales-' + uuid4().hex

    def source(n, excerpt):
        return dict(
            id='source-' + str(n),
            locator='https://example.org/sales/' + str(n),
            title=title,
            excerpt=excerpt,
            digest=hashlib.sha256(excerpt.encode()).hexdigest(),
            lead_only=False,
            private=False,
            excluded=False,
            superseded=False,
            call_id=str(uuid4()),
            observed_ms=1700000000000,
        )

    other, selected = (
        source(1, 'March was 10 QA-SIBLING-' + uuid4().hex),
        source(2, 'April was 8 QA-CHOSEN-' + uuid4().hex),
    )
    row = dict(
        owner='u-owner',
        session_key=room,
        study_id=study,
        run_id=str(uuid4()),
        revision='7',
        state='complete',
        generation=1,
        scope=1,
        brief='Check sales',
        cwd='',
        private=False,
        questions=[],
        sources=[other, selected],
        findings=[],
        reports=[],
        decisions=[],
        budget=dict(queries=0, fetches=2, experiments=0, in_flight=0),
        commands=[],
        logs={},
        calls=[other['call_id'], selected['call_id']],
        stopping=False,
        process='fixture',
    )
    with closing(sqlite3.connect(db)) as conn, conn:
        conn.execute(
            'INSERT INTO research_studies(session,id,origin,body) VALUES(?,?,?,?)',
            (room, study, row['run_id'], json.dumps(row)),
        )
    args.update(study_id=study)
    actual = send('research.get', args)
    assert actual == read('research.get', args) and actual['revision'] == '7'
    assert (
        actual['sources'][1]['excerpt'] == selected['excerpt']
        and actual['sources'][0]['digest'] != selected['digest']
    )

    def check_projection(eligible):
        for host in (send, read, *old):
            current = host('research.get', args)
            if host in old:
                assert 'selection_source_ids' not in current
            else:
                assert current.get('selection_source_ids', []) == eligible
            assert current['sources'][1]['excerpt'] == selected['excerpt']

    both = [other['id'], selected['id']]
    check_projection(both)
    sibling = dict(row, private=True, study_id=str(uuid4()), run_id=str(uuid4()))
    with closing(sqlite3.connect(db)) as conn, conn:
        conn.execute(
            'INSERT INTO research_studies(session,id,origin,body) VALUES(?,?,?,?)',
            (room, sibling['study_id'], sibling['run_id'], json.dumps(sibling)),
        )
    try:
        check_projection([])
    finally:
        with closing(sqlite3.connect(db)) as conn, conn:
            assert (
                conn.execute(
                    'DELETE FROM research_studies WHERE session=? AND id=?', (room, sibling['study_id'])
                ).rowcount
                == 1
            )
    check_projection(both)
    item = dict(
        key=dict(kind='research', session=room, id=study),
        revision='7',
        session_instance=instance,
        component='evidence',
        range=dict(
            type='evidence', run_id=row['run_id'], source_id=selected['id'], digest=selected['digest']
        ),
    )
    step.update(sources=2, revision=7, old_refusal=False)
    mark = len(captured)
    req = dict(
        message=dict(
            type='workspace_feedback', text='Check this evidence', selection=dict(version=4, items=[item])
        ),
        session_key=room,
        mode='work',
        channel='gui:chat',
        stream=True,
        idempotency_key=str(uuid4()),
    )

    def reject(host, bad, *, replay=None):
        arg = replay or dict(
            req,
            idempotency_key=str(uuid4()),
            message=dict(req['message'], selection=dict(version=4, items=[bad])),
        )
        try:
            host('chat.send', arg)
        except Refused as exc:
            err = exc.args[0]
        except RuntimeError as exc:
            prefix = 'chat.send failed: '
            assert str(exc).startswith(prefix)
            err = ast.literal_eval(str(exc)[len(prefix) :])
        else:
            raise AssertionError('unexpected send')
        if host in old:
            assert err['code'] == -32008 and err['message'] == 'denied'
        else:
            assert err['code'] in (-32602, -32009)
        return err['code']

    step['stage'] = 'invalid_selection'
    step['ungranted'] = [reject(host, item) for host in old]
    step['rejected'] = [
        reject(send, bad)
        for bad in [
            dict(item, revision='6'),
            dict(item, session_instance=str(uuid4())),
            dict(item, range=dict(item['range'], source_id=other['id'])),
            dict(item, range=dict(item['range'], excerpt=other['excerpt'])),
        ]
    ]
    assert mark == len(captured)
    receipt = send_feedback(history, hosts, step, req, example, captured, mark)
    step['stage'] = 'model_input'
    assert len(captured) == mark + 1
    raw = captured[-1]
    assert raw.count(selected['excerpt']) == 1
    assert not any(
        token in raw
        for token in (
            other['excerpt'],
            title,
            selected['locator'],
            other['locator'],
            selected['digest'],
            study,
        )
    )

    def verify_locator(expected):
        for index, host in enumerate([send, read, *old]):
            users = [
                r for r in host('chat.history', dict(session_key=room))['messages'] if r['role'] == 'user'
            ]
            assert [r['content'] for r in users] == [example, req['message']['text']]
            assert users[-1].get('workspace_feedback') == (expected if index < 2 else None)
            assert all(
                text not in json.dumps(users) for text in (selected['excerpt'], other['excerpt'], title)
            )

    step['stage'] = 'history_projection'
    verify_locator(req['message']['selection'])
    step['stage'] = 'replay'
    recovery = dict(req, message=dict(workspace_feedback_recovery=req['message']))
    step['denied_replays'] = [
        reject(host, item, replay=payload) for host in old for payload in (req, recovery)
    ]
    for payload in (req, recovery):
        assert read('chat.send', payload)['run_id'] == receipt['run_id'] and len(captured) == mark + 1
    assert read('research.get', args) == actual

    def replace_study(body):
        with closing(sqlite3.connect(db)) as conn, conn:
            assert (
                conn.execute(
                    'UPDATE research_studies SET body=? WHERE session=? AND id=?',
                    (json.dumps(body), room, study),
                ).rowcount
                == 1
            )

    # Split outside both 20-second polls. Revocation needs 11 four-peer
    # history reads, nine four-peer projections and one rejected send (81 RPCs).
    next_batch(step)
    step['stage'] = 'revocation'
    changes = {
        'calls': dict(row, calls=[other['call_id']]),
        'owner': dict(row, owner='other'),
        'excluded': dict(row, sources=[other, dict(selected, excluded=True)]),
        'source_private': dict(row, sources=[other, dict(selected, private=True)]),
        'revision': dict(row, revision='8'),
    }
    for reason, changed in changes.items():
        replace_study(changed)
        try:
            verify_locator(None)
            if reason in ('calls', 'excluded', 'source_private'):
                check_projection([other['id']])
            if reason == 'revision':
                check_projection(both)
        finally:
            replace_study(row)
        verify_locator(req['message']['selection'])
        check_projection(both)
    step['isolated_history_checks'] = list(changes)
    row['revision'] = '8'
    row['sources'][1]['excluded'] = True
    replace_study(row)
    verify_locator(None)
    assert reject(send, item) in (-32009, -32602) and len(captured) == mark + 1
    step['stage'] = 'teardown'
    step.update(old_refusal=True, history_hosts=4, selected=1, unchanged=True, revoked=True)
