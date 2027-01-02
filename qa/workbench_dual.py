"""Verify concurrent Desktop IPC and paired Gateway v1 on one isolated Core."""
import argparse
import base64
import hashlib
import json
import os
import subprocess
import tempfile
import time
import sqlite3
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, closing, contextmanager
from functools import wraps
from pathlib import Path
from threading import Event
from uuid import uuid4

from auto_mode_gateway import desktop_profile, desktop_rpc, native_endpoint, start_desktop
from gateway_network_access import SET, assert_state, edit, fixture_env, status, tcp_listeners
from gateway_network_live import wait_state
from model_usage_gateway import Refused, paired_web_rpc, paired_web_session
from workbench import research_feedback
from workbench.acceptance import complete_matrix, resource_matrix
from workbench.applications import PublicationCheck
from workbench.production_clients import BASELINE, PRE_SHEET, build_client, expected_views, verify_clients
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


def history(call, key, markers, *, check=None):
    wait = .25 if check else .1
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        view = call('chat.history', {'session_key': key})
        if check:
            check(view)
        messages = [m['content'] for m in view['messages'] if m['role'] == 'user']
        if not view['active_run'] and not view['pending'] and messages == markers:
            return
        time.sleep(wait)
        if check:
            wait = min(2, wait * 2)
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
            report = run.get('report_client')
            sheet_key = dict(session=key, kind='document' if report else 'sheet', id='cancel')
            directory = calls[second]('workbench.list', dict(session=key, presentation='editor'))
            sheet = dict(key=sheet_key, revision='0', body=dict(kind='sheet', rows=['r'], columns=['c'], cells={}))
            if report:
                sheet['body'] = dict(kind='document', blocks=[dict(kind='paragraph', id='p', text='Unchanged')])
            calls[second]('workbench.create', dict(document=sheet, request_id=str(uuid4()),
                                                  session_instance=directory['session_instance']))
            sheet = calls[first]('workbench.get', dict(key=sheet_key))
            assert sheet['revision'] == '1'
            evidence[sheet_key['kind']] = dict(key=sheet_key, revision=sheet['revision'])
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
        run['assertions'].append('chat_abort_preserved_report' if report else 'chat_abort_preserved_sheet')
        observe_resource(run, sheet_key['kind'], 'cancel', 'exercise_conflict: both peers retained the exact document after abort', document=sheet, abort=result)


def verify_negotiation(calls, run):
    negotiated = run['new_client'] and run['new_core']
    views = expected_views(run) if negotiated else []
    for peer in run['peers']:
        hello = calls[peer['channel']].hello
        assert ('workspace_v1' in hello['features']) == negotiated, hello
        assert 'workspace_tray' in hello['features'], hello
        assert ('workspace_sheet_v1' in hello['features']) == ('sheet' in views), hello
        assert ('workspace_catalog_v1' in hello['features']) == ('catalog' in views), hello
        assert ('workspace_document_v1' in hello['features']) == bool(run.get('report_client') and negotiated)
        assert ('workspace_trade_v1' in hello['features']) == bool(run.get('trade_client') and negotiated)
        peer['features'] = hello['features']

    def check(side):
        result = calls[side]('panel.capabilities.snapshot', {})
        assert isinstance(result['project_context']['generation'], int)
        rows = [item for item in result['declarations'] if item['descriptor'].get('slot') == 'workspace']
        assert all(item['source_revision'] == result['revision'] for item in rows)
        states = {item['descriptor']['view_id']: item['descriptor']['status'] for item in rows}
        assert [item['descriptor']['view_id'] for item in rows] == views, rows
        if 'catalog' in views:
            catalog = rows[views.index('catalog')]['descriptor']
            assert catalog['status'] == 'enabled'
            assert set(catalog['permissions']) == {'workbench.apply', 'workbench.review'}, catalog
        if negotiated:
            assert states['tray'] == 'enabled', states
            if run.get('trade_client'):
                trade = next(row['descriptor'] for row in rows if row['descriptor']['view_id'] == 'trade')
                assert trade['status'] == 'enabled' and 'workbench.trade' in trade['permissions'], trade
            for key in ('browser', 'design'):
                if side == 'gateway:network':
                    assert states[key] == 'disabled', states
        if run.get('export_client'):
            for item in rows:
                descriptor = item['descriptor']
                if descriptor['view_id'] in ('sheet', 'document'):
                    assert {'workbench.import', 'workbench.export'} <= set(descriptor['permissions']), descriptor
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


def panel_edits(output, case):
    # Capture the exact edits emitted by the shared Panel queue, including
    # inverse and redo. Never synthesize the inverse in this verifier.
    log = output / f'panel-{case}.log'
    with log.open('w') as stream:
        subprocess.run(['nsh', 'test', 'interfaces/panel/modules/chat/WorkbenchEditing.test.tsx',
                        '--filter', f'{case} structural edits for Core replay'],
                       check=True, stdout=stream, stderr=subprocess.STDOUT)
    marker = case.upper() + '_REPLAY '
    traces = [json.loads(line.split(marker, 1)[1]) for line in log.read_text().splitlines() if marker in line]
    expected = ['column', 'row'] if case == 'report' else ['row', 'column', 'dense', 'queued', 'append_row', 'append_column']
    assert [t['axis'] for t in traces] == expected
    return traces


def replay_sheet_structure(calls, run, connect, key, instance, traces):
    first, second = run['order']
    evidence = run['panel_structure'] = []
    for trace in traces:
        axis = trace['axis']
        dense = axis == 'dense'
        append = axis.startswith('append_')
        queued = axis == 'queued'
        resource = dict(key, id='structure-' + axis)
        rows = [f'r{i}' for i in range(64 if dense else 2)]
        columns = [f'c{i}' for i in range(256 if dense else 2)]
        body = dict(kind='sheet', rows=rows, columns=columns, cells={})
        if queued:
            body.update(rows=['r'], columns=['a', 'b', 'c'])
        elif append:
            rows = [str(i).rjust(100, 'r') for i in range(63)]
            columns = [f'c{i}' for i in range(256 if axis == 'append_row' else 255)]
            body.update(rows=rows, columns=columns,
                        sources={r: {c: {'formula': '=1'} for c in columns[::2]} for r in rows})
            spellings = {'c2': '=a1', 'c4': '=sUm ( a01 : a1 )'}
            for column, formula in spellings.items():
                body['sources'][rows[0]][column] = {'formula': formula}
        elif dense:
            body['sources'] = {r: {c: {'formula': '=1'} for c in columns} for r in rows}
            body['styles'] = {'r1': {'c0': {'bold': True, 'italic': True}}}
        else:
            r, c, end = ('r1', 'c0', 'A2') if axis == 'row' else ('r0', 'c1', 'B1')
            body['sources'] = {'r0': {'c0': {'number': '2'}}, 'r1': {'c1': {'formula': f'=SUM(A1:{end})*2'}}}
            body['sources'][r][c] = {'number': '3'}
        calls[first]('workbench.create', dict(document=dict(key=resource, revision='0', body=body),
                                             request_id=str(uuid4()), session_instance=instance))
        original = calls[second]('workbench.get', dict(key=resource))['body']
        if queued:
            assert original == body
        elif append:
            assert sum(map(len, original['cells'].values())) == 8064
        elif dense:
            assert sum(map(len, original['cells'].values())) == 16384 and original['styles'] == body['styles']
        else:
            assert original['cells']['r1']['c1'] == '10'
        assert len(trace['writes']) == (2 if queued or append else 4)
        steps = []
        for base, ops in enumerate(trace['writes'], 1):
            edit = dict(key=resource, base_revision=str(base), request_id=str(uuid4()), ops=ops)
            written = calls[first]('workbench.apply', dict(edit=edit, session_instance=instance))
            doc = calls[second]('workbench.get', dict(key=resource))
            assert written['revision'] == doc['revision'] == str(base + 1)
            # Reopen additional cases over IPC to avoid pairing a new device
            # for each read. Both live peers still alternate writer and reader.
            with connect('desktop_ipc' if queued or append else first) as reopened:
                assert reopened('workbench.get', dict(key=resource)) == doc
            grid = doc['body']
            if append:
                for column, formula in spellings.items():
                    assert grid['sources'][rows[0]][column] == {'formula': formula}
                    assert grid['cells'][rows[0]][column] == '1'
            if queued:
                expected = {'a': 'first'} if base == 1 else {'a': 'first', 'b': 'keep', 'c': 'fixed'}
                assert grid['cells'] == {'r': expected}
            elif base % 2 == 0:
                assert grid == original
            elif append:
                field = 'rows' if axis == 'append_row' else 'columns'
                assert grid == {**original, field: original[field] + ['x']}
            elif dense:
                assert 'r1' not in grid['rows'] and not grid.get('styles')
            else:
                end = 'A3' if axis == 'row' else 'C1'
                assert grid['sources']['r1']['c1']['formula'] == f'=SUM(A1:{end})*2'
                assert grid['cells']['r1']['c1'] == '10'
            steps.append(dict(revision=doc['revision'], ops=len(ops), restored=grid == original,
                              append_sources={c: grid['sources'][rows[0]][c] for c in spellings} if append else None,
                              cells=sum(map(len, grid['cells'].values())), style=grid.get('styles'),
                              formula=grid.get('sources', {}).get('r1', {}).get('c1'), value=grid['cells'].get('r1', {}).get('c1'),
                              shape=[len(grid['rows']), len(grid['columns'])], queued_values=grid['cells'].get('r')))
        evidence.append(dict(axis=axis, steps=steps))
    run['assertions'].append('panel_structure_undo_redo_reopened')


def verify_sheet(calls, run, connect, key, instance):
    first, second = run['order']
    key = dict(key, id='formula')
    body = dict(kind='sheet', rows=['r', 's'], columns=['a', 'b'], cells={})
    calls[first]('workbench.create', dict(document=dict(key=key, revision='0', body=body),
                                         request_id=str(uuid4()), session_instance=instance))
    evidence = run['sheet_edits'] = []

    def paste(side, base, values, expected):
        edit = sheet_edit(key, base, '')
        edit['ops'] = [dict(op='paste', row_id='r', column_id='a', values=values)]
        params = dict(edit=edit, session_instance=instance)
        written = calls[side]('workbench.apply', params)
        assert calls[side]('workbench.apply', params) == written
        assert written['revision'] == str(base + 1)
        docs = [calls[channel]('workbench.get', dict(key=key)) for channel in run['order']]
        assert docs[0] == docs[1] and docs[0]['revision'] == written['revision']
        assert docs[0]['body']['cells'].get('r', {}).get('b', '') == expected
        preview = calls[second]('workbench.get', dict(key=key, presentation='preview'))
        assert preview['document'] == docs[0] and f'<td>{expected}</td>' in preview['preview_html']
        with connect(first) as reopened:
            assert reopened('workbench.get', dict(key=key)) == docs[0]
        evidence.append(dict(writer=side, edit=edit, document=docs[0], receipt=written))

    paste(first, 1, [[{'number': '2'}, {'formula': '=SUM(A1:A2)*2'}], [{'number': '3'}]], '10')
    before = evidence[-1]['document']['body']
    paste(second, 2, [[{'number': '4'}]], '14')
    paste(second, 3, [[before['sources']['r']['a']]], '10')
    assert evidence[-1]['document']['body'] == before
    invalid = sheet_edit(key, 4, '')
    invalid['ops'] = [dict(op='paste', row_id='s', column_id='b', values=[['x', 'outside']])]
    denied(calls[first], 'workbench.apply', dict(edit=invalid, session_instance=instance))
    for side in run['order']:
        assert calls[side]('workbench.get', dict(key=key)) == evidence[-1]['document']
        assert calls[side]('workbench.receipt', dict(key=key, request_id=invalid['request_id'])) is None
    paste(first, 4, [['', ''], ['']], '')
    assert evidence[-1]['document']['body'] == body
    run['assertions'].append('sheet_atomic_paste_recalculate_undo_preview_reopen')


def replay_report_structure(calls, run, connect, source, instance, traces):
    first, second = run['order']
    evidence = run['panel_report_structure'] = []
    for trace in traces:
        key = dict(source, kind='document', id='structure-' + trace['axis'])
        body = dict(kind='document', blocks=trace['initial'])
        calls[first]('workbench.create', dict(document=dict(key=key, revision='0', body=body),
                                               request_id=str(uuid4()), session_instance=instance))
        states = [calls[second]('workbench.get', dict(key=key))['body']]
        assert states[0] == body and len(trace['writes']) == 6
        for base, ops in enumerate(trace['writes'], 1):
            edit = dict(key=key, request_id=str(uuid4()), base_revision=str(base), ops=ops)
            writer, reader = (first, second) if base <= 3 else (second, first)
            receipt = calls[writer]('workbench.apply', dict(edit=edit, session_instance=instance))
            doc = calls[reader]('workbench.get', dict(key=key))
            assert doc['revision'] == receipt['revision'] == str(base + 1)
            states.append(doc['body'])
        pasted = states[3]['blocks']
        grid = pasted[1]['grid']
        assert grid[trace['axis'] + 's'] == ['a', 'c']
        assert grid['cells'] == ({'a': {'a': 'x', 'c': 'y'}} if trace['axis'] == 'column'
                                 else {'a': {'a': 'x'}, 'c': {'a': 'y'}})
        assert pasted[0]['text'] == 'after' and pasted[2]['grid']['cells']['r']['c'] == 'keep'
        assert states[4:] == states[2::-1]
        with connect('desktop_ipc') as reopened:
            restored = reopened('workbench.get', dict(key=key))
            assert restored == dict(key=key, revision='7', body=body)
        evidence.append(dict(trace=trace, pasted=states[3], restored=restored))
    run['assertions'].append('panel_report_axes_paste_undo_reopened')


