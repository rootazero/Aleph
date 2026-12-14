"""Compare classic and desktop v1 plan delivery against committed history."""
import json
import sys
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path

from run import gateway, session, rpc, turn
from nsh_s2_shell.desktop_ipc import desktop_rpc, desktop_stream, read_packet

TOPIC = 'chat.plan.changed'
PROJECT = 'qa-shared'


@contextmanager
def member(url, owner, user, device):
    from websockets.sync.client import connect
    ticket = rpc(owner, 'gateway.ticket.create', {'user_id': user}, 11)
    with connect(url, proxy=None) as ws:
        rpc(ws, 'connect', {'client_type': 'panel', 'bootstrap_ticket': ticket['ticket'],
                            'device_id': device, 'device_name': 'Plan QA'}, 1)
        me = rpc(ws, 'users.me', {}, 2)['user']
        assert me['user_id'] == user and me['role'] == 'member', me
        yield ws


def discover(client, path):
    catalog = rpc(client, 'capabilities.describe', {'namespace': 'aleph/chat'}, 2)
    path.write_text(json.dumps(catalog, indent=2))
    matches = [row['schema'] for row in catalog['capabilities']
               if row['descriptor']['id'] == 'aleph/chat/plan']
    assert len(matches) == 1, catalog
    schema = matches[0]
    assert schema['contract_version'] == 1 and schema['write_scope'] == 'authorized_run'
    assert (schema['topic'], schema['read'], schema['write']) == (TOPIC, 'chat.history', 'scratchpad')
    return schema


def room(owner, user, name):
    project = rpc(owner, 'projects.create', {'name': name}, 12)['project']['id']
    membership = dict(id=project, user_id=user)
    rpc(owner, 'projects.member.add', membership, 13)
    key = rpc(owner, 'projects.room_session', dict(id=project, agent_id='main'), 14)['session_key']
    return key, membership


def data(frame):
    payload = frame.get('params', frame)
    if payload.get('topic') == 'capability.event':
        assert all(text not in json.dumps(frame) for text in ('QA step', 'QA objective', 'QA note'))
    if payload.get('topic') == TOPIC:
        change = payload['data'].copy()
        assert change.pop('type', 'plan_changed') == 'plan_changed'
        assert set(change) == {'session_key', 'plan_stamp', 'plan'}, change
        return change


def barrier(ws, marker):
    # RPC replies can overtake the subscription. Keep every change through a
    # later, authorized commit on this same feed, including any leaked frames.
    events = []
    deadline = time.monotonic() + 10
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError(f'Missing plan change {marker} after {events}')
        frame = json.loads(ws.recv(timeout=remaining))
        if (change := data(frame)) is not None:
            events.append(change)
            if change == marker:
                return events


def change(key, receipt):
    assert receipt['success'], receipt
    return dict(session_key=key, plan_stamp=receipt['plan_stamp'], plan=receipt.get('snapshot'))


def observe_plan(current, update):
    """Oracle for same-instance delivery, including missing terminal fields."""
    if not {'plan', 'plan_stamp'}.intersection(update):
        return current
    if not {'plan', 'plan_stamp'}.issubset(update):
        raise ValueError('Incomplete stamped change')
    change = {k: update[k] for k in ('plan', 'plan_stamp')}
    if current is not None:
        old, new = current['plan_stamp'], change['plan_stamp']
        if old['instance_id'] != new['instance_id']:
            raise ValueError('Unexpected instance change')
        if int(new['revision']) < int(old['revision']):
            return current
        if new == old and current != change:
            raise ValueError('Conflicting plans at the same revision')
    return change


def check_history(history, expected):
    assert history['plan_stamp'] == expected['plan_stamp']
    assert history['plan'] == expected['plan']


def rejected(ws, method, params, code):
    try:
        rpc(ws, method, params, 15)
    except RuntimeError as exc:
        error, = exc.args
        assert error['code'] == code, error
        return error['message']
    raise AssertionError(f'{method} unexpectedly succeeded')


def unbound_write(owner, root, schema, expected):
    def files():
        return {p: p.read_bytes() for p in root.rglob('scratchpad*')
                if p.name in ('scratchpad.md', 'scratchpad_bindings.json')}

    before = files()
    assert {p.name for p in before} == {'scratchpad.md', 'scratchpad_bindings.json'}
    args = dict(action='set_plan', items=['QA forbidden'], project_id=PROJECT)
    message = rejected(owner, 'tools.invoke', dict(tool_name=schema['write'], arguments=args), -32603)
    assert 'authorized run' in message, message
    assert files() == before
    check_history(rpc(owner, schema['read'], {'session_key': expected['session_key']}, 16), expected)


