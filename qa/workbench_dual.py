"""Verify concurrent Desktop IPC and paired Gateway v1 on one isolated Core."""
import argparse
import json
import subprocess
import tempfile
import time
import sqlite3
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, closing
from pathlib import Path
from threading import Event
from uuid import uuid4

from auto_mode_gateway import desktop_profile, desktop_rpc, native_endpoint, start_desktop
from gateway_network_access import SET, assert_state, edit, fixture_env, status, tcp_listeners
from gateway_network_live import wait_state
from model_usage_gateway import Refused, paired_web_rpc, paired_web_session
from workbench.production_clients import BASELINE, PRE_SHEET, build_client, verify_clients
from websockets.exceptions import ConnectionClosed


def require_live_peers(peers, probe):
    if (len(peers) != 2 or {p['channel'] for p in peers} != {'desktop_ipc', 'gateway:network'}
            or len({p['connection_id'] for p in peers}) != 2
            or len({p['server_id'] for p in peers}) != 1
            or len({p['subject'] for p in peers}) != 1
            or not all(p['subject'] and p['connection_id'] and p['server_id'] for p in peers)):
        raise ValueError('Expected one live IPC and one live Gateway v1 peer on the same Core and subject')
    for peer in peers:
        probe(peer['channel'])


def toggle(binary, home, pid, port, ipc, enabled):
    item = wait_state(ipc, 'disabled' if enabled else 'ready')
    update = ipc(SET, dict(edit(item, enabled), idempotency_key=str(uuid4())))
    assert update['outcome'] == 'applied'
    assert_state(wait_state(ipc, 'ready' if enabled else 'disabled'), enabled, enabled,
                 'ready' if enabled else 'disabled')
    record = status(binary, home)
    assert record['pid'] == pid and record['endpoint_verified'] and bool(record.get('url')) == enabled
    assert any(f':{port} (LISTEN)' in row for row in tcp_listeners(pid)) == enabled
    return record['pid']


def history(call, key, markers):
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        view = call('chat.history', {'session_key': key})
        messages = [m['content'] for m in view['messages'] if m['role'] == 'user']
        if not view['active_run'] and not view['pending'] and messages == markers:
            return
        time.sleep(.1)
    raise AssertionError('Unexpected shared session history')


class HeldTurn:
    def __init__(self):
        self.marker = f'hold-{uuid4()}'
        self.draft = f'queued-{uuid4()}'
        self.started = Event()
        self.release = Event()
        self.dispatched = Event()


def require_abort(result, active):
    assert result['run_id'] == active and result['aborted'] is True and result['dropped'] == 1, result


def queue_matches(view, active, queued):
    return view['active_run'] == active and [item['run_id'] for item in view['pending']] == [queued]


def exercise_conflict(calls, run, gate, editing=False):
    first, second = run['order']
    sent = calls[first]('chat.send', {'message': gate.marker, 'mode': 'chat'})
    key, active = sent['session_key'], sent['run_id']
    evidence = run['conflict'] = dict(session_key=key, active_run=active, cancelled_by=second)
    try:
        assert gate.started.wait(10), 'Provider did not receive the held request'
        if editing:
            sheet_key = dict(session=key, kind='sheet', id='cancel')
            directory = calls[second]('workbench.list', dict(session=key, presentation='editor'))
            sheet = dict(key=sheet_key, revision='0', body=dict(kind='sheet', rows=['r'], columns=['c'], cells={}))
            calls[second]('workbench.create', dict(document=sheet, request_id=str(uuid4()),
                                                  session_instance=directory['session_instance']))
            sheet = calls[first]('workbench.get', dict(key=sheet_key))
            assert sheet['revision'] == '1'
            evidence['sheet'] = dict(key=sheet_key, revision=sheet['revision'])
        other = calls[second]('chat.send', {'session_key': key, 'message': gate.draft, 'mode': 'chat'})
        queued = other['run_id']
        assert other['session_key'] == key and queued and queued != active
        evidence['queued_run'] = queued
        deadline = time.monotonic() + 10
        for call in calls.values():
            while not queue_matches(view := call('chat.history', {'session_key': key}), active, queued):
                if time.monotonic() >= deadline:
                    raise AssertionError(('Peers did not observe the expected active and queued runs', view['active_run'], view['pending']))
                time.sleep(.1)
        run['assertions'].append('both_peers_observed_busy_queue')
        result = calls[second]('chat.abort', {'session_key': key, 'run_id': active})
        evidence['abort'] = result
        require_abort(result, active)
        run['assertions'].append('peer_aborted_and_dropped_queued_run')
    finally:
        gate.release.set()
    evidence['after_abort'] = {}
    deadline = time.monotonic() + 10
    for side, call in calls.items():
        while True:
            view = call('chat.history', {'session_key': key})
            if not view['active_run'] and not view['pending']:
                break
            assert view['active_run'] == active and time.monotonic() < deadline, 'Cancellation did not settle'
            time.sleep(.1)
        assert not any(m['role'] == 'assistant' for m in view['messages'])
        if editing:
            assert call('workbench.get', {'key': sheet['key']}) == sheet
        evidence['after_abort'][side] = dict(active_run=view['active_run'], pending=view['pending'],
                                             draft_visible=any(m['content'] == gate.draft for m in view['messages']))
    assert not gate.dispatched.is_set(), 'Queued request reached the provider'
    run['assertions'].append('both_peers_idle_without_queued_execution')
    if editing:
        run['assertions'].append('chat_abort_preserved_sheet')