def verify_exports(calls, run, connect, instance, report, sheet):
    import csv
    import io
    from html.parser import HTMLParser

    class Text(HTMLParser):
        def __init__(self):
            super().__init__()
            self.values = []

        def handle_data(self, data):
            self.values.append(data.strip())

    writer, reader = (calls[side] for side in run['order'])
    session = report['key']['session']
    exports = run['exports'] = {}
    for fmt, doc in [('html', report), ('markdown', report), ('csv', sheet)]:
        request = dict(key=doc['key'], revision=doc['revision'], request_id=str(uuid4()),
                       format=fmt, session_instance=instance)
        denied(reader, 'workbench.export', dict(request, revision='1'))
        receipt = writer('workbench.export', request)
        assert reader('workbench.export', request) == receipt
        assert receipt['key'] == doc['key'] and receipt['revision'] == doc['revision']
        chunk = reader('artifacts.read_chunk', dict(session_key=session, id=receipt['artifact_id'], offset=0))
        raw = base64.b64decode(chunk['data'], validate=True)
        assert len(raw) == chunk['size']
        text = raw.decode()
        exports[fmt] = dict(request=request, receipt=receipt, filename=chunk['filename'], content=text)
        assert '=A1*3' not in text
        if fmt == 'html':
            page = Text()
            page.feed(text)
            assert {'Weekly report', 'After <text>', '5', '15'} <= set(page.values)
            assert '<title>Weekly report</title>' in text and '<h1>Weekly report</h1>' in text
            assert '<script' not in text
            continue
        if fmt == 'csv':
            assert list(csv.reader(io.StringIO(text))) == [['4', '12']]
        else:
            assert '# Weekly report' in text and '|5|15|' in text
        key = dict(doc['key'], id='import-' + fmt)
        imp = dict(key=key, request_id=str(uuid4()), format=fmt, session_instance=instance,
                   artifact_id=receipt['artifact_id'])
        denied(reader, 'workbench.import', dict(imp, format='html'))
        imported = reader('workbench.import', imp)
        assert writer('workbench.import', imp) == imported
        body = writer('workbench.get', dict(key=key))['body']
        if fmt == 'csv':
            assert body['cells']['r0']['c1'] == '12'
            op = dict(op='set_cell', row_id='r0', column_id='c1', text='edited')
        else:
            assert body['blocks'][1]['text'] == 'After <text>'
            assert body['blocks'][2]['grid']['cells']['r0']['c1'] == '15'
            op = dict(op='put_block', block=dict(body['blocks'][1], text='edited'))
        edit = dict(key=key, request_id=str(uuid4()), base_revision='1', ops=[op])
        assert reader('workbench.apply', dict(edit=edit, session_instance=instance))['revision'] == '2'
        assert writer('workbench.import', imp) == imported
        assert 'edited' in str(writer('workbench.get', dict(key=key))['body'])
    with connect(run['order'][0]) as reopened:
        directory = reopened('workbench.list', dict(session=session, presentation='editor'))
        assert len(directory['exports']) == 3
        assert sum(key['id'].startswith('import-') for key in directory['keys']) == 2
        artifacts = reopened('artifacts.summary', dict(session_key=session))['items']
        assert sorted(item['id'] for item in artifacts) == sorted(row['artifact_id'] for row in directory['exports'])
        for item in exports.values():
            assert item['receipt'] in directory['exports']
            source = reopened('workbench.get', dict(key=item['receipt']['key']))
            assert '=A1*3' in str(source['body'])
    run['assertions'].extend(['immutable_export', 'offline_html_parsed', 'csv_values_only',
                              'markdown_csv_import_edit', 'retry_single_artifact', 'source_formula_reopened'])


def verify_mode_switches(calls, run, source, report):
    session = run['session_key']
    snapshots = [source, report]
    assert all(item['key']['session'] == session for item in snapshots)
    run['mode_switches'] = []
    for step, mode in enumerate(('design', 'research', 'trade', 'code', 'chat', None, 'work')):
        side = run['order'][step % 2]
        assert calls[side]('sessions.patch', dict(session_key=session, metadata=dict(session_mode=mode)))['updated']
        for call in calls.values():
            view = call('chat.history', dict(session_key=session))
            assert view['session'].get('mode') == mode and not view['active_run']
            for snapshot in snapshots:
                assert call('workbench.get', dict(key=snapshot['key'])) == snapshot
        run['mode_switches'].append(dict(side=side, mode=mode))


def verify_report(calls, run, connect, source, instance):
    first, second = run['order']
    writer, reader = calls[first], calls[second]
    key = dict(source, kind='document')
    assert all(run[side]['document'] == 'enabled' for side in run['order'])
    initial = dict(kind='document', blocks=[dict(kind='title', id='title', text='Weekly report'),
                                            dict(kind='paragraph', id='p', text='Before')])
    writer('workbench.create', dict(document=dict(key=key, revision='0', body=initial),
                                    request_id=str(uuid4()), session_instance=instance))
    source = dict(source, id='sales')
    body = dict(kind='sheet', rows=['r'], columns=['a', 'b'], cells={},
                sources={'r': {'a': {'number': '2'}, 'b': {'formula': '=A1*3'}}}, styles={'r': {'b': {'bold': True}}})
    reader('workbench.create', dict(document=dict(key=source, revision='0', body=body),
                                    request_id=str(uuid4()), session_instance=instance))

    def batch(target, base, *ops):
        return dict(edit=dict(key=target, request_id=str(uuid4()), base_revision=str(base), ops=list(ops)),
                    session_instance=instance)

    def paragraph(text):
        return dict(op='put_block', block=dict(kind='paragraph', id='p', text=text))

    def number(row, col, value):
        return dict(op='paste', row_id=row, column_id=col, values=[[{'number': str(value)}]])

    copy = dict(op='copy_grid', source=source, revision='1', block_id='table')
    incoming = batch(key, 1, copy)
    receipt = writer('workbench.apply', incoming)
    snapshot = reader('workbench.get', dict(key=key))
    grid = snapshot['body']['blocks'][2]['grid']
    row, (col, result) = grid['rows'][0], grid['columns']
    assert row != 'r' and not {'a', 'b'}.intersection(grid['columns'])
    assert grid['cells'][row][result] == '6' and grid['styles'][row][result]['bold']
    observe_resource(run, 'document', 'first', 'verify_report: embedded grid from source', key=key, revision=snapshot['revision'], value=grid['cells'][row][result])
    reader('workbench.apply', batch(source, 1, number('r', 'a', 4)))
    changed = writer('workbench.get', dict(key=source))
    assert changed['body']['cells']['r']['b'] == '12'
    assert writer('workbench.apply', incoming) == receipt
    assert writer('workbench.get', dict(key=key)) == snapshot
    stale = batch(key, 2, paragraph('reject'), dict(copy, block_id='extra'))
    denied(reader, 'workbench.apply', stale)
    assert writer('workbench.get', dict(key=key)) == snapshot
    assert not writer('workbench.receipt', dict(key=key, request_id=stale['edit']['request_id']))
    mixed = batch(key, 2, paragraph('After <text>'), dict(op='edit_grid', block_id='table', edits=[number(row, col, 5)]))
    assert reader('workbench.apply', mixed)['revision'] == '3'
    assert '-32031' in denied(writer, 'workbench.apply', batch(key, 2, paragraph('obsolete')))
    observe_resource(run, 'document', 'concurrent', 'verify_report: stale paragraph rejected', key=key, winner=mixed['edit']['request_id'])
    preview = writer('workbench.get', dict(key=key, presentation='preview'))
    report = preview['document']
    assert report['revision'] == '3' and report['body']['blocks'][2]['grid']['cells'][row][result] == '15'
    assert '<p>After &lt;text&gt;</p>' in preview['preview_html'] and '<strong>15</strong>' in preview['preview_html']
    assert writer('workbench.get', dict(key=source)) == changed
    with connect('desktop_ipc') as previous:
        assert previous('workbench.get', dict(key=key)) == report
    with connect('desktop_ipc') as reopened:
        require_reconnect(previous.hello, reopened.hello)
        assert reopened('workbench.get', dict(key=key)) == report
        observe_resource(run, 'document', 'disconnect', 'verify_report: same report after reconnect', key=key,
                         connections=[previous.hello['connection_id'], reopened.hello['connection_id']])
        observe_resource(run, 'document', 'reopen', 'verify_report: exact report', key=key, revision=report['revision'])
    if run.get("export_client"):
        verify_exports(calls, run, connect, instance, report, changed)
    undo = batch(key, 3, paragraph('Before'), dict(op='edit_grid', block_id='table', edits=[number(row, col, 2)]))
    assert writer('workbench.apply', undo)['revision'] == '4'
    if run.get('export_client'):
        saved = run['exports']['html']
        assert reader('workbench.export', saved['request']) == saved['receipt']
    for side in run['order']:
        assert calls[side]('workbench.get', dict(key=key)) == dict(snapshot, revision='4')
        assert [e['revision'] for e in run['report_events'][side] if e['id'] == key['id']] == ['1', '2', '3', '4']
    if run.get('export_client'):
        verify_mode_switches(calls, run, changed, dict(snapshot, revision='4'))
    run['report'] = dict(snapshot=snapshot, source=changed, mixed=mixed, report=report, undo=undo, preview=preview['preview_html'])
    run['assertions'].extend(['report_independent', 'stale_copy_atomic', 'mixed_revision_and_undo', 'report_reopened'])
    return batch(key, 4, paragraph('revoked'), dict(copy, revision='2', block_id='forbidden')), dict(snapshot, revision='4')


def verify_office_transport(calls, run, connect, home):
    writer, reader = (calls[side] for side in run['order'])
    samples = ['x' * 65535, 'x' * 65536, 'x' * 65537, '界' * 21845 + 'a', '界' * 21846]
    files = [dict(name=f'limit{i}.csv', mime_type='text/csv', data=base64.b64encode(text.encode()).decode())
             for i, text in enumerate(samples)]
    marker = str(uuid4())
    session = writer('chat.send', dict(message=marker, mode='work', attachments=files))['session_key']
    history(reader, session, [marker])
    artifacts = {row['filename']: row['id'] for row in reader('artifacts.summary', dict(session_key=session))['items']}
    generation = reader('workbench.list', dict(session=session, presentation='editor'))['session_instance']
    results = run['transport_limits'] = []
    for i, text in enumerate(samples):
        key = dict(session=session, kind='sheet', id=f'limit{i}')
        req = dict(session_instance=generation, request_id=str(uuid4()), format='csv', key=key,
                   artifact_id=artifacts[files[i]['name']])
        size = len(text.encode())
        if size > 65536:
            assert '-32602' in denied(writer, 'workbench.import', req)
            assert reader('workbench.receipt', dict(key=key, request_id=req['request_id'])) is None
            assert key not in reader('workbench.list', dict(session=session))
            results.append(dict(bytes=size, rejected=True))
            continue
        assert writer('workbench.import', req)['revision'] == '1'
        for peer in (writer, reader):
            page = peer('workbench.get', dict(key=key, presentation='editor'))
            assert page['document']['body']['cells']['r0']['c0'] == text
            preview = peer('workbench.get', dict(key=key, presentation='preview'))
            assert text in ''.join(preview['preview_html_parts'])
        for rev, peer, value in [(1, reader, 'short'), (2, writer, text)]:
            op = dict(op='set_cell', row_id='r0', column_id='c0', text=value)
            edit = dict(key=key, request_id=str(uuid4()), base_revision=str(rev), ops=[op])
            assert peer('workbench.apply', dict(edit=edit, session_instance=generation))['revision'] == str(rev + 1)
        assert reader('workbench.get', dict(key=key))['body']['cells']['r0']['c0'] == text
        results.append(dict(bytes=size, restored=True))
    key = dict(session=session, kind='sheet', id='dense')
    columns = [str(n) for n in range(16)]
    body = dict(kind='sheet', rows=['r'], columns=columns, cells={})
    writer('workbench.create', dict(document=dict(key=key, revision='0', body=body),
                                    request_id=str(uuid4()), session_instance=generation))
    for rev, count in [(1, 15), (2, 1)]:
        op = dict(op='paste', row_id='r', column_id='0' if rev == 1 else '15', values=[['x' * 65536] * count])
        edit = dict(key=key, request_id=str(uuid4()), base_revision=str(rev), ops=[op])
        req = dict(edit=edit, session_instance=generation)
        if rev == 1:
            assert writer('workbench.apply', req)['revision'] == '2'
        else:
            assert '-32602' in denied(writer, 'workbench.apply', req)
            assert reader('workbench.receipt', dict(key=key, request_id=edit['request_id'])) is None
        page = reader('workbench.get', dict(key=key, presentation='editor'))['document']
        assert page['revision'] == '2' and len(page['body']['cells']['r']) == 15
    results.append(dict(accepted_text_bytes=15 * 65536, rejected_text_bytes=16 * 65536, revision='2'))
    run['legacy_rows'] = verify_legacy_rows(calls, run, connect, home, session, generation, 4097)
    run['legacy_rows_4098'] = verify_legacy_rows(calls, run, connect, home, session, generation, 4098)
    assert writer('sessions.delete', dict(session_key=session))['deleted']


def verify_legacy_rows(calls, run, connect, home, session, generation, count):
    writer, reader = (calls[side] for side in run['order'])
    # Seed an old database row directly. New writes must still reject this shape.
    key = dict(session=session, kind='sheet', id=f'legacy-rows-{count}')
    rows = [f'r{i}' for i in range(count)]
    legacy = dict(kind='sheet', rows=rows, columns=['c'], cells={rows[-1]: {'c': 'last'}})
    request = dict(session_instance=generation, request_id=str(uuid4()),
                   document=dict(key=key, revision='0', body=dict(legacy, rows=['r0'], cells={})))
    assert writer('workbench.create', request)['revision'] == '1'
    with closing(sqlite3.connect(home / 'data' / 'workbench.db')) as db, db:
        old = dict(key=key, revision='1', body=legacy)
        assert db.execute("UPDATE documents SET document=? WHERE session=? AND json_extract(document, '$.key.id')=?",
                          (json.dumps(old), session, key['id'])).rowcount == 1

    def grouped(peer, mode='editor'):
        page = peer('workbench.get', dict(key=key, presentation=mode))
        assert page['session_instance'] == generation and page['can_edit']
        body = page['document']['body']
        assert body['kind'] == 'grouped_sheet' and 'rows' not in body
        assert body['row_groups'] == [rows[:4096], rows[4096:]]
        if mode == 'preview':
            assert 'last' in ''.join(page['preview_html_parts'])
        return page['document']['revision'], body['cells'][rows[-1]]['c']

    for peer in (writer, reader):
        assert grouped(peer) == grouped(peer, 'preview') == ('1', 'last')
    if count == 4097:
        verify_withdrawal(calls['desktop_ipc'], connect, home, run, 'sheet', 'workbench.get',
                          dict(key=key, presentation='editor'), grouped, ('1', 'last'))
    op = dict(op='set_cell', row_id=rows[-1], column_id='c', text='changed')
    edit = dict(key=key, request_id=str(uuid4()), base_revision='1', ops=[op])
    assert '-32602' in denied(reader, 'workbench.apply', dict(edit=edit, session_instance=str(uuid4())))
    assert reader('workbench.receipt', dict(key=key, request_id=edit['request_id'])) is None
    assert writer('workbench.apply', dict(edit=edit, session_instance=generation))['revision'] == '2'
    assert grouped(reader) == ('2', 'changed')
    stale = dict(edit, request_id=str(uuid4()))
    assert '-32031' in denied(reader, 'workbench.apply', dict(edit=stale, session_instance=generation))
    assert writer('workbench.receipt', dict(key=key, request_id=stale['request_id'])) is None
    shrink = dict(edit, base_revision='2', request_id=str(uuid4()),
                  ops=[dict(op='delete_row', id=row) for row in rows[:-4096]])
    assert reader('workbench.apply', dict(edit=shrink, session_instance=generation))['revision'] == '3'
    for side in run['order']:
        with connect(side) as reopened:
            document = reopened('workbench.get', dict(key=key))
            assert document['revision'] == '3' and document['body']['rows'] == rows[-4096:]
            assert document['body']['cells'][rows[-1]]['c'] == 'changed'
    return dict(group_sizes=[4096, count - 4096], edited_revision='2', reopened_revision='3', remaining=4096)


