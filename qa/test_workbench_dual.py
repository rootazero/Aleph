import json
from pathlib import Path
import tempfile
import unittest

from workbench_dual import queue_matches, require_abort, require_live_peers


class WorkbenchDualTest(unittest.TestCase):
    def test_research_feedback_cli_redacts_send_and_history_errors(self):
        import io
        import traceback
        from contextlib import redirect_stderr
        from unittest.mock import Mock, patch
        import workbench_dual as dual

        for case in ('research-feedback', 'all'):
            for stage, code in [('feedback_send', -32000), ('feedback_history', -32002)]:
                with self.subTest(case=case, stage=stage), tempfile.TemporaryDirectory() as folder:
                    output = Path(folder)
                    hosts = [Mock(side_effect=RuntimeError('secret observer')) for _ in range(4)]
                    error = dict(code=code, message='secret feedback', data='secret credentials')
                    if stage == 'feedback_send':
                        hosts[1].side_effect = dual.Refused(error)
                    else:
                        hosts[1].side_effect = [dict(session_key='room', run_id='run'), RuntimeError('secret')]
                        hosts[0].side_effect = RuntimeError(f'chat.history failed: {error}')

                    def exercise(binary, path, receipt):
                        step = dict(origin='web')
                        receipt['runs'].append(step)
                        req = dict(session_key='room', message=dict(text='secret feedback'))
                        dual.research_feedback.send_feedback(dual.history, hosts, step, req, 'marker', [], 0)

                    stderr = io.StringIO()
                    with (patch.object(dual, 'ALL_CASES', ('research-feedback',)),
                          patch.object(dual, 'verify_research_feedback', exercise),
                          patch.object(dual, 'resource_matrix', return_value={}),
                          patch.object(dual, 'complete_matrix', return_value=True),
                          patch.object(tempfile, 'tempdir', folder), redirect_stderr(stderr)):
                        try:
                            dual.run_case(case, Path(__file__), output, 'commit')
                        except Exception:
                            traceback.print_exc()
                        else:
                            self.fail('RPC error passed')
                    folder = output / 'research-feedback' if case == 'all' else output
                    result = json.loads((folder / 'result.json').read_text())
                    self.assertNotIn('secret', stderr.getvalue() + json.dumps(result) +
                                     (output / 'result.json').read_text())
                    self.assertEqual(result['error'], 'Refused' if stage == 'feedback_send' else 'RuntimeError')
                    for value in (stage, str(code), result['error']):
                        self.assertIn(value, stderr.getvalue())
                        self.assertIn(value, json.dumps(result))
                    self.assertFalse(result['passed'])
                    methods = [c.args[0] for h in hosts for c in h.call_args_list]
                    self.assertEqual(methods.count('chat.send'), 1)
                    self.assertEqual(methods.count('chat.history'), 4 if stage == 'feedback_send' else 5)

    def test_research_feedback_rpc_batches(self):
        from unittest.mock import Mock, patch
        from workbench import research_feedback as feedback

        hosts = [Mock() for _ in range(4)]
        step = {}
        with patch.object(feedback.time, 'sleep') as sleep:
            calls = feedback.budgeted_hosts(hosts, step)
            for i in range(85):
                calls[i % 4]('research.get', {})
            with self.assertRaises(AssertionError):
                calls[0]('research.get', {})
            sleep.assert_not_called()
            feedback.next_batch(step)
            calls[0]('research.get', {})
            sleep.assert_called_once_with(62)
            self.assertEqual(step['rpc_batches'], [85, 1])
            self.assertEqual(sum(host.call_count for host in hosts), 86)

    def test_missing_feedback_fails_without_resend_or_diagnostic_leak(self):
        from unittest.mock import Mock, patch
        import workbench_dual as dual

        marker, text = 'secret marker', 'secret feedback'
        view = dict(messages=[dict(role='user', content=marker)], active_run=None, pending=[])
        hosts = [Mock(return_value=view) for _ in range(4)]
        hosts[2].side_effect = RuntimeError('secret credentials')
        hosts[3].return_value = dict(messages=[*view['messages'], dict(role='user', content=text)],
                                     active_run='secret run', pending=['secret queued'])
        hosts[1].side_effect = [dict(session_key='secret room', run_id='secret run'), view]
        request = dict(session_key='secret room', message=dict(text=text))
        step = dict(origin='web')
        with patch.object(dual.time, 'monotonic', side_effect=[0, 1, 20]), patch.object(dual.time, 'sleep'):
            with self.assertRaisesRegex(AssertionError, 'Unexpected shared session history'):
                dual.research_feedback.send_feedback(dual.history, hosts, step, request, marker, ['secret model'], 0)
        self.assertEqual([call.args[0] for host in hosts for call in host.call_args_list].count('chat.send'), 1)
        self.assertNotIn('secret', json.dumps(step))
        self.assertTrue(step['same_session'])
        self.assertEqual(step['model_calls'], 1)
        self.assertEqual(step['peers']['ipc'], dict(users=['marker'], active=False, pending=0))
        self.assertEqual(step['last_poll'], step['peers']['ipc'])
        self.assertEqual(step['peers']['web'], step['peers']['ipc'])
        self.assertEqual(step['peers']['legacy_ipc'], dict(unavailable=True))
        self.assertEqual(step['peers']['legacy_web'], dict(users=['marker', 'feedback'], active=True, pending=1))

    def test_export_counter_includes_refusals_without_replaying(self):
        from workbench_dual import counted_peer, Refused
        run = {}
        calls = []

        def reject(method, params):
            calls.append(method)
            raise Refused({'code': -32002})

        reject.hello = {'connection_id': 'export'}
        peer = counted_peer(reject, run, 'gateway:network')
        self.assertEqual(peer.hello, reject.hello)
        with self.assertRaises(Refused):
            peer('workbench.apply', {})
        self.assertEqual(calls, ['workbench.apply'])
        self.assertEqual(run['peer_requests']['gateway:network'], {'system.hello': 1, 'workbench.apply': 1})

    def test_baseline_requires_two_live_peers(self):
        ipc = dict(channel='desktop_ipc', connection_id='ipc-1', server_id=100, subject='owner')
        web = dict(ipc, channel='gateway:network', connection_id='web-1')
        peers = [ipc, web]
        probes = []
        require_live_peers(peers, probes.append)
        self.assertEqual(probes, ['desktop_ipc', 'gateway:network'])

        for channel in probes:
            def disconnected(side):
                if side == channel:
                    raise ConnectionError(side)
            with self.subTest(disconnected=channel), self.assertRaises(ConnectionError):
                require_live_peers(peers, disconnected)
        peer_ids = [peer['connection_id'] for peer in peers]
        server_ids = [peer['server_id'] for peer in peers]
        self.assertEqual(len(set(peer_ids)), 2)
        self.assertEqual(len(set(server_ids)), 1)
        for invalid in ([ipc], [web], [dict(ipc, channel='gateway:network'), web],
                        [ipc, dict(web, connection_id='ipc-1')], [ipc, dict(web, server_id=101)],
                        [ipc, dict(web, subject='other')]):
            with self.subTest(peers=invalid), self.assertRaises(ValueError):
                require_live_peers(invalid, probes.append)

    def test_queue_matches_requires_exact_active_and_single_queued_run(self):
        active = {'active_run': 'held', 'pending': [{'run_id': 'second'}]}
        self.assertTrue(queue_matches(active, 'held', 'second'))
        for view in (dict(active, active_run=None), dict(active, active_run='second'),
                     dict(active, pending=[]), dict(active, pending=[{'run_id': 'other'}]),
                     dict(active, pending=active['pending'] * 2)):
            with self.subTest(view=view):
                self.assertFalse(queue_matches(view, 'held', 'second'))

    def test_conflict_rejects_wrong_abort_receipt(self):
        receipt = dict(run_id='held', aborted=True, dropped=1)
        require_abort(receipt, 'held')
        for change in (dict(run_id='second'), dict(aborted=False), dict(dropped=0), dict(dropped=2)):
            with self.subTest(change=change), self.assertRaises(AssertionError):
                require_abort(receipt | change, 'held')


