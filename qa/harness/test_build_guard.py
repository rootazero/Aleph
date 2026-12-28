"""Boundary and real subprocess tests for the macOS build sampler."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import build_guard as guard


class Limits(unittest.TestCase):
    def test_thresholds(self):
        for pressure, free, swap, initial, rss, allowed in [
            (1, 60, 5300, None, 0, True), (1, 59, 0, None, 0, False),
            (1, 60, 5301, None, 0, False), (2, 70, 0, None, 0, False),
            (1, 35, 5350, 5300, 10485760, True), (1, 70, 5351, 5300, 0, False),
            (1, 35, 128, 0, 0, True), (1, 35, 129, 0, 0, False),
            (1, 60, 0, 0, 10485761, False), (1, 34, 0, 0, 0, False),
            (2, 70, 0, 0, 0, False),
        ]:
            with self.subTest(sample=(pressure, free, swap, initial, rss)):
                self.assertEqual(not guard.limit(pressure, free, swap, initial, rss), allowed)

    def test_darwin_process_names(self):
        rows = (f'{os.getpid()} 1 10 777 00:21 python\n42 1 42 2048 01-01:23:45 (rustc)\n'
                '43 1 43 1024 00:10 /opt/bin/rustc\n44 1 44 20 01:10:05 sleep\n')
        with patch.object(guard, 'output', return_value=rows):
            older = set()
            self.assertEqual(guard.partition(guard.processes(older), None)[1], ['rustc', 'rustc'])
            self.assertEqual(older, {42, 44})
        with patch.object(guard, 'output', return_value=rows.replace('01-01:23:45', '00:01')):
            older = set()
            guard.processes(older)
            self.assertEqual(older, {44})

    def test_log_writers_exclude_supervisor_and_readers(self):
        with tempfile.NamedTemporaryFile() as log:
            path = Path(log.name)
            identity = f'D{path.stat().st_dev:#x}\ni{path.stat().st_ino}\n'
            fields = (f'p{os.getpid()}\nf4\naw\n{identity}p42\nf2\nar\n{identity}'
                      f'p43\nf7\nau\n{identity}p44\nf2\naw\nD0xff\ni1\n')
            with patch.object(guard.sys, 'platform', 'darwin'), patch.object(guard.sp, 'run') as run:
                run.return_value.returncode = 0
                run.return_value.stdout = fields
                self.assertEqual(guard.log_writers(path, [], {0, 12, 13, os.getpid()}), {43})
                args = run.call_args.args[0]
                self.assertIn('-b', args)
                self.assertEqual(args[args.index('-p') + 1], '^12,^13')
                self.assertEqual(guard.log_writers(path, []), {43})
                self.assertNotIn('-p', run.call_args.args[0])
                run.return_value.stdout = fields[fields.index('p42'):]
                with self.assertRaises(RuntimeError):
                    guard.log_writers(path, [])

    @unittest.skipUnless(sys.platform == 'darwin', 'requires macOS lsof')
    def test_lsof_excludes_both_prior_writers(self):
        with tempfile.NamedTemporaryFile() as log, \
                guard.sp.Popen(['/bin/sleep', '8'], stdout=log) as a, \
                guard.sp.Popen(['/bin/sleep', '8'], stdout=log) as b:
            try:
                path = Path(log.name)
                self.assertEqual(guard.log_writers(path, []), {a.pid, b.pid})
                self.assertEqual(guard.log_writers(path, [], {a.pid, b.pid}), set())
            finally:
                a.terminate()
                b.terminate()

    def test_exited_leader_without_members_is_not_signalled(self):
        with patch.object(guard.os, 'killpg') as kill, patch.object(guard.sp, 'Popen') as process:
            process.poll.return_value = 0
            guard.terminate(process, [])
            kill.assert_not_called()

    def test_process_accounting(self):
        rows = [(7, 1, 7, 20, 'cargo'), (9, 8, 7, 200, 'ld'),
                (8, 7, 7, 400, 'rustc'), (10, 8, 10, 10, 'sleep'),
                (90, 1, 90, 1000, 'rustc')]
        members, external = guard.partition(rows, 7)
        self.assertEqual({r[0] for r in members}, {7, 8, 9, 10})
        self.assertEqual(external, ['rustc'])


@unittest.skipUnless(os.name == 'posix', 'requires POSIX process groups')
class Supervision(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.out = self.root / 'run'
        metrics = patch.object(guard, 'metrics', return_value=(1, 80, 0, 123))
        self.metrics = metrics.start()
        self.addCleanup(metrics.stop)
        compilers = patch.object(guard, 'COMPILERS', set())
        compilers.start()
        self.addCleanup(compilers.stop)

    def launch(self, code):
        return guard.run(self.out, [sys.executable, '-B', '-c', code])

    def result(self):
        return json.loads((self.out / 'result.json').read_text())

    def test_no_overwrite_and_exact_exit(self):
        self.assertEqual(self.launch('print(42); exit(3)'), 3)
        with self.assertRaises(FileExistsError):
            self.launch('exit(0)')
        self.assertEqual(self.result()['exit'], 3)
        self.assertEqual((self.out / 'output.log').read_text().strip(), '42')

    def test_external_compiler_prevents_launch(self):
        with patch.object(guard, 'processes', return_value=[(6, 1, 6, 3, 'cargo')]), \
                patch.object(guard, 'COMPILERS', {'cargo'}):
            self.assertNotEqual(self.launch('exit(0)'), 0)
        self.assertIsNone(self.result()['exit'])
        self.assertIn('external', self.result()['stop'])

    def test_cleanup_failure_is_recorded(self):
        def cleanup(child, members):
            child.wait(timeout=3)
            raise RuntimeError('incomplete process table')

        self.metrics.side_effect = [(1, 80, 0, 123), OSError('lost sample')]
        with patch.object(guard, 'log_writers', return_value=set()), \
                patch.object(guard, 'terminate', side_effect=cleanup):
            self.assertEqual(self.launch('exit(0)'), 75)
        self.assertIn('lost sample', self.result()['stop'])
        self.assertIn('cleanup failed: incomplete process table', self.result()['stop'])

    def test_failed_sampling_terminates_group(self):
        self.metrics.side_effect = [(1, 80, 0, 123), OSError('lost sample')]
        with patch.object(guard, 'log_writers', return_value=set()):
            self.assertEqual(self.launch('import time; time.sleep(12)'), 75)
        self.assertIn('lost sample', self.result()['stop'])
        self.assertLess(self.result()['exit'], 0)

    def test_writer_timeout_terminates_group(self):
        timeout = subprocess.TimeoutExpired(cmd='lsof', timeout=2)
        with patch.object(guard, 'log_writers', side_effect=timeout):
            self.assertEqual(self.launch('import time; time.sleep(12)'), 75)
        self.assertIn('TimeoutExpired', self.result()['stop'])
        self.assertLess(self.result()['exit'], 0)

    def test_orphan_still_holding_log_is_stopped(self):
        marker = self.root / 'late'
        code = f'import time; time.sleep(2); open({str(marker)!r}, "w").close()'
        self.assertNotEqual(self.launch(
            'import subprocess, sys; '
            f'subprocess.Popen([sys.executable,"-c",{code!r}], start_new_session=True)'), 0)
        self.assertEqual(self.result()['stop'], 'detached')
        time.sleep(2.1)
        self.assertFalse(marker.exists())

    def test_detached_group_cannot_leave_a_late_child(self):
        marker = self.root / 'late'
        late = f'import time; time.sleep(1); open({str(marker)!r}, "w").close()'
        detached = ('import signal, subprocess, sys, time; '
                    f'signal.signal(signal.SIGTERM, lambda *_: subprocess.Popen([sys.executable,"-c",{late!r}])); '
                    'time.sleep(5)')
        self.assertNotEqual(self.launch(
            'import subprocess, sys, time; '
            f'subprocess.Popen([sys.executable,"-c",{detached!r}],start_new_session=True); '
            'time.sleep(5)'), 0)
        self.assertIn('detached', self.result()['stop'])
        time.sleep(1.3)
        self.assertFalse(marker.exists())

    def test_detached_child_and_early_exit(self):
        for detached in (True, False):
            with self.subTest(detached=detached):
                self.out = self.root / str(detached)
                marker = self.root / 'orphan'
                child = f'import time; time.sleep(2); open({str(marker)!r}, "w").close()'
                code = ('import subprocess, sys, time; '
                        f'subprocess.Popen([sys.executable,"-c",{child!r}],start_new_session={detached}); '
                        f'time.sleep({4 if detached else 0})')
                self.assertNotEqual(self.launch(code), 0)
                self.assertIn('detached' if detached else 'leftover', self.result()['stop'])
                time.sleep(2.1)
                self.assertFalse(marker.exists())