def verify_editing(calls, run, sessions, connect, home, traces=None):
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
    initial = reader('workbench.get', dict(key=key))
    assert initial == dict(document, revision='1')
    observe_resource(run, 'sheet', 'first', 'verify_editing: first peer read', document=initial)
    text = '中国 <script>alert(1)</script><img src="https://example.org" onerror="x"> & ' + first
    edit = sheet_edit(key, 1, text)
    stale = sheet_edit(key, 1, 'conflict')
    assert '-32602' in denied(reader, 'workbench.apply', {'edit': edit})
    written = reader('workbench.apply', dict(edit=edit, session_instance=instance))
    assert '-32031' in denied(writer, 'workbench.apply', dict(edit=stale, session_instance=instance))
    assert reader('workbench.receipt', dict(key=key, request_id=stale['request_id'])) is None
    run['assertions'].append('conflict_no_receipt')
    observe_resource(run, 'sheet', 'concurrent', 'verify_editing: stale edit has no receipt', winner=written, loser=stale['request_id'])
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
        observe_resource(run, 'sheet', 'disconnect', 'verify_editing: same edit receipt after reconnect', connections=run['reconnect'], receipt=written)
        observe_resource(run, 'sheet', 'reopen', 'verify_editing: same document', document=default)

    if run.get('report_client'):
        rejected, unchanged = verify_report(calls, run, connect, key, instance)
        for previous in sessions:
            if previous != key['session']:
                prior = reader('workbench.get', dict(key=dict(unchanged['key'], session=previous)))
                assert prior['revision'] == '4' and prior['body'] != unchanged['body']
                run['assertions'].append('separate_report_unchanged')
        replay_report_structure(calls, run, connect, key, instance, traces)
    elif traces:
        verify_sheet(calls, run, connect, key, instance)
        replay_sheet_structure(calls, run, connect, key, instance, traces)

    # Reuse both the session key and revision after the client has read its base.
    marker = str(uuid4())
    session = reader('chat.send', dict(message=marker, mode='chat'))['session_key']
    history(writer, session, [marker])
    reused = dict(key, session=session)
    for resource in [key] + ([unchanged['key']] if run.get('report_client') else []):
        foreign = dict(resource, session=session)
        assert session != resource['session']
        observe_resource(run, resource['kind'], 'other_session', 'verify_editing: same id absent in second session',
                         key=foreign, error=denied(reader, 'workbench.get', dict(key=foreign)))
    with connect(first) as offline:
        old = offline('workbench.list', dict(session=session, presentation='editor'))['session_instance']
        old_create = dict(create, document=dict(document, key=reused), session_instance=old)
        assert offline('workbench.create', old_create)['revision'] == '1'
        base = offline('workbench.get', dict(key=reused, presentation='editor'))
        assert base['session_instance'] == old and base['document']['revision'] == '1'
    if run.get('export_client'):
        denied(reader, 'workbench.import', dict(key=reused, format='csv', request_id=str(uuid4()),
               session_instance=old, artifact_id=run['exports']['csv']['receipt']['artifact_id']))
        run['assertions'].append('other_session_artifact_denied')
        artifact = run['exports']['html']
        query = dict(session_key=key['session'], id=artifact['receipt']['artifact_id'], offset=0)
        method = 'artifacts.read_chunk'
        def content(rpc):
            return base64.b64decode(rpc(method, query)['data'], validate=True).decode()
        assert content(reader) == artifact['content']
        observe_resource(run, 'files', 'first', 'verify_editing: decoded HTML export', query=query, size=len(artifact['content']))
        with ThreadPoolExecutor(max_workers=2) as pool:
            copies = list(pool.map(content, calls.values()))
        assert copies == [artifact['content']] * 2
        observe_resource(run, 'files', 'concurrent', 'verify_editing: both readers match HTML', query=query, sizes=list(map(len, copies)))
        with connect(first) as original:
            assert content(original) == artifact['content']
        with connect(first) as reopened:
            require_reconnect(original.hello, reopened.hello)
            assert content(reopened) == artifact['content']
            observe_resource(run, 'files', 'disconnect', 'verify_editing: HTML after reconnect', query=query,
                             connections=[original.hello['connection_id'], reopened.hello['connection_id']])
            observe_resource(run, 'files', 'reopen', 'verify_editing: same HTML bytes', query=query, filename=artifact['filename'])
        wrong = dict(query, session_key=session)
        pin = dict(op='pin_artifact', session_key=query['session_key'], id=query['id'])
        pinned = writer('artifacts.tray', pin)['item']
        assert pinned['source']['id'] == query['id'] and pinned['source']['session_key'] == key['session']
        rejected = denied(reader, 'artifacts.tray', dict(pin, session_key=session))
        assert [item for item in reader('artifacts.tray', dict(op='list'))['items'] if item['source'].get('id') == query['id']] == [pinned]
        observe_resource(run, 'tray', 'other_session', 'verify_editing: foreign artifact cannot be pinned',
                         item=pinned, other_session=session, error=rejected)
        observe_resource(run, 'files', 'other_session', 'verify_editing: foreign read denied', query=wrong,
                         error=denied(reader, method, wrong))
        verify_withdrawal(calls['desktop_ipc'], connect, home, run, 'files', method, query, content, artifact['content'])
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


    before = owner_devices(home)
    with connect('gateway:network') as revoked:
        device, = owner_devices(home) - before
        assert revoked('workbench.get', dict(key=key)) == default
        if run.get('export_client'):
            def published():
                directory = reader('workbench.list', dict(session=key['session'], presentation='editor'))
                artifacts = reader('artifacts.summary', dict(session_key=key['session']))
                return dict(exports=directory['exports'], artifacts=sorted(item['id'] for item in artifacts['items']))

            prior = published()
            method = 'workbench.export'
            params = dict(run['exports']['html']['request'], revision=unchanged['revision'], request_id=str(uuid4()))
            assert revoked('workbench.get', dict(key=params['key'])) == unchanged
        else:
            attempt = sheet_edit(key, 2, 'revoked')
            if run.get('report_client'):
                attempt = rejected['edit']
                selected = revoked('workbench.get', dict(key=attempt['ops'][1]['source']))
                assert selected['revision'] == attempt['ops'][1]['revision']
            method = 'workbench.apply'
            params = dict(edit=attempt, session_instance=instance)
        assert calls['desktop_ipc']('gateway.devices.revoke', dict(device_id=device))['revoked']
        try:
            revoked(method, params)
        except (ConnectionClosed, Refused):
            pass
        else:
            raise AssertionError(f'Revoked device could still call {method}')
        if run.get('export_client'):
            after = published()
            assert prior['exports'] == after['exports']
            assert len(prior['artifacts']) == len(after['artifacts']) == 3
            assert prior['artifacts'] == after['artifacts']
            run['revoked_export'] = dict(before=prior, after=after, request=params)
            run['assertions'].extend(['revoked_export_directory_unchanged', 'revoked_export_artifacts_unchanged'])
        else:
            assert reader('workbench.receipt', dict(key=attempt['key'], request_id=attempt['request_id'])) is None
            observe_resource(run, attempt['key']['kind'], 'revoke', 'verify_editing: no receipt after revoked write', key=attempt['key'], request=attempt['request_id'], device=device)
            if run.get('report_client'):
                assert writer('workbench.get', dict(key=attempt['key'])) == unchanged
                run['assertions'].append('revoked_copy_rolls_back_text')
        assert writer('workbench.get', dict(key=key)) == default
    if run.get('export_client'):
        verify_office_transport(calls, run, connect, home)
    run['assertions'].extend(['revoked_write_denied', 'sheet_reconnect', 'editor_permission', 'preview_escaped_same_revision', 'preview_zero_revision_change'])
    run['channel_test'] = 'Panel protocol clients, no GUI'


class DesignTurn:
    def __init__(self):
        self.marker = None
        self.request = None
        self.tools = []
        self.result = None

    def __call__(self, messages, tools):
        if not self.marker or self.marker not in str(messages):
            return
        if self.request:
            self.tools = sorted(tools)
            request, self.request = self.request, None
            return 'design_' + self.marker, 'canvas', request
        for message in messages:
            for part in message.get('content', []):
                if isinstance(part, dict) and part.get('type') == 'tool_result':
                    self.result = part


def require_closed(reader, method, params):
    try:
        reader(method, params)
    except ConnectionClosed:
        return 'ConnectionClosed'
    except ValueError as error:
        # The native IPC stream is a closed socket file after context exit.
        if 'closed' not in str(error):
            raise
        return str(error)
    raise AssertionError('Previous reader still accepts requests')


def verify_design_disconnect(run, connect, directory, keys, latest):
    side = run['order'][0]
    ref = dict(canvas_id=latest['id'])

    def read(rpc):
        assert rpc('workbench.list', directory)['keys'] == keys
        assert rpc('canvas.get', ref)['canvas'] == latest

    with connect(side) as original:
        read(original)
    closed = require_closed(original, 'canvas.get', ref)
    with connect(side) as reopened:
        require_reconnect(original.hello, reopened.hello)
        read(reopened)
    observe_resource(run, 'design_draft', 'reopen', 'verify_design_disconnect: linked canvas unchanged',
                     key=keys[0], revision=latest['revision'])
    observe_resource(run, 'design_draft', 'disconnect', 'verify_design_disconnect: closed reader then same revision',
                     key=keys[0], revision=latest['revision'], subject=reopened.hello['subject'], channel=side,
                     closed=closed, order=run['order'],
                     connections=[original.hello['connection_id'], reopened.hello['connection_id']])


def verify_design(calls, run, sessions, connect, home, turn):
    first, second = run['order']
    writer, reader = calls[first], calls[second]
    session = run['session_key']
    directory = dict(session=session, presentation='design_draft')
    assert all(run[side]['design_draft'] == 'enabled' for side in run['order'])
    assert run['gateway:network']['design'] == 'disabled'
    original = writer('workbench.list', directory)
    assert original['keys'] == [] and original['session_instance']
    doc = writer('canvas.create', dict(title='Banner', idempotency_key=str(uuid4())))['canvas']
    ref = {'canvas_id': doc['id']}
    link = dict(directory, **ref, session_instance=original['session_instance'])
    assert reader('workbench.list', directory) == original
    turn.marker, turn.result = str(uuid4()), None
    turn.request = dict(action='get', design_draft=True, **ref, detail='invalid')
    sessions[session].append(turn.marker)
    reader('chat.send', dict(session_key=session, message=turn.marker, mode='work'))
    history(writer, session, sessions[session])
    turn.marker = None
    assert turn.result and 'detail' in turn.result['content'], turn.result
    assert reader('workbench.list', directory) == original, 'Invalid detail linked a canvas'
    run['assertions'].append('invalid_detail_did_not_link')
    denied(writer, 'workbench.list', dict(directory, **ref))
    denied(reader, 'workbench.create', dict(link, canvas_id='cv-' + uuid4().hex))
    assert reader('workbench.list', directory) == original
    for rpc in calls.values():
        rpc('workbench.create', link)
        keys = rpc('workbench.list', directory)['keys']
        assert keys == [dict(session=session, kind='design_draft', id=doc['id'])], keys
    run['assertions'].extend(['read_only_directory', 'visible_link_once'])
    shape = dict(id='banner', type='text', text='Human', x=12, y=18, w=160, h=80, z='a1', style=dict(color='blue'))

    def edit(revision, item):
        return dict(**ref, base_revision=revision, ops=[dict(op='upsert_shape', shape=item)], idempotency_key=str(uuid4()))

    def get(rpc):
        return rpc('canvas.get', ref)['canvas']

    human = writer('canvas.apply', edit(doc['revision'], shape))['revision']
    before = get(reader)
    assert before['revision'] == human and before['shapes'][0]['text'] == 'Human'
    observe_resource(run, 'design_draft', 'first', 'verify_design: linked draft read by peer', key=keys[0], revision=human)
    after = dict(before['shapes'][0], text='Agent', x=24, w=192, style=dict(color='green'))
    turn.marker, turn.result = str(uuid4()), None
    turn.request = dict(action='apply', design_draft=True, **ref, base_revision=human,
                        ops=[dict(op='upsert_shape', shape=after)])
    sessions[session].append(turn.marker)
    reader('chat.send', dict(session_key=session, message=turn.marker, mode='work'))
    history(writer, session, sessions[session])
    run['agent'] = dict(advertised='canvas' in turn.tools, result=turn.result)
    turn.marker = None
    latest = get(writer)
    assert run['agent']['advertised'] and turn.result, run['agent']
    assert json.loads(turn.result['content']) == dict(action='apply', **ref, revision=human + 1)
    assert latest['revision'] == human + 1, run['agent']
    assert len(latest['shapes']) == 1
    obj = latest['shapes'][0]
    assert obj['id'] == shape['id'] and obj['text'] == 'Agent' and obj['style']['color'] == 'green'
    assert obj['x'] == 24 and obj['w'] == 192
    assert '-32031' in denied(writer, 'canvas.apply', edit(human, shape))
    # The inverse of inserting a new shape is deleting that same id.
    undo = dict(**ref, base_revision=human, ops=[dict(op='delete_shape', id=shape['id'])], idempotency_key=str(uuid4()))
    assert '-32031' in denied(writer, 'canvas.apply', undo)
    run['assertions'].append('stale_undo_rejected')
    observe_resource(run, 'design_draft', 'concurrent', 'verify_design: stale human edit and undo rejected', key=keys[0], human=human, agent=latest['revision'])
    reads = {side: get(rpc) for side, rpc in calls.items()}
    assert all(read == latest for read in reads.values())
    run.update(before=before, after=latest, peer_reads=reads)
    verify_design_disconnect(run, connect, directory, keys, latest)
    run['assertions'].extend(['same_shape_human_agent', 'stale_apply_rejected', 'reopen_same_document'])
    marker = str(uuid4())
    other = reader('chat.send', dict(message=marker, mode='chat'))['session_key']
    history(writer, other, [marker])
    separate = dict(directory, session=other)
    previous = writer('workbench.list', separate)
    assert previous['keys'] == []
    old_link = dict(link, session=other, session_instance=previous['session_instance'])
    writer('workbench.create', old_link)
    assert reader('sessions.delete', dict(session_key=other))['deleted']
    marker = str(uuid4())
    assert reader('chat.send', dict(session_key=other, message=marker, mode='chat'))['session_key'] == other
    history(writer, other, [marker])
    assert '-32602' in denied(writer, 'workbench.create', old_link)
    assert reader('workbench.list', separate)['keys'] == []
    run['assertions'].extend(['separate_design_session', 'old_session_link_rejected'])
    observe_resource(run, 'design_draft', 'other_session', 'verify_design: stale session link rejected', link=old_link)


    existing = owner_devices(home)
    with connect('gateway:network') as revoked:
        device, = owner_devices(home) - existing
        assert get(revoked) == latest
        assert calls['desktop_ipc']('gateway.devices.revoke', dict(device_id=device))['revoked']
        try:
            revoked('canvas.apply', edit(latest['revision'], shape))
        except (ConnectionClosed, Refused):
            pass
        else:
            raise AssertionError('Revoked device could still edit')
    assert get(writer) == latest
    run['assertions'].append('revoked_write_denied')
    observe_resource(run, 'design_draft', 'revoke', 'verify_design: revoked apply left prior revision', device=device, key=keys[0], revision=latest['revision'])
    run['channel_test'] = 'Panel protocol clients and registered Canvas tool. GUI exports checked separately.'