class WorkbenchResourcesTest(unittest.TestCase):
    def test_priority_changes_without_swapping_roles(self):
        from workbench_dual import race_evidence
        ipc, web = 'desktop_ipc', 'gateway:network'
        first = race_evidence(ipc, 'panel')
        second = race_evidence(web, 'agent')
        self.assertEqual(first['roles'], second['roles'])
        self.assertEqual(first['winner_channel'], ipc)
        self.assertEqual(second['winner_channel'], web)
        unexpected = race_evidence(web, 'panel')
        self.assertEqual(unexpected['expected_first'], web)
        self.assertEqual(unexpected['winner_channel'], ipc)


class WorkbenchEditingTest(unittest.TestCase):
    def test_reconnect_requires_new_connection_and_same_subject(self):
        from workbench_dual import require_reconnect
        before = dict(connection_id='old', subject='owner')
        after = dict(connection_id='new', subject='owner')
        require_reconnect(before, after)
        for invalid in (before, dict(after, subject='other'), dict(after, connection_id='')):
            with self.subTest(invalid=invalid), self.assertRaises(AssertionError):
                require_reconnect(before, invalid)

    def test_all_cases_in_order(self):
        from workbench_dual import ALL_CASES
        self.assertEqual(list(ALL_CASES), 'baseline negotiation legacy resources editing design sheet report export ledger trade-mode trade catalog applications research-feedback'.split())

    def test_baseline_discover_legacy_views_after_split(self):
        from workbench.baseline import source_scope
        scope = source_scope(Path(__file__).resolve().parents[1])
        self.assertEqual([row[0] for row in scope['declarations']],
                         'files canvas research browser design tray activity approvals'.split())

    def test_current_labels_retain_order(self):
        from workbench.baseline import source_scope
        rows = source_scope(Path(__file__).resolve().parents[1])['declarations']
        self.assertEqual([r[0] for r in rows], 'files canvas research browser design tray activity approvals'.split())
        self.assertTrue(all(zh and en and zh != en for _, zh, en in rows))

    def translated_scope(self, keys, missing=None):
        from workbench.baseline import source_scope
        qa = Path(__file__).resolve().parents[1] / 'target/qa'
        qa.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=qa, prefix='legacy labels ') as folder:
            root = Path(folder)
            path = root / 'interfaces/panel/modules/chat/Workbench.tsx'
            path.parent.mkdir(parents=True)
            rows = [f'  {key}: [(t: Translator) => t("workbench.panel.{key}_tab"), '
                    f'(t: Translator) => t("workbench.panel.other")],' for key in keys]
            path.write_text('export const labels = {\n' + '\n'.join(rows) + '\n};\n')
            for locale, prefix in [('zh-Hans', '中文'), ('en', 'English')]:
                path = root / 'locales' / locale / 'workbench.json'
                path.parent.mkdir(parents=True)
                panel = {key + '_tab': prefix + key for key in keys if (locale, key) != missing}
                path.write_text(json.dumps({'panel': panel}))
            return source_scope(root)['declarations']

    def test_translated_labels_follow_source_order_and_first_callback(self):
        keys = 'canvas files research browser design tray activity approvals'.split()
        rows = self.translated_scope(['sheet', *keys], missing=('en', 'sheet'))
        self.assertEqual([row[0] for row in rows], keys)
        self.assertEqual(rows[0], ('canvas', '中文canvas', 'Englishcanvas'))

    def test_missing_activity_and_duplicate_canvas_are_rejected(self):
        keys = 'files canvas research browser design tray approvals'.split()
        for broken in (keys, [*keys, 'activity', 'canvas']):
            with self.subTest(keys=broken), self.assertRaisesRegex(ValueError, 'Expected eight legacy workspace declarations'):
                self.translated_scope(broken)

    def test_unknown_translation_identifies_key(self):
        keys = 'files canvas research browser design tray activity approvals'.split()
        for locale in ('en', 'zh-Hans'):
            with self.subTest(locale=locale), self.assertRaisesRegex(ValueError, r'workbench\.panel\.activity_tab'):
                self.translated_scope(keys, missing=(locale, 'activity'))

    def test_screen_title_excludes_openers_and_tabs(self):
        from workbench.baseline import title_region
        anchor = dict(x=.685, y=.089)
        self.assertTrue(title_region(anchor, dict(x=.68, y=.089)))
        for point in (dict(x=.516, y=.109), dict(x=.445, y=.105), dict(x=.826, y=.135)):
            self.assertFalse(title_region(anchor, point))