def verify_negotiation(calls, run):
    views = {'files', 'canvas', 'research', 'browser', 'design', 'tray', 'activity', 'approvals'}
    negotiated = run['new_client'] and run['new_core']
    sheet = run['sheet_client'] and negotiated
    if sheet:
        views.add('sheet')
    for peer in run['peers']:
        hello = calls[peer['channel']].hello
        assert ('workspace_v1' in hello['features']) == negotiated, hello
        assert 'workspace_tray' in hello['features'], hello
        assert ('workspace_sheet_v1' in hello['features']) == sheet, hello
        peer['features'] = hello['features']

    def check(side):
        result = calls[side]('panel.capabilities.snapshot', {})
        assert isinstance(result['project_context']['generation'], int)
        rows = [item for item in result['declarations'] if item['descriptor'].get('slot') == 'workspace']
        assert all(item['source_revision'] == result['revision'] for item in rows)
        states = {item['descriptor']['view_id']: item['descriptor']['status'] for item in rows}
        assert len(rows) == len(states) and set(states) == (views if negotiated else set()), states
        if negotiated:
            assert states['tray'] == 'enabled', states
            for key in ('browser', 'design'):
                if side == 'gateway:network':
                    assert states[key] == 'disabled', states
        run[side] = states

    for call in calls.values():
        try:
            call('panel.capabilities.snapshot', {'workspace_v1': True})
        except Refused as error:
            assert error.args[0]['code'] == -32008, error
        except RuntimeError as error:
            assert '-32008' in str(error), error
        else:
            raise AssertionError('Snapshot accepted a client grant')
    run['spoofed_grant_denied'] = True
    require_live_peers(run['peers'], check)


def require_reconnect(before, after):
    assert before['subject'] and before['subject'] == after['subject']
    assert before['connection_id'] and after['connection_id'] and before['connection_id'] != after['connection_id']