def verify_trade(calls, run, connect, session, old, numeric):
    ipc, web = calls['desktop_ipc'], calls['gateway:network']
    method = 'workbench.trade'
    key = dict(session=session, kind='simulation', id='sample')
    instance = ipc('workbench.list', dict(session=session, presentation='editor'))['session_instance']
    evidence = run['trade'] = {}
    assert all('workspace_trade_time_v1' in call.hello['features'] for call in calls.values())
    assert 'workspace_trade_time_v1' not in numeric.hello['features']
    assert all(row['descriptor'].get('view_id') != 'trade'
               for row in old('panel.capabilities.snapshot', {})['declarations'])

    def request(doc, operation, **fields):
        return dict(key=key, session_instance=instance, request_id=str(uuid4()), dataset_id='example',
                    base_revision=doc['revision'], cursor=doc['body']['cursor'], command=dict(type=operation, **fields))

    def view(side, operation):
        calls[side](method, dict(key=key, session_instance=instance, command=dict(type=operation, view_id=side)))

    def check(stage):
        rows = {side: call('workbench.get', dict(key=key, presentation='editor')) for side, call in calls.items()}
        assert rows['desktop_ipc'] == rows['gateway:network'], rows
        evidence[stage] = rows
        editor = rows['desktop_ipc']
        assert editor['can_edit'] and editor['session_instance'] == instance
        return editor['document']

    csv = Path(__file__).with_name('workbench').joinpath('market.csv').read_text()
    csv += ''.join(f'AAA,{1700000000 + i * 60},9,12,8,10,20\n' for i in range(3, 8))
    calls[run['order'][0]](method, request(dict(revision='0', body=dict(cursor=0)), 'create', csv=csv, initial_cash='100'))
    initial = check('initial')
    assert initial['body']['cursor'] == 2 and not initial['body']['orders']
    assert key not in old('workbench.list', dict(session=session))
    denied(old, 'workbench.get', dict(key=key))
    for side in run['order']:
        view(side, 'attach')
    stale = request(initial, 'place', symbol='AAA', quantity='2', kind=dict(kind='limit_buy', limit='4'))
    ipc(method, request(initial, 'play'))
    deadline = time.monotonic() + 5
    while True:
        moving = web('workbench.get', dict(key=key))
        if moving['body']['cursor'] > 2 or time.monotonic() >= deadline:
            break
        time.sleep(.1)
    assert moving['body']['playing'] and moving['body']['cursor'] > 2
    assert moving['body']['bars'][:2] == initial['body']['bars']
    web(method, request(moving, 'pause'))
    paused = check('paused')
    assert not paused['body']['playing']
    denied(web, method, stale)
    assert not web('workbench.receipt', dict(key=key, request_id=stale['request_id']))
    assert check('stale') == paused and not paused['body']['orders']
    place = request(paused, 'place', symbol='AAA', quantity='2', kind=dict(kind='limit_buy', limit='4'))
    receipt = web(method, place)
    assert web('workbench.receipt', dict(key=key, request_id=place['request_id'])) == receipt
    pending = check('pending')
    assert pending['body']['cash'] == dict(total='100', frozen='8')
    with connect('gateway:network') as reopened:
        assert reopened('workbench.get', dict(key=key)) == pending
    web(method, request(pending, 'cancel', id=1))
    doc = check('cancelled')
    assert doc['body']['cash'] == dict(total='100', frozen='0')
    assert doc['body']['orders'][0]['status'] == 'cancelled'
    observe_resource(run, 'trade', 'cancel', 'verify_trade: cancelled order released frozen balance', key=key, order=doc['body']['orders'][0], cash=doc['body']['cash'])
    web(method, request(doc, 'place', symbol='AAA', quantity='1', kind=dict(kind='market_buy', budget='12')))
    doc = check('market')
    assert doc['body']['cash']['frozen'] == '12'
    for i in range(1, len(csv.splitlines())):
        ipc(method, request(doc, 'advance'))
        doc = check(f'step{i}')
        if evidence[f'step{i}']['desktop_ipc']['waiting_for_data']:
            break
    assert doc['body']['cursor'] == len(csv.splitlines()) - 1
    assert doc['body']['positions']['AAA'] == dict(total='1', frozen='0')
    assert len(doc['body']['fills']) == 1 and doc['body']['fills'][0]['order_id'] == 2
    assert doc['body']['cash']['frozen'] == '0'
    denied(web, method, request(doc, 'advance'))
    assert check('waiting') == doc
    for side in run['order']:
        view(side, 'detach')

    key = dict(session=session, kind='simulation', id='precision')
    times = [2**53, 2**53 + 1, 2**64 - 1]
    csv = 'symbol,timestamp,open,high,low,close,volume\n' + ''.join(
        f'AAA,{stamp},9,12,8,{9+i},20\n' for i, stamp in enumerate(times))
    ipc(method, request(dict(revision='0', body=dict(cursor=0)), 'create', csv=csv, initial_cash='100'))
    doc = check('precision_initial')
    web(method, request(doc, 'place', symbol='AAA', quantity='1', kind=dict(kind='market_buy', budget='12')))
    doc = check('precision_pending')
    for stage in ('adjacent', 'maximum'):
        ipc(method, request(doc, 'advance'))
        doc = check(stage)
    assert [b['timestamp'] for b in doc['body']['bars']] == list(map(str, times))
    assert doc['body']['fills'][0]['timestamp'] == str(times[1])
    legacy = numeric('workbench.get', dict(key=key, presentation='editor'))['document']['body']
    assert [b['timestamp'] for b in legacy['bars']] == times
    assert legacy['fills'][0]['timestamp'] == times[1]
    evidence['numeric'] = legacy
    run['assertions'].append('exact_trade_time_and_numeric_v1')
    run['assertions'].extend(['legacy_trade_hidden', 'shared_play_pause', 'stale_refused', 'receipt',
                              'frozen_cash_reopen', 'cancel_releases', 'market_fill', 'waiting_for_data'])


def verify_trade_mode(calls, run, connect, session):
    first, second = run['order']
    evidence = run['trade_mode'] = {}

    def select(side, mode):
        reply = calls[side]('sessions.patch', dict(session_key=session, metadata=dict(session_mode=mode)))
        assert reply['updated'], reply

    def check(call, expected):
        view = call('chat.history', dict(session_key=session))
        assert view['session'].get('mode') == expected and not view['active_run']
        assert [m['content'] for m in view['messages'] if m['role'] == 'user'] == markers
        return view['session'].get('mode')

    markers = [m['content'] for m in calls[first]('chat.history', dict(session_key=session))['messages']
               if m['role'] == 'user']
    select(first, 'trade')
    for side, call in calls.items():
        modes = [item['id'] for item in call('config.get_tool_permissions', {})['modes']]
        assert modes == ['auto', 'chat', 'work', 'code', 'design', 'research', 'trade']
        commands = call('commands.list', dict(interface='panel', session_key=session))['commands']
        actions = {node['name']: node['mode_action'] for node in commands if node.get('mode_action')}
        assert actions['trade'] == dict(kind='set', id='trade') and actions['mode'] == dict(kind='configure')
        assert 'workspace_trade_v1' in call.hello['features']
        resources = call('workbench.list', dict(session=session))
        assert resources == []
        evidence[side] = dict(mode=check(call, 'trade'), modes=modes, actions=actions, resources=resources)
    with connect(second) as reopened:
        check(reopened, 'trade')
    select(second, None)
    check(calls[first], None)

    # Seed one paused simulation explicitly so a mode change cannot hide an order or a tick.
    key = dict(session=session, kind='simulation', id='paused')
    instance = calls[first]('workbench.list', dict(session=session, presentation='editor'))['session_instance']
    market = Path(__file__).with_name('workbench').joinpath('market.csv').read_text()
    calls[first]('workbench.trade', dict(key=key, session_instance=instance, request_id=str(uuid4()),
                                        base_revision='0', dataset_id='example', cursor=0,
                                        command=dict(type='create', csv=market, initial_cash='100')))
    before = calls[first]('workbench.get', dict(key=key))
    select(second, 'trade')
    for side, call in calls.items():
        check(call, 'trade')
        after = call('workbench.get', dict(key=key))
        assert after == before
        body = after['body']
        assert not body['orders'] and not body['fills'] and not body['playing']
        evidence[side].update(revision=after['revision'], cursor=body['cursor'], orders=body['orders'],
                              fills=body['fills'], playing=body['playing'])
    run['assertions'].extend(['trade_catalog', 'trade_reopen_reset', 'no_implicit_resource', 'no_order_or_playback'])


def verify_research_feedback(binary, output, receipt):
    captured = []

    def answer(body):
        captured.append(json.dumps(body, ensure_ascii=False))
        return 'Plain Markdown **fixture**'

    features = ['live_events', 'chat_transcript', 'workspace_v1', 'workspace_trade_v1',
                'workspace_sheet_v1', 'workspace_catalog_v1', 'workspace_catalog_v2']
    selection = 'workspace_selection_v4'
    with (tempfile.TemporaryDirectory(dir=output) as logs,
          desktop_profile(Path(logs), answer, web=True, tool_turn=lambda messages, tools: None) as (home, port),
          tempfile.TemporaryDirectory(dir='/tmp', prefix='wb') as runtime):
        config = home / 'config.toml'
        config.write_text(config.read_text().replace('network_enabled = true', 'network_enabled = false') +
                          '\n[tools]\ncore = ["workspace_document"]\n')
        env = fixture_env(home)
        with start_desktop(binary, home, Path(logs), name='research-feedback', tmpdir=runtime) as (control, process):
            endpoint = native_endpoint(binary, home, process)
            toggle(binary, home, process.pid, port, control, True)
            for origin in ('ipc', 'web'):
                if origin == 'web':
                    # Keep the two directions in separate rate-limit windows.
                    time.sleep(research_feedback.WINDOW_GAP)
                step = dict(origin=origin)
                receipt['runs'].append(step)
                with ExitStack() as stack:
                    hosts = []
                    for i in range(4):
                        modern = i < 2
                        opts = dict(features=features + ([selection] if modern else []))
                        client = (desktop_rpc(endpoint, **opts) if i % 2 == 0 else
                                  paired_web_rpc(binary, home.parent, env, home, port, 'u-owner', **opts))
                        host = stack.enter_context(client)
                        hosts.append(host)
                        got = set(host.hello['features'])
                        assert set(features) <= got and (selection in got) == modern
                        assert host.hello['connection_id'] and host.hello['subject']
                    assert len({host.hello['connection_id'] for host in hosts}) == 4
                    assert len({host.hello['subject'] for host in hosts}) == 1
                    research_feedback.exercise(history, home, hosts, step, captured)
        assert process.returncode == 0


def verify_research(binary, output, receipt):
    import asyncio
    import research_dual as research
    folder = output / 'research'
    folder.mkdir(exist_ok=True)
    result = receipt['research'] = dict(races=[])
    model, ipc = research.ResearchModel(result), research.Changes()
    with (desktop_profile(folder, model.reply, tool_turn=model.tool_turn) as (home, port),
          tempfile.TemporaryDirectory(dir='/tmp', prefix='wb') as runtime,
          start_desktop(binary, home, folder, ipc.observe, tmpdir=runtime) as (rpc, process)):
        try:
            asyncio.run(research.exercise(binary, home, process, rpc, port, model, ipc, result))
            assert [race['order'] for race in result['races']] == [('ipc', 'web'), ('web', 'ipc')]
            assert result['offline_state'] == 'stopped' and result['cross_session_rejections'] == 2
            assert result['close_code'] == 1001 and result['reconnect']
            for op, data in [('first', result['report']), ('reopen', result['reopened']),
                             ('cancel', result['offline_state']), ('concurrent', result['races']),
                             ('disconnect', result['reconnected']), ('other_session', result['wrong_session'])]:
                observe_resource(result, 'research', op, 'research_dual.exercise', result=data)

            async def withdraw():
                async def local(method, params):
                    return await asyncio.to_thread(rpc, method, params)
                params = result['study']
                async with research.paired(local, port, research.Changes()) as (web, ws):
                    assert (await web.result('research.get', params))['state'] == 'stopped'
                    assert (await local('gateway.devices.revoke', dict(device_id='research-qa')))['revoked']
                    await asyncio.wait_for(ws.wait_closed(), timeout=5)
                    assert ws.close_code
                    observe_resource(result, 'research', 'revoke', 'verify_research: reader disconnected',
                                     study=params, close_code=ws.close_code)

            toggle(binary, home, process.pid, port, rpc, True)
            asyncio.run(withdraw())
            toggle(binary, home, process.pid, port, rpc, False)
        finally:
            model.release.set()


class LegacyTurn:
    def __init__(self):
        self.pending = {}
        self.plan = None

    def __call__(self, messages, tools):
        plan = self.plan
        if plan and plan.marker in str(messages) and 'tool_result' in str(messages):
            plan.started.set()
            assert plan.release.wait(20), 'Plan cancellation timed out'
        for marker in list(self.pending):
            if tools and marker in str(messages):
                name, args = self.pending.pop(marker)
                return 'legacy_' + marker, name, args

    def send(self, rpc, name, args):
        if name == 'scratchpad':
            self.plan = HeldTurn()
            marker = self.plan.marker
        else:
            marker = uuid4().hex
        self.pending[marker] = name, args
        return rpc('chat.send', dict(message=marker, mode='code', exec_tier='ask' if name == 'bash' else 'auto'))


def observe_resource(run, view, operation, assertion, **actual):
    assert actual and assertion
    row = run.setdefault('observations', {}).setdefault(view, {})
    assert operation not in row, (view, operation)
    row[operation] = dict(assertion=assertion, actual=actual)


def owner_devices(home):
    with closing(sqlite3.connect(home / 'data' / 'security.db')) as db:
        return {row[0] for row in db.execute("SELECT device_id FROM devices WHERE user_id='u-owner'")}


def verify_withdrawal(ipc, connect, home, run, view, method, params, read, expected):
    before = owner_devices(home)
    with connect('gateway:network') as peer:
        device, = owner_devices(home) - before
        assert read(peer) == expected
        assert ipc('gateway.devices.revoke', dict(device_id=device))['revoked']
        try:
            peer(method, params)
        except (ConnectionClosed, Refused) as error:
            observe_resource(run, view, 'revoke', 'verify_withdrawal: same resource after device revocation',
                             method=method, params=params, error=type(error).__name__, device=device)
        else:
            raise AssertionError(f'Revoked device could still call {method}')


def verify_browser(calls, run, connect, output):
    from http.server import ThreadingHTTPServer
    from threading import Thread
    from nsh_desktop_browser import Fixture
    ipc = calls['desktop_ipc']
    method = 'browser.workspace'
    with ThreadingHTTPServer(('127.0.0.1', 0), Fixture) as server:
        worker = Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            url = f'http://127.0.0.1:{server.server_port}/other'
            try:
                tab = ipc(method, dict(action='open', url=url))['tab']
            except RuntimeError as error:
                if 'browser provider installation' not in str(error):
                    raise
                observe_resource(run, 'browser', 'first', 'verify_browser: loopback tab open failed', url=url, error=str(error))
                run['observations']['browser']['first']['error'] = str(error)
                return
            def frame(rpc, current, phase):
                assert current['url'] == url
                request = dict(action='tab', tab=current['id'], generation=current['generation'])
                result = rpc(method, dict(request, command=dict(action='frame')))
                assert result['tab'] == current
                image = base64.b64decode(''.join(result['frame']['jpeg_base64_chunks']), validate=True)
                assert image.startswith(b'\xff\xd8\xff') and image.endswith(b'\xff\xd9')
                path = output / f"browser-{run['order'][0].split(':')[0]}-{phase}.jpg"
                path.write_bytes(image)
                return dict(tab=current, screenshot=path.name, sha256=hashlib.sha256(image).hexdigest())

            def close(tab):
                result = ipc(method, dict(action='tab', tab=tab['id'], generation=tab['generation'],
                                          command=dict(action='close')))
                assert result['type'] == 'closed'
                assert all(row['id'] != tab['id'] for row in ipc(method, dict(action='list'))['tabs'])
                return result

            observe_resource(run, 'browser', 'first', 'verify_browser: loopback page frame', **frame(ipc, tab, 'first'))
            with connect('desktop_ipc') as device:
                with ThreadPoolExecutor(max_workers=2) as pool:
                    rows = list(pool.map(lambda rpc: rpc(method, dict(action='list'))['tabs'], (device, ipc)))
                assert all(tab in tabs for tabs in rows)
                observe_resource(run, 'browser', 'concurrent', 'verify_browser: two IPC readers', tabs=rows)
            closed = require_closed(device, method, dict(action='list'))
            with connect('desktop_ipc') as again:
                require_reconnect(device.hello, again.hello)
                observe_resource(run, 'browser', 'disconnect', 'verify_browser: same tab frame after IPC reconnect',
                                 connections=[device.hello['connection_id'], again.hello['connection_id']],
                                 closed=closed, **frame(again, tab, 'disconnect'))
            observe_resource(run, 'browser', 'cancel', 'verify_browser: tab closed', tab=tab, result=close(tab))
            reopened = ipc(method, dict(action='open', url=url))['tab']
            assert reopened['id'] != tab['id']
            observe_resource(run, 'browser', 'reopen', 'verify_browser: same URL in new tab after close',
                             previous=tab['id'], **frame(ipc, reopened, 'reopen'))
            close(reopened)
        finally:
            server.shutdown()
            worker.join()