class WorkspaceNegotiationTest(unittest.TestCase):
    def test_versions_and_catalog_order(self):
        from workbench.production_clients import expected_views
        old = 'files canvas research browser design tray activity approvals'.split()
        current = dict(new_client=True, new_core=True, sheet_client=True, design_client=True,
                       report_client=True, trade_client=True, catalog_client=True)
        self.assertEqual(expected_views(current), old + ['sheet', 'design_draft', 'document', 'trade', 'catalog'])
        self.assertEqual(expected_views(dict(current, new_core=False)), old)
        self.assertEqual(expected_views(dict(current, new_client=False)), [])
        self.assertEqual(expected_views(dict(current, catalog_client=False)),
                         old + ['sheet', 'design_draft', 'document', 'trade'])

    def test_production_rejects_duplicate_or_reordered_catalog(self):
        from unittest.mock import patch
        import json
        from workbench.production_clients import verify_clients
        client = dict(revision='candidate', modern=True)
        run = dict(new_client=True, new_core=True, sheet_client=False, catalog_client=True, order=['desktop_ipc'])
        views = 'files canvas research browser design tray activity approvals catalog'.split()
        reply = dict(state='connected', negotiated=True, native=True, tray=True, error=None,
                     workspace=dict.fromkeys(views, 'enabled'))
        with patch('workbench.production_clients.subprocess.run') as probe:
            probe.return_value.stdout = json.dumps(dict(reply, wire=views))
            verify_clients(client, run, 'ipc', None, None, None)
            for invalid in (views[:-1], views + ['catalog'], views[-1:] + views[:-1]):
                probe.return_value.stdout = json.dumps(dict(reply, wire=invalid))
                with self.assertRaises(AssertionError):
                    verify_clients(client, run, 'ipc', None, None, None)