def verify_editing(calls, run, sessions, connect, home):
    first, second = run['order']
    writer, reader = calls[first], calls[second]
    assert all(run[side]['sheet'] == 'enabled' for side in run['order'])
    key = {'session': run['session_key'], 'kind': 'sheet', 'id': 'same-id'}
    document = {'key': key, 'revision': '0', 'body': {'kind': 'sheet', 'rows': ['r'], 'columns': ['c'], 'cells': {}}}
    assert reader('workbench.list', {'session': key['session']}) == []
    directory = writer('workbench.list', {'session': key['session'], 'presentation': 'editor'})
    instance = directory['session_instance']
    assert instance and directory['keys'] == []
    create = dict(document=document, request_id=str(uuid4()), session_instance=instance)
    assert '-32602' in denied(writer, 'workbench.create', dict(document=document, request_id=str(uuid4())))
    writer('workbench.create', create)
    assert reader('workbench.list', {'session': key['session']}) == [key]
    text = '中国 <script>alert(1)</script><img src="https://example.org" onerror="x"> & ' + first
    edit = sheet_edit(key, 1, text)
    stale = sheet_edit(key, 1, 'conflict')
    assert '-32602' in denied(reader, 'workbench.apply', {'edit': edit})
    written = reader('workbench.apply', dict(edit=edit, session_instance=instance))
    assert '-32031' in denied(writer, 'workbench.apply', dict(edit=stale, session_instance=instance))
    assert reader('workbench.receipt', dict(key=key, request_id=stale['request_id'])) is None
    run['assertions'].append('conflict_no_receipt')
    assert writer('workbench.receipt', {'key': key, 'request_id': edit['request_id']}) == written
    for side in run['order']:
        rpc = calls[side]
        default = rpc('workbench.get', {'key': key})
        assert set(default) == {'key', 'revision', 'body'} and default['revision'] == '2'
        assert default['body']['cells']['r']['c'] == text
        assert rpc('workbench.get', {'key': key, 'presentation': 'editor'}) == {'can_edit': True, 'document': default, 'session_instance': instance}
        preview = rpc('workbench.get', {'key': key, 'presentation': 'preview'})
        assert preview['document'] == default and preview['can_edit'] and preview['session_instance'] == instance
        assert '<script' not in preview['preview_html'] and '<img' not in preview['preview_html']
        assert '&lt;script&gt;' in preview['preview_html'] and '&amp;' in preview['preview_html']
        assert rpc('workbench.get', {'key': key}) == default
    for session in sessions:
        if session != key['session']:
            prior = reader('workbench.get', {'key': dict(key, session=session)})
            assert prior['revision'] == '2' and prior['body']['cells']['r']['c'].endswith(second)
            run['assertions'].append('separate_sheet_unchanged')
    # Close a real connection, then read the committed edit and receipt from another one.
    with connect(first) as original:
        assert original('workbench.get', dict(key=key)) == default
    with connect(first) as reopened:
        require_reconnect(original.hello, reopened.hello)
        assert reopened('workbench.receipt', dict(key=key, request_id=edit['request_id'])) == written
        assert reopened('workbench.get', dict(key=key)) == default
        run['reconnect'] = [original.hello['connection_id'], reopened.hello['connection_id']]

    # Reuse both the session key and revision after the client has read its base.
    marker = str(uuid4())
    session = reader('chat.send', dict(message=marker, mode='chat'))['session_key']
    history(writer, session, [marker])
    reused = dict(key, session=session)
    with connect(first) as offline:
        old = offline('workbench.list', dict(session=session, presentation='editor'))['session_instance']
        old_create = dict(create, document=dict(document, key=reused), session_instance=old)
        assert offline('workbench.create', old_create)['revision'] == '1'
        base = offline('workbench.get', dict(key=reused, presentation='editor'))
        assert base['session_instance'] == old and base['document']['revision'] == '1'
    pending = sheet_edit(reused, 1, 'never replay')
    assert reader('sessions.delete', dict(session_key=session))['deleted']
    marker = str(uuid4())
    assert reader('chat.send', dict(session_key=session, message=marker, mode='chat'))['session_key'] == session
    history(writer, session, [marker])
    new = reader('workbench.list', dict(session=session, presentation='editor'))['session_instance']
    assert new and new != old
    assert '-32602' in denied(reader, 'workbench.create', old_create)
    assert reader('workbench.create', dict(old_create, session_instance=new, request_id=str(uuid4())))['revision'] == '1'
    with connect(first) as fresh:
        require_reconnect(offline.hello, fresh.hello)
        assert fresh('workbench.receipt', dict(key=reused, request_id=old_create['request_id'])) is None
        assert '-32602' in denied(fresh, 'workbench.apply', dict(edit=pending, session_instance=old))
        assert fresh('workbench.receipt', dict(key=reused, request_id=pending['request_id'])) is None
        assert fresh('workbench.get', dict(key=reused)) == base['document']
    run['assertions'].append('replacement_rejected_old_create_and_apply')

    def devices():
        with closing(sqlite3.connect(home / 'data' / 'security.db')) as db:
            return {row[0] for row in db.execute("SELECT device_id FROM devices WHERE user_id='u-owner'")}

    before = devices()
    with connect('gateway:network') as revoked:
        device, = devices() - before
        assert revoked('workbench.get', dict(key=key)) == default
        attempt = sheet_edit(key, 2, 'revoked')
        assert calls['desktop_ipc']('gateway.devices.revoke', dict(device_id=device))['revoked']
        try:
            revoked('workbench.apply', dict(edit=attempt, session_instance=instance))
        except (ConnectionClosed, Refused):
            pass
        else:
            raise AssertionError('Revoked device could still edit')
        assert reader('workbench.receipt', dict(key=key, request_id=attempt['request_id'])) is None
        assert writer('workbench.get', dict(key=key)) == default
    run['assertions'].extend(['revoked_write_denied', 'sheet_reconnect', 'editor_permission', 'preview_escaped_same_revision', 'preview_zero_revision_change'])
    run['channel_test'] = 'Panel protocol clients, no GUI'


