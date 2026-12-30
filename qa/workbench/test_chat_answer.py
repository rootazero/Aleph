import unittest
from unittest.mock import Mock

import chat_answer as qa


class AnswerTest(unittest.TestCase):
    def exercise(self, version):
        turn = qa.Turn()
        messages = [dict(role='user', content=turn.marker)]
        turn.release.set()
        for complete in (False, False, True):
            key, tool, args = turn(messages, ['workspace_document'])
            self.assertEqual((tool, args), ('workspace_document', dict(action='present_answer', block=qa.block(complete))))
            messages.append(dict(role='user', content=[dict(type='tool_result', tool_use_id=key,
                                is_error=version == 1, content='unknown variant present_answer' if version == 1 else
                                ('{"revision":"2"}' if complete else '{"revision":"1"}'))]))
        self.assertIsNone(turn(messages, ['workspace_document']))
        turn.verify(version)
        return turn

    def test_receipts(self):
        for version in (1, 2):
            turn = self.exercise(version)
            with self.assertRaises(ValueError):
                turn.verify(3 - version)
            turn.receipts.pop()
            with self.assertRaises(ValueError):
                turn.verify(version)

    def test_duplicate_request_before_receipt(self):
        turn = qa.Turn()
        messages = [dict(role='user', content=turn.marker)]
        turn(messages, ['workspace_document'])
        with self.assertRaises(ValueError):
            turn(messages, ['workspace_document'])

    def test_history(self):
        for version in (1, 2):
            rows = [dict(role='user', content=qa.SAMPLE), dict(role='user', content='qa'),
                    dict(role='assistant', content=qa.MARKDOWN)]
            answer = dict(run_id='run', session_instance='s', revision='2', block=qa.block(True))
            if version == 2:
                rows[-1]['answer'] = answer
            qa.verify_history(rows, 'qa', version, 'run', 's')
            for bad in [[], rows[:2], rows + rows[1:], rows + [rows[-1]],
                        [rows[0] | dict(answer=answer), *rows[1:]],
                        [*rows[:2], rows[-1] | dict(content='')],
                        [*rows[:2], rows[-1] | dict(answer=answer | dict(run_id='old'))],
                        [*rows[:2], rows[-1] | dict(answer=answer | dict(block=qa.block(False)))]]:
                with self.assertRaises(ValueError):
                    qa.verify_history(bad, 'qa', version, 'run', 's')

    def test_web_send(self):
        frames = [dict(method='chat.send', params=dict(message='qa', session_key=qa.SESSION))]
        qa.verify_frames(frames, 'qa')
        for bad in [[], frames * 2, frames + [dict(method='workbench.apply')],
                    [dict(method='chat.send', params=dict(message='other'))]]:
            with self.assertRaises(ValueError):
                qa.verify_frames(bad, 'qa')

    def test_invalid_archive(self):
        for path in [qa.a.ROOT, qa.a.ROOT / 'target/qa/missing-answer-archive']:
            with self.assertRaises(ValueError):
                qa.release(path, False)

    def test_lost_focus_stops_input(self):
        panel, field = Mock(), Mock()
        field.evaluate.return_value = False
        with self.assertRaises(ValueError):
            qa.web_edit(panel, field, '2', '3')
        panel.page.keyboard.insert_text.assert_not_called()

    def test_stream_requires_exactly_two_distinct_snapshots(self):
        events = [dict(type='chat_answer', session_key=qa.SESSION, session_instance='s', run_id='run',
                       revision=str(i + 1), block=qa.block(bool(i))) for i in range(2)]
        qa.verify_stream(events, 2, 'run', 's')
        qa.verify_stream([], 1, 'run', 's')
        for invalid in [[], events[:1], events[::-1], events[:1] + events, [events[0], events[1] | dict(run_id='old')]]:
            with self.assertRaises(ValueError):
                qa.verify_stream(invalid, 2, 'run', 's')
        with self.assertRaises(ValueError):
            qa.verify_stream(events, 1, 'run', 's')

    def test_native_visible_result(self):
        rows = [dict(role='AXStaticText', name='Plain Markdown fixture ' + qa.FAKE)]
        qa.verify_native(rows, 1)
        complete = rows + [dict(role='Edit', name='Quantity')]
        complete.extend(dict(role='AXStaticText', name=name) for name in ('A', '60', 'B', '120', 'C', '90'))
        chart = dict(role='AXGroup', name='数值图', bounds=[10, 120, 300, 144])
        complete.append(chart)
        for label in ('数值图', 'Value chart'):
            qa.verify_native(complete[:-1] + [chart | dict(name=label)], 2)
        for invalid in [rows, complete[:-1], complete[:-2] + [dict(role='AXStaticText', name='60'), chart],
                        complete + [chart], complete + [dict(role='Edit', name='FakePrice')], complete[1:]]:
            with self.assertRaises(ValueError):
                qa.verify_native(invalid, 2)
        with self.assertRaises(ValueError):
            qa.verify_native(complete, 1)

    def test_web_chart_requires_answer_table_and_own_visible_canvas(self):
        for label, width in [('数值图', 240), ('Value chart', 834)]:
            rows = [dict(role='Edit', name='Quantity')]
            rows.extend(dict(role='Group', name=name) for name in (*qa.TABLE, label))
            page = Mock()
            chart, runs = Mock(), Mock()
            selectors = {f'[aria-label="{label}"]:visible': chart, 'span.nsh-run': runs}
            page.locator.side_effect = selectors.__getitem__
            runs.and_.return_value.count.return_value = 1
            chart.count.return_value = 1
            canvas = chart.locator.return_value
            canvas.count.return_value = 1
            canvas.bounding_box.return_value = chart.bounding_box.return_value = dict(x=30, y=230, width=width, height=144)
            self.assertEqual(qa.web_chart_bounds(page, rows), [30, 230, width, 144])
            chart.locator.assert_called_once_with('canvas:visible')
            for bad in [rows[:-1], rows[:2] + [dict(role='Group', name='40')] + rows[3:]]:
                with self.assertRaises(ValueError):
                    qa.web_chart_bounds(page, bad)
            for count in (0, 2):
                canvas.count.return_value = count
                with self.assertRaises(ValueError):
                    qa.web_chart_bounds(page, rows)
            canvas.count.return_value = 1
            canvas.bounding_box.return_value = dict(x=0, y=0, width=width, height=144)
            with self.assertRaises(ValueError):
                qa.web_chart_bounds(page, rows)

    def test_chart_pixels_require_visible_current_line(self):
        from PIL import Image, ImageDraw
        frame = Image.new('RGB', (340, 180), 'white')
        bounds = [20, 10, 300, 144]
        for points in ([], [(70, 82), (170, 82), (270, 82)], [(70, 24), (170, 140), (270, 82)]):
            stale = frame.copy()
            if points:
                ImageDraw.Draw(stale).line(points, fill='black', width=2)
            with self.assertRaises(ValueError):
                qa.verify_chart_pixels(stale, bounds)
        ImageDraw.Draw(frame).line([(70, 140), (170, 24), (270, 82)], fill='black', width=2)
        qa.verify_chart_pixels(frame, bounds)
        with self.assertRaises(ValueError):
            qa.verify_chart_pixels(frame, [-1, 10, 300, 144])

    def test_concurrent_duplicate_permanently_invalidates_turn(self):
        from concurrent.futures import ThreadPoolExecutor
        turn = qa.Turn()
        messages = [dict(role='user', content=turn.marker)]
        tools = ['workspace_document']
        key, _, _ = turn(messages, tools)
        def receipt(key, revision):
            return dict(role='user', content=[dict(type='tool_result', tool_use_id=key,
                                                  content='{"revision":"%s"}' % revision)])
        messages.append(receipt(key, 1))
        with ThreadPoolExecutor(1) as pool:
            pending = pool.submit(turn, messages, tools)
            try:
                self.assertTrue(turn.first.wait(2))
                with self.assertRaises(ValueError):
                    turn(messages, tools)
            finally:
                turn.release.set()
            key, _, _ = pending.result()
        messages.append(receipt(key, 1))
        with self.assertRaises(ValueError):
            turn(messages, tools)
        with self.assertRaises(ValueError):
            turn.verify(2)

    def test_wrong_failure_reason_and_duplicate_revision(self):
        for version, bad in [(1, 'permission denied'), (2, '{"revision":"2"}')]:
            turn = self.exercise(version)
            turn.receipts[1]['content'] = bad
            with self.assertRaises(ValueError):
                turn.verify(version)

    def test_gate_releases_after_first_receipt(self):
        from concurrent.futures import ThreadPoolExecutor
        turn = qa.Turn()
        messages = [dict(role='user', content=turn.marker)]
        tools = ['workspace_document']
        key, _, _ = turn(messages, tools)
        messages.append(dict(role='user', content=[dict(type='tool_result', tool_use_id=key, content='ok')]))
        with ThreadPoolExecutor(1) as pool:
            pending = pool.submit(turn, messages, tools)
            try:
                self.assertTrue(turn.first.wait(2))
                self.assertFalse(pending.done())
                self.assertEqual(turn.ids, [key])
            finally:
                turn.release.set()
            self.assertEqual(pending.result()[2]['block'], qa.block(False))
