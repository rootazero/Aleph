import subprocess
import sys
import threading
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

from mode_round2 import live
from mode_round2.trace import Trace


class SinkShutdown(unittest.TestCase):
    def test_blocked_sink_stops_before_next_row(self):
        release = threading.Event()
        returned = threading.Event()
        seen = []

        def sink(row):
            seen.append(row[2])
            release.wait(2)
            returned.set()

        trace = Trace(sink)
        trace.shutdown_timeout = 0.2
        trace.record('first')
        trace.record('second')
        try:
            with self.assertRaises(TimeoutError):
                trace.finish()
        finally:
            release.set()
        self.assertTrue(returned.wait(1))
        self.assertEqual(seen, ['first'])

    def test_request_and_sink_share_one_deadline(self):
        entered = threading.Event()
        release_request = threading.Event()
        release_sink = threading.Event()
        trace = Trace(lambda _: release_sink.wait(2))
        trace.shutdown_timeout = 0.6

        def request():
            with trace.request(1):
                entered.set()
                release_request.wait(2)

        worker = threading.Thread(target=request)
        worker.start()
        self.assertTrue(entered.wait(1))
        timers = [threading.Timer(0.4, release_request.set), threading.Timer(0.8, release_sink.set)]
        for timer in timers:
            timer.start()
        try:
            with self.assertRaises(TimeoutError):
                trace.finish()
        finally:
            release_request.set()
            release_sink.set()
            worker.join()
            for timer in timers:
                timer.cancel()

    def test_route_failure_after_history_still_fails_trial(self):
        from contextlib import contextmanager

        events = []
        trace = Trace(events.append)
        jobs = [Mock(), Mock()]
        jobs[0].route.side_effect = ValueError('private payload')

        @contextmanager
        def gateway(server, output, reply, observe, **kwargs):
            observe({'method': 'stream.response_chunk', 'params': {'run_id': 'r', 'delta': 'ok'}})
            reply({'system': 'Usage mode:', 'messages': ['task']})
            history = {'active_run': False, 'messages': [{}, {'content': 'ok'}],
                       'session': {'mode_route': {'mode': 'chat', 'reason': 'timeout', 'run_id': 'r'}}}
            yield Mock(side_effect=[{'run_id': 'r', 'session_key': 's'}, history]), None, Mock(returncode=0), 0
            kwargs['timed_turns'][0]['routing_ms'] = 5000
            prompt = ('Available modes: Context JSON: {"current":"task","attachments":[], '
                      '"previous_mode":null,"previous_user":null,"previous_answer":null}')
            with trace.request(2):
                reply({'messages': [{'content': prompt}]})

        with (patch.object(live, 'Trace', return_value=trace),
              patch.object(live, 'Inference', side_effect=jobs),
              patch.object(live.gateway, 'desktop_core', gateway)):
            with self.assertRaisesRegex(RuntimeError, 'ValueError'):
                live.trial(Mock(), None, 'task', 'ok')
        jobs[0].route.assert_called_once()
        self.assertIn(('invalid_reply', 'failure', 'ValueError'), [row[2:] for row in events])
        self.assertNotIn('private payload', str(events))
        self.assertEqual(next(row[-1] for row in events if row[2] == 'first_ms'), [])
        for job in jobs:
            job.close.assert_called_once_with()

    def test_late_request_stays_before_client_exits(self):
        from mode_round2.live_report import parse

        lines = ['sha256 pinned']
        exits = ['client_exit 0', 'client_exit 0']
        for _ in range(2):
            lines.extend(exits)
        trace = Trace(lambda row: lines.append(' '.join(row[2:])))
        entered = threading.Event()
        release = threading.Event()

        def request():
            with trace.request(2):
                entered.set()
                release.wait(2)
                trace.record('invalid_reply', 'failure', 'ValueError')

        worker = threading.Thread(target=request)
        worker.start()
        self.assertTrue(entered.wait(1))
        # Release only when finish has begun waiting for the outstanding request.
        wait_for = trace.condition.wait_for
        def wake(predicate, timeout):
            release.set()
            return wait_for(predicate, timeout)

        try:
            with patch.object(trace.condition, 'wait_for', side_effect=wake):
                trace.finish(trailer=exits)
        finally:
            release.set()
            worker.join()
        cases = parse('\n'.join(lines), 'pinned', 'model')
        self.assertEqual([c.get('invalid_reply') for c in cases], [None, None, 'failure'])
        self.assertEqual(lines[-2:], exits)

    def test_close_does_not_interrupt_active_rpc(self):
        from contextlib import contextmanager

        trace = Trace(Mock())
        entered = threading.Event()
        release = threading.Event()
        closed_while_active = []
        jobs = [Mock(), Mock()]
        jobs[0].close.side_effect = lambda: closed_while_active.append(trace.active)

        def request():
            with trace.request(2):
                entered.set()
                release.wait(2)

        worker = threading.Thread(target=request)
        @contextmanager
        def gateway(*args, **kwargs):
            worker.start()
            self.assertTrue(entered.wait(1))
            yield Mock(side_effect=OSError('disconnected')), None, None, 0

        wait_for = trace.condition.wait_for
        def wake(predicate, timeout):
            release.set()
            return wait_for(predicate, timeout)

        try:
            with (patch.object(trace.condition, 'wait_for', side_effect=wake),
                  patch.object(live, 'Trace', return_value=trace),
                  patch.object(live, 'Inference', side_effect=jobs),
                  patch.object(live.gateway, 'desktop_core', gateway)):
                with self.assertRaises(OSError):
                    live.trial(Mock(), None, '', '')
        finally:
            release.set()
            worker.join()
        self.assertEqual(closed_while_active, [0])

    def test_both_clients_close_on_error(self):
        jobs = [Mock(), Mock()]
        jobs[0].close.side_effect = ValueError('client')
        trace = Trace(Mock(side_effect=OSError('sink')))
        trace.record('first')
        with (
            patch.object(live, 'Trace', return_value=trace),
            patch.object(live, 'Inference', side_effect=jobs),
            patch.object(live.gateway, 'desktop_core', side_effect=RuntimeError('gateway')),
        ):
            with self.assertRaises(OSError):
                live.trial(Mock(), None, '', '')
        for job in jobs:
            job.close.assert_called_once_with()
        trace.sink.assert_called_once()

    def test_unread_stdout_allows_both_closes_and_python_exit(self):
        with subprocess.Popen(
            [sys.executable, '-B', '-c', 'from test_mode_round2_sink import run_trial; run_trial()'],
            cwd=Path(__file__).parent,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        ) as child:
            try:
                child.wait(timeout=5)
            finally:
                if child.poll() is None:
                    child.kill()
            errors = child.stderr.read().decode().splitlines()
            self.assertEqual(child.returncode, 0, errors)
            self.assertCountEqual(errors, ['closed', 'closed', 'timeout'])


def run_trial():
    class Client:
        def __init__(self, trace):
            trace.record('x' * 1024 * 1024)

        def close(self):
            print('closed', file=sys.stderr, flush=True)
            print('client_exit', 0)

    with (
        patch.object(Trace, 'shutdown_timeout', 0.2),
        patch.object(live, 'Inference', Client),
        patch.object(live.gateway, 'desktop_core', side_effect=RuntimeError('gateway')),
    ):
        try:
            live.trial(Mock(), None, '', '')
        except TimeoutError:
            print('timeout', file=sys.stderr, flush=True)