def exercise(binary, output, receipt, *, new_core=None, client=None):
    gates = {side: HeldTurn() for side in ('desktop_ipc', 'gateway:network')}

    def reply(body):
        messages = str(body['messages'])
        for gate in gates.values():
            if gate.draft in messages:
                gate.dispatched.set()
            if gate.marker in messages:
                gate.started.set()
                assert gate.release.wait(30), 'Held request was never cancelled'
                return None
        return 'Fixture answer'

    with desktop_profile(output, reply, web=True) as (home, port):
        config = home / 'config.toml'
        config.write_text(config.read_text().replace('network_enabled = true', 'network_enabled = false'))
        if receipt['case'] == 'editing':
            # Both connection orders and the reconnect probes share a single rate window.
            with config.open('a') as fixture:
                fixture.write('\n[gateway.rate_limit.rpc_default]\nmax_requests = 500\n'
                              '[gateway.rate_limit.auth]\nmax_requests = 50\n')
        # Keep the generated Unix socket under macOS's 104-byte path limit.
        with (tempfile.TemporaryDirectory(dir='/tmp', prefix='wb') as runtime,
              start_desktop(binary, home, output, tmpdir=runtime) as (control, process)):
            features = None
            if receipt['case'] in ('legacy', 'editing'):
                receipt['server_id'] = process.pid
                endpoint = native_endpoint(binary, home, process)
                features = ['live_events', 'chat_transcript', 'workspace_tray', 'workspace_v1', 'workspace_sheet_v1']
            elif new_core is None:
                receipt['server_id'] = process.pid
            else:
                endpoint = native_endpoint(binary, home, process)
                features = ['live_events', 'chat_transcript', 'workspace_tray']
                if client['modern']:
                    features.append('workspace_v1')
                if client['modern'] and client['revision'] != PRE_SHEET:
                    features.append('workspace_sheet_v1')
            sessions = {}
            for order in [('desktop_ipc', 'gateway:network'), ('gateway:network', 'desktop_ipc')]:
                run = {'order': order, 'peers': [], 'assertions': []}
                receipt['runs'].append(run)
                pid = toggle(binary, home, process.pid, port, control, True)
                with ExitStack() as stack:
                    calls = {}
                    for side in order:
                        if side == 'desktop_ipc':
                            calls[side] = control if features is None else stack.enter_context(desktop_rpc(endpoint, features=features))
                        else:
                            calls[side] = stack.enter_context(paired_web_rpc(
                                binary, home.parent, fixture_env(home), home, port, 'u-owner', features=features))
                    ipc, web = calls['desktop_ipc'], calls['gateway:network']
                    run['peers'] = [dict(channel=channel, server_id=pid, connection_id=call.hello['connection_id'],
                                         subject=call.hello['subject']) for channel, call in calls.items()]
                    if receipt['case'] in ('legacy', 'editing'):
                        run.update(new_client=True, new_core=True, sheet_client=True)
                        verify_negotiation(calls, run)
                    elif features is not None:
                        run.update(new_client=client['modern'], new_core=new_core, sheet_client='workspace_sheet_v1' in features)
                        verify_negotiation(calls, run)
                        session = paired_web_session(binary, home.parent, fixture_env(home), home, port, 'u-owner')
                        verify_clients(client, run, endpoint, *session)
                    key = None
                    markers = []
                    for channel in order:
                        call = calls[channel]
                        markers.append(f'{channel}-{uuid4()}')
                        params = {'message': markers[-1], 'mode': 'chat'}
                        if key:
                            params['session_key'] = key
                        sent = call('chat.send', params)
                        key = key or sent['session_key']
                        assert key == sent['session_key']
                        require_live_peers(run['peers'], lambda side: history(calls[side], key, markers))
                    assert key not in sessions
                    for previous, messages in sessions.items():
                        history(web, previous, messages)
                        run['assertions'].append('separate_session_unchanged')
                    sessions[key] = markers
                    run['session_key'] = key
                    run['assertions'].append('bidirectional_history')
                    if receipt['case'] == 'editing':
                        def connect(side):
                            if side == 'desktop_ipc':
                                return desktop_rpc(endpoint, features=features)
                            return paired_web_rpc(binary, home.parent, fixture_env(home), home, port, 'u-owner', features=features)

                        verify_editing(calls, run, sessions, connect, home)
                    if receipt['case'] == 'legacy':
                        canvas = calls[order[0]]('canvas.create', {'title': markers[0], 'idempotency_key': str(uuid4())})['canvas']

                        def reopen(side):
                            rpc = calls[side]
                            assert rpc('research.list', {'session_key': key})['items'] == []
                            assert rpc('artifacts.summary', {'session_key': key})['session_key'] == key
                            assert any(row['id'] == canvas['id'] for row in rpc('canvas.list', {})['canvases'])
                            for _ in range(2):
                                doc = rpc('canvas.get', {'canvas_id': canvas['id']})['canvas']
                                assert (doc['id'], doc['revision']) == (canvas['id'], canvas['revision'])
                        require_live_peers(run['peers'], reopen)
                        run['assertions'].extend(['research_history', 'files_scope', 'canvas_reopen'])
                    exercise_conflict(calls, run, gates[order[0]], editing=receipt['case'] == 'editing')
                    toggle(binary, home, process.pid, port, ipc, False)
                    try:
                        web('chat.history', {'session_key': key})
                    except ConnectionClosed:
                        run['assertions'].append('gateway_disconnected')
                    else:
                        raise AssertionError('Gateway session survived network shutdown')
                    history(ipc, key, markers)
                    run['assertions'].append('same_ipc_survived')