def verify_legacy(calls, run, connect, home, turn, canvas, output):
    first, second = run['order']
    writer, reader = calls[first], calls[second]
    item = str(uuid4())
    upload = dict(op='upload', id=item, filename='sample.txt', mime_type='text/plain', size=3, offset=0, data=['YWJj'])
    row = writer('artifacts.tray', upload)['item']
    assert row['id'] == item and row['size'] == 3
    assert reader('canvas.get', dict(canvas_id=canvas['id']))['canvas'] == canvas
    observe_resource(run, 'canvas', 'first', 'verify_legacy: peer read after creation', canvas=canvas)
    read = dict(op='read', id=item, offset=0)
    chunk = reader('artifacts.tray', read)
    assert chunk['data'] == upload['data'] and chunk['filename'] == upload['filename']
    observe_resource(run, 'tray', 'first', 'verify_legacy: upload and peer read', item=row, chunk=chunk)
    size = 700 * 1024
    encoded = base64.b64encode(bytes(size)).decode()
    partial = dict(upload, id=str(uuid4()), size=size + 1,
                   data=[encoded[i:i + 65536] for i in range(0, len(encoded), 65536)])
    with connect(first) as uploader:
        assert uploader('artifacts.tray', partial)['item'] is None
    assert all(entry['id'] != partial['id'] for entry in reader('artifacts.tray', dict(op='list'))['items'])
    observe_resource(run, 'tray', 'cancel', 'verify_legacy: interrupted upload is unreadable', id=partial['id'],
                     error=denied(reader, 'artifacts.tray', dict(read, id=partial['id'])))
    step = 'Inspect ' + item
    sent = turn.send(writer, 'scratchpad', dict(action='set_plan', items=[step], value='Inspect tray', project_id='legacy'))
    session = sent['session_key']
    plan_query = dict(session_key=session, limit=1)
    deadline = time.monotonic() + 5
    while not (plan := reader('chat.history', plan_query).get('plan')):
        assert time.monotonic() < deadline, reader('chat.history', plan_query)
        time.sleep(.1)
    assert [item['text'] for item in plan['items']] == [step], plan
    observe_resource(run, 'activity', 'first', 'verify_legacy: scratchpad plan in history', plan=plan, session=session)
    try:
        assert turn.plan.started.wait(8), 'Expected tool result for the active plan'
        abort = reader('chat.abort', dict(session_key=session, run_id=sent['run_id']))
        assert abort['aborted'] and abort['run_id'] == sent['run_id']
    finally:
        turn.plan.release.set()
    for rpc in calls.values():
        assert rpc('chat.history', plan_query)['plan'] == plan
    observe_resource(run, 'activity', 'cancel', 'verify_legacy: stopping the planned run preserves its exact steps',
                     session=session, plan=plan, abort=abort)
    other = reader('chat.history', dict(session_key=run['session_key'], limit=1))
    assert step not in str(other.get('plan')) and session != run['session_key']
    observe_resource(run, 'activity', 'other_session', 'verify_legacy: plan isolated', session=run['session_key'], plan=other.get('plan'))
    command = 'echo ' + item
    pending = turn.send(writer, 'bash', dict(cmd=command))
    def approvals(rpc):
        return [p['record'] for p in rpc('exec.approvals.pending', {})['pending']
                if p['record'].get('session_key') == pending['session_key']]
    deadline = time.monotonic() + 12
    while not (requests := approvals(reader)):
        assert time.monotonic() < deadline, pending
        time.sleep(.1)
    request, = requests
    assert command in request['command'] and 'deny' in request['allowed_decisions']
    observe_resource(run, 'approvals', 'first', 'verify_legacy: pending command and allowed decision', record=request)
    def check(rpc):
        return {'tray': rpc('artifacts.tray', read), 'activity': rpc('chat.history', plan_query)['plan'],
                'approvals': approvals(rpc), 'canvas': rpc('canvas.get', dict(canvas_id=canvas['id']))['canvas']}
    expected = dict(tray=chunk, activity=plan, approvals=[request], canvas=canvas)
    with ThreadPoolExecutor(max_workers=2) as pool:
        snapshots = list(pool.map(check, calls.values()))
    with connect(first) as original:
        assert check(original) == expected
    with connect(first) as fresh:
        require_reconnect(original.hello, fresh.hello)
        reopened = check(fresh)
    for view, value in expected.items():
        assert snapshots[0][view] == snapshots[1][view] == reopened[view] == value, view
        observe_resource(run, view, 'concurrent', 'verify_legacy: simultaneous IPC and network reads', peers=[s[view] for s in snapshots])
        observe_resource(run, view, 'reopen', 'verify_legacy: exact resource read again', value=reopened[view])
        observe_resource(run, view, 'disconnect', 'verify_legacy: same resource after reconnect', value=reopened[view],
                         connections=[original.hello['connection_id'], fresh.hello['connection_id']])
    for view, method, params in [('tray', 'artifacts.tray', read), ('activity', 'chat.history', plan_query),
                                 ('approvals', 'exec.approvals.pending', {}), ('canvas', 'canvas.get', dict(canvas_id=canvas['id']))]:
        verify_withdrawal(calls['desktop_ipc'], connect, home, run, view, method, params,
                          lambda rpc: check(rpc)[view], expected[view])
    decision = dict(id=request['id'], decision='deny')
    result = reader('exec.approval.resolve', decision)
    assert result['ok'] and not approvals(writer)
    observe_resource(run, 'approvals', 'cancel', 'verify_legacy: deny removed pending request', decision=decision, result=result)
    writer('artifacts.tray', dict(op='remove', id=item))
    denied(reader, 'artifacts.tray', read)
    verify_browser(calls, run, connect, output)


def counted_peer(call, run, side):
    # Count actual calls, including refusals. No replay or backoff in the probe.
    counts = run.setdefault('peer_requests', {}).setdefault(side, {})
    counts['system.hello'] = counts.get('system.hello', 0) + 1

    @wraps(call)
    def counted(method, params):
        counts[method] = counts.get(method, 0) + 1
        return call(method, params)

    return counted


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

    scenario = 'report' if receipt['case'] == 'export' else receipt['case']
    traces = panel_edits(output, scenario) if scenario in ('sheet', 'report') else None
    design = DesignTurn() if receipt['case'] == 'design' else None
    legacy_turn = LegacyTurn() if receipt['case'] == 'legacy' else None
    with desktop_profile(output, reply, web=True, tool_turn=design or legacy_turn) as (home, port):
        config = home / 'config.toml'
        config.write_text(config.read_text().replace('network_enabled = true', 'network_enabled = false'))
        if legacy_turn and (engine := os.getenv('ALEPH_QA_OBSCURA')):
            # Only the isolated loopback fixture needs private network access.
            with config.open('a') as fixture:
                fixture.write(f'\n[general.browser.obscura]\nbinary_path = {json.dumps(str(Path(engine).resolve(strict=True)))}\n'
                              '[general.browser.policy]\nblock_private = false\n')
        if legacy_turn:
            with config.open('a') as fixture:
                fixture.write('\n[tools]\ncore = ["scratchpad", "bash"]\n')
        if design:
            with config.open('a') as fixture:
                fixture.write('\n[tools]\ncore = ["canvas"]\n')
        if receipt['case'] in ('legacy', 'editing', 'sheet', 'report', 'export', 'design', 'trade-mode', 'trade'):
            # Both connection orders and the reconnect probes share a single rate window.
            with config.open('a') as fixture:
                # Export also uploads boundary files and reopens a 4,097-row legacy sheet.
                limit = 650 if receipt['case'] == 'export' else 500
                fixture.write(f'\n[gateway.rate_limit.rpc_default]\nmax_requests = {limit}\n'
                              '[gateway.rate_limit.auth]\nmax_requests = 50\n')
        # Keep the generated Unix socket under macOS's 104-byte path limit.
        with (tempfile.TemporaryDirectory(dir='/tmp', prefix='wb') as runtime,
              start_desktop(binary, home, output, tmpdir=runtime) as (control, process)):
            features = None
            if receipt['case'] in ('legacy', 'editing', 'sheet', 'report', 'export', 'design', 'trade-mode', 'trade'):
                receipt['server_id'] = process.pid
                endpoint = native_endpoint(binary, home, process)
                features = ['live_events', 'chat_transcript', 'workspace_tray', 'workspace_v1', 'workspace_sheet_v1']
                if receipt['case'] in ('trade-mode', 'trade'):
                    features.append('workspace_trade_v1')
                if receipt['case'] == 'trade':
                    features.append('workspace_trade_time_v1')
                if design:
                    features.append('workspace_design_v1')
                if receipt['case'] in ('report', 'export'):
                    features.append('workspace_document_v1')
            elif new_core is None:
                receipt['server_id'] = process.pid
            else:
                endpoint = native_endpoint(binary, home, process)
                features = ['live_events', 'chat_transcript', 'workspace_tray']
                if client['modern']:
                    features.append('workspace_v1')
                if client['modern'] and client['revision'] != PRE_SHEET:
                    features.extend(['workspace_sheet_v1', 'workspace_design_v1', 'workspace_document_v1',
                                     'workspace_trade_v1', 'workspace_catalog_v1'])
            sessions = {}
            for order in [('desktop_ipc', 'gateway:network'), ('gateway:network', 'desktop_ipc')]:
                run = {'order': order, 'peers': [], 'assertions': []}
                receipt['runs'].append(run)
                if design and order[0] == 'gateway:network':
                    features.remove('workspace_sheet_v1')
                pid = toggle(binary, home, process.pid, port, control, True)
                with ExitStack() as stack:
                    calls = {}
                    for side in order:
                        def observe(frame, side=side):
                            params = frame.get('params', {})
                            if params.get('topic') == 'workbench.changed' and params['data']['kind'] == 'document':
                                run.setdefault('report_events', {}).setdefault(side, []).append(params['data'])
                        observer = observe if receipt['case'] in ('report', 'export') else None
                        if side == 'desktop_ipc':
                            calls[side] = control if features is None else stack.enter_context(
                                desktop_rpc(endpoint, features=features, observe_event=observer))
                        else:
                            calls[side] = stack.enter_context(paired_web_rpc(
                                binary, home.parent, fixture_env(home), home, port, 'u-owner', features=features, observe_event=observer))
                    if receipt['case'] == 'export':
                        calls = {side: counted_peer(call, run, side) for side, call in calls.items()}
                    ipc, web = calls['desktop_ipc'], calls['gateway:network']
                    run['peers'] = [dict(channel=channel, server_id=pid, connection_id=call.hello['connection_id'],
                                         subject=call.hello['subject']) for channel, call in calls.items()]
                    if receipt['case'] in ('legacy', 'editing', 'sheet', 'report', 'export', 'design', 'trade-mode', 'trade'):
                        run.update(new_client=True, new_core=True, trade_client='workspace_trade_v1' in features, sheet_client='workspace_sheet_v1' in features, design_client=bool(design), export_client=receipt['case'] == 'export', report_client=receipt['case'] in ('report', 'export'))
                        verify_negotiation(calls, run)
                    elif features is not None:
                        run.update(new_client=client['modern'], new_core=new_core,
                                   trade_client='workspace_trade_v1' in features,
                                   report_client='workspace_document_v1' in features,
                                   sheet_client='workspace_sheet_v1' in features,
                                   design_client='workspace_design_v1' in features,
                                   catalog_client='workspace_catalog_v1' in features)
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
                    if receipt['case'] in ('legacy', 'editing', 'sheet', 'report', 'export', 'design', 'trade-mode', 'trade'):
                        @contextmanager
                        def connect(side):
                            connection = (desktop_rpc(endpoint, features=features) if side == 'desktop_ipc' else
                                          paired_web_rpc(binary, home.parent, fixture_env(home), home, port, 'u-owner', features=features))
                            with connection as peer:
                                yield counted_peer(peer, run, side) if run.get('export_client') else peer

                        if legacy_turn:
                            canvas = calls[order[0]]('canvas.create', dict(title=markers[0], idempotency_key=str(uuid4())))['canvas']
                            verify_legacy(calls, run, connect, home, legacy_turn, canvas, output)
                        elif receipt['case'] == 'trade-mode':
                            verify_trade_mode(calls, run, connect, key)
                        elif receipt['case'] == 'trade':
                            numeric_features = [f for f in features if f != 'workspace_trade_time_v1']
                            old_features = [f for f in numeric_features if f != 'workspace_trade_v1']
                            with (desktop_rpc(endpoint, features=old_features) as old,
                                  desktop_rpc(endpoint, features=numeric_features) as numeric):
                                verify_trade(calls, run, connect, key, old, numeric)
                        elif run.get('report_client'):
                            old_events = []
                            old_features = [name for name in features if name != 'workspace_document_v1']
                            with desktop_rpc(endpoint, features=old_features, observe_event=old_events.append) as legacy:
                                if run.get('export_client'):
                                    legacy = counted_peer(legacy, run, 'desktop_ipc')
                                verify_editing(calls, run, sessions, connect, home, traces)
                                listing = legacy('workbench.list', dict(session=key, presentation='editor'))
                                assert listing['keys'] and all(k['kind'] == 'sheet' for k in listing['keys'])
                                denied(legacy, 'workbench.get', dict(key=run['report']['report']['key']))
                                if run.get('export_client'):
                                    assert all(r['key']['kind'] == 'sheet' for r in listing['exports'])
                                    denied(legacy, 'workbench.export', run['exports']['html']['request'])
                                assert not any(e.get('params', {}).get('data', {}).get('kind') == 'document'
                                               for e in old_events if e.get('params', {}).get('topic') == 'workbench.changed')
                                run['assertions'].append('legacy_document_hidden')
                        elif design:
                            verify_design(calls, run, sessions, connect, home, design)
                        else:
                            verify_editing(calls, run, sessions, connect, home, traces)
                    if receipt['case'] == 'legacy':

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
                    exercise_conflict(calls, run, gates[order[0]], editing=receipt['case'] in ('editing', 'sheet', 'report', 'export'))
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
            self.collect_results(messages)
            return
        self.tools = sorted(tools)
        self.ready.set()
        return self.tool_call()

    def collect_results(self, messages):
        for message in messages:
            for part in message.get('content', []):
                if isinstance(part, dict) and part.get('type') == 'tool_result':
                    self.result = part

    def tool_call(self):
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
    legacy = ['live_events', 'chat_transcript', 'workspace_v1']
    features = legacy + ['workspace_sheet_v1']

    def instance(call, session):
        return call('workbench.list', dict(session=session, presentation='editor'))['session_instance']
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

        def connect(side, observe=None, features=features):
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
                generation = instance(panel, session)
                create = dict(document=document, request_id=str(uuid4()), session_instance=generation)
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
                        return pool.submit(panel, 'workbench.apply', dict(edit=ui_edit, session_instance=generation))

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
                panel('workbench.apply', dict(edit=sheet_edit(key, 2, 'later'), session_instance=generation))
                assert agent('workbench.apply', dict(edit=winner, session_instance=generation)) == expected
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
                        waiting = pool.submit(web, 'workbench.apply', dict(edit=stale, session_instance=generation))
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
                    web('workbench.apply', dict(edit=winner, session_instance=generation))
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
                        assert rpc('workbench.apply', dict(edit=winner, session_instance=generation)) == expected
                    # The delete must not remove metadata ahead of a blocked edit or replay.
                    with connect('desktop_ipc') as witness, closing(sqlite3.connect(db)) as lock, ThreadPoolExecutor(max_workers=2) as pool:
                        competing = winner if i else sheet_edit(key, 3, 'before deletion')
                        lock.execute('BEGIN IMMEDIATE')
                        try:
                            pending = pool.submit(fresh[order[0]], 'workbench.apply', dict(edit=competing, session_instance=generation))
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
                    fresh[order[0]]('workbench.create', dict(create, document=dict(document, key=other_key), session_instance=instance(fresh[order[0]], other_key['session'])))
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
                    old = dict(create, document=dict(document, key=reuse_key), session_instance=instance(fresh['desktop_ipc'], reused))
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
                    new = dict(old, request_id=str(uuid4()), session_instance=instance(fresh['desktop_ipc'], reused))
                    assert fresh['desktop_ipc']('workbench.create', new)['revision'] == '1'
                    assert fresh['gateway:network']('workbench.get', {'key': reuse_key})['revision'] == '1'
                    with closing(sqlite3.connect(db)) as conn:
                        assert not conn.execute('SELECT 1 FROM pending_deletions WHERE session=?', (reused,)).fetchone()
                    run['confirmation_recovery'] = dict(session=reused, old=old['request_id'], new=new['request_id'],
                                                        restart_pid=recovery_pid, old_receipt_absent=True, revision='1')
                    events = []
                    previous = [stack.enter_context(connect(side, events.append, legacy)) for side in order]
                    assert fresh['gateway:network']('sessions.delete', {'session_key': reused})['deleted']
                    # Both old and reconnected clients must fail closed even at the same revision.
                    late = sheet_edit(reuse_key, 1, 'previous session')
                    missing = dict(document=dict(document, key=dict(reuse_key, id='late')), request_id=str(uuid4()))
                    marker = str(uuid4())
                    ipc, web = fresh['desktop_ipc'], fresh['gateway:network']
                    assert ipc('chat.send', dict(session_key=reused, message=marker, mode='work'))['session_key'] == reused
                    history(web, reused, [marker])
                    current = dict(new, request_id=str(uuid4()), session_instance=instance(ipc, reused))
                    assert current['session_instance'] != new['session_instance']
                    assert ipc('workbench.create', current)['revision'] == '1'
                    clients = previous + [stack.enter_context(connect(side, events.append, legacy)) for side in order]
                    for client in clients:
                        denied(client, 'workbench.create', missing)
                        denied(client, 'workbench.apply', dict(edit=late))
                        assert client('workbench.list', dict(session=reused)) == [reuse_key]
                        for payload in (late, missing):
                            assert client('workbench.receipt', dict(key=payload.get('key', missing['document']['key']),
                                                                  request_id=payload['request_id'])) is None
                        assert client('workbench.get', dict(key=reuse_key))['revision'] == '1'
                    assert not any(e.get('params', {}).get('topic') == 'workbench.changed' and
                                   e['params']['data'].get('session_key') == reused and
                                   (e['params']['data'].get('id') == 'late' or e['params']['data'].get('revision') == '2')
                                   for e in events)
                    run['legacy_late_rejected'] = len(clients) * 2
                    assert web('sessions.delete', {'session_key': reused})['deleted']
                run['cleanup_retried'] = True
                toggle(binary, home, process.pid, port, control, False)
                run['deleted'] = True


