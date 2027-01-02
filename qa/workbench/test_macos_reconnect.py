import json
import unittest
from contextlib import contextmanager, nullcontext
from pathlib import Path
from unittest.mock import Mock, patch

from test_adaptive import temporary

import macos_reconnect as probe


class ReconnectTests(unittest.TestCase):
    def setUp(self):
        self.trace = probe.Connections()

    def socket(self):
        events = {}
        socket = Mock(url='wss://127.0.0.1:1234/v1/ws')
        socket.on.side_effect = events.__setitem__
        self.trace.listen(socket)
        return events

    def active(self, response=probe.adaptive.SHEET['session'], session=probe.adaptive.SHEET['session'], reply=1):
        events = self.socket()
        events['framesent'](json.dumps({'id': 1, 'method': 'artifacts.summary',
                                        'params': {'session_key': session}}))
        events['framereceived'](json.dumps({'id': reply, 'result': {'session_key': response, 'items': []}}))
        return events

    def test_unauthorized_close_cannot_prove_restart(self):
        self.socket()['close']()
        self.active()
        old = self.trace.current()
        with self.assertRaises(RuntimeError):
            self.trace.require_closed(old)

    def test_rejects_missing_or_unmatched_read(self):
        for options in ({'session': 'other'}, {'reply': 2}, {'response': 'other'}):
            self.active(**options)
            with self.assertRaises(RuntimeError):
                self.trace.current()

    def test_requires_new_live_socket_after_pairing(self):
        first = self.active()
        old = self.trace.current()
        first['close']()
        self.trace.require_closed(old)
        self.active()
        checkpoint = len(self.trace.connections)
        with self.assertRaises(RuntimeError):
            self.trace.recovered(old, checkpoint)
        self.active()['close']()
        with self.assertRaises(RuntimeError):
            self.trace.recovered(old, checkpoint)
        self.socket()
        with self.assertRaises(RuntimeError):
            self.trace.recovered(old, checkpoint)
        self.active()
        self.trace.recovered(old, checkpoint)
        self.assertNotIn(probe.adaptive.SHEET['session'], json.dumps(self.trace.events))

    def test_draft_failure_exit(self):
        for text, expected, code in [('', 'empty', 1), ('other', 'changed', 1), (probe.DRAFT, 'same', 0)]:
            result = probe.draft_result(text)
            self.assertEqual(result, expected)
            self.assertEqual(probe.exit_code({'complete': True, 'draft_result': result}), code)
        self.assertNotEqual(probe.exit_code({'complete': False, 'draft_result': 'same'}), 0)

    def test_restart_closes_both_children_and_rejects_changed_instance(self):
        endpoints, stopped = [], []

        @contextmanager
        def launch(endpoint='g.sock'):
            endpoints.append(endpoint)
            child = Mock(pid=len(endpoints), args=['server'], returncode=0)
            child.poll.return_value = None
            try:
                yield child, Mock(return_value={'session_instance': str(child.pid)})
            finally:
                stopped.append(child.pid)

        def browser(first, **options):
            self.assertFalse(options['diagnostics'])
            return nullcontext(Mock(gateway=first))

        fixture = nullcontext((launch, browser, Mock(), Path('g.sock')))
        with patch.object(probe.composition, 'panel_fixture', return_value=fixture), \
                patch.object(probe.adaptive.mac, 'process') as process, \
                patch.object(probe, 'exercise', side_effect=lambda panel, restart, *_: restart(panel)):
            with self.assertRaisesRegex(RuntimeError, '会话实例变化'):
                probe.run_probe(None, None, {}, Mock(), self.trace)
        process.assert_called_once_with(1, 'server')
        self.assertEqual(endpoints, ['g.sock', 'r.sock'])
        self.assertEqual(stopped, [1, 2])

    def test_cleanup_failure_overrides_successful_probe(self):
        @contextmanager
        def failing_cleanup(dir):
            yield dir
            raise OSError('cleanup failed')

        def succeed(web, folder, report, sends, trace):
            report.update(complete=True, draft_result='same')

        with temporary() as tmp, patch.object(probe.sys, 'platform', 'darwin'), \
                patch.object(probe.sys, 'argv', ['probe', tmp]), patch.object(probe.adaptive, 'ROOT', Path(tmp)), \
                patch.object(probe.tempfile, 'TemporaryDirectory', failing_cleanup), \
                patch.object(probe, 'run_probe', side_effect=succeed), patch('builtins.print'):
            root = Path(tmp) / 'target/qa'
            root.mkdir(parents=True)
            code = probe.main()
            out, = root.iterdir()
            report = json.loads((out / 'reconnect.json').read_text())
            self.assertEqual(report['failure'], 'OSError')
            self.assertEqual(report['draft_result'], 'same')
            self.assertEqual((report['complete'], code), (False, 1))

    def test_failure_discards_temporary_logs_and_sensitive_exception(self):
        def fail(web, folder, *_):
            (folder / 'fixture.log').write_text('private')
            raise RuntimeError('private')

        with temporary() as tmp, patch.object(probe.sys, 'platform', 'darwin'), \
                patch.object(probe.sys, 'argv', ['probe', tmp]), patch.object(probe.adaptive, 'ROOT', Path(tmp)), \
                patch.object(probe, 'run_probe', side_effect=fail), patch('builtins.print'):
            root = Path(tmp) / 'target/qa'
            root.mkdir(parents=True)
            self.assertEqual(probe.main(), 1)
            out, = root.iterdir()
            report, = out.iterdir()
            self.assertEqual(report.name, 'reconnect.json')
            self.assertNotIn('private', report.read_text())
            self.assertEqual(json.loads(report.read_text())['failure'], 'RuntimeError')