class ToolRace:
    """Select one real tool call in the loopback provider's streaming response."""
    def __init__(self, edit):
        self.marker = str(uuid4())
        self.edit = edit
        self.ready = Event()
        self.result = None
        self.tools = []

    def __call__(self, messages, tools):
        if self.marker not in str(messages):
            return
        if self.ready.is_set():
            for message in messages:
                for part in message.get('content', []):
                    if isinstance(part, dict) and part.get('type') == 'tool_result':
                        self.result = part
            return
        self.tools = sorted(tools)
        self.ready.set()
        return 'sheet_' + self.marker, 'workspace_document', {'action': 'apply', 'edit': self.edit}


def sheet_edit(key, base, text):
    return {'key': key, 'base_revision': str(base), 'request_id': str(uuid4()),
            'ops': [{'op': 'set_cell', 'row_id': 'r', 'column_id': 'c', 'text': text}]}


def denied(call, method, params):
    try:
        call(method, params)
    except (RuntimeError, Refused) as error:
        assert 'failed:' in str(error) or isinstance(error, Refused), error
        return str(error)
    raise AssertionError(f'{method} unexpectedly succeeded')


def race_evidence(priority, winner):
    roles = {'panel': 'desktop_ipc', 'agent': 'gateway:network'}
    return dict(roles=roles, expected_first=priority, winner=winner, winner_channel=roles[winner])