class PublicationTurn(ToolRace):
    @property
    def call_id(self):
        return 'qa_' + self.marker

    def tool_call(self):
        return self.call_id, 'workspace_document', self.edit

    def collect_results(self, messages):
        matches = [part for message in messages for part in message.get('content', [])
                   if isinstance(part, dict) and part.get('type') == 'tool_result'
                   and part.get('tool_use_id') == self.call_id]
        self.result = matches[0] if len(matches) == 1 else None


def drain_applications(hosts, events, check, run_id, call_id):
    # Both transports dispatch buffered events while awaiting a reply. Each RPC has a deadline.
    for _ in range(2):
        time.sleep(.25)
        for host in hosts:
            check.public(host('chat.history', dict(session_key=check.key['session'])))
    for i, frames in enumerate(events):
        check.events(frames, run_id, i < 2, call_id)


def applications(binary, output, receipt):
    run = dict(scope='publication and read-only fallback only', peers=[], steps=[])
    receipt['runs'].append(run)
    current = None

    def tool_turn(messages, tools):
        if current:
            return current(messages, tools)

    features = ['workspace_v1', 'workspace_catalog_v1', 'workspace_catalog_v2', 'live_events', 'chat_transcript']
    app = 'workspace_apps_v1'
    hosts = []
    events = [[] for _ in range(4)]
    with (tempfile.TemporaryDirectory(dir=output) as logs,
          desktop_profile(Path(logs), lambda _: 'Application check complete', web=True,
                          tool_turn=tool_turn) as (home, port),
          tempfile.TemporaryDirectory(dir='/tmp', prefix='wb') as runtime):
        config = home / 'config.toml'
        config.write_text(config.read_text().replace('network_enabled = true', 'network_enabled = false') +
                          '\n[tools]\ncore = ["workspace_document"]\n')
        env = fixture_env(home)
        with (start_desktop(binary, home, Path(logs), name='applications', tmpdir=runtime) as (control, process),
              ExitStack() as stack):
            endpoint = native_endpoint(binary, home, process)
            pid = toggle(binary, home, process.pid, port, control, True)
            for i, frames in enumerate(events):
                modern = i < 2
                side = ('desktop_ipc', 'gateway:network')[i % 2]
                opts = dict(features=features + ([app] if modern else []), observe_event=frames.append)
                client = (desktop_rpc(endpoint, **opts) if i % 2 == 0 else
                          paired_web_rpc(binary, home.parent, env, home, port, 'u-owner', **opts))
                host = stack.enter_context(client)
                hosts.append(host)
                hello = host.hello
                assert hello['connection_id'] and hello['subject']
                assert set(features) <= set(hello['features']) and (app in hello['features']) == modern
                run['peers'].append(dict(channel=side, server_id=pid, connection_id=hello['connection_id'],
                                         subject=hello['subject'], negotiated=modern))
            assert len({peer['connection_id'] for peer in run['peers']}) == 4
            assert len({peer['subject'] for peer in run['peers']}) == 1
            prompts = [str(uuid4())]
            room = hosts[0]('chat.send', dict(message=prompts[0], mode='work'))['session_key']
            key = dict(session=room, kind='application', id='strategy')
            history(hosts[1], room, prompts)
            listing = dict(session=room, presentation='editor')
            pages = [host('workbench.list', listing) for host in hosts]
            instance = pages[0]['session_instance']
            assert instance
            check = PublicationCheck(key, instance)
            for page in pages:
                check.directory(page)
            [path] = home.rglob('workbench.db')
            assert path.resolve().is_relative_to(home.resolve())
            db = stack.enter_context(closing(sqlite3.connect(path.as_uri() + '?mode=ro', uri=True)))

            def publish(index, command, outcome):
                nonlocal current
                step = dict(peer=index, expected=outcome, passed=False)
                run['steps'].append(step)
                current = PublicationTurn(command)
                prompts.append(current.marker)
                sent = hosts[index]('chat.send', dict(message=current.marker, session_key=room, mode='work'))
                assert sent['session_key'] == room and sent['run_id']
                history(hosts[1 - index % 2], room, prompts, check=check.public)
                assert current.ready.is_set() and 'workspace_document' in current.tools and current.result
                check.result(command, current.result, outcome)
                call_id = current.call_id
                current = None
                if outcome == 'write':
                    check.writes.append(command)
                check.database(db)
                replay = hosts[0]('trace.get', dict(task_id=sent['run_id']))
                check.public(replay)
                check.trace([row['event'] for row in replay['traces']], call_id)
                for i, host in enumerate(hosts):
                    check.directory(host('workbench.list', listing))
                    if i < 2:
                        summary = host('workbench.application', dict(action='versions', session=room,
                                                                     instance=instance, key=key))
                        check.summary(summary, ('runtime_unavailable', 'remote_read_only')[i])
                        check.public(host('trace.by_runs', dict(session_key=room, run_ids=[sent['run_id']],
                                                                thoughts_only=True)))
                    view = host('chat.history', dict(session_key=room))
                    check.public(view)
                    assert [m['content'] for m in view['messages'] if m['role'] == 'user'] == prompts
                    check.events(events[i], sent['run_id'], i < 2, call_id)
                if outcome == 'conflict':
                    drain_applications(hosts, events, check, sent['run_id'], call_id)
                step.update(passed=True, versions=len(check.writes))

            first = check.command(0)
            publish(0, first, 'write')
            publish(1, first, 'replay')
            publish(2, check.command(1), 'denied')
            time.sleep(62)  # Keep both batches within the default request budget.
            publish(3, check.command(1), 'denied')
            publish(1, check.command(1), 'write')
            publish(0, check.command(0), 'conflict')
        assert process.returncode == 0


