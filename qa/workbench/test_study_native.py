import json
import unittest
from unittest.mock import Mock, patch

import study_native as qa
import workspace_composition as composition


class StudyNativeTest(unittest.TestCase):
    def setUp(self):
        self.study, self.selection = qa.sample('instance')
        self.first, self.second = self.study['sources']
        self.marker = 'qa123'
        self.route = dict(model='test', stream=True, max_tokens=128, tool_choice=dict(type='none'),
                          messages=[dict(role='user', content=qa.ROUTE + ' Context JSON: {"current":"qa123"}')])
        self.text = qa.PREFIX + '\n' + json.dumps([dict(values=self.second['excerpt'])])

    def test_exact_visible_role_rechecked_before_press(self):
        panel = Mock(size=[1180, 800])
        rect = [10, 20, 40, 30]
        radio = dict(name='Sources', role='AXRadioButton', bounds=rect)
        panel.locate.return_value = rect
        panel.tree.return_value = [radio]
        qa.press(panel, 'Sources', 'AXRadioButton')
        self.assertEqual(panel.click.call_args.kwargs['button'], radio)
        resolve = panel.click.call_args.kwargs['resolve']
        for rows in ([], [radio, radio], [radio | dict(role='Button')], [radio | dict(name='Other')],
                     [radio | dict(bounds=[11, 20, 40, 30])], [radio | dict(bounds=[0, -1, 40, 30])]):
            panel.tree.return_value = rows
            with self.assertRaises(ValueError):
                resolve()
        panel.tree.return_value = [radio]
        with self.assertRaises(ValueError):
            qa.press(panel, 'Sources')
        panel.click.assert_called_once()

    def test_only_chosen_excerpt_in_execution(self):
        def check(text, **extra):
            body = dict(model='test', stream=True, messages=[dict(role='user', content=self.marker + '\n' + text)])
            qa.verify_model([self.route, body | extra], self.marker, self.study)
        check(self.text)
        for text in ('', self.text * 2, self.text.replace(self.second['excerpt'], self.first['excerpt']),
                     self.text.replace('values', 'wrong'), self.text + ' invalid'):
            with self.assertRaises(ValueError):
                check(text)
        for value in (self.second['excerpt'], self.first['excerpt'], self.second['locator'], self.first['title'],
                      self.study['study_id'], self.study['run_id'], self.first['digest']):
            with self.assertRaises(ValueError):
                check(self.text, hidden=value)
        with self.assertRaises(ValueError):
            check(self.text, messages=[dict(role='assistant', content=self.marker + self.text)])
        for calls in ([], [self.route], [self.route] * 3):
            with self.assertRaises(ValueError):
                qa.verify_model(calls, self.marker, self.study)

    def test_missing_duplicate_or_wrong_receipt(self):
        user = dict(role='user', content=self.marker, workspace_feedback=self.selection)
        reply = dict(role='assistant', content=qa.REPLY)
        wrong = json.loads(json.dumps(self.selection))
        wrong['items'][0]['range']['source_id'] = self.first['id']
        initial = [dict(role='user', content='initial')]
        qa.verify_history(initial, initial + [user, reply], self.marker, self.selection)
        for tail in ([], [user], [user, reply] * 2, [user | dict(workspace_feedback=None), reply],
                     [user | dict(workspace_feedback=wrong), reply], [user | dict(content='other'), reply], [user, reply | dict(content='other')]):
            with self.assertRaises(ValueError):
                qa.verify_history(initial, initial + tail, self.marker, self.selection)

    def test_failed_gateway_observation_stops_owned_child(self):
        with patch.object(composition.sys, 'platform', 'darwin'), patch.object(composition.subprocess, 'Popen') as popen, \
                patch.object(qa.a.mac, 'process', side_effect=RuntimeError('wrong process')), \
                patch.object(composition.shell, 'stop') as stop:
            with self.assertRaisesRegex(RuntimeError, 'wrong process'):
                with composition.launch_gateway('server', qa.QA, {}, 1234, 'pipe', Mock(), {}, qa.FEATURES):
                    self.fail('unexpected launch')
            popen.return_value.communicate.assert_called_once_with(input=b'\n', timeout=60)
            stop.assert_called_once_with(popen.return_value)

    def test_observation_failure_stops_before_input(self):
        panel = Mock()
        panel.tree.side_effect = RuntimeError('focus lost')
        with self.assertRaisesRegex(RuntimeError, 'focus lost'):
            qa.press(panel, 'Sources', 'AXRadioButton')
        panel.click.assert_not_called()

    def test_missing_archive_stops_before_preflight(self):
        args = qa.parse_args(['--archive', '.', '--locale', 'zh-Hans'])
        with patch.object(qa.a.mac, 'probe') as probe, self.assertRaises(ValueError):
            qa.exercise(args, Mock(), {})
        probe.assert_not_called()

    @patch('sys.stderr')
    def test_invalid_locale_or_width(self, stderr):
        for args in (['--locale', 'fr'], ['--locale', 'en-US', '--width', '1320']):
            with self.assertRaises(SystemExit):
                qa.parse_args(['--archive', 'invalid', *args])
