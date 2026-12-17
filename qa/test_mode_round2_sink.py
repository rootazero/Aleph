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