def catalog(binary, output, receipt):
    features = ['live_events', 'chat_transcript', 'workspace_v1', 'workspace_sheet_v1', 'workspace_catalog_v1']
    for index, order in enumerate([('desktop_ipc', 'gateway:network'), ('gateway:network', 'desktop_ipc')]):
        folder = output / str(index)
        folder.mkdir(exist_ok=True)
        run = dict(order=order, assertions=[], channel_test='Panel protocol clients, no GUI')
        receipt['runs'].append(run)
        with (desktop_profile(folder, lambda _: 'Fixture answer', web=True) as (home, port),
              tempfile.TemporaryDirectory(dir='/tmp', prefix='wb') as runtime):
            config = home / 'config.toml'
            config.write_text(config.read_text().replace('network_enabled = true', 'network_enabled = false'))
            with config.open('a') as fixture:
                fixture.write('\n[gateway.rate_limit.auth]\nmax_requests = 50\n')
            env = fixture_env(home)
            security = home / 'data' / 'security.db'

            def connect(side, subject='u-owner', negotiated=features, observe=None):
                if side == 'desktop_ipc':
                    return desktop_rpc(endpoint, features=negotiated, observe_event=observe)
                return paired_web_rpc(binary, home.parent, env, home, port, subject, features=negotiated, observe_event=observe)

            with (start_desktop(binary, home, folder, name='catalog', tmpdir=runtime) as (control, process),
                  ExitStack() as stack):
                endpoint = native_endpoint(binary, home, process)
                pid = toggle(binary, home, process.pid, port, control, True)
                events = {side: [] for side in order}

                def observe(frame, side):
                    params = frame.get('params', {})
                    if params.get('topic') == 'workbench.changed':
                        events[side].append(params['data'])

                peers = {side: stack.enter_context(connect(side, observe=lambda frame, side=side: observe(frame, side)))
                         for side in order}
                run['peers'] = [dict(channel=side, server_id=pid, connection_id=call.hello['connection_id'],
                                     subject=call.hello['subject']) for side, call in peers.items()]
                require_live_peers(run['peers'], lambda side: peers[side]('workspace.list', {}))
                ipc, web = peers['desktop_ipc'], peers['gateway:network']
                with closing(sqlite3.connect(security)) as conn, conn:
                    conn.execute("INSERT INTO users (user_id, display_name, role, status, created_at) "
                                 "VALUES ('u-other', 'Catalog QA', 'member', 'active', 1700000000)")
                outsider = stack.enter_context(connect('gateway:network', 'u-other'))
                old_events = []
                old = stack.enter_context(connect('desktop_ipc', negotiated=features[:-1], observe=old_events.append))
                marker = str(uuid4())
                session = ipc('chat.send', dict(message=marker, mode='work'))['session_key']
                history(web, session, [marker])
                writer, reader = (peers[side] for side in order)
                for call in (writer, reader):
                    assert 'workspace_catalog_v1' in call.hello['features']
                instance = reader('workbench.list', dict(session=session, presentation='editor'))['session_instance']
                form = dict(session=session, kind='surface', id='survey')
                dashboard = dict(form, id='dashboard')
                sheet = dict(form, id='data', kind='sheet')

                def create(key, body, call=writer):
                    request = dict(document=dict(key=key, revision='0', body=body),
                                   request_id=str(uuid4()), session_instance=instance)
                    assert call('workbench.create', request)['revision'] == '1'

                def change(key, rev, *ops):
                    return dict(edit=dict(key=key, base_revision=str(rev), request_id=str(uuid4()), ops=list(ops)),
                                session_instance=instance)

                def read(call, key):
                    return call('workbench.get', dict(key=key, presentation='editor'))

                field = dict(id='name', type='input', label='Name')
                button = dict(id='go', type='button', label='Send', action=dict(type='send_to_chat', fields=['name']))
                body = dict(kind='surface', surface_kind='form', catalog_version=1, components=[field],
                            layout=[dict(id='name')], inputs={}, references=[], complete=False)
                with connect(order[0]) as partial:
                    create(form, body, partial)
                review = dict(key=form, revision='1', button_id='go', session_instance=instance)
                denied(reader, 'workbench.review', review)
                assert not read(reader, form)['document']['body']['complete']
                denied(old, 'workbench.get', dict(key=form))
                assert form not in old('workbench.list', dict(session=session))
                denied(old, 'workbench.review', review)
                with connect('gateway:network', negotiated=['live_events', 'workspace_catalog_v1']) as incomplete:
                    denied(incomplete, 'workbench.get', dict(key=form))
                    denied(incomplete, 'workbench.review', review)
                for call, expected in [(old, False), (writer, True), (reader, True)]:
                    rows = call('panel.capabilities.snapshot', {})['declarations']
                    views = [row for row in rows if row['descriptor'].get('view_id') == 'catalog']
                    assert len(views) == int(expected)
                    if views:
                        assert set(views[0]['descriptor']['permissions']) == {'workbench.apply', 'workbench.review'}
                denied(outsider, 'workbench.get', dict(key=form))
                for action in ['rpc', 'trade', 'approve']:
                    bad = dict(button, action=dict(type=action, fields=['name']))
                    denied(reader, 'workbench.apply', change(form, 1, dict(op='append_components',
                           components=[bad], layout=[dict(id='go')])))
                finish = change(form, 1, dict(op='append_components', components=[button], layout=[dict(id='go')]),
                                dict(op='finish_surface'))
                with connect(order[0]) as temporary:
                    done = temporary('workbench.apply', finish)
                assert reader('workbench.apply', finish) == done
                assert reader('workbench.receipt', dict(key=form, request_id=done['request_id'])) == done
                observe_resource(run, 'catalog', 'first', 'catalog: completed form has a single receipt', key=form, receipt=done)
                edit = change(form, 2, dict(op='set_input', id='name', value='/approve'),
                              dict(op='move_component', id='go', index=0))
                assert reader('workbench.apply', edit)['revision'] == '3'
                denied(writer, 'workbench.apply', change(form, 2, dict(op='set_input', id='name', value='late')))
                with connect(order[1]) as again:
                    saved = read(again, form)
                    assert saved['document']['body']['layout'][0]['id'] == 'go'
                    assert saved['document']['body']['inputs'] == {'name': '/approve'}
                    run['form'] = saved
                    observe_resource(run, 'catalog', 'concurrent', 'catalog: stale write rejected, first input retained', key=form, document=saved['document'])
                denied(writer, 'workbench.review', review)
                review.update(revision='3')
                denied(outsider, 'workbench.review', review)
                denied(reader, 'workbench.review', dict(review, session_instance='old'))
                denied(reader, 'workbench.review', dict(review, recipient='outside'))
                denied(reader, 'workbench.review', dict(review, key=dict(form, session='outside')))
                verified = reader('workbench.review', review)
                preview = verified['preview']
                assert preview['recipient'] == session and preview['fields'] == {'name': '/approve'}
                assert writer('workbench.review', review)['preview'] == preview
                history(writer, session, [marker])

                def submission(key, reviewed):
                    text = reviewed['message']
                    assert text == '表单数据\n' + json.dumps(reviewed['preview']['fields'], separators=(',', ':'))
                    return dict(session_key=session, message=text, channel='gui:chat', stream=True,
                                idempotency_key=str(uuid4()), catalog_submission=dict(key=key, review=reviewed))

                assert reader('workbench.review', review) == verified
                send = submission(form, verified)
                writer('workbench.apply', change(form, 3, dict(op='set_input', id='name', value='new')))
                denied(reader, 'chat.send', send)
                history(writer, session, [marker])
                verified = reader('workbench.review', dict(review, revision='4'))
                send = submission(form, verified)
                for bad in [dict(message='different'), dict(queue_mode='queue'), dict(queue_mode='force_insert'),
                            dict(attachments=[]), dict(initial_directory='/tmp'), dict(mode='chat'),
                            dict(session_key='other'), dict(catalog_submission=None)]:
                    denied(reader, 'chat.send', dict(send, **bad, idempotency_key=str(uuid4())))
                for attribute in ['generation', 'session_instance']:
                    denied(reader, 'chat.send', submission(form, dict(verified, **{attribute: 'old'})))
                for attribute in ['subject', 'recipient', 'project']:
                    changed = dict(verified['preview'], **{attribute: 'other'})
                    denied(reader, 'chat.send', submission(form, dict(verified, preview=changed)))
                forged = dict(verified, preview=dict(verified['preview'], fields={'name': 'forged'}),
                              message='表单数据\n{"name":"forged"}')
                denied(reader, 'chat.send', submission(form, forged))
                denied(old, 'chat.send', dict(send, idempotency_key=str(uuid4())))
                denied(outsider, 'chat.send', dict(send, idempotency_key=str(uuid4())))
                history(writer, session, [marker])
                message = send['message']
                recovery = dict(send, message=dict(catalog_recovery=message))
                assert 'receipt unavailable' in denied(reader, 'chat.send', recovery)
                denied(reader, 'chat.send', dict(send, model_override=dict(kind='qualified', provider='missing', model='missing'), idempotency_key=str(uuid4())))
                history(writer, session, [marker])
                accepted = reader('chat.send', send)
                assert accepted['session_key'] == session
                history(writer, session, [marker, message])
                writer('workbench.apply', change(form, 4, dict(op='set_input', id='name', value='after')))
                assert writer('chat.send', recovery) == accepted
                assert writer('chat.send', send) == accepted
                replacement = submission(form, reader('workbench.review', dict(review, revision='5')))
                denied(reader, 'chat.send', dict(replacement, idempotency_key=send['idempotency_key']))
                history(reader, session, [marker, message])
                denied(reader, 'chat.send', dict(recovery, model_override=dict(kind='qualified', provider='different', model='different')))
                with connect('desktop_ipc') as reconnect:
                    assert reconnect('chat.send', recovery) == accepted
                history(writer, session, [marker, message])
                run['submission'] = dict(run_id=accepted['run_id'], attempts=2, recoveries=2, messages=1)
                values = dict(r='42', feb='56', mar='31', apr='28', may='44', jun='61')
                create(sheet, dict(kind='sheet', rows=list(values), columns=['a'],
                                   cells={row: {'a': value} for row, value in values.items()}))
                chart = dict(id='chart', type='chart', reference='ref')
                table = dict(id='table', type='table', reference='ref')
                components = [field, button, chart, table]
                create(dashboard, dict(body, surface_kind='dashboard', complete=True, components=components,
                                      layout=[dict(id=c['id']) for c in components],
                                      references=[dict(id='ref', key=sheet, revision='1')]))
                run['dashboard'] = read(reader, dashboard)
                assert run['dashboard']['sources'][0]['rows'] == [[v] for v in values.values()]
                observe_resource(run, 'dashboard', 'first', 'catalog: dashboard resolves referenced rows', key=dashboard, rows=run['dashboard']['sources'][0]['rows'])
                dashboard_review = dict(review, key=dashboard, revision='1')
                confirmation = reader('workbench.review', dashboard_review)
                assert reader('workbench.review', dashboard_review) == confirmation
                held = submission(dashboard, confirmation)
                writer('workbench.apply', change(sheet, 1, dict(op='set_cell', row_id='r', column_id='a', text='7')))
                denied(reader, 'chat.send', held)
                history(writer, session, [marker, message])
                stale = read(reader, dashboard)
                assert stale['sources'] == [] and not stale['document']['body']['references'][0]['available']
                denied(reader, 'workbench.review', dict(review, key=dashboard, revision='1'))
                reader('workbench.apply', change(dashboard, 1, dict(op='set_input', id='name', value='kept')))
                stale_change = change(dashboard, 1, dict(op='set_input', id='name', value='late'))
                conflict = denied(writer, 'workbench.apply', stale_change)
                assert '-32031' in conflict, conflict
                writer('workbench.apply', change(dashboard, 2, dict(op='refresh_reference', id='ref', revision='2')))
                fresh = read(reader, dashboard)
                assert fresh['sources'][0]['rows'][0] == ['7'] and fresh['document']['body']['inputs']['name'] == 'kept'
                observe_resource(run, 'dashboard', 'concurrent', 'catalog: stale dashboard input rejected', key=dashboard, error=conflict, inputs=fresh['document']['body']['inputs'])
                assert all(any(e['kind'] == 'surface' for e in entries) for entries in events.values())
                old('workbench.list', dict(session=session))
                assert not any(f.get('params', {}).get('data', {}).get('kind') == 'surface' for f in old_events)
                history(reader, session, [marker, message])
                design = dict(form, id='choices')
                choices = dict(type='design_selection', id='pick', options=['A', 'B'])
                save = dict(button, action=dict(type='save_inputs', fields=['name', 'pick']))
                create(design, dict(body, complete=True, inputs={'name': 'Ada'}, components=[field, choices, save],
                                    layout=[dict(id=k) for k in ['name', 'pick', 'go']]))
                mixed = reader('workbench.review', dict(review, key=design, revision='1'))
                assert mixed['preview']['fields'] == {'name': 'Ada'}
                denied(reader, 'chat.send', submission(design, mixed))
                ops = [dict(op='set_input', id=k, value=v) for k, v in mixed['preview']['fields'].items()]
                reader('workbench.apply', change(design, 1, *ops))
                assert 'pick' not in read(writer, design)['document']['body']['inputs']
                writer('workbench.apply', change(design, 2, dict(op='set_input', id='pick', value='B')))
                selected = reader('workbench.review', dict(review, key=design, revision='3'))
                assert selected['preview']['fields'] == {'name': 'Ada', 'pick': 'B'}
                history(writer, session, [marker, message])
                run['assertions'] += ['stale surface and reference refused at chat admission',
                                      'same chat key and payload replay once, changed payload denied',
                                      'unselected, selected and mixed fields', 'partial/reconnect/replay', 'legacy/other subject denied', 'review then explicit chat',
                                      'closed actions', 'stale reference hidden, independent save and explicit refresh']

                # An explicit new submission gets its own key and the chosen model.
                choice = reader('chat.models.list', {})['items'][0]
                selected_model = dict(kind='qualified', provider=choice['provider'], model=choice['model'])
                fresh_send = dict(replacement, model_override=selected_model)
                fresh_result = reader('chat.send', fresh_send)
                assert fresh_result['run_id'] != accepted['run_id']
                lookup = dict(fresh_send, message=dict(catalog_recovery=fresh_send['message']))
                assert writer('chat.send', lookup) == fresh_result
                expected = [marker, message, fresh_send['message']]
                history(writer, session, expected)
                other_marker = str(uuid4())
                other = writer('chat.send', dict(message=other_marker, mode='work'))['session_key']
                history(reader, other, [other_marker])
                assert other != session
                for view, surface in [('catalog', form), ('dashboard', dashboard)]:
                    foreign = dict(surface, session=other)
                    observe_resource(run, view, 'other_session', 'catalog: same surface id in another session denied',
                                     key=foreign, error=denied(reader, 'workbench.get', dict(key=foreign)))
                    saved_surface = read(reader, surface)
                    revision = saved_surface['document']['revision']
                    with connect(order[0]) as reviewing:
                        draft = reviewing('workbench.review', dict(review, key=surface, revision=revision))
                        assert draft['preview']['recipient'] == session
                    # Abandon the review without submitting it, then compare the exact resource and transcript.
                    with connect(order[0]) as reopened:
                        require_reconnect(reviewing.hello, reopened.hello)
                        assert read(reopened, surface) == saved_surface
                        history(reopened, session, expected)
                    observe_resource(run, view, 'cancel', 'catalog: dropped review changed neither surface nor history',
                                     key=surface, revision=revision, preview=draft['preview'], messages=len(expected))
                    observe_resource(run, view, 'disconnect', 'catalog: same surface on new connection', key=surface,
                                     connections=[reviewing.hello['connection_id'], reopened.hello['connection_id']])
                    observe_resource(run, view, 'reopen', 'catalog: exact surface including inputs and references',
                                     key=surface, revision=revision, inputs=saved_surface['document']['body']['inputs'])
                    verify_withdrawal(ipc, connect, home, run, view, 'workbench.get', dict(key=surface, presentation='editor'),
                                      lambda rpc: read(rpc, surface), saved_surface)
                run['new_submission'] = dict(run_id=fresh_result['run_id'], model_override=selected_model)
                toggle(binary, home, process.pid, port, ipc, False)

            with start_desktop(binary, home, folder, name='restart', tmpdir=runtime) as (_, process):
                endpoint = native_endpoint(binary, home, process)
                with connect('desktop_ipc') as restarted:
                    assert process.pid != pid
                    assert restarted('workbench.review', dict(review, revision='5'))['message'] == fresh_send['message']
                    assert 'receipt unavailable' in denied(restarted, 'chat.send', lookup)
                    history(restarted, session, expected)
                    run['restart_pid'] = process.pid
                    run['assertions'] += ['recovery before first admission, across reconnect and after restart',
                                          'changed model rejected and explicit new submission uses selected model']