def without_live_events(endpoint, method, expected):
    # A client requesting only an unsupported feature must still be able to hydrate.
    with desktop_stream(endpoint) as (stream, read):
        def call(request, name, params):
            body = json.dumps(dict(jsonrpc='2.0', id=request, method=name, params=params)).encode()
            stream.write(len(body).to_bytes(4, 'big') + body)
            stream.flush()
            frame = read_packet(read, name, limit=8_388_608)
            assert frame.get('id') == request, frame
            return frame['result']

        platform = {'win32': 'windows', 'darwin': 'macos'}.get(sys.platform, 'linux')
        hello = call(1, 'system.hello', dict(protocol=dict(major=1, minor=1), features=['live_events_v99'],
                     client=dict(name='plan-legacy', version='1', platform=platform, ui_runtime='test')))
        assert hello['features'] == [], hello
        check_history(call(2, method, {'session_key': expected['session_key']}), expected)


def oversized_history(root, v1, method, expected):
    # Inflate only the isolated persisted fixture, leaving the provider and tool
    # request small. The same client must be able to retry after the repair.
    path, = root.rglob('scratchpad.md')
    original = path.read_bytes()
    assert b'QA step 1' in original
    params = {'session_key': expected['session_key']}
    try:
        path.write_bytes(original.replace(b'QA step 1', b'x' * 8_388_609, 1))
        try:
            v1(method, params)
        except RuntimeError as exc:
            assert '-32603' in str(exc) and 'response exceeds Desktop IPC limits' in str(exc), exc
        else:
            raise AssertionError('Oversized history returned a partial plan')
    finally:
        path.write_bytes(original)
    check_history(v1(method, params), expected)


def drop_terminal(url, script, key, tool):
    with session(url) as sender:
        script.append(('qa_drop', tool, dict(action='set_plan', items=['QA step marker'])))
        sent = rpc(sender, 'chat.send', dict(message='QA_SESSION_PLAN drop', session_key=key,
                                             stream=True, mode='work'), 2)
        deadline = time.monotonic() + 40
        while True:
            frame = json.loads(sender.recv(timeout=deadline - time.monotonic()))
            params = frame.get('params', {})
            if params.get('run_id') != sent['run_id']:
                continue
            assert frame['method'] not in ('stream.run_error', 'stream.run_complete'), frame
            if frame['method'] == 'stream.tool_end' and params['tool_id'] == 'qa_drop':
                return change(key, json.loads(params['result']['output']))