class WorkbenchCalibrationTest(unittest.TestCase):
    def test_waits_for_session_and_design_before_sampling(self):
        from unittest.mock import patch
        from workbench.baseline import wait_for_workspace
        files = {'labels': ['打开会话文件']}
        design = {'labels': ['模式 · 设计']}
        with patch('workbench.baseline.tree', side_effect=[[], [files], [files, design]]) as read:
            wait_for_workspace(None, 1, design=True)
            self.assertEqual(read.call_count, 3)


class WorkbenchMatrixTest(unittest.TestCase):
    def test_missing_operation_evidence_or_unverified_blocks_completion(self):
        from copy import deepcopy
        from workbench.acceptance import NOT_APPLICABLE, OPERATIONS, RESOURCE_CASES, complete_matrix, reference, sources
        matrix = {}
        for view in RESOURCE_CASES:
            row = matrix[view] = {}
            for op in OPERATIONS:
                if reason := NOT_APPLICABLE.get((view, op)):
                    row[op] = dict(status='not_applicable', reason=reason)
                else:
                    row[op] = dict(status='passed', evidence=[dict(source=reference(view, op, path),
                                   assertion='probe', actual={'id': 'a'}) for path in sources(view, op)])
        for item in matrix['design_draft']['disconnect']['evidence']:
            item['actual'] = dict(connections=['first', 'second'], closed='ConnectionClosed',
                                  subject='owner', key=dict(kind='design_draft', id='a'), revision=4)
        self.assertTrue(complete_matrix(matrix))
        for change in (lambda m: m.pop('activity'), lambda m: m['tray'].pop('cancel'),
                       lambda m: m['approvals']['first'].update(evidence=[]),
                       lambda m: m['canvas']['reopen']['evidence'][0].update(actual={}),
                       lambda m: m['sheet']['concurrent']['evidence'][0].pop('assertion'),
                       lambda m: m['design_draft']['disconnect']['evidence'][0]['actual'].pop('closed'),
                       lambda m: m['design_draft']['disconnect']['evidence'][1]['actual'].update(connections=['a', 'a']),
                       lambda m: m['browser']['revoke'].pop('reason'),
                       lambda m: m['dashboard']['disconnect'].update(status='unverified', reason='missing host'),
                       lambda m: m['document']['first'].update(status='failed'),
                       lambda m: m['tray'].update(first=m['activity']['first']),
                       lambda m: m['catalog']['disconnect'].update(status='not_applicable', reason='unsupported')):
            invalid = deepcopy(matrix)
            change(invalid)
            self.assertFalse(complete_matrix(invalid))

    def test_successful_scenarios_cannot_replace_missing_resource_assertions(self):
        from workbench.acceptance import complete_matrix, resource_matrix
        from workbench_dual import ALL_CASES
        run = dict(assertions=['gateway_disconnected'], observations={'tray': {'first': {
            'assertion': 'verify_legacy', 'actual': {'chunk': 'YWJj'}}}})
        cases = {case: dict(passed=True, runs=[run, {}]) for case in ALL_CASES}
        matrix = resource_matrix(cases)
        self.assertFalse(complete_matrix(matrix))
        self.assertEqual(matrix['tray']['first']['status'], 'unverified')
        self.assertEqual(matrix['tray']['disconnect']['status'], 'unverified')
        self.assertEqual(matrix['approvals']['first']['evidence'], [])
        cases['legacy']['runs'][1] = run
        self.assertEqual(resource_matrix(cases)['tray']['first']['status'], 'passed')

    def test_all_receipt_stays_incomplete_even_if_every_case_returns_success(self):
        import json
        import tempfile
        from pathlib import Path
        from unittest.mock import patch
        from workbench_dual import ALL_CASES, run_case
        with tempfile.TemporaryDirectory(dir='target') as folder, patch('tempfile.tempdir', tempfile.tempdir):
            output = Path(folder).resolve()
            with patch('workbench_dual.run_case', return_value={'passed': True, 'runs': []}):
                with self.assertRaisesRegex(AssertionError, 'Resource acceptance incomplete'):
                    run_case('all', Path(__file__), output, 'fixture')
            result = json.loads((output / 'result.json').read_text())
            self.assertEqual(len(result['runs']), len(ALL_CASES))
            self.assertTrue(result['scenarios_passed'])
            self.assertFalse(result['complete'])
            self.assertFalse(result['passed'])
            self.assertEqual(result['matrix']['activity']['first']['status'], 'unverified')


