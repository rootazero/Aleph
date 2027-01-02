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


EDIT = 'qa-a1-271e49ca1f404723b3ab0b0c17fd46e9'
IDS = ['answer_' + str(i) * 32 for i in range(3)]


def route(current):
    context = dict(current=current, attachments=[], previous_answer=None, previous_mode=None, previous_user=None)
    return dict(model='fixture', stream=True, max_tokens=128, tool_choice=dict(type='none'),
                messages=[dict(role='user', content='Context JSON: ' + json.dumps(context))])


def execution(count=3):
    messages = [dict(role='user', content='initial')]
    for i in range(count):
        part = dict(type='tool_use', name='workspace_document', id=IDS[i],
                    input=dict(action='present_answer', block=qa.block(i == 2)))
        messages.append(dict(role='assistant', content=[part]))
        messages.append(dict(role='user', content=[dict(type='tool_result', tool_use_id=IDS[i], content='ok')]))
    return dict(model='fixture', stream=True, tools=[dict(name='workspace_document', description='edited')],
                messages=messages)


def tools(watermark):
    return [dict(source_seq=i, tool_call=dict(observed_through=watermark, id=i)) for i in range(1, 7)]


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
                    ops=[dict(op='set_cell', row_id='r1', column_id='name', text=EDIT)])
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
        external = ValueError('pairing ticket')
        external._sheet_reopen_stage = 'untrusted body'
        self.assertEqual(feedback.safe_error(external), 'ValueError')
        with self.assertRaises(ValueError) as caught:
            feedback.require(False, '选区草稿不符')
        self.assertEqual(feedback.safe_error(caught.exception), '选区草稿不符')

    def test_reopen_reports_stage_and_original_error_type_only(self):
        stages = ['重开前检查', '重载页面', '重载后检查', '打开样本', '等待历史', '核对选区', '采集重开结果']
        for index, stage in enumerate(stages):
            with self.subTest(stage=stage), patch.object(qa, 'open_sample') as sample:
                panel, wait_for, reference, capture = Mock(), Mock(), Mock(), Mock()
                failure = RuntimeError('secret message and session id')
                steps = [panel.check, panel.page.reload, panel.check, sample, wait_for, reference, capture]
                step = steps[index]
                step.side_effect = [None] * steps[:index].count(step) + [failure]
                with self.assertRaises(RuntimeError) as caught:
                    qa.reopen_sheet(panel, False, Mock(), wait_for, reference, capture)
                self.assertIs(caught.exception, failure)
                self.assertEqual(feedback.safe_error(failure), f'{stage} RuntimeError')

    def test_reopen_web_client_keeps_only_trusted_stage_and_error_type(self):
        from unittest.mock import MagicMock
        class BrowserError(Exception):
            pass

        api = MagicMock(Error=BrowserError)
        driver = api.sync_playwright.return_value.__enter__.return_value
        context = driver.chromium.launch_persistent_context.return_value
        page = context.pages[0]
        page.goto.side_effect = lambda url: page.on.call_args.args[1](Mock(status=204, url=url + '/v1/session'))
        panel = Mock(pid=1, created_filetime=2, page=page)
        with patch.dict('sys.modules', {'playwright.sync_api': api}), patch.object(qa.a.sys, 'platform', 'darwin'), \
                patch.object(qa.a.sp, 'check_output', return_value='spki'), patch.object(qa.a, 'WebPanel', return_value=panel), \
                patch.object(qa.a, 'position_chrome'), patch.object(qa.a, 'web_profile'), patch.object(qa.a, 'save'), \
                patch('nsh_s2_shell.run.pairing_ticket', return_value='private input'), \
                patch.object(qa, 'open_sample', side_effect=BrowserError('secret message and private input')), \
                self.assertRaises(Exception) as caught:
            with qa.a.web_client(None, None, Path(), {}, 1234, Path(), {'conditions': {}}, 'composition',
                                 diagnostics=False) as client:
                qa.reopen_sheet(client, False, Mock(), Mock(), Mock(), Mock())
        self.assertEqual(feedback.safe_error(caught.exception), '打开样本 BrowserError')
        self.assertNotIn('private input', str(caught.exception))
        context.close.assert_called_once()

    def test_reopen_propagates_cancellation(self):
        from asyncio import CancelledError
        panel = Mock()
        panel.page.reload.side_effect = CancelledError()
        with self.assertRaises(CancelledError) as caught:
            qa.reopen_sheet(panel, False, Mock(), Mock(), Mock(), Mock())
        self.assertFalse(hasattr(caught.exception, '_sheet_reopen_stage'))

    def test_blur_before_action_stops_without_click(self):
        panel = Mock()
        panel.check.side_effect = RuntimeError('blur')
        answer = dict(answer=dict(session_instance='i', run_id='r', revision='2'), source_seq=24)
        with self.assertRaisesRegex(RuntimeError, 'blur'):
            qa.sheet_round_trip(panel, Mock(), qa.Turn(sheet=True), False, [answer], Mock(), Mock(), Mock())
        panel.click_locator.assert_not_called()

    def test_fixture_associates_disclosure_with_single_streaming_followup(self):
        turn = qa.Turn(sheet=True)
        text = feedback.PREFIX + json.dumps([dict(source=self.item, values=[[EDIT, '60'], ['B', '120']])])
        body = execution()
        body['messages'].extend([dict(role='user', content=turn.follow), dict(role='user', content=text)])
        decision = route(turn.follow)
        self.assertEqual(turn.reply(decision).lower(), 'chat')
        self.assertEqual(turn.reply(body), feedback.REPLY)
        feedback.verify_provider(turn.disclosures, self.item, turn.follow, IDS)
        for change in [dict(tools=body['tools']), dict(max_tokens=129), dict(tool_choice=None), dict(stream=False),
                       dict(model='other'), dict(extra=text), dict(extra=EDIT), dict(extra={'C': 90}),
                       dict(messages=route('other')['messages']), dict(messages=decision['messages'] * 2)]:
            with self.assertRaises(ValueError):
                feedback.verify_provider([decision | change, body], self.item, turn.follow, IDS)
        for calls in [[body], [decision]*2 + [body], [body, decision], [decision, body, body]]:
            with self.assertRaises(ValueError):
                feedback.verify_provider(calls, self.item, turn.follow, IDS)

    def test_initial_requests_require_ordered_tool_prefixes(self):
        calls = [route('initial')] + [execution(i) for i in range(4)]
        feedback.verify_initial(calls, 'initial', IDS)
        for bad in [calls[1:], calls + calls[-1:], calls[:2] + [execution(2)] + calls[3:],
                    [route('follow')] + calls[1:], calls[:-1] + [execution() | dict(extra=EDIT)]]:
            with self.assertRaises(ValueError):
                feedback.verify_initial(bad, 'initial', IDS)

    def test_scope_is_limited_to_owned_unscoped_sample(self):
        with TemporaryDirectory() as temp:
            root = Path(temp)
            path = root / 'profile/data/sessions' / qa.SESSION / 'metadata.json'
            path.parent.mkdir(parents=True)
            meta = dict(key=qa.SESSION, owner_user_id='u-owner', topic='sample')
            for change in [dict(key='other'), dict(owner_user_id='other'), dict(scope_id='group')]:
                qa.a.save(path, meta | change)
                with self.assertRaises(ValueError):
                    qa.scope_sheet_sample(root)
                self.assertEqual(qa.a.read(path), meta | change)
            qa.a.save(path, meta)
            qa.scope_sheet_sample(root)
            self.assertEqual(qa.a.read(path), meta | dict(scope_id='personal:u-owner'))

    def test_tool_watermark_is_shared_monotonic_and_covers_visible_events(self):
        tail = [dict(role='user', content='follow', workspace_feedback=self.message['selection']),
                dict(role='assistant', content=feedback.REPLY, source_seq=32)]
        feedback.verify_history(tools(33) + tail, tools(26), self.message)
        for old, new in [(tools(34), tools(33)), (tools(26), tools(31)), (tools(26), tools(33)[:-1]),
                         ([], [])] + [(tools(26), tools(v)) for v in [True, -1, 0, 2**64, 33.0, None]]:
            with self.assertRaises(ValueError):
                feedback.verify_history(new + tail, old, self.message)
        for field in [dict(id=9), dict(observed_through=34)]:
            new = tools(33)
            new[0]['tool_call'].update(field)
            with self.assertRaises(ValueError):
                feedback.verify_history(new + tail, tools(26), self.message)

    def test_frames_require_same_resource_two_writes_unique_send_and_history_read(self):
        def check(frames, changes):
            feedback.verify_frames(frames, changes, self.message, self.source)
        check(self.frames, self.changes)
        for index, patch in [(1, dict(factor=2)), (2, dict(session_instance='other')),
                             (3, dict(idempotency_key='first')), (3, dict(idempotency_key=' ')),
                             (3, dict(values=[EDIT])), (3, dict(expected_revision={'values': [60]})),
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

    def test_extra_data_decodes_escaped_history_in_strings_and_keys(self):
        for complete in (False, True):
            for data in (qa.block(complete), dict(action='present_answer', block=qa.block(complete))):
                history = 'history: ' + json.dumps(data)
                quoted = json.dumps(history).replace(r'\"', r'\u0022')
                escaped = quoted.replace('{', r'\u007b').replace('}', r'\u007d')
                for text in (quoted, escaped):
                    self.assertEqual(json.loads(text), history)
                    for extra in (text, 'note: "edited" ' + text, json.dumps(text),
                                  {text: None}, json.dumps([{text: None}])):
                        with self.subTest(complete=complete, extra=extra), self.assertRaises(feedback.CheckFailed):
                            feedback.check_extra_data(extra)
        duplicate = r'"history: \u007b\u0022x\u0022:1,\u0022x\u0022:2\u007d"'
        with self.assertRaisesRegex(feedback.CheckFailed, '字段重复'):
            feedback.check_extra_data(duplicate)

    def test_extra_data_checks_raw_containers_inside_quoted_prose(self):
        with self.subTest(kind='duplicate'), self.assertRaisesRegex(feedback.CheckFailed, '字段重复'):
            feedback.check_extra_data('"history: {"x":1,"x":2}"')
        for complete in (False, True):
            with self.subTest(complete=complete), self.assertRaisesRegex(feedback.CheckFailed, '重复的原始回答块'):
                feedback.check_extra_data('"history: ' + json.dumps(qa.block(complete)) + '"')
        with self.assertRaisesRegex(feedback.CheckFailed, '额外表格行'):
            feedback.check_extra_data('"history: [1, "C", 90]"')

    def test_extra_data_keeps_open_delimiters_in_adjacent_strings(self):
        for text in ('"history: {" "edited"' * 130, '"history: [""edited"' * 130,
                     '"history: {" ": edited"' * 130, '"history: [" ",edited"' * 130,
                     '"history: {" ",edited"' * 130, '"history: [" ": edited"' * 130,
                     '"history: {" "edited"' * 130 + ' {"description":"edited"}'):
            with self.subTest(length=len(text)):
                feedback.check_extra_data(text)
        with self.assertRaisesRegex(feedback.CheckFailed, '字段重复'):
            feedback.check_extra_data('"history: {" "edited"' * 130 + '"history: {"x":1,"x":2}"')

        with self.assertRaisesRegex(feedback.CheckFailed, '字段重复'):
            feedback.check_extra_data(r'"history: {"a\"b" :1,"a\"b":2}"')

    def test_extra_data_keeps_adjacent_descriptions_before_independent_containers(self):
        for opening, descriptions, suffix in (
                ('{', (': edited', ': true', ': 123', ': null', ': false, edited'), ' {}'),
                ('[', (',edited', ',123', ',true', '] edited'), ' []')):
            for description in descriptions:
                for prefix, separator in (('history: ', ' '), ('', ''), ('备注 ', '\n')):
                    pair = json.dumps(prefix + opening, ensure_ascii=False) + separator + json.dumps(description)
                    with self.subTest(pair=pair):
                        feedback.check_extra_data(pair * 130 + suffix)
        feedback.check_extra_data('"history: {" "edited"' * 1024 + ' {}')
        feedback.check_extra_data('"history: {" "edited"' * 1300)
        with self.assertRaisesRegex(feedback.CheckFailed, '字段重复'):
            feedback.check_extra_data('"history: {" ": edited"' * 130 + ' {"x":1,"x":2}')

    def test_extra_data_decodes_across_window_boundaries(self):
        for size in (32, 256, 1024):
            for token in ('true', 'false', 'null', '1.2e-3', r'"\u0061"', '"' + 'x' * 2048 + '"'):
                for offset in range(1, 7):
                    text = '{"x":'.ljust(size - offset) + token + ',"x":0}'
                    with self.subTest(size=size, token=token[:10], offset=offset), self.assertRaisesRegex(
                            feedback.CheckFailed, '字段重复'):
                        feedback.check_extra_data('note: ' + text)

    def test_extra_data_decodes_long_numbers_across_window_boundaries(self):
        zeros = '0' * 9000
        for number in ('-1' + zeros + 'e-9000', '1' + zeros + '.0e-9000', '1' + zeros,
                       '1' + '0' * 16384 + 'e-16384'):
            feedback.check_extra_data('note: [' + number + ']')
            with self.assertRaisesRegex(feedback.CheckFailed, '字段重复'):
                feedback.check_extra_data('{"n":' + number + ',"n":0}')
            with self.assertRaisesRegex(feedback.CheckFailed, '原始回答块'):
                feedback.check_extra_data('[' + number + ',' + json.dumps(feedback.block(True)) + ']')
        for label, count in (('A', 60), ('B', 120), ('C', 90), ('A', 20), ('B', 40), ('C', 30)):
            for number in (str(count), str(count) + zeros + 'e-9000'):
                with self.subTest(label=label, count=count, length=len(number)), self.assertRaisesRegex(
                        feedback.CheckFailed, '额外表格行'):
                    feedback.check_extra_data(f'["{label}",{number}]')

    def test_extra_data_counts_error_prefix_work_without_charging_valid_strings(self):
        feedback.check_extra_data('"edited""history: data"' * 2048)
        feedback.check_extra_data('"history: {draft}" "edited"' * 1024)
        for count in (512, 1024, 2048, 4096):
            with self.subTest(count=count), self.assertRaisesRegex(feedback.CheckFailed, '次数过多'):
                feedback.check_extra_data(r'"\q' * count)

    def test_extra_data_keeps_benign_strings_separate_and_bounds_decoding(self):
        for text in ('"history: data"', 'history: ""', '"a" "b"', '"edited""history: {draft}"',
                     json.dumps(json.dumps({'description': 'This tool edited the selection'}))):
            feedback.check_extra_data(text)
        for text in ('"ok" ' * 4097, '[' * 128 + ' ' * 100000 + '?'):
            with self.assertRaisesRegex(feedback.CheckFailed, '次数过多'):
                feedback.check_extra_data(text)
        with self.assertRaisesRegex(feedback.CheckFailed, '嵌套过深'):
            feedback.check_extra_data('[' * 65 + '0' + ']' * 65)

    def test_provider_only_receives_one_selected_rectangle(self):
        values = [[EDIT, '60'], ['B', '120']]
        def payload(grid):
            return feedback.PREFIX + json.dumps([dict(source=self.item, values=grid)])
        def request(text):
            body = execution()
            body['messages'].extend([dict(role='user', content='follow'),
                                     dict(role='user', content=[dict(type='text', text=text)])])
            return body

        def check(calls):
            feedback.verify_provider([route('follow'), *calls], self.item, 'follow', IDS)

        text = payload(values)
        body = request(text)
        check([body])
        nested = dict(rows=[dict(cells=[dict(text='C'), dict(text='90')])])
        for extra in ['C', 90, dict(label='C'), dict(value=90), 'C and 90']:
            check([body | dict(extra=extra)])
        for complete in (False, True):
            raw = json.dumps(dict(action='present_answer', block=qa.block(complete)))
            duplicate = '{"input":' + raw + ',"input":null}'
            for extra in [raw, '"history" ' + raw, 'history: ' + raw, 'history: ' + json.dumps(raw),
                          json.dumps('history: ' + raw), duplicate, json.dumps(duplicate), json.dumps(dict(history=[json.loads(raw)]))]:
                with self.subTest(extra=extra), self.assertRaises(feedback.CheckFailed):
                    check([body | dict(extra=extra)])
        for text_only in ['history: {draft}', 'history: ' + json.dumps(json.dumps({'action': 'present_answer'})),
                          json.dumps({'block': {'complete': False}})]:
            check([body | dict(extra=text_only)])
        isolated = deepcopy(body)
        isolated['messages'][5]['extra'] = 90
        isolated['messages'][5]['content'].append(dict(type='text', text='90'))
        check([isolated])
        for extra in [dict(rows=[['A', 20], ['B', 40], ['C', 30]]), 'row: ' + json.dumps(json.dumps({'C': 90})),
                      qa.block(True), dict(action='present_answer', block=qa.block(False)), nested, {'C': 90}, {'B': {'value': 120}}, ['A', dict(value=60)],
                      'row: ' + json.dumps(nested), json.dumps({'C': 90}),
                      dict(rows=[nested, nested]), [dict(text='C'), dict(value=90.0)],
                      [dict(text='C'), dict(text='90')], {'cells': ['C', '90']},
                      json.dumps(dict(data=json.dumps(nested))), json.dumps(json.dumps(nested)),
                      '{"C": 90, "C": 30}', '[' * 1000 + ']' * 1000]:
            with self.subTest(extra=extra), self.assertRaises(ValueError):
                check([body | dict(extra=extra)])
        for change in ['role', 'id', 'type', 'name', 'action', 'block', 'copy', 'extra', 'duplicate', 'order']:
            bad = deepcopy(body)
            messages = bad['messages']
            part = messages[1]['content'][0]
            if change == 'role':
                messages[1]['role'] = 'user'
            elif change in ('id', 'type', 'name'):
                part[change] = 'other'
            elif change == 'action':
                part['input']['action'] = 'other'
            elif change == 'block':
                part['input']['block']['complete'] = 0
            elif change == 'copy':
                messages[5]['extra'] = qa.block(True)
            elif change == 'extra':
                part['input']['extra'] = qa.block(False)
            elif change == 'duplicate':
                messages.append(messages[1])
            else:
                messages[1], messages[3] = messages[3], messages[1]
            with self.subTest(change=change), self.assertRaises(ValueError):
                check([bad])
        duplicate = text.replace('"values":', '"values": [["C", 90]], "values":')
        with self.assertRaises(ValueError):
            check([request(duplicate)])
        split = deepcopy(body)
        split['messages'][-1]['content'].extend(dict(type='text', text=v) for v in ('C', '90'))
        with self.assertRaises(ValueError):
            check([split])
        for calls in [[], [body, body], [request(text + text)], [request(payload(values + [['C', '90']]))],
                      [body | dict(system=EDIT)], [body | dict(system='[["B","120"]]')], [request(text + '\n[["C","90"]]')],
                      [body | dict(extra={'data': [['C', 90]]})], [body | dict(extra={'value': '90', 'name': 'C'})],
                      [body | dict(system='data: {"name": "C", "value": 90}')], [body | dict(system='[["C","90"]]')],
                      [body | dict(stream=False)], [body | dict(messages=[dict(role='user', content='follow'),
                                                               dict(role='assistant', content=text)])], [body | dict(messages=[], extra=text)]]:
            with self.assertRaises(ValueError):
                check(calls)
        turn = qa.Turn(sheet=True)
        turn.reply(dict(stream=True, messages=[dict(role='user', content=turn.follow + text)]))
        turn.reply(dict(stream=False, messages=[dict(role='user', content='[["C","90"]]')]))
        self.assertEqual(len(turn.disclosures), 2)
        with self.assertRaises(ValueError):
            feedback.verify_provider(turn.disclosures, self.item, turn.follow, IDS)

    def test_web_history_needs_success_on_reopened_socket_with_actual_rows(self):
        rows = [dict(tool_call=dict(observed_through=33)),
                dict(role='user', content='follow', workspace_feedback=self.message['selection']),
                dict(role='assistant', content=feedback.REPLY)]
        raw = rows
        rows = [row | dict(message_id=str(i)) for i, row in enumerate(raw)]
        params = dict(session_key=qa.SESSION, limit=200, scrollback={}, context_progress=True, run_observation={})
        request = dict(jsonrpc='2.0', id=7, method='chat.history', params=params)
        response = dict(jsonrpc='2.0', id=7, result=dict(messages=rows))
        for reply in [None, response | dict(result=dict(messages=raw)),
                      response | dict(result=dict(messages=[rows[0] | dict(tool_call=dict(observed_through=33.0)), *rows[1:]])),
                      response | dict(result=dict(messages=[rows[0], rows[1] | dict(message_id='other'), rows[2]])),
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
            self.assertEqual(evidence.matched, reply is response)

    def test_final_report_omits_untrusted_notifications_and_receipts(self):
        def fail(args, folder, run):
            payload = dict(ticket='SENSITIVE_SENTINEL')
            run.update(changes=[payload], events=[payload], receipts=[payload])
            raise ValueError('SENSITIVE_SENTINEL')
        with TemporaryDirectory() as temp, patch.object(qa, 'QA', Path(temp).resolve()), \
                patch.object(qa, 'exercise', side_effect=fail) as exercise, \
                patch('sys.platform', 'darwin'), patch('sys.argv', ['chat_answer.py', '--archive', '.', '--host', 'web',
                                                                   '--version', '2', '--sheet-feedback']):
            with patch('builtins.print'), self.assertRaises(RuntimeError):
                qa.main()
            exercise.assert_called_once()
            report, = Path(temp).rglob('report.json')
            self.assertNotIn('SENSITIVE_SENTINEL', report.read_text())
            self.assertFalse(json.loads(report.read_text())['passed'])

    def test_sheet_feedback_rejects_redirected_output_directory(self):
        with TemporaryDirectory() as temp, patch.object(qa, 'QA', Path(temp).resolve()), \
                patch.object(qa, 'exercise') as exercise, patch('sys.platform', 'darwin'), \
                patch('sys.argv', ['chat_answer.py', '--archive', '.', '--host', 'web',
                                   '--version', '2', '--sheet-feedback']):
            target = qa.QA / 'redirected'
            target.mkdir()
            (qa.QA / 'm2').symlink_to(target, target_is_directory=True)
            with self.assertRaisesRegex(feedback.CheckFailed, '输出目录不得重定向'):
                qa.main()
            exercise.assert_not_called()
            self.assertEqual(list(target.iterdir()), [])

    def test_history_requires_original_answer_selection_and_no_values(self):
        original = tools(26) + [dict(role='assistant', content=qa.MARKDOWN, answer=dict(revision='2'))]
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
                     original + [user, reply | dict(extra=EDIT)], original + [user, reply | dict(extra='60')],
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