def exercise(url, root, script, out):
    with session(url) as owner:
        user = rpc(owner, 'users.create', {'display_name': 'Plan QA', 'role': 'member'}, 10)['user']['user_id']
        shared, membership = room(owner, user, 'QA shared')
        control, _ = room(owner, user, 'QA control')
        desktop = []

        def observe(frame):
            if (event := data(frame)) is not None:
                desktop.append(event)

        endpoint = Path((root / 'endpoint').read_text())
        with desktop_rpc(endpoint, observe_event=observe) as v1, session(url) as classic, \
                member(url, owner, user, 'plan-feed') as feed, member(url, owner, user, 'plan-history') as reader, \
                (out / 'frames.jsonl').open('w') as frames:
            schema = discover(reader, out / 'member-discovery.json')
            assert discover(owner, out / 'discovery.json') == schema
            read = schema['read']
            rpc(classic, 'events.subscribe', {'topics': [schema['topic'], 'capability.event']}, 2)
            rpc(feed, 'events.subscribe', {'topics': [schema['topic']]}, 3)
            items = [f'QA step {i}' for i in range(1, 6)]
            actions = [dict(action='set_plan', value='QA objective', items=items),
                       dict(action='start_item', item_index=4),
                       dict(action='complete_item', item_index=0),
                       dict(action='set_plan', items=items + ['QA step 6']),
                       dict(action='append_note', value='QA note')]
            for action in actions:
                action['project_id'] = PROJECT
            key, receipts = turn(url, script, actions, 'live', frames)
            expected = [change(key, row[0]) for row in receipts[:4]]
            history = v1(read, {'session_key': key})
            check_history(history, expected[-1])
            assert [item['number'] for item in history['plan']['items']] == list(range(1, 7))
            unbound_write(owner, root, schema, expected[-1])
            _, clear = turn(url, script, [dict(action='clear', project_id=PROJECT)], 'clear', frames, key)
            empty = change(key, clear[0][0])
            assert empty['plan'] is None
            expected.append(empty)
            check_history(v1(read, {'session_key': key}), empty)
            with session(url) as reconnect:
                rpc(reconnect, 'events.subscribe', {'topics': [schema['topic']]}, 2)
                check_history(rpc(reconnect, read, {'session_key': key}, 3), empty)
                _, rows = turn(url, script, [actions[0], dict(action='read', project_id=PROJECT)],
                               'resume', frames, key)
                resumed = change(key, rows[0][0])
                assert rows[1][0]['snapshot'] == resumed['plan']
                assert barrier(reconnect, resumed) == [resumed]
                expected.append(resumed)
            check_history(v1(read, {'session_key': key}), resumed)
            without_live_events(endpoint, read, resumed)
            oversized_history(root, v1, read, resumed)
            rejected(reader, read, {'session_key': key}, -32009)

            # Bind a second, visible session to the same plan without changing its contents.
            _, rows = turn(url, script, actions[:1], 'bind', frames, shared)
            bound = change(shared, rows[0][0])
            assert bound['plan'] == resumed['plan']
            expected.append(bound)
            allowed = barrier(feed, bound)
            assert allowed == [bound], allowed
            _, rows = turn(url, script, actions[1:2], 'shared', frames, key)
            private = change(key, rows[0][0])
            visible = rpc(reader, read, {'session_key': shared}, 4)
            mirror = dict(session_key=shared, plan_stamp=visible['plan_stamp'], plan=private['plan'])
            check_history(visible, mirror)
            assert mirror['plan_stamp'] != bound['plan_stamp']
            expected.extend([private, mirror])
            allowed.extend(barrier(feed, mirror))
            assert allowed == [bound, mirror], allowed

            rpc(owner, 'projects.member.remove', membership, 17)
            rejected(reader, read, {'session_key': shared}, -32009)
            _, rows = turn(url, script, actions[2:3], 'revoked', frames, key)
            last = change(key, rows[0][0])
            revoked = rpc(owner, read, {'session_key': shared}, 18)
            assert revoked['plan'] == last['plan'] and revoked['plan_stamp'] != mirror['plan_stamp']
            expected.extend([last, dict(session_key=shared, plan_stamp=revoked['plan_stamp'], plan=last['plan'])])
            marker = drop_terminal(url, script, control, schema['write'])
            expected.append(marker)
            allowed.extend(barrier(feed, marker))
            changes = barrier(classic, marker)
            deadline = time.monotonic() + 10
            while marker not in desktop and time.monotonic() < deadline:
                v1.read_frame(TOPIC)
            (out / 'delivery.json').write_text(json.dumps(dict(classic=changes, desktop=desktop,
                                                               member=allowed), indent=2))
            assert allowed == [bound, mirror, marker], allowed
            assert changes == desktop == expected, (changes, desktop)
            with session(url) as reconnect:
                check_history(rpc(reconnect, read, {'session_key': control}, 2), marker)
            terminals = [f['params']['summary'] for f in map(json.loads, (out / 'frames.jsonl').read_text().splitlines())
                         if f['method'] == 'stream.run_complete']
            assert len(terminals) == 6, len(terminals)
            check_history(terminals[0], expected[3])
            # Legacy terminal consumers require an explicit empty snapshot on clear.
            assert terminals[1]['plan_stamp'] == empty['plan_stamp']
            assert terminals[1]['plan'] == {'complete': False, 'items': []}
            for summary, committed in zip(terminals[2:], (resumed, bound, private, last), strict=True):
                check_history(summary, committed)
            return last, dict(classic=len(changes), desktop=len(desktop), member=len(allowed), denied=0,
                              reconnected=True, terminals=len(terminals), dropped_terminal=True)


def verify(server, out):
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='qa-plan-') as folder:
        with gateway(server, out, root=Path(folder)) as (url, root, script):
            last, result = exercise(url, root, script, out)
        restart = out / 'restart'
        restart.mkdir(exist_ok=True)
        with gateway(server, restart, root=Path(folder)) as (url, root, _), session(url) as owner:
            params = {'session_key': last['session_key']}
            restored = rpc(owner, 'chat.history', params, 2)
            with desktop_rpc(Path((root / 'endpoint').read_text())) as desktop:
                local = desktop('chat.history', params)
                check_history(local, restored)
            assert restored['plan'] == last['plan']
            assert restored['plan_stamp']['instance_id'] != last['plan_stamp']['instance_id']
            result['restarted'] = True
    return result