class LegacyTurnTest(unittest.TestCase):
    def test_each_connection_order_waits_for_its_own_plan_before_abort(self):
        from workbench_dual import LegacyTurn
        turn = LegacyTurn()
        first = turn.send(lambda method, params: params, 'scratchpad', {})
        turn.plan.started.set()
        turn.plan.release.set()
        second = turn.send(lambda method, params: params, 'scratchpad', {})
        self.assertNotEqual(first['message'], second['message'])
        self.assertFalse(turn.plan.started.is_set())
        self.assertFalse(turn.plan.release.is_set())


class DesignDisconnectTest(unittest.TestCase):
    def test_live_previous_reader_cannot_count_as_reconnect(self):
        from contextlib import contextmanager
        from workbench_dual import verify_design_disconnect
        draft = dict(id='banner', revision=4, shapes=[dict(id='title')])
        directory = dict(session='s', presentation='design_draft')
        keys = [dict(session='s', kind='design_draft', id='banner')]
        for close in (False, True):
            events = []

            @contextmanager
            def connect(side):
                connection = str(len(events))
                events.append(('open', connection))
                closed = False

                def rpc(method, params):
                    if closed:
                        raise ValueError('write to closed file')
                    events.append((method, connection))
                    if method == 'workbench.list':
                        self.assertEqual(params, directory)
                        return dict(keys=keys)
                    self.assertEqual((method, params), ('canvas.get', dict(canvas_id='banner')))
                    return dict(canvas=draft)

                rpc.hello = dict(subject='owner', connection_id=connection)
                yield rpc
                if close:
                    closed = True
                    events.append(('close', connection))

            run = dict(order=['desktop_ipc', 'gateway:network'])
            if not close:
                with self.assertRaises(AssertionError):
                    verify_design_disconnect(run, connect, directory, keys, draft)
                self.assertNotIn('observations', run)
                continue
            verify_design_disconnect(run, connect, directory, keys, draft)
            actual = run['observations']['design_draft']['disconnect']['actual']
            self.assertEqual(actual['connections'], ['0', '4'])
            self.assertEqual(actual['revision'], 4)
            self.assertEqual(actual['key'], keys[0])
            self.assertEqual(events[3:5], [('close', '0'), ('open', '4')])