def resources(binary, output, receipt):
    features = ['live_events', 'chat_transcript', 'workspace_v1']
    race = None
    gates = [HeldTurn(), HeldTurn()]

    def answer(body):
        for gate in gates:
            if gate.marker in str(body['messages']):
                gate.started.set()
                assert gate.release.wait(30)
                return None
            if gate.draft in str(body['messages']):
                gate.dispatched.set()
        return 'Fixture answer'

    def tool_turn(messages, tools):
        if race:
            return race(messages, tools)

    with (desktop_profile(output, answer, web=True, tool_turn=tool_turn) as (home, port),
          tempfile.TemporaryDirectory(dir='/tmp', prefix='wb') as runtime):
        config = home / 'config.toml'
        config.write_text(config.read_text().replace('network_enabled = true', 'network_enabled = false') +
                          '\n[tools]\ncore = ["workspace_document"]\n')
        env = fixture_env(home)
        db = home / 'data' / 'workbench.db'
        security = home / 'data' / 'security.db'
        member = 'u-sheet-member'

        def devices():
            with closing(sqlite3.connect(security)) as conn:
                return {row[0] for row in conn.execute("SELECT device_id FROM devices WHERE user_id='u-owner'")}

        def connect(side, observe=None):
            if side == 'desktop_ipc':
                return desktop_rpc(endpoint, features=features, observe_event=observe)
            return paired_web_rpc(binary, home.parent, env, home, port, 'u-owner', features=features, observe_event=observe)

        for i, order in enumerate([('desktop_ipc', 'gateway:network'), ('gateway:network', 'desktop_ipc')]):
            run = {'order': order, 'assertions': [], 'tool_events': [], 'channel_test': 'Panel protocol clients, no GUI', 'events': {side: [] for side in order}}
            receipt['runs'].append(run)
            observed = []
            with (start_desktop(binary, home, output, observe=observed.append, name=f'race-{i}', tmpdir=runtime) as (control, process),
                  ExitStack() as stack):
                endpoint = native_endpoint(binary, home, process)
                pid = toggle(binary, home, process.pid, port, control, True)
                before = devices()
                calls = {}
                for side in order:
                    def observe(frame, side=side):
                        params = frame.get('params', {})
                        if frame['method'] == 'stream.chat_tool' and side == 'gateway:network':
                            change = params['change']
                            run['tool_events'].append({'run_id': params['run_id'], 'kind': change['kind'],
                                                       'success': change.get('success')})
                        if params.get('topic') == 'workbench.changed':
                            run['events'][side].append(params['data'])
                    calls[side] = stack.enter_context(connect(side, observe))
                device, = devices() - before
                run['peers'] = [dict(channel=side, server_id=pid, connection_id=call.hello['connection_id'],
                                     subject=call.hello['subject']) for side, call in calls.items()]
                require_live_peers(run['peers'], lambda side: calls[side]('workspace.list', {}))
                ipc, web = calls['desktop_ipc'], calls['gateway:network']
                panel, agent = ipc, web
                prompt = str(uuid4())
                session = panel('chat.send', {'message': prompt, 'mode': 'work'})['session_key']
                history(agent, session, [prompt])
                key = {'session': session, 'kind': 'sheet', 'id': 's'}
                query = {'key': key}
                denied(control, 'workbench.list', {'session': session})
                if not i:
                    assert not db.exists()
                    with closing(sqlite3.connect(security)) as conn, conn:
                        conn.execute("INSERT INTO users (user_id, display_name, role, status, created_at) "
                                     "VALUES (?, 'Sheet QA', 'member', 'active', 1700000000)", (member,))
                outsider_events = []
                outsider = stack.enter_context(paired_web_rpc(binary, home.parent, env, home, port, member,
                                                             features=features, observe_event=outsider_events.append))
                denied(outsider, 'workspace.list', {})
                denied(outsider, 'workbench.get', query)
                document = {'key': key, 'revision': '0', 'body': {'kind': 'sheet', 'rows': ['r'], 'columns': ['c'], 'cells': {}}}
                create = {'document': document, 'request_id': str(uuid4())}
                panel('workbench.create', create)  # Drop the result at the caller boundary.
                original = agent('workbench.create', create)
                assert original['revision'] == '1' and agent('workbench.list', {'session': session}) == [key]
                ui_edit = sheet_edit(key, 1, 'panel')
                race = ToolRace(sheet_edit(key, 1, 'agent'))
                with closing(sqlite3.connect(db)) as barrier, ThreadPoolExecutor(max_workers=1) as pool:
                    barrier.execute('BEGIN IMMEDIATE')
                    run['initiated'] = []

                    def submit_panel():
                        run['initiated'].append('desktop_ipc')
                        return pool.submit(panel, 'workbench.apply', {'edit': ui_edit})

                    if order[0] == 'desktop_ipc':
                        pending = submit_panel()
                        time.sleep(.1)
                        assert not pending.done()
                    run['initiated'].append('gateway:network')
                    sent = agent('chat.send', {'session_key': session, 'message': race.marker, 'mode': 'work'})
                    assert race.ready.wait(15), 'Provider did not dispatch the requested turn'
                    run['tool_advertised'] = 'workspace_document' in race.tools
                    # Hold both writes at the real storage boundary. Reverse who enters first.
                    try:
                        deadline = time.monotonic() + 3

                        def started():
                            return any(e['method'] == 'stream.chat_tool' and e['params']['run_id'] == sent['run_id']
                                       and e['params']['change']['kind'] == 'started' for e in observed)
                        while not started() and time.monotonic() < deadline:
                            control.read_frame('workbench tool start')
                        if order[0] == 'gateway:network':
                            pending = submit_panel()
                        assert tuple(run['initiated']) == order
                        time.sleep(.15)
                        run['barrier'] = {'base': '1', 'tool_requested': True, 'panel_pending': not pending.done(),
                                          'tool_started': started()}
                    finally:
                        barrier.rollback()
                    assert run['barrier']['panel_pending'] and run['barrier']['tool_started'], run
                    try:
                        panel_reply = pending.result(timeout=10)
                    except (RuntimeError, Refused) as error:
                        assert 'revision conflict' in str(error), error
                        panel_reply = None
                history(agent, session, [prompt, race.marker])
                run['tool_result'] = race.result
                assert run['tool_advertised'] and race.result, (race.tools, run)
                winner = ui_edit if panel_reply else race.edit
                loser = race.edit if panel_reply else ui_edit
                assert ('revision conflict' in str(race.result['content'])) == bool(panel_reply), run
                assert run['tool_events'][-1]['success'] == (panel_reply is None), run
                expected = {'key': key, 'revision': '2', 'request_id': winner['request_id']}
                assert (panel_reply or json.loads(race.result['content'])) == expected
                for call in calls.values():
                    latest = call('workbench.get', query)
                    assert latest['revision'] == '2' and latest['body']['cells']['r']['c'] == winner['ops'][0]['text']
                    assert call('workbench.receipt', dict(query, request_id=loser['request_id'])) is None
                    assert call('workbench.receipt', dict(query, request_id=winner['request_id'])) == expected
                run.update(race_evidence(order[0], winner['ops'][0]['text']), receipt=expected, run_id=sent['run_id'])
                assert run['winner_channel'] == run['expected_first'], run
                race = None
                panel('workbench.apply', {'edit': sheet_edit(key, 2, 'later')})
                assert agent('workbench.apply', {'edit': winner}) == expected
                denied(outsider, 'workbench.receipt', dict(query, request_id=winner['request_id']))
                assert not any(e.get('params', {}).get('topic') == 'workbench.changed' for e in outsider_events)
                for side, call in calls.items():
                    assert call('workbench.get', query)['revision'] == '3'
                    events = run['events'][side]
                    assert [e['revision'] for e in events] == ['1', '2', '3'], run
                    change = dict(session_key=session, kind='sheet', id='s', revision='2')
                    if not panel_reply:
                        change['run_id'] = sent['run_id']
                    assert events[1] == change, events
                denied(control, 'workbench.get', query)
                assert not any(e.get('params', {}).get('topic') == 'workbench.changed' for e in observed)
                exercise_conflict(calls, run, gates[i])
                other_key = dict(key, session=run['conflict']['session_key'])
                assert ipc('workbench.list', {'session': other_key['session']}) == []
                assert web('workbench.receipt', {'key': other_key, 'request_id': winner['request_id']}) is None
                # Revoke the actual paired device while a valid write is waiting for SQLite.
                stale = sheet_edit(key, 3, 'revoked')
                with closing(sqlite3.connect(db)) as lock, ThreadPoolExecutor(max_workers=1) as pool:
                    lock.execute('BEGIN IMMEDIATE')
                    try:
                        waiting = pool.submit(web, 'workbench.apply', {'edit': stale})
                        time.sleep(.25)
                        assert not waiting.done()
                        assert ipc('gateway.devices.revoke', {'device_id': device})['revoked']
                    finally:
                        lock.rollback()
                    try:
                        waiting.result(timeout=10)
                    except (ConnectionClosed, Refused):
                        run['revoked_in_flight'] = True
                    else:
                        raise AssertionError('Revoked queued write returned success')
                assert ipc('workbench.receipt', dict(query, request_id=stale['request_id'])) is None
                try:
                    web('workbench.apply', {'edit': winner})
                except (ConnectionClosed, Refused):
                    run['revoked_retry_denied'] = True
                else:
                    raise AssertionError('Revoked peer replayed a receipt')
                with connect('gateway:network') as fresh:
                    assert fresh('workbench.get', query)['revision'] == '3'
                toggle(binary, home, process.pid, port, ipc, False)
            with start_desktop(binary, home, output, name=f'restart-{i}', tmpdir=runtime) as (control, process):
                endpoint = native_endpoint(binary, home, process)
                run['restart_pid'] = toggle(binary, home, process.pid, port, control, True)
                with ExitStack() as stack:
                    fresh = {side: stack.enter_context(connect(side)) for side in order}
                    run['restart_peers'] = [dict(channel=side, server_id=process.pid, connection_id=rpc.hello['connection_id'],
                                                 subject=rpc.hello['subject']) for side, rpc in fresh.items()]
                    require_live_peers(run['restart_peers'], lambda side: fresh[side]('workbench.get', query))
                    with ThreadPoolExecutor(max_workers=2) as pool:
                        reads = {side: pool.submit(rpc, 'workbench.get', query) for side, rpc in fresh.items()}
                        docs = {side: read.result(timeout=10) for side, read in reads.items()}
                    assert docs[order[0]] == docs[order[1]] and docs[order[0]]['revision'] == '3'
                    run['restart_revisions'] = {side: doc['revision'] for side, doc in docs.items()}
                    for rpc in fresh.values():
                        assert rpc('workbench.apply', {'edit': winner}) == expected
                    # The delete must not remove metadata ahead of a blocked edit or replay.
                    with connect('desktop_ipc') as witness, closing(sqlite3.connect(db)) as lock, ThreadPoolExecutor(max_workers=2) as pool:
                        competing = winner if i else sheet_edit(key, 3, 'before deletion')
                        lock.execute('BEGIN IMMEDIATE')
                        try:
                            pending = pool.submit(fresh[order[0]], 'workbench.apply', {'edit': competing})
                            time.sleep(.25)
                            assert not pending.done()
                            deleting = pool.submit(fresh[order[1]], 'sessions.delete', {'session_key': session})
                            time.sleep(.35)
                            assert not deleting.done()
                            assert witness('research.list', {'session_key': session})['items'] == []
                        finally:
                            lock.rollback()
                        result = pending.result(timeout=10)
                        assert result['revision'] == ('2' if i else '4')
                        assert deleting.result(timeout=10)['deleted']
                        run['deletion_barrier'] = dict(replay=bool(i), revision=result['revision'], metadata_preserved=True)
                    denied(fresh[order[1]], 'workbench.get', query)
                    # Fail the purge after metadata deletion, then retry from the other transport.
                    cleanup = {'session_key': other_key['session']}
                    fresh[order[0]]('workbench.create', dict(create, document=dict(document, key=other_key)))
                    with closing(sqlite3.connect(db)) as conn:
                        conn.execute("CREATE TRIGGER block_delete BEFORE DELETE ON documents BEGIN SELECT RAISE(ABORT,'busy'); END")
                        error = denied(fresh[order[0]], 'sessions.delete', cleanup)
                        assert 'Failed to purge workbench documents' in error, error
                        assert conn.execute('SELECT deleted FROM pending_deletions WHERE session=?',
                                            (other_key['session'],)).fetchone() == (1,)
                        conn.execute('DROP TRIGGER block_delete')
                    denied(fresh[order[1]], 'sessions.delete', cleanup)
                    with closing(sqlite3.connect(db)) as conn:
                        for table in ('documents', 'receipts', 'pending_deletions'):
                            assert not conn.execute(f'SELECT 1 FROM {table} WHERE session IN (?,?)',
                                                    (session, other_key['session'])).fetchone()
                    # Confirmation can fail before the document purge even starts.
                    marker = str(uuid4())
                    reused = fresh['desktop_ipc']('chat.send', {'message': marker, 'mode': 'work'})['session_key']
                    history(fresh['gateway:network'], reused, [marker])
                    reuse_key = dict(key, session=reused)
                    old = dict(create, document=dict(document, key=reuse_key))
                    fresh['desktop_ipc']('workbench.create', old)
                    with closing(sqlite3.connect(db)) as conn:
                        conn.execute("CREATE TRIGGER block_confirmation BEFORE UPDATE ON pending_deletions BEGIN SELECT RAISE(ABORT,'busy'); END")
                        error = denied(fresh['gateway:network'], 'sessions.delete', {'session_key': reused})
                        assert 'Failed to purge workbench documents' in error, error
                        assert conn.execute('SELECT deleted FROM pending_deletions WHERE session=?', (reused,)).fetchone() == (0,)
                        conn.execute('DROP TRIGGER block_confirmation')
                    marker = str(uuid4())
                    assert fresh['desktop_ipc']('chat.send', {'session_key': reused, 'message': marker, 'mode': 'work'})['session_key'] == reused
                    history(fresh['gateway:network'], reused, [marker])
                toggle(binary, home, process.pid, port, control, False)
            with start_desktop(binary, home, output, name=f'recover-{i}', tmpdir=runtime) as (control, process):
                endpoint = native_endpoint(binary, home, process)
                recovery_pid = toggle(binary, home, process.pid, port, control, True)
                with ExitStack() as stack:
                    fresh = {side: stack.enter_context(connect(side)) for side in order}
                    assert fresh['gateway:network']('workbench.list', {'session': reused}) == []
                    assert fresh['desktop_ipc']('workbench.receipt', {'key': reuse_key, 'request_id': old['request_id']}) is None
                    assert 'session not found' in denied(fresh['gateway:network'], 'workbench.get', {'key': reuse_key})
                    new = dict(old, request_id=str(uuid4()))
                    assert fresh['desktop_ipc']('workbench.create', new)['revision'] == '1'
                    assert fresh['gateway:network']('workbench.get', {'key': reuse_key})['revision'] == '1'
                    with closing(sqlite3.connect(db)) as conn:
                        assert not conn.execute('SELECT 1 FROM pending_deletions WHERE session=?', (reused,)).fetchone()
                    run['confirmation_recovery'] = dict(session=reused, old=old['request_id'], new=new['request_id'],
                                                        restart_pid=recovery_pid, old_receipt_absent=True, revision='1')
                    assert fresh['gateway:network']('sessions.delete', {'session_key': reused})['deleted']
                run['cleanup_retried'] = True
                toggle(binary, home, process.pid, port, control, False)
                run['deleted'] = True


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('binary', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--case', choices=['baseline', 'negotiation', 'legacy', 'resources', 'editing'], required=True)
    args = parser.parse_args()
    output = args.output.resolve()
    output.relative_to(Path('target').resolve())
    output.mkdir(parents=True, exist_ok=True)
    tempfile.tempdir = str(Path('target').resolve())
    receipt = {'case': args.case, 'runs': [], 'passed': False}
    try:
        receipt['commit'] = subprocess.check_output(['git', 'rev-parse', 'HEAD'], text=True).strip()
        if not __debug__:
            raise RuntimeError('Workbench checks require Python assertions')
        if args.case in ('editing', 'resources', 'negotiation'):
            tempfile.tempdir = str(output)
        if args.case == 'resources':
            resources(args.binary.resolve(), output, receipt)
        elif args.case == 'negotiation':
            baseline = Path('target/workbench/before/source/target/release/aleph-server').resolve(strict=True)
            clients = [build_client(output / 'clients', BASELINE, False),
                       build_client(output / 'clients', PRE_SHEET, True),
                       build_client(output / 'clients', receipt['commit'], True)]
            for new_core, binary in [(False, baseline), (True, args.binary.resolve())]:
                for client in clients:
                    folder = output / f"core-{int(new_core)}-client-{client['revision'][:10]}"
                    exercise(binary, folder, receipt, new_core=new_core, client=client)
        else:
            exercise(args.binary.resolve(), output, receipt)
        receipt['passed'] = True
    except Exception as error:
        receipt['error'] = type(error).__name__
        raise
    finally:
        (output / 'result.json').write_text(json.dumps(receipt, indent=2) + '\n')


if __name__ == '__main__':
    main()
