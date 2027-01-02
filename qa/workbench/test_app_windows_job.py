import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import Mock, patch

from PIL import Image

import app_windows_job as runner


class WindowsJobTest(unittest.TestCase):
    def setUp(self):
        base = Path('target/qa/m5').resolve()
        base.mkdir(parents=True, exist_ok=True)
        temp = tempfile.TemporaryDirectory(dir=base)
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name)
        self.out = self.base / 'out'
        self.probe = self.base / 'aleph_browser_provider-ab12.exe'
        self.probe.touch(mode=0o700)
        self.proc = Mock(pid=10, _handle=42)
        self.proc.poll.return_value = None
        self.proc.wait.return_value = 123
        self.job = Mock()
        self.empty = dict(members=[], assigned=0, active=0, peak=1024)
        self.live = dict(members=[10, 11, 12], assigned=4, active=3, peak=4096)
        self.job.sample.side_effect = [self.empty, dict(self.empty, members=[10], active=1, assigned=1),
                                       self.live, self.empty, self.empty]
        self.rows = [dict(event=name, elapsed_us=i, data={})
                     for i, name in enumerate(runner.runtime.EVENTS[:7])]
        self.rows[3]['data'] = {'test_pid': 11}
        self.rows[4]['data'] = {'pid': 12}
        self.rows[6]['data'] = {'png': 'before.png'}
        self.launch = Mock(side_effect=self.spawn)

    def spawn(self, command, **kwargs):
        self.assertEqual(command[-6:], [str(self.probe), runner.runtime.PROBE, '--exact', '--ignored',
                                        '--nocapture', '--test-threads=1'])
        self.directory = Path(kwargs['env']['ALEPH_APP_QA_OUT'])

        def release(token):
            self.job.assign.assert_called_once_with(42)
            self.assertEqual(token, b'start\n')
            self.directory.mkdir()
            (self.directory / '.tmpABC').mkdir()
            (self.directory / '.tmpABC' / 'profile').write_bytes(b'private')
            (self.directory / 'events.jsonl').write_bytes(
                b''.join(json.dumps(row).encode() + b'\n' for row in self.rows))
            Image.new('RGB', (8, 8)).save(self.directory / 'before.png')
        self.proc.stdin.write.side_effect = release
        return self.proc

    def run_probe(self, kill=True):
        args = ['--out', str(self.out), '--probe', str(self.probe)]
        with (patch.object(runner, 'Job', return_value=self.job),
              patch.object(runner, 'windows_host', return_value=True),
              patch.object(runner.subprocess, 'Popen', self.launch),
              patch.dict(os.environ, ALEPH_BROWSER_LIVE_CHROME_PATH=str(self.probe))):
            return runner.main(args + (['--stop-after-frame'] if kill else []))

    def observe(self, expected=1, kill=True):
        result = self.run_probe(kill)
        report = json.loads((self.out / 'job.json').read_text())
        self.assertEqual(result, expected, report['errors'])
        self.assertEqual(report['qualification'], 'unsupported')
        self.assertEqual(bool(report['errors']), expected == 1)
        self.job.close.assert_called_once()
        return report

    def test_frame_stop_preserves_only_evidence(self):
        report = self.observe(2)
        self.assertEqual(report['kill_live_browser'], 12)
        self.assertEqual(report['job_peak_bytes'], 4096)
        self.assertEqual(report['before_stop']['active'], 3)
        self.assertEqual(report['after_stop']['members'], [])
        self.assertEqual(report['after_stop']['active'], 0)
        self.job.stop.assert_called_once()
        self.assertFalse(self.directory.parent.exists())
        self.assertEqual({p.name for p in self.out.iterdir()},
                         {'probe.log', 'job.json', 'before.png', 'events.jsonl'})

    def test_normal_uses_runtime_validation(self):
        self.proc.poll.side_effect = [None, 0, 0]
        self.proc.wait.return_value = 0
        with patch.object(runner.runtime, 'validate', return_value={}) as validate:
            self.observe(2, kill=False)
        self.assertEqual(validate.call_args.args[2], 11)
        self.assertIn(12, validate.call_args.args[3])

    def test_no_frame_cannot_trigger_stop(self):
        self.rows.pop()
        self.proc.poll.side_effect = [None, 0, 0]
        self.assertNotIn('kill_live_browser', self.observe())

    def test_browser_gone_at_frame(self):
        self.live['members'].remove(12)
        self.proc.poll.side_effect = [None, 0, 0]
        self.assertNotIn('kill_live_browser', self.observe())

    def test_natural_exit_racing_stop_fails(self):
        self.proc.wait.return_value = 0
        self.observe()

    def test_timeout_stops_and_cleans(self):
        self.job.sample.side_effect = [self.empty, dict(self.empty, members=[10], assigned=1, active=1), self.empty]
        with patch.object(runner, 'TIMEOUT', 0):
            self.assertIn('timeout', str(self.observe()['errors']))
        self.job.stop.assert_called_once()
        self.assertFalse(self.directory.parent.exists())

    def test_assignment_failure_cannot_release_gate(self):
        self.job.sample.side_effect = [self.empty, self.empty]
        self.job.assign.side_effect = OSError('assignment failed')
        self.observe()
        self.proc.stdin.write.assert_not_called()
        self.proc.kill.assert_called_once()
        self.assertFalse(self.directory.parent.exists())

    def test_stop_error_preserves_private_directory(self):
        self.job.stop.side_effect = OSError('stop failed')
        self.observe()
        self.assertTrue((self.out / 'events.jsonl').exists())
        self.assertTrue(self.directory.exists())

    def test_nonempty_after_stop_blocks_cleanup(self):
        with patch.object(runner, 'DRAIN_SECONDS', 0):
            self.empty = dict(self.empty, active=1)
            self.job.sample.side_effect = [dict(self.empty, active=0), dict(self.empty, members=[10], assigned=1),
                                           self.live, self.empty]
            self.observe()
        self.assertTrue(self.directory.exists())

    def test_peak_over_limit_fails(self):
        self.live['peak'] = 256 * 1024**2 + 1
        self.observe()

    def test_preexisting_output_rejected(self):
        self.out.mkdir()
        with patch.object(runner, 'windows_host', return_value=True):
            self.assertEqual(runner.main(['--probe', str(self.probe), '--out', str(self.out)]), 1)
        self.assertFalse(list(self.out.iterdir()))

    def test_replaced_private_root_rejected(self):
        def replace():
            root = self.directory.parent
            root.rename(self.base / 'original')
            root.symlink_to(self.base / 'original', target_is_directory=True)
        self.job.stop.side_effect = replace
        self.observe()
        self.assertTrue(self.directory.exists())
        self.assertFalse((self.out / 'events.jsonl').exists())

    def test_linked_evidence_never_copied(self):
        def replace():
            image = self.directory / 'before.png'
            image.unlink()
            image.symlink_to(self.probe)
        self.job.stop.side_effect = replace
        self.observe()
        self.assertFalse((self.out / 'before.png').exists())
        self.assertTrue(self.probe.exists())

    def test_argument_error_is_failure(self):
        self.assertEqual(runner.main(['--command', 'other']), 1)

    def test_non_windows_host_never_launches(self):
        with patch.object(runner, 'windows_host', return_value=False):
            self.assertEqual(runner.main(['--probe', str(self.probe), '--out', str(self.out)]), 1)
        self.assertFalse(self.out.exists())

    def test_frame_missing_screenshot_fails(self):
        self.job.stop.side_effect = lambda: (self.directory / 'before.png').unlink()
        self.observe()

    def test_listing_alone_blocks_cleanup(self):
        self.job.sample.side_effect = [self.empty, dict(self.empty, members=[10], assigned=1, active=1),
                                       self.live, dict(self.empty, members=[12])]
        with patch.object(runner, 'DRAIN_SECONDS', 0):
            self.observe()
        self.assertTrue(self.directory.exists())

    def test_nested_link_blocks_cleanup(self):
        def link():
            (self.directory / '.tmpABC' / 'outside').symlink_to(self.base, target_is_directory=True)
        self.job.stop.side_effect = link
        self.observe()
        self.assertTrue(self.probe.exists())
        self.assertTrue(self.directory.exists())

    def test_bad_event_still_drains(self):
        self.rows[0] = {}
        report = self.observe()
        self.assertTrue(report['cleaned'] and report['drained'])
        self.job.stop.assert_called_once()

    def test_exit_before_first_sample_fails(self):
        self.proc.poll.return_value = 0
        self.proc.wait.return_value = 0
        self.job.sample.side_effect = [self.empty, dict(self.empty, members=[10], assigned=1, active=1), self.empty, self.empty]
        self.assertTrue(self.observe()['cleaned'])

    def test_job_query_reads_system_peak_and_checks_limit(self):
        job = runner.Job.__new__(runner.Job)
        job.handle = 100
        cap = runner.LIMIT

        def query(handle, kind, pointer, size, returned):
            data = pointer._obj
            if kind == 3:
                data.assigned, data.length, data.ids[0] = 3, 1, 12
            elif kind == 1:
                data.active = 2
            elif kind == 9:
                data.basic.flags, data.cap = 0x2200, cap
                data.peak_job, data.peak_process = 12345, 6789
        job.query = query
        self.assertEqual(job.sample(), dict(members=[12], assigned=3, active=2, peak=12345))
        cap -= 1
        with self.assertRaises(ValueError):
            job.sample()

    def test_normal_rejects_browser_outside_job(self):
        self.live['members'].remove(12)
        self.proc.poll.side_effect = [None, 0, 0]
        self.proc.wait.return_value = 0
        with patch.object(runner.runtime, 'validate', return_value={}) as validate:
            self.observe(1, kill=False)
        validate.assert_not_called()

    def timed_samples(self, *samples):
        clock = Mock(return_value=0)
        self.enterContext(patch.object(runner.time, 'monotonic', clock))
        self.enterContext(patch.object(runner.time, 'sleep'))
        gate = dict(self.empty, members=[10], active=1, assigned=1)
        sequence = iter([(0, self.empty), (0, gate), *samples])

        def sample():
            clock.return_value, result = next(sequence)
            return result
        self.job.sample.side_effect = sample

    def normal_exit(self, expected):
        self.proc.poll.side_effect = [None, 0, 0]
        self.proc.wait.return_value = 0
        with patch.object(runner.runtime, 'validate', return_value={}):
            return self.observe(expected, kill=False)

    def test_normal_survivor_requires_fallback_and_fails(self):
        survivor = dict(self.empty, members=[12], active=1, assigned=1)
        self.timed_samples((0, self.live), (2, survivor), (2.1, self.empty))
        report = self.normal_exit(1)
        self.assertEqual(report['before_stop']['members'], [12])
        self.assertTrue(report['drained'] and report['cleaned'])
        self.job.stop.assert_called_once()

    def test_normal_can_drain_within_two_seconds(self):
        self.timed_samples((0, self.live), (0, self.live), (2, self.empty), (2, self.empty))
        report = self.normal_exit(2)
        self.assertTrue(runner.empty(report['before_stop']))

    def test_late_natural_drain_fails_even_when_empty(self):
        self.timed_samples((0, self.live), (2.01, self.empty), (2.02, self.empty))
        report = self.normal_exit(1)
        self.assertTrue(report['cleaned'])

    def test_probe_exited_before_frame_stop(self):
        def publish_frame(_):
            if runner.time.sleep.call_count == 1:
                with (self.directory / 'events.jsonl').open('ab') as stream:
                    stream.write(json.dumps(frame).encode() + b'\n')
        frame = self.rows.pop()
        self.proc.poll.side_effect = lambda: 0 if runner.time.sleep.call_count >= 2 else None
        self.timed_samples((0, self.live), (0, dict(self.live, members=[10, 12])),
                           (0, self.empty), (0, self.empty))
        runner.time.sleep.side_effect = publish_frame
        report = self.observe()
        self.assertNotIn('kill_live_browser', report)
        self.assertEqual(report['root_exit'], 0)
        self.assertTrue(report['cleaned'])

    def test_late_stop_drain_fails_but_cleans(self):
        self.timed_samples((0, self.live), (2.99, self.live), (3.01, self.empty))
        report = self.observe()
        self.assertTrue(report['drained'] and report['cleaned'])
        self.assertFalse(report['drained_on_time'])
        self.assertFalse(self.directory.parent.exists())

    def test_gate_wait_timeout_still_checks_job_and_cleans(self):
        self.proc.wait.side_effect = runner.subprocess.TimeoutExpired('gate', 6)
        report = self.observe()
        self.assertTrue(report['drained'] and report['cleaned'])

    def test_nonempty_corrupt_screenshot_fails(self):
        self.job.stop.side_effect = lambda: (self.directory / 'before.png').write_bytes(b'image')
        self.observe()

    def simulate_cleanup(self, action):
        self.now = 0
        self.remove = runner.shutil.rmtree
        self.enterContext(patch.object(runner.time, 'monotonic', lambda: self.now))
        self.enterContext(patch.object(runner.time, 'sleep', self.advance))
        return self.enterContext(patch.object(runner.shutil, 'rmtree', side_effect=action))

    def advance(self, seconds):
        self.now += seconds

    @staticmethod
    def permission_error(code):
        exc = PermissionError(13, 'LOCK')
        exc.winerror = code
        return exc

    def test_sharing_violation_after_partial_cleanup(self):
        def remove(root):
            self.assertEqual(root, self.directory.parent)
            self.assertTrue((self.out / 'events.jsonl').exists())
            if delete.call_count == 1:
                (self.directory / 'events.jsonl').unlink()
                raise self.permission_error(32)
            self.remove(root)
        delete = self.simulate_cleanup(remove)
        report = self.observe(2)
        self.assertEqual(report['cleanup_retries'], 1)
        self.assertGreater(report['cleanup_ms'], 0)
        self.assertTrue(report['cleaned'])
        self.assertFalse(self.directory.parent.exists())

    def test_persistent_sharing_violation_is_bounded(self):
        delete = self.simulate_cleanup(self.permission_error(32))
        report = self.observe()
        self.assertGreater(delete.call_count, 1)
        self.assertLessEqual(delete.call_count, 21)
        self.assertEqual(report['cleanup_retries'], delete.call_count - 1)
        self.assertLessEqual(report['cleanup_ms'], 1000)
        self.assertFalse(report['cleaned'])
        self.assertTrue(self.directory.exists())

    def test_other_permission_error_does_not_retry(self):
        delete = self.simulate_cleanup(self.permission_error(5))
        report = self.observe()
        delete.assert_called_once()
        self.assertEqual(report['cleanup_retries'], 0)
        self.assertFalse(report['cleaned'])

    def test_private_directory_replaced_before_retry(self):
        def replace(root):
            root.rename(self.base / 'original')
            root.mkdir()
            raise self.permission_error(32)
        delete = self.simulate_cleanup(replace)
        report = self.observe()
        self.assertIn('replaced directory', str(report['errors']))
        delete.assert_called_once()
        self.assertTrue(self.directory.parent.exists())

    def test_nested_link_inserted_before_retry(self):
        def replace(root):
            (self.directory / '.tmpABC' / 'outside').symlink_to(self.base, target_is_directory=True)
            raise self.permission_error(32)
        delete = self.simulate_cleanup(replace)
        report = self.observe()
        self.assertIn('link or reparse point', str(report['errors']))
        delete.assert_called_once()
        self.assertTrue(self.probe.exists())

    def test_late_retry_success_is_incomplete(self):
        def remove(root):
            if delete.call_count == 1:
                raise self.permission_error(32)
            self.remove(root)
            self.advance(1)
        delete = self.simulate_cleanup(remove)
        report = self.observe()
        self.assertTrue(report['cleaned'])
        self.assertGreater(report['cleanup_ms'], 1000)
        self.assertIn('deadline', str(report['errors']))

    def test_output_replaced_before_retry(self):
        def replace(root):
            original = self.base / 'original'
            self.out.rename(original)
            self.out.mkdir()
            (original / root.name).rename(root)
            raise self.permission_error(32)
        delete = self.simulate_cleanup(replace)
        self.assertEqual(self.run_probe(), 1)
        delete.assert_called_once()
        self.assertGreater(self.now, 0)
        self.assertTrue(self.directory.exists())
        self.assertFalse((self.out / 'job.json').exists())

    def test_sleep_crossing_deadline_prevents_retry(self):
        delete = self.simulate_cleanup(self.permission_error(32))
        self.enterContext(patch.object(runner.time, 'sleep', lambda _: self.advance(1.01)))
        report = self.observe()
        delete.assert_called_once()
        self.assertEqual(report['cleanup_retries'], 0)
        self.assertGreater(report['cleanup_ms'], 1000)
        self.assertFalse(report['cleaned'])

    def test_reparse_point_inserted_before_retry(self):
        original = Path.lstat

        def lstat(path):
            if delete.call_count and path.name == '.tmpABC':
                return Mock(st_mode=original(path).st_mode,
                            st_file_attributes=runner.stat.FILE_ATTRIBUTE_REPARSE_POINT)
            return original(path)
        delete = self.simulate_cleanup(self.permission_error(32))
        with patch.object(Path, 'lstat', lstat):
            report = self.observe()
        self.assertIn('link or reparse point', str(report['errors']))
        delete.assert_called_once()
        self.assertTrue(self.directory.exists())
