import json
import unittest
from collections import defaultdict
from copy import deepcopy
from pathlib import Path
from tempfile import TemporaryDirectory
from uuid import uuid4
from unittest.mock import Mock, patch

import chat_answer as qa
import sheet_feedback as feedback


class SheetFeedbackTest(unittest.TestCase):
    def setUp(self):
        self.key = dict(session=qa.SESSION, kind='sheet', id='sheet1')
        self.item = dict(key=self.key, component='grid', session_instance='instance', revision='2',
                         range=dict(type='cells', rows=['r1', 'r2'], columns=['name', 'value']))
        self.message = dict(type='workspace_feedback', text='follow', selection=dict(version=1, items=[self.item]))
        self.source = dict(run_id='run', source_seq='24', block_id='estimate', series_id='prices', revision='2')
        create = dict(session=qa.SESSION, factor=3, presentation='answer_sheet', source=self.source,
                      session_instance='instance', request_id=str(uuid4()))
        edit = dict(key=self.key, base_revision='1', request_id=str(uuid4()),
                    ops=[dict(op='set_cell', row_id='r1', column_id='name', text='edited')])
        first = dict(session_key=qa.SESSION, message='marker', idempotency_key='first', stream=True, channel='gui:chat')
        second = first | dict(message=self.message, idempotency_key='second')
        self.frames = [dict(method='chat.send', params=first), dict(method='workbench.create', params=create),
                       dict(method='workbench.apply', params=dict(edit=edit, session_instance='instance')),
                       dict(method='chat.send', params=second), dict(method='chat.history', params=dict(session_key=qa.SESSION))]
        self.changes = [dict(session_key=qa.SESSION, kind='sheet', id='sheet1', revision=r) for r in ('1', '2')]

    def test_visible_wide_composer_waits_for_exact_draft_and_range(self):
        composer, draft = Mock(), Mock()
        composer.is_visible.return_value = True
        composer.input_value.side_effect = ['', 'Review', 'Review', 'Review extra']
        draft.is_visible.side_effect = [False, True]
        self.assertEqual([qa.selection_draft_ready(composer, draft) for _ in range(4)], [False, False, True, False])

    def test_draft_label_rejects_single_cell_and_wrong_revision(self):
        for name in ['Sheet · answer-12345678 · B 2 · v2', '表格 · 12345678 · A1:B2 · v1']:
            self.assertIsNone(qa.SHEET_DRAFT.fullmatch(name))
        for name in ['Sheet · answer-12345678 · A1:B2 · v2', '表格 · 12345678 · A1:B2 · v2']:
            self.assertIsNotNone(qa.SHEET_DRAFT.fullmatch(name))

    def test_history_source_sequence_is_decimal_text_on_create(self):
        answer = dict(source_seq=24, answer=dict(run_id='run', revision='2'))
        self.assertEqual(feedback.answer_source(answer), self.source)

    def test_sheet_feedback_is_explicit_web_v2_only(self):
        for host, version in [('web', '1'), ('macos', '2')]:
            with patch('sys.argv', ['chat_answer.py', '--archive', '.', '--host', host, '--version', version,
                                    '--sheet-feedback']), self.assertRaisesRegex(ValueError, 'Web v2'):
                qa.main()

    def test_report_does_not_echo_external_errors(self):
        self.assertEqual(feedback.safe_error(ValueError('pairing ticket')), 'ValueError')
        with self.assertRaises(ValueError) as caught:
            feedback.require(False, '选区草稿不符')
        self.assertEqual(feedback.safe_error(caught.exception), '选区草稿不符')

    def test_blur_before_action_stops_without_click(self):
        panel = Mock()
        panel.check.side_effect = RuntimeError('blur')
        answer = dict(answer=dict(session_instance='i', run_id='r', revision='2'), source_seq=24)
        with self.assertRaisesRegex(RuntimeError, 'blur'):
            qa.sheet_round_trip(panel, Mock(), qa.Turn(sheet=True), False, [answer], Mock(), Mock(), Mock())
        panel.click_locator.assert_not_called()

    def test_fixture_associates_disclosure_with_single_streaming_followup(self):
        turn = qa.Turn(sheet=True)
        text = feedback.PREFIX + json.dumps([dict(source=self.item, values=[['edited', '60'], ['B', '120']])])
        body = dict(stream=True, messages=[dict(role='user', content=turn.follow + text)])
        self.assertEqual(turn.reply(body), feedback.REPLY)
        feedback.verify_provider(turn.disclosures, self.item, turn.follow)
        turn.reply(body | dict(stream=False))
        with self.assertRaises(ValueError):
            feedback.verify_provider(turn.disclosures, self.item, turn.follow)

    def test_frames_require_same_resource_two_writes_unique_send_and_history_read(self):
        def check(frames, changes):
            feedback.verify_frames(frames, changes, self.message, self.source)
        check(self.frames, self.changes)
        for index, patch in [(1, dict(factor=2)), (2, dict(session_instance='other')),
                             (3, dict(idempotency_key='first')), (3, dict(idempotency_key=' ')),
                             (3, dict(values=['edited'])), (3, dict(expected_revision={'values': [60]})),
                             (3, dict(message=self.message | dict(values=['60']))),
                             (4, dict(session_key='other'))]:
            frames = deepcopy(self.frames)
            frames[index]['params'].update(patch)
            with self.assertRaises(ValueError):
                check(frames, self.changes)
        for frames in [self.frames[:-1], self.frames + self.frames[1:2], self.frames + self.frames[3:4]]:
            with self.assertRaises(ValueError):
                check(frames, self.changes)
        for changes in [self.changes[:1], self.changes[::-1], self.changes * 2,
                        [self.changes[0], self.changes[1] | dict(id='other')]]:
            with self.assertRaises(ValueError):
                check(self.frames, changes)

    def test_exact_sheet_reads_and_writes(self):
        base = dict(session=qa.SESSION, session_instance='instance', presentation='answer_sheet')
        reads = [dict(method='workbench.list', params=base | target)
                 for target in (dict(source=self.source), dict(key=self.key))]
        reads.append(dict(method='workbench.get', params=dict(key=self.key, presentation='editor')))
        frames = self.frames[:2] + reads * 2 + self.frames[2:]
        def check(data):
            feedback.verify_frames(data, self.changes, self.message, self.source)
        check(frames)
        for index, extra in [(2, dict(session='other')), (2, dict(source={})), (3, dict(key={})),
                             (4, dict(key=self.key | dict(id='other'))), (4, dict(presentation='preview')),
                             (1, dict(request_id=' ')), (8, dict(session_instance='other'))] + [
                                 (i, dict(values=[['C', '90']])) for i in (1, 2, 3, 4, 8)]:
            bad = deepcopy(frames)
            bad[index]['params'].update(extra)
            with self.subTest(index=index, extra=extra), self.assertRaises(ValueError):
                check(bad)
        for extra in [dict(values=[['C', '90']]), dict(request_id=frames[1]['params']['request_id'])]:
            bad = deepcopy(frames)
            bad[8]['params']['edit'].update(extra)
            with self.assertRaises(ValueError):
                check(bad)

    def test_provider_only_receives_one_selected_rectangle(self):
        values = [['edited', '60'], ['B', '120']]
        def payload(grid):
            return feedback.PREFIX + json.dumps([dict(source=self.item, values=grid)])
        old = dict(type='tool_use', name='workspace_document', input=dict(action='present_answer', block=qa.block(True)))
        def request(text):
            return dict(stream=True, messages=[dict(role='assistant', content=[old]),
                        dict(role='user', content=[dict(type='text', text='follow '+text)])], system='C and 90')
        text = payload(values)
        body = request(text)
        feedback.verify_provider([body], self.item, 'follow')
        nested = dict(rows=[dict(cells=[dict(text='C'), dict(text='90')])])
        for extra in ['C', 90, dict(label='C'), dict(value=90), 'C and 90']:
            feedback.verify_provider([body | dict(extra=extra)], self.item, 'follow')
        for extra in [nested, {'C': 90}, {'B': {'value': 120}}, ['A', dict(value=60)],
                      'row: ' + json.dumps(nested), json.dumps({'C': 90}),
                      dict(rows=[nested, nested]), [dict(text='C'), dict(value=90.0)],
                      [dict(text='C'), dict(text='90')], {'cells': ['C', '90']},
                      json.dumps(dict(data=json.dumps(nested))), json.dumps(json.dumps(nested)),
                      '{"C": 90, "C": 30}', '[' * 1000 + ']' * 1000]:
            with self.subTest(extra=extra), self.assertRaises(ValueError):
                feedback.verify_provider([body | dict(extra=extra)], self.item, 'follow')
        duplicate = text.replace('"values":', '"values": [["C", 90]], "values":')
        with self.assertRaises(ValueError):
            feedback.verify_provider([request(duplicate)], self.item, 'follow')
        split = deepcopy(body)
        split['messages'][-1]['content'].extend(dict(type='text', text=v) for v in ('C', '90'))
        with self.assertRaises(ValueError):
            feedback.verify_provider([split], self.item, 'follow')
        for calls in [[], [body, body], [request(text + text)], [request(payload(values + [['C', '90']]))],
                      [body | dict(system='edited')], [body | dict(system='[["B","120"]]')], [request(text + '\n[["C","90"]]')],
                      [body | dict(extra={'data': [['C', 90]]})], [body | dict(extra={'value': '90', 'name': 'C'})],
                      [body | dict(system='data: {"name": "C", "value": 90}')], [body | dict(system='[["C","90"]]')],
                      [body | dict(stream=False)], [body | dict(messages=[dict(role='user', content='follow'),
                                                               dict(role='assistant', content=text)])], [body | dict(messages=[], extra=text)]]:
            with self.assertRaises(ValueError):
                feedback.verify_provider(calls, self.item, 'follow')
        turn = qa.Turn(sheet=True)
        turn.reply(dict(stream=True, messages=[dict(role='user', content=turn.follow + text)]))
        turn.reply(dict(stream=False, messages=[dict(role='user', content='[["C","90"]]')]))
        self.assertEqual(len(turn.disclosures), 2)
        with self.assertRaises(ValueError):
            feedback.verify_provider(turn.disclosures, self.item, turn.follow)

    def test_web_history_needs_success_on_reopened_socket_with_actual_rows(self):
        rows = [dict(role='user', content='follow', workspace_feedback=self.message['selection']),
                dict(role='assistant', content=feedback.REPLY)]
        raw = rows
        rows = [row | dict(message_id=str(i)) for i, row in enumerate(raw)]
        params = dict(session_key=qa.SESSION, limit=200, scrollback={}, context_progress=True, run_observation={})
        request = dict(jsonrpc='2.0', id=7, method='chat.history', params=params)
        response = dict(jsonrpc='2.0', id=7, result=dict(messages=rows))
        for reply in [None, response | dict(result=dict(messages=raw)),
                      response | dict(result=dict(messages=[rows[0], rows[1] | dict(message_id='other')])),
                      response | dict(id=8), dict(id=7, error=dict(code=-1)),
                      response | dict(result=dict(messages=[])), response | dict(result=dict(messages=rows[1:])), response]:
            evidence = qa.WebHistory()
            def connect():
                handlers = defaultdict(Mock)
                socket = Mock(url='wss://localhost/v1/ws')
                socket.on.side_effect = handlers.__setitem__
                evidence.listen(socket)
                return handlers
            old = connect()
            old['framesent'](json.dumps(request))
            evidence.reopen(rows)
            current = connect()
            current['framesent'](json.dumps(request | dict(params=dict(session_key='other'))))
            current['framereceived'](json.dumps(response))
            self.assertFalse(evidence.matched)
            for aux in [dict(session_key=qa.SESSION), dict(session_key=qa.SESSION, limit=1),
                        params | dict(scrollback=dict(before='older'))]:
                current['framesent'](json.dumps(request | dict(params=aux)))
                current['framereceived'](json.dumps(response))
                self.assertFalse(evidence.matched)
            current['framesent'](json.dumps(request))
            old['framereceived'](json.dumps(response))
            if reply:
                current['framereceived'](json.dumps(reply))
            current['framesent'](json.dumps(request | dict(id=9, params=dict(session_key=qa.SESSION))))
            current['framereceived'](json.dumps(response | dict(id=9, result=dict(messages=raw))))
            self.assertEqual(evidence.matched, reply == response)

    def test_final_report_omits_untrusted_notifications_and_receipts(self):
        def fail(args, folder, run):
            payload = dict(ticket='SENSITIVE_SENTINEL')
            run.update(changes=[payload], events=[payload], receipts=[payload])
            raise ValueError('SENSITIVE_SENTINEL')
        with TemporaryDirectory() as temp, patch.object(qa, 'QA', Path(temp)), patch.object(qa, 'exercise', fail), \
                patch('sys.platform', 'darwin'), patch('sys.argv', ['chat_answer.py', '--archive', '.', '--host', 'web',
                                                                   '--version', '2', '--sheet-feedback']):
            with patch('builtins.print'), self.assertRaises(RuntimeError):
                qa.main()
            report, = Path(temp).rglob('report.json')
            self.assertNotIn('SENSITIVE_SENTINEL', report.read_text())
            self.assertFalse(json.loads(report.read_text())['passed'])

    def test_history_requires_original_answer_selection_and_no_values(self):
        original = [dict(role='assistant', content=qa.MARKDOWN, answer=dict(revision='2'))]
        user = dict(role='user', content='follow', workspace_feedback=self.message['selection'])
        reply = dict(role='assistant', content=feedback.REPLY)
        feedback.verify_history(original + [user, reply], original, self.message)
        feedback.verify_history(original + [user | dict(timestamp='2026-12-29T00:00:00Z', source_seq=26),
                                            reply | dict(context_tokens=120, total_tokens=2**32)], original, self.message)
        for extra in [dict(context_tokens=True), dict(total_tokens=-1), dict(context_window=2**32),
                      dict(message_id=['C', '90']), dict(author_agent_id=123)]:
            with self.assertRaises(ValueError):
                feedback.verify_history(original + [user, reply | extra], original, self.message)
        for rows in [[{}, user, reply], original + [user | dict(workspace_feedback=None), reply],
                     original + [user, reply | dict(extra='edited')], original + [user, reply | dict(extra='60')],
                     original + [user, reply | dict(context_tokens={'values': [60, 120]})],
                     original + [user | dict(timestamp=['C', '90']), reply],
                     original + [user | dict(values=[[60, 120]]), reply]]:
            with self.assertRaises(ValueError):
                feedback.verify_history(rows, original, self.message)

    def test_history_label_accepts_wrapped_chinese_only_with_exact_counts(self):
        feedback.verify_label(['发送时引用的表格选区 · 1 个区域 · ', '4 个单元格'], True)
        feedback.verify_label(['Sheet selection at send time · Ranges: 1 · Cells: 4'], False)
        for parts in [['A1:B2'], ['发送时引用的表格选区 · 1 个区域 · 5 个单元格']]:
            with self.assertRaises(ValueError):
                feedback.verify_label(parts, True)
