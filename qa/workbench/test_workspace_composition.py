import contextlib
import io
import subprocess
import unittest
from pathlib import Path
from unittest.mock import Mock, call, patch

import workspace_composition as ime
from test_adaptive import temporary


class WorkspaceComposition(unittest.TestCase):
    def test_open_sample_from_dashboard_or_existing_sessions(self):
        for zh, path in [
            (False, ['More', 'More: Chat', 'Back to sessions']),
            (True, ['更多', '更多：对话', '返回会话列表']),
            (True, ['更多', '更多：聊天', '返回会话列表']),
            (False, ['Chat tools and pages', 'More: Sessions']),
            (True, ['聊天工具与页面', '更多：会话']),
            (False, ['Open sessions']), (True, ['会话']), (False, []), (True, []),
        ]:
            with self.subTest(path=path, zh=zh):
                panel = ime.adaptive.WebPanel.__new__(ime.adaptive.WebPanel)
                panel.page, panel.check, panel.locate = Mock(), Mock(), Mock()
                steps = path + [('打开聊天 ' if zh else 'Open chat ') + '工作空间样本']
                def button(role, *, name, exact=False):
                    self.assertEqual(role, 'button')
                    locator = Mock()
                    locator.first = locator
                    locator.is_visible.side_effect = lambda: (name == steps[0] if exact else bool(name.search(steps[0])))
                    return locator
                def click(locator):
                    self.assertTrue(locator.is_visible(), steps[0])
                    steps.pop(0)
                panel.page.get_by_role.side_effect = button
                panel.click_locator = click
                ime.open_sample(panel, zh)
                self.assertEqual(steps, [])
                panel.locate.assert_called_once_with('固定工作空间内容')

    def test_old_cli_and_mac_matrix(self):
        old = ime.arguments(['before', '390'])
        self.assertEqual((old.stage, old.width, old.branch, old.native_ime), ('before', 390, 'both', False))
        mac = ime.arguments(['m0/release', '1320', '--locale', 'zh-Hans', '--branch', 'cancel', '--native-ime'])
        self.assertEqual((mac.locale, mac.branch, mac.native_ime), ('zh-Hans', 'cancel', True))

    def test_native_ime_and_observer_share_swift_target_and_cache(self):
        mac = ime.adaptive.mac
        with temporary() as tmp, patch.object(ime.sys, 'platform', 'darwin'), \
                patch.object(ime.sys, 'argv', ['tool', 'before', '390', '--native-ime']), \
                patch.object(ime.adaptive, 'ROOT', Path(tmp)), patch.object(mac, 'HERE', Path(tmp) / 'qa/workbench'), \
                patch.object(mac.platform, 'machine', return_value='arm64'), \
                patch.object(subprocess, 'run', side_effect=RuntimeError('compile')) as compile_call, \
                contextlib.redirect_stdout(io.StringIO()):
            with patch.object(mac.tempfile, 'TemporaryDirectory') as directory:
                directory.return_value.name = tmp
                with self.assertRaisesRegex(RuntimeError, 'compile'):
                    mac.probe.__wrapped__()
            with self.assertRaisesRegex(RuntimeError, 'compile'):
                ime.main()
            for invocation in compile_call.call_args_list:
                args = invocation.args[0]
                self.assertIn('-target', args)
                self.assertEqual(args[args.index('-target') + 1], 'arm64-apple-macos14')
                self.assertEqual(args[args.index('-module-cache-path') + 1], Path(tmp) / 'target/qa/adaptive-swift-cache')

    def test_windows_still_uses_original_package_core_and_check(self):
        with temporary() as tmp, patch.object(ime.sys, 'platform', 'win32'), \
                patch.object(ime.sys, 'argv', ['tool', 'after', '1320']), \
                patch.object(ime.adaptive, 'ROOT', Path(tmp)), patch.object(ime, 'paired_panel') as paired, \
                patch.object(ime, 'check') as check, contextlib.redirect_stdout(io.StringIO()):
            ime.main()
            qa = Path(tmp) / 'target/qa'
            self.assertEqual(paired.call_args.args[:2], (qa / 'after/web', qa / 'before/windows'))
            check.assert_called_once_with(paired.return_value.__enter__.return_value, 1320)

    def cdp_panel(self, tmp, expected, before_finish=None):
        panel, record = Mock(), {}
        panel.folder = Path(tmp)
        page = panel.page
        control = page.get_by_role.return_value
        control.is_visible.return_value = False
        control.input_value.return_value = expected
        field = control.element_handle.return_value
        toggle = page.get_by_test_id.return_value
        toggle.is_visible.return_value = False
        hint = page.get_by_text.return_value
        hint.is_visible.return_value = False
        hint.evaluate.return_value = {'lines': [[10, 10, 20, 18]], 'clip': [0, 0, 390, 844]}
        for locator in (control, field, toggle):
            locator.bounding_box.return_value = dict(x=10, y=60, width=100, height=30)
        active = dict(focused=True, draft='草nihao容', selection=[6, 6],
                      events=['compositionstart', 'compositionupdate'])
        final = dict(focused=True, draft=expected, events=active['events'] + ['compositionend'])

        def evaluate(*_):
            if not panel.capture_session.send.called:
                return {'focused': True, 'events': []}
            if panel.capture_session.send.call_count == 2:
                return final
            return active | (before_finish or {}) if panel.screen.called else active

        field.evaluate.side_effect = evaluate
        return panel, record

    def test_no_initial_cdp_input_after_blur_and_refocus(self):
        with temporary() as tmp:
            panel, record = self.cdp_panel(tmp, '草容')
            field = panel.page.get_by_role.return_value.element_handle.return_value
            field.evaluate.side_effect = [None, {'focused': True, 'events': ['blur']}]
            with self.assertRaisesRegex(RuntimeError, '失焦'):
                ime.exercise(panel, ime.arguments(['archive', '390']), 'cancel', Mock(), record, None)
            panel.capture_session.send.assert_not_called()

    def test_trace_reused_node_counts_each_event_once_per_branch(self):
        with temporary() as tmp:
            panel, record = self.cdp_panel(tmp, '草你好容')
            ime.exercise(panel, ime.arguments(['archive', '390']), 'commit', Mock(), record, None)
            field = panel.page.get_by_role.return_value.element_handle.return_value
            setup = field.evaluate.call_args_list[0].args[0]
            subprocess.run(['node', '-e', f'''
                const assert = require('node:assert/strict');
                const field = new EventTarget();
                field.setSelectionRange = () => {{}};
                const setup = {setup};
                const events = ['compositionstart','compositionupdate','compositionend','blur'];
                for (let i=0; i<2; i++) {{
                    setup(field, 3);
                    for (const name of events) field.dispatchEvent(new Event(name));
                    assert.deepEqual(field.trace, events);
                }}
            '''], check=True)

    def test_no_final_cdp_input_after_focus_loss_or_composition_end(self):
        for branch in ('commit', 'cancel'):
            for change in ({'focused': False}, {'events': ['compositionstart', 'compositionupdate', 'blur']},
                           {'events': ['compositionstart', 'compositionupdate', 'compositionend']}):
                with self.subTest(branch=branch, change=change), temporary() as tmp:
                    panel, record = self.cdp_panel(tmp, '草容', change)
                    with self.assertRaises(RuntimeError):
                        ime.exercise(panel, ime.arguments(['archive', '390']), branch, Mock(), record, None)
                    self.assertEqual(panel.capture_session.send.call_count, 1)

    def test_hint_must_be_hidden_before_click(self):
        with temporary() as tmp:
            panel, record = self.cdp_panel(tmp, '草容')
            panel.page.get_by_text.return_value.is_visible.return_value = True
            with self.assertRaisesRegex(RuntimeError, '点击前'):
                ime.exercise(panel, ime.arguments(['archive', '390']), 'cancel', Mock(), record, None)
            panel.click.assert_not_called()
            self.assertTrue(record['hint_visible_before_click'])

    def test_cdp_both_endings_and_return_to_draft(self):
        for branch, expected in [('commit', '草你好容'), ('cancel', '草容')]:
            with self.subTest(branch=branch), temporary() as tmp:
                panel, record = self.cdp_panel(tmp, expected)
                ime.exercise(panel, ime.arguments(['archive', '390']), branch, Mock(), record, None)
                finish = (call('Input.insertText', {'text': '你好'}) if branch == 'commit' else
                          call('Input.imeSetComposition', {'text': '', 'selectionStart': 0, 'selectionEnd': 0}))
                self.assertEqual(panel.capture_session.send.call_args_list, [
                    call('Input.imeSetComposition', {'text': 'nihao', 'selectionStart': 5, 'selectionEnd': 5}), finish])
                self.assertFalse(record['hint_visible_before_click'])
                self.assertEqual(record['returned'], expected)
                self.assertEqual(record['overlaps'], [])

    def test_text_fragments_hide_neither_model_nor_draft(self):
        lines = [[20, 100, 200, 18], [20, 118, 80, 18]]
        controls = {'model': [220, 100, 24, 18], 'draft': [102, 118, 240, 50], 'workspace': [330, 40, 36, 36]}
        self.assertEqual(ime.overlaps(lines, controls), [])
        controls['model'][0] -= 1
        controls['draft'][0] = 90
        controls['workspace'][1] = 102
        controls['workspace'][0] = 21
        self.assertEqual(ime.overlaps(lines, controls), ['model', 'draft', 'workspace'])

    def test_reject_missing_or_clipped_hint(self):
        for lines in ([], [[0, 1, 0, 4]], [[0, 3, 41, 10]], [[1, 8, 2, 15]]):
            with self.assertRaises(RuntimeError):
                ime.validate_hint(lines, [0, 0, 40, 20])

    def test_only_known_input_sources(self):
        self.assertEqual(ime.keys('com.apple.inputmethod.SCIM.Shuangpin'), [45, 34, 4, 8])
        self.assertEqual(ime.keys('com.apple.inputmethod.SCIM.ITABC'), [45, 34, 4, 0, 31])
        with self.assertRaises(RuntimeError):
            ime.keys('com.apple.keylayout.ABC')

    def test_no_key_after_focus_loss(self):
        panel, state = Mock(), Mock()
        panel.check.side_effect = RuntimeError('blur')
        with patch('workspace_composition.subprocess.run') as run, self.assertRaisesRegex(RuntimeError, 'blur'):
            ime.native_key(panel, state, {}, 'helper', 'com.apple.inputmethod.SCIM.Shuangpin', 49)
        run.assert_not_called()

    def test_mixed_release_stops_before_server_or_browser(self):
        with temporary() as tmp, patch.object(ime.sys, 'platform', 'darwin'), \
                patch.object(ime.adaptive, 'resolve', return_value='abc'), \
                patch.object(ime.adaptive, 'archive', return_value=Path(tmp) / 'source'), \
                patch.object(ime.adaptive, 'mac_build', side_effect=ValueError('mixed release')) as build, \
                patch.object(ime.subprocess, 'Popen') as start:
            archive = Path(tmp)
            (archive / 'source').mkdir()
            (archive / 'archive.commit').write_text('abc')
            with self.assertRaisesRegex(ValueError, 'mixed release'):
                with ime.paired_panel(archive, None, archive, run={}):
                    self.fail('unexpected launch')
            build.assert_called_once_with(archive / 'source', 'abc', archive / 'source' / ime.adaptive.WEB_DIR)
            start.assert_not_called()

    def native_sequence(self, source, branch, change=None, *, late_change=None, checks=None):
        expected = '草你好容' if branch == 'commit' else '草容'
        with temporary() as tmp, patch.object(ime.subprocess, 'check_output', return_value=source), \
                patch.object(ime.subprocess, 'run', return_value=Mock(returncode=0)) as key:
            panel, record = self.cdp_panel(tmp, expected)
            field = panel.page.get_by_role.return_value.element_handle.return_value
            changed = False

            def check():
                nonlocal changed
                if late_change and panel.check.call_count == late_change[0]:
                    changed = True

            panel.check.side_effect = check
            if checks is not None:
                def post(*args, **kwargs):
                    checks.append(panel.check.call_count)
                    return Mock(returncode=0)
                key.side_effect = post
            drafts = ['', 'n', 'ni', 'ni h'] + (['ni hc'] if source.endswith('Shuangpin') else ['ni ha', 'ni hao'])
            def evaluate(*_):
                step = key.call_count
                done = step == len(drafts)
                events = ['compositionstart'] + ['compositionupdate'] * min(step, len(drafts)-1) if step else []
                state = dict(focused=True, events=events + (['compositionend'] if done else []),
                             draft=expected if done else '草' + drafts[step] + '容', selection=[1, 1],
                             keys=['keydown', 'keyup'] * step)
                if change and (step, panel.screen.called) == change[:2]:
                    state.update(change[2])
                if changed:
                    for name, value in late_change[1].items():
                        state[name] = state[name] + value if name in ('events', 'keys') else value
                return state
            field.evaluate.side_effect = evaluate
            args = ime.arguments(['archive', '390', '--native-ime'])
            with self.assertRaises(RuntimeError) if change or late_change else contextlib.nullcontext():
                ime.exercise(panel, args, branch, Mock(), record, 'helper')
            panel.capture_session.send.assert_not_called()
            return [int(c.args[0][-1]) for c in key.call_args_list], record

    def test_native_trace_checks_codes_and_redacts_unexpected_keys_on_reuse(self):
        subprocess.run(['node', '-e', f"""
            const assert = require('node:assert/strict');
            const listeners = {{keydown: [], keyup: []}};
            const field = {{addEventListener: (type, fn) => listeners[type].push(fn)}};
            const setup = {ime.NATIVE_TRACE};
            const emit = (type, code, repeat=false) => listeners[type].forEach(fn =>
                fn({{type, code, repeat, isTrusted: true}}));
            for (const finish of ['Space', 'Escape']) {{
                setup(field, ['KeyN', finish]);
                for (const code of ['KeyN', finish]) {{
                    emit('keydown', code);
                    emit('keyup', code);
                }}
                assert.deepEqual(field.keys, ['keydown','keyup','keydown','keyup']);
                emit('keydown', 'private');
                assert.equal(field.keys.at(-1), 'unexpected');
            }}
            setup(field, ['Space']);
            emit('keydown', 'Escape');
            emit('keyup', 'Space', true);
            assert.deepEqual(field.keys, ['unexpected','unexpected']);
        """], check=True)

    def test_native_sequence_both_sources_and_endings(self):
        for layout, codes in [('Shuangpin', [45, 34, 4, 8]), ('ITABC', [45, 34, 4, 0, 31])]:
            for branch, finish in [('commit', 49), ('cancel', 53)]:
                with self.subTest(layout=layout, branch=branch):
                    sent, record = self.native_sequence('com.apple.inputmethod.SCIM.' + layout, branch)
                    self.assertEqual(sent, codes + [finish])
                    self.assertEqual(len(record['steps']), len(sent))

    def test_native_stops_on_last_panel_check_change(self):
        source = 'com.apple.inputmethod.SCIM.Shuangpin'
        for branch in ('commit', 'cancel'):
            # Locate the last foreground check for each post without hard-coding check counts.
            checks = []
            codes, _ = self.native_sequence(source, branch, checks=checks)
            for index in (0, 1, len(codes) - 1):
                for change in (dict(keys=['unexpected', 'keyup']), dict(events=['blur']),
                               dict(events=['compositionupdate']), dict(draft='草private容'),
                               dict(selection=[0, 0]), dict(focused=False)):
                    with self.subTest(branch=branch, index=index, change=change):
                        sent, record = self.native_sequence(source, branch, late_change=(checks[index], change))
                        self.assertEqual(sent, codes[:index])
                        self.assertNotIn('private', str(record))

    def test_native_stops_at_missing_extra_or_stale_step(self):
        pair = ['keydown', 'keyup']
        for branch in ('commit', 'cancel'):
            for change in [(0, False, dict(events=['blur'])), (2, False, dict(keys=pair, draft='草n容')),
                           (2, False, dict(keys=pair * 3)), (2, False, dict(keys=pair + ['keydown'])),
                           (2, False, dict(keys=pair + ['unexpected', 'keyup'])),
                           (2, False, dict(draft='草n容')), (2, False, dict(draft='草private容')),
                           (2, False, dict(events=['compositionstart', 'compositionupdate'])),
                           (4, True, dict(focused=False)), (4, True, dict(keys=pair * 5)),
                           (4, True, dict(draft='草private容')), (5, True, dict(keys=pair * 4)),
                           (5, True, dict(keys=pair * 4 + ['unexpected', 'keyup']))]:
                with self.subTest(branch=branch, change=change):
                    sent, record = self.native_sequence('com.apple.inputmethod.SCIM.Shuangpin', branch, change)
                    self.assertEqual(len(sent), change[0])
                    self.assertNotIn('private', str(record))

    def test_native_failure_never_composes_with_cdp(self):
        panel = Mock()
        page = panel.page
        page.get_by_test_id.return_value.is_visible.return_value = False
        page.get_by_role.return_value.is_visible.return_value = False
        field = page.get_by_role.return_value.element_handle.return_value
        field.evaluate.return_value = dict(focused=True, events=[], draft='草容', keys=[], selection=[1, 1])
        args = ime.arguments(['m0/release', '390', '--native-ime'])
        with patch.object(ime.subprocess, 'check_output', return_value='com.apple.inputmethod.SCIM.Shuangpin'), \
                patch.object(ime.subprocess, 'run', return_value=Mock(returncode=1, stdout='AX refused')) as key, \
                self.assertRaisesRegex(RuntimeError, 'AX refused'):
            ime.exercise(panel, args, 'commit', Mock(), {}, 'helper')
        key.assert_called_once_with(['helper', str(panel.pid), 'com.apple.inputmethod.SCIM.Shuangpin', '45'],
                                    capture_output=True, text=True, timeout=5)
        panel.capture_session.send.assert_not_called()

    def test_native_dom_focus_loss_prevents_post(self):
        panel, state = Mock(), Mock()
        state.return_value = dict(focused=False, events=[])
        with patch.object(ime.subprocess, 'run') as run, self.assertRaisesRegex(RuntimeError, 'DOM'):
            ime.native_key(panel, state, {}, 'helper', 'com.apple.inputmethod.SCIM.Shuangpin', 49)
        run.assert_not_called()

    def test_only_web_v1_requests_count_as_traffic(self):
        for frame in ('{}', '{"method":null}', '{"jsonrpc":"2.0","id":1}', '{"jsonrpc":"2.0","id":1,"method":null}',
                      '{"jsonrpc":"2.0","id":1,"method":" "}',
                      '{"jsonrpc":"2.0","id":1,"method":42}', '{"jsonrpc":"2.0","method":"event"}',
                      '{"jsonrpc":"2.0","id":1,"result":true}'):
            with self.subTest(frame=frame):
                observer = ime.Sends()
                observer.sent(frame)
                with self.assertRaises(RuntimeError):
                    observer.verify()
                self.assertEqual(observer.frames, 0)
                self.assertTrue(observer.invalid)

    def test_bad_frame_cannot_pass_as_no_send(self):
        observer = ime.Sends()
        observer.sent('{"jsonrpc":"2.0","id":1,"method":"workbench.list"}')
        observer.sent(b'x')
        with self.assertRaisesRegex(RuntimeError, 'chat.send'):
            observer.verify()

    def test_send_counter_needs_observed_traffic(self):
        observer = ime.Sends()
        with self.assertRaises(RuntimeError):
            observer.verify()
        observer.sent('{"jsonrpc":"2.0","id":1,"method":"workbench.list"}')
        observer.verify()
        payload = b'{"jsonrpc":"2.0","id":"send","method":"chat.send"}'
        observer.sent(len(payload).to_bytes(4, 'big') + payload)
        with self.assertRaisesRegex(RuntimeError, 'chat.send'):
            observer.verify()

    def test_preedit_requires_live_composition_and_focus(self):
        state = {'events': ['compositionstart', 'compositionupdate'], 'focused': True, 'draft': '草nihao容'}
        ime.preedit(state, False)
        for change in ({'focused': False}, {'draft': '草容'}, {'events': []},
                       {'events': state['events'] + ['blur']}, {'events': state['events'] + ['compositionend']}):
            with self.assertRaises(RuntimeError):
                ime.preedit(state | change, False)


if __name__ == '__main__':
    unittest.main()
