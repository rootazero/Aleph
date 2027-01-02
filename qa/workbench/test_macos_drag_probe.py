import threading
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

import adaptive
import macos_drag_probe as probe
from test_adaptive import temporary


class DragProbeTests(unittest.TestCase):
    def test_only_held_move_completion_unblocks_each_drag(self):
        entered = threading.Event()

        def mouse(kind, x, y, held=False):
            self.assertFalse(pending.done())

        panel = SimpleNamespace(strip=Mock(return_value='source'), mouse=mouse)
        for _ in range(2):
            entered.clear()
            with probe.delay_strip(panel), ThreadPoolExecutor(1) as pool:
                self.assertEqual(panel.strip(), 'source')

                def sample():
                    entered.set()
                    return panel.strip()

                pending = pool.submit(sample)
                self.assertTrue(entered.wait(1))
                panel.mouse(0x200, 1, 2)
                panel.mouse(0x201, 1, 2, True)
                self.assertFalse(pending.done())
                panel.mouse(0x200, 3, 2, True)
                self.assertEqual(pending.result(timeout=1), 'source')
            self.assertIs(panel.mouse, mouse)

    def test_failed_move_does_not_allow_capture(self):
        panel = SimpleNamespace(strip=Mock(), mouse=Mock(side_effect=ValueError))
        with probe.delay_strip(panel):
            panel.strip()
            with self.assertRaises(ValueError):
                panel.mouse(0x200, 3, 2, True)
            with self.assertRaises(TimeoutError):
                panel.strip()
        panel.strip.assert_called_once()

    def test_summary_includes_wait_and_reuses_frame_rules(self):
        row = dict(start_ms=1, pressed_ns=3000000, move_ns=7000000, visible_ms=10,
                   frames=[[0, 50], [8000000, -1], [10000000, 2], [11000000, 50]],
                   source=50, target=2)
        result = probe.summary([row])
        self.assertEqual([result[k]['p95_ms'] for k in ('press', 'move', 'visible', 'total')], [2, 4, 3, 9])
        self.assertEqual((result['wrong'], result['dropped']), (1, 1))

    def test_batches_restore_original_load_and_methods_even_on_failure(self):
        load, drags = adaptive.LOAD, adaptive.MacPanel.drags
        def session(*args):
            self.assertEqual(adaptive.LOAD, dict(load, cold=0, drag=100))
            self.assertIsNot(adaptive.MacPanel.drags, drags)
            raise RuntimeError('lost focus')
        with temporary() as folder, patch.object(adaptive, 'session', session):
            for experiment in (False, True):
                with self.assertRaisesRegex(RuntimeError, 'lost focus'):
                    probe.batch(Path(folder) / str(experiment), Path(folder), {'revision': 'abc'}, experiment)
                self.assertIs(adaptive.LOAD, load)
                self.assertIs(adaptive.MacPanel.drags, drags)
                self.assertFalse((Path(folder) / str(experiment) / 'run.json').exists())

    def test_first_recorded_drag_error_stops_both_batches(self):
        load, drags = adaptive.LOAD, adaptive.MacPanel.drags
        panel = object.__new__(adaptive.MacPanel)
        panel.locate = lambda *names: (100, 20, 10, 10)
        panel.check = Mock()
        panel.gateway = SimpleNamespace(returncode=0)
        panel.mouse, panel.strip = mouse, strip = Mock(), Mock()

        def drag(seq, source, target, middle, origin):
            panel.run['errors'].append('target_timeout')
            return target

        def session(server, host, build, web, folder, run):
            panel.run = run
            run['conditions']['window'] = {'dpi': 96}
            panel.drags()

        with temporary() as root, patch.object(adaptive, 'session', session):
            for experiment in (False, True):
                with self.subTest(experiment=experiment):
                    panel.drag = original = Mock(side_effect=drag)
                    folder = Path(root) / str(experiment)
                    with self.assertRaisesRegex(RuntimeError, '拖拽未完整完成'):
                        probe.batch(folder, Path(root), {'revision': 'abc'}, experiment)
                    original.assert_called_once()
                    self.assertEqual(adaptive.read(folder / 'diagnostic.json')['errors'], ['target_timeout'])
                    self.assertIs(panel.drag, original)
                    self.assertIs(panel.strip, strip)
                    self.assertIs(panel.mouse, mouse)
                    self.assertIs(adaptive.MacPanel.drags, drags)
                    self.assertIs(adaptive.LOAD, load)

    def test_gateway_failure_during_shutdown_prevents_summary(self):
        panel = object.__new__(adaptive.MacPanel)
        panel.gateway = SimpleNamespace(returncode=None)
        panel.check = Mock()

        def session(server, host, build, web, folder, run):
            run['rows'] = [{} for _ in range(100)]
            try:
                panel.drags()
            finally:
                panel.gateway.returncode = 7

        with temporary() as root, patch.object(adaptive, 'session', session), \
                patch.object(adaptive.MacPanel, 'drags'), patch.object(probe, 'summary') as summary:
            folder = Path(root) / 'control'
            with self.assertRaisesRegex(RuntimeError, 'Gateway 退出码 7'):
                probe.batch(folder, Path(root), {'revision': 'abc'}, False)
            summary.assert_not_called()
            self.assertEqual(len(adaptive.read(folder / 'diagnostic.json')['rows']), 100)

    def test_real_drags_loop_keeps_100_targets_and_diagnostic_only_evidence(self):
        panel = object.__new__(adaptive.MacPanel)
        panel.locate = lambda *names: (100, 20, 10, 10)
        panel.check = Mock()
        panel.mouse, panel.strip = Mock(), Mock()
        panel.gateway = SimpleNamespace(returncode=0)
        original = panel.strip

        def drag(seq, source, target, middle, origin):
            self.assertEqual(target, 57 if seq % 2 else 105)
            self.assertEqual(panel.strip is original, not experiment)
            panel.strip()
            panel.mouse(0x200, target, middle, True)
            panel.strip()
            panel.run['rows'].append(dict(start_ms=1, pressed_ns=2000000, move_ns=3000000,
                                          visible_ms=4, source=source, target=target, frames=[[4000000, target]]))
            return target

        def session(server, host, build, web, folder, run):
            panel.run = run
            run['conditions']['window'] = {'dpi': 96}
            panel.drags()
            self.fail('continued to sheet')

        panel.drag = drag
        with temporary() as root, patch.object(adaptive, 'session', session):
            for experiment in (False, True):
                folder = Path(root) / str(experiment)
                result = probe.batch(folder, Path(root), {'revision': 'abc'}, experiment)
                self.assertEqual(result['n'], 100)
                self.assertIs(panel.drag, drag)
                self.assertIs(panel.strip, original)
                self.assertTrue(adaptive.read(folder / 'diagnostic.json')['diagnostic'])
                with self.assertRaises(FileNotFoundError):
                    adaptive.validated(folder)

    def test_invalid_receipt_stops_before_probe_or_session(self):
        with temporary() as root, patch.object(probe.sys, 'platform', 'darwin'), \
                patch.object(probe.sys, 'argv', ['probe', root]), patch.object(adaptive, 'archive'), \
                patch.object(adaptive.mac, 'probe') as observer, patch.object(adaptive, 'session') as session:
            (Path(root) / 'source').mkdir()
            (Path(root) / 'archive.commit').write_text(adaptive.resolve('HEAD'))
            with self.assertRaisesRegex(ValueError, '缺少生产构建收据'):
                probe.main()
            observer.assert_not_called()
            session.assert_not_called()

    def test_capture_drag_includes_time_waiting_for_move(self):
        import time
        from screen_probe import capture_drag

        samples = []
        panel = SimpleNamespace(mouse=Mock())

        def strip():
            samples.append(time.monotonic_ns())
            return 105 if len(samples) == 1 else 57

        def release():
            time.sleep(.025)
            panel.mouse(0x200, 57, 25, True)
            return time.monotonic_ns()

        panel.strip = strip
        with probe.delay_strip(panel):
            event = capture_drag(panel.strip, lambda: panel.mouse(0x201, 105, 25, True), release, 105, 57)
        self.assertLess(samples[0], event['start'])
        self.assertGreaterEqual(samples[1] - event['start'], 25000000)
        self.assertEqual(event['frames'][1][1], 57)