class ApplicationTest(unittest.TestCase):
    def setUp(self):
        from workbench.applications import PublicationCheck
        self.key = dict(session='room', kind='application', id='app')
        self.check = PublicationCheck(self.key, 'original')
        self.first = self.check.command(0)
        self.check.writes.append(self.first)

    def test_exact_receipt_and_distinct_errors(self):
        receipt = dict(key=self.key, session_instance='original', revision='1', request_id=self.first['request_id'])
        for change in ({}, {'revision': '2'}, {'session_instance': 'other'}, {'request_id': 'other'}):
            wrong = receipt | change
            if not change:
                del wrong['session_instance']
            with self.assertRaises(AssertionError):
                self.check.result(self.first, dict(content=json.dumps(wrong)), 'replay')
        self.check.result(self.first, dict(content=json.dumps(receipt)), 'replay')
        conflict = dict(is_error=True, content='revision conflict at Revision(1)')
        self.check.result(self.first, conflict, 'conflict')
        with self.assertRaises(AssertionError):
            self.check.result(self.first, conflict, 'denied')
        with self.assertRaises(AssertionError):
            self.check.result(self.first, dict(is_error=True, content='unavailable'), 'conflict')

    def stream(self):
        call = dict(tool_name='workspace_document', tool_id='x', input=dict(action='publish_application'))
        frames = [dict(method='stream.agent_trace', params=dict(run_id='run', event=dict(kind=kind, call=call)))
                  for kind in ('tool_call_started', 'tool_call_completed')]
        change = dict(params=dict(topic='workbench.changed', data=dict(
            kind='application', session_key='room', session_instance='original')))
        return frames, change

    def test_publication_turn_accepts_only_one_current_tool_result(self):
        from workbench_dual import PublicationTurn
        for ids in (['old'], ['workspace_document'], ['current', 'current'], ['current', 'old']):
            turn = PublicationTurn(self.first)
            messages = [dict(role='user', content=turn.marker)]
            call_id, name, _ = turn(messages, ['workspace_document'])
            self.assertEqual((call_id, name), ('qa_' + turn.marker, 'workspace_document'))
            messages.append(dict(role='user', content=[dict(type='tool_result', content='same receipt',
                                 tool_use_id=call_id if item == 'current' else item) for item in ids]))
            turn(messages, [name])
            if ids.count('current') == 1:
                self.assertEqual(turn.result['tool_use_id'], call_id)
            else:
                self.assertIsNone(turn.result)

    def test_trace_must_match_model_call_id(self):
        frames, _ = self.stream()
        events = [frame['params']['event'] for frame in frames]
        with self.assertRaises(AssertionError):
            self.check.trace(events, 'qa_other')
        with self.assertRaises(AssertionError):
            self.check.events(frames, 'run', False, 'qa_other')

    def test_split_application_marker_across_stream_frames(self):
        marker = self.first['bundle']['assets']['index.html']['content']
        for method, field in [('stream.response_chunk', 'delta'), ('stream.response_chunk', 'content'),
                              ('stream.reasoning', 'content'), ('stream.tool_update', 'progress')]:
            frames, _ = self.stream()
            chunks = [dict(method=method, params=dict(run_id='run', **{field: text}))
                      for text in (marker[:10], marker[10:])]
            if field == 'content' and method == 'stream.response_chunk':
                for chunk in chunks:
                    chunk['params']['delta'] = ''
            other = dict(method=method, params=dict(run_id='other', **{field: 'unrelated'}))
            with self.assertRaises(AssertionError):
                self.check.events(frames + [chunks[0], other, chunks[1]], 'run', False, 'x')
            chunks[1]['params']['run_id'] = 'other'
            self.check.events(frames + chunks, 'run', False, 'x')

    def test_final_drain_rejects_notifications_after_rpc_on_each_peer(self):
        from unittest.mock import patch
        from workbench_dual import drain_applications
        for late in (None, 0, 1, 2, 3):
            frames, change = self.stream()
            events = [frames + [change] if i < 2 else frames.copy() for i in range(4)]
            counts = [0] * 4

            def peer(i):
                def rpc(method, params):
                    counts[i] += 1
                    if i == late and counts[i] == 2:
                        events[i].append(change)
                    return dict(messages=[])
                return rpc

            with patch('workbench_dual.time.sleep'):
                args = ([peer(i) for i in range(4)], events, self.check, 'run', 'x')
                if late is None:
                    drain_applications(*args)
                    self.assertEqual(counts, [2] * 4)
                else:
                    with self.assertRaises(AssertionError):
                        drain_applications(*args)

    def test_trace_and_notifications_are_nonempty_exact_and_private(self):
        frames, change = self.stream()
        call = frames[0]['params']['event']['call']
        self.check.events(frames, 'run', False, 'x')
        self.check.events(frames + [change], 'run', True, 'x')
        for events, modern in [([change], True), (frames, True), (frames + [change], False),
                               (frames + [change, change], True), (frames[:1], False),
                               (frames + [dict(params=dict(body=self.first['bundle']))], False)]:
            with self.assertRaises(AssertionError):
                self.check.events(events, 'run', modern, 'x')
        call['input']['extra'] = True
        with self.assertRaises(AssertionError):
            self.check.events(frames, 'run', False, 'x')

    def test_directory_requires_keys_and_excludes_applications(self):
        page = dict(session_instance='original', keys=[])
        self.check.directory(page)
        for invalid in (dict(session_instance='original', items=[]), dict(page, keys=[self.key]),
                        dict(page, session_instance='changed'), dict(page, extra=self.first['bundle'])):
            with self.assertRaises(AssertionError):
                self.check.directory(invalid)

    def test_summary_and_database_match_original_writes(self):
        import sqlite3
        from contextlib import closing
        item = dict(key=self.key, summary=self.first['bundle']['summary'], revision='1', runnable=False,
                    reason='remote_read_only')
        page = dict(session_instance='original', items=[item])
        self.check.summary(page, 'remote_read_only')
        with self.assertRaises(AssertionError):
            self.check.summary(page, 'runtime_unavailable')
        item['bundle'] = {}
        with self.assertRaises(AssertionError):
            self.check.summary(page, 'remote_read_only')
        with closing(sqlite3.connect(':memory:')) as db:
            db.execute('CREATE TABLE application_versions(session,instance,app_id,revision,request,version)')
            for rev in (1, 2):
                if rev == 2:
                    self.check.writes.append(self.check.command(1))
                write = self.check.writes[-1]
                version = dict(key=self.key, revision=str(rev), parent=None if rev == 1 else '1',
                               bundle=write['bundle'], config={})
                db.execute('INSERT INTO application_versions VALUES(?,?,?,?,?,?)',
                           ('room', 'original', 'app', rev, write['request_id'], json.dumps(version)))
                self.check.database(db)
            db.execute('UPDATE application_versions SET version=? WHERE revision=1', (json.dumps(version),))
            with self.assertRaises(AssertionError):
                self.check.database(db)
            db.execute('DELETE FROM application_versions')
            with self.assertRaises(AssertionError):
                self.check.database(db)

    def test_case_reports_failure_without_payload(self):
        from unittest.mock import Mock, patch
        from workbench_dual import ALL_CASES, run_case
        self.assertIn('applications', ALL_CASES)
        Path('target/qa/m5').mkdir(parents=True, exist_ok=True)
        with (tempfile.TemporaryDirectory(dir='target/qa/m5') as folder, patch('tempfile.tempdir', tempfile.tempdir),
              patch('workbench_dual.desktop_profile') as profile, patch('workbench_dual.start_desktop') as core,
              patch('workbench_dual.native_endpoint'), patch('workbench_dual.toggle'),
              patch('workbench_dual.fixture_env'), patch('workbench_dual.desktop_rpc') as ipc):
            output = Path(folder).resolve()
            (output / 'config.toml').write_text('network_enabled = true')
            profile.return_value.__enter__.return_value = (output, 1)
            core.return_value.__enter__.return_value = (None, Mock())
            host = Mock(hello=dict(connection_id='ipc', subject='owner', features=['private-marker']))
            ipc.return_value.__enter__.return_value = host
            with self.assertRaises(AssertionError):
                run_case('applications', Path(__file__), output, 'fixture')
            for resource in (ipc, core, profile):
                resource.return_value.__exit__.assert_called_once()
            self.assertFalse(profile.call_args.args[0].exists())
            text = (output / 'result.json').read_text()
            self.assertNotIn('private-marker', text)
            self.assertFalse(json.loads(text)['passed'])