def ledger(binary, output, receipt):
    features = ['live_events', 'chat_transcript', 'workspace_v1', 'workspace_trade_v1']
    method = 'workbench.trade'
    market = Path(__file__).with_name('workbench').joinpath('market.csv').read_text()
    market += ''.join(f'AAA,{1700000000 + i * 60},9,12,8,10,20\n' for i in range(3, 12))
    for index, order in enumerate([('desktop_ipc', 'gateway:network'), ('gateway:network', 'desktop_ipc')]):
        folder = output / str(index)
        folder.mkdir(exist_ok=True)
        run = dict(order=order, assertions=[], channel_test='Panel protocol clients, no GUI')
        receipt['runs'].append(run)
        with (desktop_profile(folder, lambda _: 'Fixture answer', web=True) as (home, port),
              tempfile.TemporaryDirectory(dir='/tmp', prefix='wb') as runtime):
            config = home / 'config.toml'
            config.write_text(config.read_text().replace('network_enabled = true', 'network_enabled = false'))
            env = fixture_env(home)
            security = home / 'data' / 'security.db'

            def connect(side, subject='u-owner', negotiated=features, observe=None):
                if side == 'desktop_ipc':
                    return desktop_rpc(endpoint, features=negotiated, observe_event=observe)
                return paired_web_rpc(binary, home.parent, env, home, port, subject, features=negotiated, observe_event=observe)

            def snapshot(call):
                doc = call('workbench.get', {'key': key})
                assert len(doc['body']['bars']) == doc['body']['cursor']
                return doc

            def action(doc, operation, **fields):
                return dict(key=key, session_instance=instance, request_id=str(uuid4()), dataset_id='example',
                            base_revision=doc['revision'], cursor=doc['body']['cursor'], command=dict(type=operation, **fields))

            def view(call, kind, name):
                call(method, dict(key=key, session_instance=instance, command=dict(type=kind, view_id=name)))

            with (start_desktop(binary, home, folder, name='ledger', tmpdir=runtime) as (control, process),
                  ExitStack() as stack):
                endpoint = native_endpoint(binary, home, process)
                pid = toggle(binary, home, process.pid, port, control, True)
                events = {side: [] for side in order}

                def observe(frame, side):
                    params = frame.get('params', {})
                    if params.get('topic') == 'workbench.changed':
                        events[side].append(params['data'])

                peers = {side: stack.enter_context(connect(side, observe=lambda frame, side=side: observe(frame, side)))
                         for side in order}
                run['peers'] = [dict(channel=side, server_id=pid, connection_id=call.hello['connection_id'],
                                     subject=call.hello['subject']) for side, call in peers.items()]
                require_live_peers(run['peers'], lambda side: peers[side]('workspace.list', {}))
                ipc, web = peers['desktop_ipc'], peers['gateway:network']
                with closing(sqlite3.connect(security)) as conn, conn:
                    (device,), = conn.execute("SELECT device_id FROM devices WHERE user_id='u-owner'").fetchall()
                    conn.execute("INSERT INTO users (user_id, display_name, role, status, created_at) "
                                 "VALUES ('u-other', 'Ledger QA', 'member', 'active', 1700000000)")
                outsider = stack.enter_context(connect('gateway:network', 'u-other'))
                old_events = []
                old = stack.enter_context(connect('desktop_ipc', negotiated=features[:-1], observe=old_events.append))
                marker = str(uuid4())
                session = ipc('chat.send', dict(message=marker, mode='work'))['session_key']
                history(web, session, [marker])
                key = dict(session=session, kind='simulation', id='sim')
                instance = web('workbench.list', dict(session=session, presentation='editor'))['session_instance']
                create = action(dict(revision='0', body=dict(cursor=0)), 'create', csv=market, initial_cash='100')
                denied(old, method, create)
                denied(ipc, method, dict(create, command=dict(create['command'], fills=[])))
                denied(web, method, dict(create, session_instance='stale'))
                first = ipc(method, create)
                assert web(method, create) == first
                assert old('workbench.list', dict(session=session)) == []
                denied(old, 'workbench.get', dict(key=key))
                assert not any(f.get('params', {}).get('topic') == 'workbench.changed' for f in old_events)
                initial = snapshot(web)
                assert initial['body']['cursor'] == 2 and initial['revision'] == '1'
                observe_resource(run, 'trade', 'first', 'ledger: peer read after create', key=key, receipt=first, cursor=initial['body']['cursor'])
                denied(ipc, 'workbench.create', dict(document=dict(initial, revision='0'), request_id=str(uuid4()), session_instance=instance))
                denied(web, 'workbench.apply', dict(edit=sheet_edit(key, 1, 'invalid'), session_instance=instance))
                denied(ipc, method, action(initial, 'tick'))
                denied(ipc, method, action(initial, 'play'))
                denied(web, method, dict(action(initial, 'advance'), dataset_id='different'))
                denied(web, method, dict(action(initial, 'advance'), cursor=0))
                marker = str(uuid4())
                other = web('chat.send', dict(message=marker, mode='chat'))['session_key']
                history(ipc, other, [marker])
                assert other != session
                assert ipc('workbench.receipt', dict(key=dict(key, session=other), request_id=first['request_id'])) is None
                observe_resource(run, 'trade', 'other_session', 'ledger: receipt absent in other session', key=key, session=other, request=first['request_id'])
                run['assertions'].append('strict_legacy_creation_write_scope_and_stale_commands')
                place = action(initial, 'place', symbol='AAA', quantity='1', kind=dict(kind='market_buy', budget='10'))
                web(method, place)
                pending = snapshot(ipc)
                assert pending['body']['cash']['frozen'] == '10'
                requests = {'desktop_ipc': action(pending, 'cancel', id=1), 'gateway:network': action(pending, 'advance')}
                with closing(sqlite3.connect(home / 'data' / 'workbench.db')) as barrier, ThreadPoolExecutor(max_workers=2) as pool:
                    barrier.execute('BEGIN IMMEDIATE')
                    futures = []
                    try:
                        for side in order:
                            futures.append(pool.submit(peers[side], method, requests[side]))
                            time.sleep(.2)
                        assert all(not f.done() for f in futures)
                    finally:
                        barrier.rollback()
                    winner = futures[0].result(timeout=10)
                    try:
                        futures[1].result(timeout=10)
                    except (RuntimeError, Refused) as error:
                        assert 'revision conflict' in str(error), error
                    else:
                        raise AssertionError('Both same-base writers succeeded')
                replay = requests[order[0]]
                query = dict(key=key, request_id=winner['request_id'])
                assert winner['revision'] == '3' and winner['request_id'] == replay['request_id']
                assert web('workbench.receipt', dict(key=key, request_id=requests[order[1]]['request_id'])) is None
                denied(outsider, 'workbench.receipt', query)
                denied(outsider, method, replay)
                settled = snapshot(ipc)
                assert settled == snapshot(web)
                assert ipc(method, replay) == web(method, replay) == winner
                for side, call in peers.items():
                    assert snapshot(call) == settled
                    assert events[side] == [dict(session_key=session, kind='simulation', id='sim', revision=str(i))
                                            for i in (1, 2, 3)], events
                run['race_events'] = {side: list(frames) for side, frames in events.items()}
                status = settled['body']['orders'][0]['status']
                assert status == ('cancelled' if not index else 'filled')
                assert len(settled['body']['fills']) == index
                run.update(winner=winner, winner_channel=order[0], race_status=status, both_pending=True)
                observe_resource(run, 'trade', 'concurrent', 'ledger: single winner and outcome', winner=winner, status=status, fills=settled['body']['fills'])
                run['assertions'].append('one_receipt_one_outcome_no_outsider_replay')
                view(ipc, 'attach', 'a')
                view(ipc, 'attach', 'a')  # Retry the same view, without adding another lease.
                view(ipc, 'attach', 'b')
                view(web, 'attach', 'a')
                play = action(settled, 'play')
                view(ipc, 'detach', 'a')
                view(web, 'detach', 'a')
                def wait_for_cleanup(phase):
                    # V1 redacts connection IDs. Only the scoped peer closes in each phase.
                    # Core publishes presence.left after it has released that peer's views.
                    deadline = time.monotonic() + 3
                    while time.monotonic() < deadline:
                        frame = ipc.read_frame('viewer disconnect')
                        if frame.get('params', {}).get('topic') == 'presence.left':
                            run.setdefault('cleanup_events', []).append(phase)
                            return
                    raise AssertionError(f'Missing viewer cleanup during {phase}')

                # The precise selected-viewer interleaving is covered by the Rust busy handler.
                # Here one physical connection leaves while the clock waits behind SQLite.
                with closing(sqlite3.connect(home / 'data' / 'workbench.db')) as barrier:
                    with connect(order[1]) as leaving:
                        view(leaving, 'attach', 'leaving')
                        ipc(method, play)
                        assert snapshot(web)['body']['playing']
                        barrier.execute('BEGIN IMMEDIATE')
                        time.sleep(1.2)
                    wait_for_cleanup('tick')
                    barrier.rollback()
                deadline = time.monotonic() + 5
                while time.monotonic() < deadline:
                    advanced = snapshot(web)
                    if advanced['body']['cursor'] != settled['body']['cursor'] or not advanced['body']['playing']:
                        break
                    time.sleep(.25)
                run['after_blocked_tick'] = dict(revision=advanced['revision'], cursor=advanced['body']['cursor'],
                                                 playing=advanced['body']['playing'], fills=len(advanced['body']['fills']))
                assert int(advanced['revision']) == 5 and advanced['body']['cursor'] > settled['body']['cursor'], run['after_blocked_tick']
                web(method, action(advanced, 'pause'))
                paused = snapshot(ipc)
                time.sleep(1.2)
                assert snapshot(web) == paused and not paused['body']['playing']
                view(ipc, 'detach', 'b')
                denied(web, method, action(paused, 'play'))
                waiting_play = action(paused, 'play')
                with closing(sqlite3.connect(home / 'data' / 'workbench.db')) as barrier, ThreadPoolExecutor(max_workers=1) as pool:
                    try:
                        with connect('desktop_ipc') as only:
                            view(only, 'attach', 'only')
                            barrier.execute('BEGIN IMMEDIATE')
                            queued = pool.submit(denied, web, method, waiting_play)
                            time.sleep(.2)
                            assert not queued.done()
                        wait_for_cleanup('play')
                        assert not queued.done()
                    finally:
                        barrier.rollback()
                    queued_error = queued.result(timeout=10)
                assert ipc('workbench.receipt', dict(key=key, request_id=waiting_play['request_id'])) is None
                assert web(method, play)['revision'] == '4'
                assert snapshot(ipc) == snapshot(web) == paused
                run['viewer_races'] = dict(tick_revision=advanced['revision'], rejected_play=queued_error,
                                           unchanged_revision=paused['revision'], replayed_play='4')
                with connect('desktop_ipc') as last:
                    view(last, 'attach', 'a')
                    last_play = action(paused, 'play')
                    last_receipt = last(method, last_play)
                    assert snapshot(web)['body']['playing']
                wait_for_cleanup('last')
                time.sleep(1.3)
                stopped = snapshot(web)
                assert not stopped['body']['playing'] and stopped['body']['cursor'] == paused['body']['cursor']
                view(web, 'attach', 'reopen')
                assert web(method, last_play) == last_receipt and snapshot(ipc) == stopped
                run.update(paused_cursor=paused['body']['cursor'], disconnected_cursor=stopped['body']['cursor'])
                observe_resource(run, 'trade', 'disconnect', 'ledger: last viewer disconnected', key=key,
                                 cleanup=run['cleanup_events'], cursor=stopped['body']['cursor'])
                observe_resource(run, 'trade', 'reopen', 'ledger: reattach preserves receipt and state', key=key, receipt=last_receipt)
                run['assertions'].append('multi_view_single_clock_pause_last_disconnect_reopen')
                web(method, action(stopped, 'play'))
                assert ipc('gateway.devices.revoke', {'device_id': device})['revoked']
                try:
                    web('workbench.receipt', query)
                except (ConnectionClosed, Refused):
                    run['revoked_retry_denied'] = True
                else:
                    raise AssertionError('Revoked viewer could still read receipt')
                time.sleep(1.3)
                before = snapshot(ipc)
                assert not before['body']['playing'] and before['body']['cursor'] == stopped['body']['cursor']
                observe_resource(run, 'trade', 'revoke', 'ledger: revoked receipt denied and playback stopped', query=query, device=device, cursor=before['body']['cursor'])
                toggle(binary, home, process.pid, port, ipc, False)
                view(ipc, 'attach', 'restart')
                restart_play = action(before, 'play')
                played = ipc(method, restart_play)
                before = snapshot(ipc)
                assert before['body']['playing']
            with (start_desktop(binary, home, folder, name='restart', tmpdir=runtime) as (control, process),
                  ExitStack() as stack):
                endpoint = native_endpoint(binary, home, process)
                run['restart_pid'] = toggle(binary, home, process.pid, port, control, True)
                fresh = {side: stack.enter_context(connect(side)) for side in reversed(order)}
                run['restart_peers'] = [dict(channel=side, server_id=process.pid, connection_id=call.hello['connection_id'],
                                            subject=call.hello['subject']) for side, call in fresh.items()]
                require_live_peers(run['restart_peers'], lambda side: fresh[side]('workspace.list', {}))
                view(fresh[order[0]], 'attach', 'restarted')
                for call in fresh.values():
                    assert call(method, replay) == winner and call('workbench.receipt', query) == winner
                    assert call(method, restart_play) == played
                time.sleep(1.2)
                after = snapshot(fresh[order[0]])
                before['body']['playing'] = False
                assert after == before == snapshot(fresh[order[1]])
                run.update(revision=after['revision'], fills=after['body']['fills'], playing=after['body']['playing'])
                run['assertions'].append('revoked_and_restart_replay_no_fill_or_clock')
                assert fresh[order[0]]('sessions.delete', dict(session_key=session))['deleted']
                denied(fresh[order[1]], 'workbench.receipt', query)
                toggle(binary, home, process.pid, port, control, False)


ALL_CASES = ('baseline', 'negotiation', 'legacy', 'resources', 'editing', 'design', 'sheet',
             'report', 'export', 'ledger', 'trade-mode', 'trade', 'catalog', 'applications', 'research-feedback')


def verify_panel_operations(case, output, receipt):
    panel = receipt['panel'] = dict(tests=[])
    editor = 'modules/chat/CanvasEditor.test.tsx'
    app = 'App.test.tsx'

    def check(file, test, *operations):
        path = 'interfaces/panel/' + file
        log = output / f"panel-{len(panel['tests'])}.log"
        with log.open('w') as stream:
            subprocess.run(['nsh', 'test', path, '--filter', test], check=True, stdout=stream, stderr=subprocess.STDOUT)
        matches = [line for line in log.read_text().splitlines() if line.startswith('✓') and f'› {test} (' in line]
        assert len(matches) == 1, (test, log)
        result = dict(test=test, path=path, log=log.name, result=matches[0])
        panel['tests'].append(result)
        for view, operation in operations:
            observe_resource(panel, view, operation, f'{path}: {test}', **result)

    if case == 'legacy':
        check(editor, 'CanvasEditor cancels a text draft without a second write', ('canvas', 'cancel'))
        check(app, 'workspace resumes the last browser tab with its fresh generation')
        check(app, 'workspace releases hidden viewers after a tab switch')
        check(app, 'Chat resolves only a current approval using Core’s offered decisions', ('approvals', 'other_session'))
    elif case == 'export':
        check(app, 'conversation image preview uses scoped bytes and clears when closed', ('files', 'cancel'))
    elif case == 'design':
        check(editor, 'Design draft survives a browser and approvals round trip without resolving the request')
        check(editor, 'Design draft cancels a text edit without changing the saved shape', ('design_draft', 'cancel'))
        check(editor, 'feedback cannot write', ('design', 'first'), ('design', 'cancel'), ('design', 'reopen'),
              ('design', 'disconnect'))
        check(app, 'Chat Design captures stay in the originating draft and send through image attachments',
              ('design', 'other_session'), ('design', 'revoke'))
        check(app, 'Chat Design releases a reopened viewer received after leaving Chat', ('design', 'concurrent'))


def run_case(case, binary, output, commit):
    output.mkdir(parents=True, exist_ok=True)
    receipt = dict(case=case, commit=commit, runs=[], passed=False)
    try:
        tempfile.tempdir = str(output if case not in ('baseline', 'legacy') else Path('target').resolve())
        if case in ('all', 'legacy', 'design'):
            with binary.open('rb') as stream:
                receipt['server_sha256'] = hashlib.file_digest(stream, 'sha256').hexdigest()
        if case == 'all':
            failures = []
            cases = {}
            for name in ALL_CASES:
                passed = False
                try:
                    cases[name] = run_case(name, binary, output / name, commit)
                    passed = True
                except Exception as error:
                    failures.append(error)
                    path = output / name / 'result.json'
                    cases[name] = json.loads(path.read_text()) if path.is_file() else dict(error=str(error))
                receipt['runs'].append(dict(case=name, result=f'{name}/result.json', passed=passed))
            receipt['scenarios_passed'] = not failures
            matrix = receipt['matrix'] = resource_matrix(cases)
            receipt['counts'] = {status: sum(cell['status'] == status for row in matrix.values() for cell in row.values())
                                 for status in ('passed', 'failed', 'unverified', 'not_applicable')}
            receipt['complete'] = complete_matrix(matrix) and not failures
            if failures:
                raise ExceptionGroup('Workbench cases failed', failures)
            if not receipt['complete']:
                raise AssertionError('Resource acceptance incomplete; see matrix in result.json')
        elif case == 'research-feedback':
            verify_research_feedback(binary, output, receipt)
        elif case == 'applications':
            applications(binary, output, receipt)
        elif case == 'catalog':
            catalog(binary, output, receipt)
        elif case == 'ledger':
            ledger(binary, output, receipt)
        elif case == 'resources':
            resources(binary, output, receipt)
        elif case == 'negotiation':
            baseline = Path('target/workbench/before/source/target/release/aleph-server').resolve(strict=True)
            clients = [build_client(output / 'clients', BASELINE, False),
                       build_client(output / 'clients', PRE_SHEET, True),
                       build_client(output / 'clients', receipt['commit'], True)]
            for new_core, server in [(False, baseline), (True, binary)]:
                for client in clients:
                    folder = output / f"core-{int(new_core)}-client-{client['revision'][:10]}"
                    exercise(server, folder, receipt, new_core=new_core, client=client)
        else:
            exercise(binary, output, receipt)
            if case == 'legacy':
                verify_research(binary, output, receipt)
            if case in ('legacy', 'design', 'export'):
                verify_panel_operations(case, output, receipt)
        receipt['passed'] = True
        return receipt
    except Exception as error:
        if case == 'research-feedback':
            summary = research_feedback.failure_summary(error, receipt)
            receipt.update(summary)
            raise RuntimeError(summary) from None
        receipt['error'] = type(error).__name__
        raise
    finally:
        (output / 'result.json').write_text(json.dumps(receipt, indent=2) + '\n')


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('binary', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--case', choices=(*ALL_CASES, 'all'), required=True)
    args = parser.parse_args()
    output = args.output.resolve()
    output.relative_to(Path('target').resolve())
    if not __debug__:
        raise RuntimeError('Workbench checks require Python assertions')
    commit = subprocess.check_output(['git', 'rev-parse', 'HEAD'], text=True).strip()
    run_case(args.case, args.binary.resolve(), output, commit)


if __name__ == '__main__':
    main()
