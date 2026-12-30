import json
import unittest
from copy import deepcopy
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
                      session_instance='instance', request_id='create')
        edit = dict(key=self.key, base_revision='1', request_id='edit',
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
        feedback.verify_provider(turn.disclosures, self.item)
        turn.reply(body | dict(stream=False))
        with self.assertRaises(ValueError):
            feedback.verify_provider(turn.disclosures, self.item)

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

    def test_provider_only_receives_one_selected_rectangle(self):
        values = [['edited', '60'], ['B', '120']]
        def payload(grid):
            return feedback.PREFIX + json.dumps([dict(source=self.item, values=grid)])
        text = payload(values)
        feedback.verify_provider([[dict(content=[dict(text=text)])]], self.item)
        for calls in [[], [[text], [text]], [[text + text]], [[payload(values + [['C', '90']])]], [[text, 'edited']]]:
            with self.assertRaises(ValueError):
                feedback.verify_provider(calls, self.item)

    def test_history_requires_original_answer_selection_and_no_values(self):
        original = [dict(role='assistant', content=qa.MARKDOWN, answer=dict(revision='2'))]
        user = dict(role='user', content='follow', workspace_feedback=self.message['selection'])
        reply = dict(role='assistant', content=feedback.REPLY)
        feedback.verify_history(original + [user, reply], original, self.message)
        for rows in [[{}, user, reply], original + [user | dict(workspace_feedback=None), reply],
                     original + [user, reply | dict(extra='edited')], original + [user, reply | dict(extra='60')],
                     original + [user | dict(values=[[60, 120]]), reply]]:
            with self.assertRaises(ValueError):
                feedback.verify_history(rows, original, self.message)

    def test_history_label_accepts_wrapped_chinese_only_with_exact_counts(self):
        feedback.verify_label(['发送时引用的表格选区 · 1 个区域 · ', '4 个单元格'], True)
        feedback.verify_label(['Sheet selection at send time · Ranges: 1 · Cells: 4'], False)
        for parts in [['A1:B2'], ['发送时引用的表格选区 · 1 个区域 · 5 个单元格']]:
            with self.assertRaises(ValueError):
                feedback.verify_label(parts, True)
