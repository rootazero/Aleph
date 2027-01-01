import json
from pathlib import Path
import sys
import tempfile
import time
import unittest
from unittest.mock import Mock, patch

from PIL import Image, ImageDraw

import app_runtime as runtime


class RuntimeTest(unittest.TestCase):
    def setUp(self):
        base = Path('target/qa/m5').resolve()
        base.mkdir(parents=True, exist_ok=True)
        tmp = tempfile.TemporaryDirectory(dir=base)
        self.addCleanup(tmp.cleanup)
        self.out = Path(tmp.name)
        self.rows = []
        for event, stamp, data in [
            ('support', 1, dict.fromkeys('isolated offline bounded terminable runnable'.split(), False)),
            ('start', 2, dict(unsupported=True)),
            ('experiment', 3, dict(qualified=False, gaps=list(runtime.GAPS))),
            ('launch', 4, dict(test_pid=8, startup_budget_ms=5000)),
            ('browser', 5, dict(pid=9)),
            ('version', 6, dict(product='Chrome/159', protocol='1.3')),
            ('frame', 7, dict(png='before.png', state=dict(period=3, mean='3.66666667'))),
            ('frame', 8, dict(png='after.png', state=dict(period=4, mean='3'))),
            ('pause', 660000, dict(begin=10, end=10)),
            ('resume', 680000, dict(ticks=11, visibility='hidden', timed_out=False,
                                    elapsed_us=10000, first_progress_us=10000, budget_ms=3000)),
            ('stall_requested', 690000, dict(max_ms=3000)),
            ('stall_signal', 700100, dict(received_us=700000)),
            ('stall_deadline', 2701000, dict(deadline_ms=2000, missed=True)),
            ('force_stop', 2703000, dict(stop_us=2702000, executed=True, reason=None,
                                        reaped=True, repeat=False)),
            ('requests', 2704000, dict(complete=True, denied=0)),
            ('cleanup', 2705000, dict(stop_verified=True, workspace_removed=True)),
        ]:
            self.rows.append(dict(event=event, elapsed_us=stamp, data=data))
        for name in ['before', 'after']:
            image = Image.new('RGB', (300, 200), 'white')
            draw = ImageDraw.Draw(image)
            draw.line([(15, 135), (105, 121), (195, 107), (285, 65)], '#146ac2', width=3)
            if name == 'before':
                for x in range(195, 285, 15):
                    y = 121 - (x - 195) * 23 / 90
                    draw.line((x, y, x + 10, y - 3), '#6e56cf', width=3)
            else:
                draw.ellipse((281, 103, 289, 111), fill='#6e56cf')
            image.save(self.out / (name + '.png'))

    def test_unrelated_lines_are_not_a_strategy(self):
        for name, y in [('before', 100), ('after', 115)]:
            image = Image.new('RGB', (300, 200), 'white')
            ImageDraw.Draw(image).line((100, y, 220, y), '#6e56cf', width=3)
            image.save(self.out / (name + '.png'))

        with self.assertRaises(ValueError):
            self.check()

    def test_reversed_or_missing_strategy_frames(self):
        before, after = self.out / 'before.png', self.out / 'after.png'
        first, second = before.read_bytes(), after.read_bytes()
        before.write_bytes(second)
        after.write_bytes(first)
        with self.assertRaises(ValueError):
            self.check()
        before.write_bytes(first)
        after.write_bytes(second)
        with Image.open(before) as image:
            ImageDraw.Draw(image).rectangle((180, 92, 299, 135), fill='white')
            image.save(before)
        with self.assertRaises(ValueError):
            self.check()

    def check(self):
        return runtime.validate(self.out, self.rows, 8, {9}, 4000000)

    def test_complete_observation_is_unsupported(self):
        self.assertGreater(self.check()['changed_curve_pixels'], 0)
        self.assertEqual(runtime.exit_code({'errors': []}), 2)
        self.assertEqual(runtime.exit_code({'errors': ['missing']}), 1)

    def test_stall_rejects_legacy_observation(self):
        self.rows[10]['data']['max_ms'] = 500
        self.rows[12]['data']['deadline_ms'] = 100
        self.rows[13]['data']['stop_us'] = 802000
        for row in self.rows[12:]:
            row['elapsed_us'] -= 1900000
        with self.assertRaisesRegex(ValueError, 'stall timing'):
            self.check()

    def test_stall_deadline_and_stop_boundaries(self):
        self.rows[12]['elapsed_us'] = 2700000
        self.check()
        for index, key, value in [(10, 'max_ms', 500), (12, 'deadline_ms', 100),
                                  (11, 'received_us', 700001), (11, 'received_us', 689999),
                                  (13, 'stop_us', 2699999), (13, 'stop_us', 2703001),
                                  (13, 'reaped', False), (15, 'stop_verified', False)]:
            with self.subTest(key=key, value=value), patch.dict(self.rows[index]['data'], {key: value}):
                with self.assertRaises(ValueError):
                    self.check()
        for row in self.rows[13:]:
            row['elapsed_us'] += 1000000
        self.rows[13]['data']['stop_us'] = 3690000
        with self.assertRaisesRegex(ValueError, 'stall timing'):
            self.check()

    def test_missing_reordered_inconsistent_or_failed_evidence(self):
        for index, key, value in [(3, 'test_pid', 9), (4, 'pid', 10), (7, 'png', '../after.png'),
                                  (8, 'end', 11), (9, 'ticks', 10), (9, 'first_progress_us', 0),
                                  (11, 'received_us', 701000), (12, 'missed', False),
                                  (13, 'stop_us', 800000), (13, 'repeat', True),
                                  (14, 'denied', False), (15, 'workspace_removed', False)]:
            with self.subTest(key=key), patch.dict(self.rows[index]['data'], {key: value}):
                with self.assertRaises(ValueError):
                    self.check()
        with patch.dict(self.rows[6]['data']['state'], mean='3'):
            with self.assertRaises(ValueError):
                self.check()
        for index, stamp in [(12, 2699999), (9, 660001), (15, 4000001), (5, 1)]:
            with patch.dict(self.rows[index], elapsed_us=stamp), self.assertRaises(ValueError):
                self.check()
        self.rows.pop()
        with self.assertRaises(ValueError):
            self.check()

    def test_label_only_or_fake_png_rejected(self):
        with Image.open(self.out / 'before.png') as image:
            image.putpixel((2, 2), (0, 0, 0))
            for fmt in ['PNG', 'BMP']:
                image.save(self.out / 'after.png', format=fmt)
                with self.assertRaises(ValueError):
                    self.check()

    def test_host_and_existing_destination_rejected_before_launch(self):
        with patch.object(runtime, 'supervise') as launch, patch.object(sys, 'platform', 'darwin'), \
                patch('builtins.print'):
            for host, out in [('windows', self.out / 'new'), ('macos', self.out)]:
                self.assertEqual(runtime.main(['--host', host, '--out', str(out)]), 1)
            launch.assert_not_called()

    def test_hung_probe_and_child_are_recorded_before_cleanup(self):
        code = "import subprocess,sys,time;subprocess.Popen([sys.executable,'-c','import time;time.sleep(6)']);time.sleep(6)"
        report = runtime.supervise([sys.executable, '-c', code], self.out, timeout=1)
        self.assertTrue(report['timeout'])
        self.assertEqual(len(report['before_cleanup']), 2)
        self.assertFalse(report['survivors'])
        self.assertTrue(report['errors'])
        self.assertEqual(json.loads((self.out / 'end.json').read_text())['before_cleanup'],
                         report['before_cleanup'])
        child = report['direct_children'][0]
        samples = (self.out / 'samples.jsonl').read_text().splitlines()
        row = next(p for line in samples for p in json.loads(line)['processes'] if p['pid'] == child)
        self.assertGreater(row['private_bytes'], 0)
        self.assertGreater(row['handles_or_fds'], 0)
        self.assertEqual(row['ppid'], report['root']['pid'])

    def test_leftover_child_after_successful_exit_is_failure(self):
        code = "import subprocess,sys,time;subprocess.Popen([sys.executable,'-c','import time;time.sleep(6)']);time.sleep(.5)"
        report = runtime.supervise([sys.executable, '-c', code], self.out, timeout=3)
        self.assertEqual(report['returncode'], 0)
        self.assertFalse(report['timeout'])
        self.assertEqual(len(report['before_cleanup']), 1)
        self.assertFalse(report['survivors'])
        self.assertIn('processes alive at end', report['errors'])

    def test_failed_sampling_still_reaps_probe(self):
        with patch.object(runtime, 'sample', side_effect=OSError('measurement failed')):
            report = runtime.supervise([sys.executable, '-c', 'import time;time.sleep(6)'], self.out)
        self.assertIn('measurement failed', str(report['errors']))
        self.assertFalse(report['survivors'])

    def test_select_exact_cargo_artifact(self):
        record = dict(reason='compiler-artifact', profile=dict(test=True),
                      target=dict(name='aleph_browser_provider', kind=['lib']),
                      executable='aleph_browser_provider-123abc')
        other = dict(record, target=dict(name='aleph_browser_provider_ipc', kind=['lib']))
        with patch.object(runtime.subprocess, 'run') as run, patch.object(runtime, 'executable', Path):
            run.return_value.stdout = '\n'.join(map(json.dumps, [other, record]))
            self.assertEqual(runtime.find_probe(None, self.out).name, record['executable'])
            self.assertIn('--no-run', run.call_args.args[0])
            with self.assertRaises(ValueError):
                runtime.find_probe('aleph_browser_provider_ipc-123abc', self.out)

    def test_cli_reports_partial_run_and_preserves_evidence(self):
        out = self.out / 'run'
        with patch.object(sys, 'platform', 'darwin'), patch.object(runtime, 'find_probe', return_value='fake'), \
                patch.dict(runtime.os.environ, ALEPH_BROWSER_LIVE_CHROME_PATH=sys.executable), \
                patch.object(runtime, 'supervise', return_value=dict(errors=['timeout'])), patch('builtins.print'):
            self.assertEqual(runtime.main(['--host', 'macos', '--out', str(out)]), 1)
        report = json.loads((out / 'report.json').read_text())
        self.assertEqual(report['observation'], 'incomplete')
        self.assertEqual(report['qualification'], 'unsupported')
        self.assertIn('timeout', report['errors'])

    @unittest.skipIf(sys.platform == 'win32', 'POSIX zombie lifecycle')
    def test_zombie_transition_is_logged_without_stopping_probe(self):
        code = ("import subprocess,sys,time; child=subprocess.Popen([sys.executable,'-c',"
                "'import time;time.sleep(.25)']);time.sleep(.6);child.wait()")
        report = runtime.supervise([sys.executable, '-c', code], self.out, timeout=3)
        self.assertEqual(report['errors'], [])
        self.assertEqual(report['returncode'], 0)
        self.assertTrue(report['sample_gaps'])

    def test_natural_exit_during_grace_is_not_killed(self):
        code = ("import subprocess,sys,time;subprocess.Popen([sys.executable,'-c',"
                "'import time;time.sleep(.8)']);time.sleep(.4)")
        report = runtime.supervise([sys.executable, '-c', code], self.out, timeout=3)
        self.assertEqual(report['errors'], [])
        self.assertEqual(len(report['at_exit']), 1)
        self.assertEqual(report['before_cleanup'], [])
        self.assertEqual(json.loads((self.out / 'exit.json').read_text())['at_exit'], report['at_exit'])

    def test_access_denied_is_not_a_transition(self):
        with patch.object(runtime, 'sample', side_effect=runtime.psutil.AccessDenied()):
            report = runtime.supervise([sys.executable, '-c', 'import time;time.sleep(6)'], self.out)
        self.assertTrue(report['errors'])
        self.assertFalse(report['survivors'])
        self.assertEqual(report['sample_gaps'], [])

    def test_unrelated_measurement_error_during_exit_still_fails(self):
        with patch.object(runtime, 'sample', side_effect=[OSError('broken counter'), OSError('second')]), \
                patch.object(runtime, 'state', side_effect=['gone'] + ['running'] * 8):
            report = runtime.supervise([sys.executable, '-c', 'import time;time.sleep(1)'], self.out)
        self.assertIn('broken counter', str(report['errors']))
        self.assertEqual(report['sample_gaps'], [])

    def test_transient_idle_during_exit_does_not_kill_root(self):
        code = ("import subprocess,sys,time;subprocess.run([sys.executable,'-c',"
                "'import time;time.sleep(.35)']);time.sleep(.25)")
        original = runtime.sample
        seen = []

        def disappearing(process):
            if not isinstance(process, runtime.psutil.Popen):
                seen.append(process.pid)
                if len(seen) == 3:
                    process.wait(timeout=1)
                    raise runtime.psutil.NoSuchProcess(process.pid)
            return original(process)

        with patch.object(runtime, 'sample', disappearing), patch.object(runtime, 'state', return_value='idle'):
            report = runtime.supervise([sys.executable, '-c', code], self.out, timeout=2)
        self.assertEqual(report['errors'], [])
        self.assertEqual(report['sample_gaps'][0]['status'], 'idle')
        self.assertEqual(report['returncode'], 0)
        self.assertEqual(report['before_cleanup'], [])

    def test_blocked_sampling_cannot_extend_deadline(self):
        def blocked(*args, **kwargs):
            time.sleep(2)
            return []

        for name, target in [('sample', runtime), ('children', runtime.psutil.Process)]:
            out = self.out / name
            out.mkdir()
            with self.subTest(name=name), patch.object(target, name, blocked):
                start = time.monotonic()
                report = runtime.supervise([sys.executable, '-c', 'import time;time.sleep(6)'], out, timeout=.2)
                self.assertLess(time.monotonic() - start, 1.2)
                self.assertTrue(report['timeout'])
                self.assertFalse(report['survivors'])
                self.assertTrue((out / 'end.json').is_file())

    def test_windows_sample_uses_private_commit_without_uss(self):
        process = Mock(pid=42)
        process.memory_info.return_value = Mock(private=123, rss=456)
        with patch.object(runtime, 'sys', platform='win32'):
            row = runtime.sample(process)
        process.memory_full_info.assert_not_called()
        self.assertEqual(row['private_bytes'], 123)
        self.assertEqual(row['rss'], 456)

    def test_windows_private_commit_denial_is_a_failure_even_if_gone(self):
        for status in ('running', 'gone'):
            out = self.out / status
            out.mkdir()
            with (self.subTest(status=status), patch.object(runtime, 'sys', platform='win32'),
                  patch.object(runtime, 'state', return_value=status),
                  patch.object(runtime.psutil.Process, 'num_handles', create=True, return_value=1),
                  patch.object(runtime.psutil.Process, 'memory_info', side_effect=runtime.psutil.AccessDenied()),
                  patch.object(runtime.psutil.Process, 'memory_full_info') as full):
                report = runtime.supervise([sys.executable, '-c', 'import time;time.sleep(.5)'], out)
                self.assertEqual(report['memory_metric'], 'Windows private committed bytes')
                for term in ('lower bound', 'phys_footprint', 'USS'):
                    self.assertIn(term, report['memory_metric_note'])
                full.assert_not_called()
                self.assertTrue(report['errors'])
                self.assertEqual(report['sample_gaps'], [])
                self.assertEqual(report['sample_failure']['metric'], 'private_bytes')
                self.assertEqual(report['sample_failure']['status'], status)
                self.assertIn('AccessDenied', report['sample_failure']['error'])

    def test_failed_metric_preserves_immediate_evidence(self):
        with patch.object(runtime, 'private_bytes', side_effect=runtime.psutil.AccessDenied()):
            report = runtime.supervise([sys.executable, '-c', 'import time;time.sleep(3)'], self.out)
        failure = report['sample_failure']
        self.assertEqual(failure['created'], report['root']['created'])
        self.assertEqual(failure['metric'], 'private_bytes')
        self.assertTrue(failure['status'])
        self.assertGreater(failure['elapsed_us'], 0)
        self.assertTrue(report['errors'])

    def test_transient_tree_lookup_is_retried(self):
        code = ("import subprocess,sys;subprocess.run([sys.executable,'-c',"
                "'import time;time.sleep(.4)'])")
        original = runtime.psutil.Process.children
        attempts = []

        def children(process, recursive):
            attempts.append(process.pid)
            if len(attempts) == 1:
                raise runtime.psutil.NoSuchProcess(process.pid)
            return original(process, recursive)

        with patch.object(runtime.psutil.Process, 'children', children):
            report = runtime.supervise([sys.executable, '-c', code], self.out, timeout=2)
        self.assertEqual(report['errors'], [])
        self.assertEqual(report['sample_gaps'][0]['metric'], 'children')
        self.assertEqual(report['returncode'], 0)

    def test_child_launched_during_blocked_root_sample_is_reaped(self):
        entered = self.out / 'sampling'
        finished = self.out / 'natural'
        code = '''import pathlib, subprocess, sys, time
while not pathlib.Path(sys.argv[1]).exists():
    time.sleep(.01)
subprocess.run([sys.executable, '-c',
    'import pathlib, sys, time; time.sleep(1.5); pathlib.Path(sys.argv[1]).touch()', sys.argv[2]])
'''
        release = runtime.threading.Event()

        def blocked(process):
            entered.touch()
            release.wait(3)
            raise RuntimeError('blocked')

        try:
            with patch.object(runtime, 'sample', blocked):
                start = time.monotonic()
                report = runtime.supervise([sys.executable, '-c', code, str(entered), str(finished)],
                                           self.out, timeout=.75)
                elapsed = time.monotonic() - start
        finally:
            release.set()
        self.assertLess(elapsed, 1.5)
        self.assertTrue(report['timeout'])
        self.assertEqual(len(report['observed_children']), 1)
        self.assertEqual(len(report['before_cleanup']), 2)
        self.assertFalse(report['survivors'])
        self.assertFalse(finished.exists())

    def test_blocked_tree_query_does_not_delay_normal_exit(self):
        release = runtime.threading.Event()

        def blocked(*args, **kwargs):
            release.wait(2)
            return []

        try:
            with patch.object(runtime.psutil.Process, 'children', blocked):
                start = time.monotonic()
                report = runtime.supervise([sys.executable, '-c', 'import time;time.sleep(.2)'],
                                           self.out, timeout=4)
                elapsed = time.monotonic() - start
        finally:
            release.set()
        self.assertLess(elapsed, 1.2)
        self.assertEqual(report['returncode'], 0)
        self.assertFalse(report['timeout'])
        self.assertIn('collector still blocked after probe exit', report['errors'])
