import io
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import guided_consent as guided
import replay_shell_gates as gates


class GuidedConsentTests(unittest.TestCase):
    def test_freeze_copies_transport_driver_and_rejects_changes(self):
        with tempfile.TemporaryDirectory() as work:
            exe = Path(work) / 'fixture.exe'
            exe.write_bytes(b'fixture')
            artifact = json.dumps({'executable': str(exe), 'profile': {'test': True},
                                   'target': {'name': 'paired_shell_gateway', 'kind': ['test']}})
            with patch.object(guided.subprocess, 'check_output', side_effect=[artifact, 'base']), \
                    patch.object(guided, 'source_version', return_value=guided.BASE):
                entry = guided.build('ipc')
            dest = Path(work) / 'reference'
            guided.freeze(dest, {'ipc': entry})
            exe.unlink()
            copy = Path(guided.frozen(dest, 'ipc')['path'])
            self.assertEqual(copy.read_bytes(), b'fixture')
            copy.write_bytes(b'changed')
            with self.assertRaises(ValueError):
                guided.frozen(dest, 'ipc')

    def test_source_version_distinguishes_driver_from_production(self):
        for status, expected in ((0, guided.BASE), (1, 'candidate')):
            with patch.object(guided.subprocess, 'run') as run:
                run.return_value.returncode = status
                self.assertEqual(guided.source_version('candidate'), expected)
                self.assertIn(guided.BASE, run.call_args.args[0])

    def test_missing_action_is_not_zero_latency(self):
        report = guided.summarize('ipc', [{'pending_100': 2.5}], 'no bound native target')
        self.assertIsNone(report['unavailable']['p95_ms'])
        self.assertEqual(report['unavailable']['count'], 0)
        self.assertTrue(report['unavailable']['reason'])
        self.assertEqual(report['pending_100']['throughput_per_s'], 400)

    def test_compare_does_not_invent_speedup(self):
        record = guided.summarize('ipc', [{'pending_100': 2.5}], 'unbound')
        after = guided.summarize('ipc', [{'pending_100': 1.25}], 'unbound')
        comparison = guided.compare(record, after)
        self.assertEqual(comparison['pending_100']['p95_speedup'], 2)
        self.assertIsNone(comparison['unavailable']['p95_speedup'])
        after['transport'] = 'gateway'
        with self.assertRaises(ValueError):
            guided.compare(record, after)

    def test_empty_or_incomplete_samples_cannot_pass(self):
        for samples in ([], [{'fast_path': 1}, {}], [{'fast_path': -1}]):
            with self.subTest(samples=samples), self.assertRaises(ValueError):
                guided.summarize('ipc', samples, 'unbound')

    def test_gate_rejects_zero_or_skipped(self):
        function, groups = gates.gates()
        names = groups['paired.log']
        self.assertEqual(set(names), {prefix + '_shell_guided_' + case
                                     for prefix in ('guided_ipc::ipc', 'gateway')
                                     for case in ('unbound', 'actor_scope')})
        with tempfile.TemporaryDirectory() as work:
            path = Path(work) / 'paired.log'

            def gate(log):
                path.write_text(log, encoding='utf-8')
                try:
                    gates.replay(function, names, path)
                except ValueError:
                    return False
                return True

            log = ''.join(f'test {name} ... ok\n' for name in names)
            self.assertFalse(gate('running 0 tests\n'))
            self.assertFalse(gate(log.replace(' ... ok', ' ... ignored')))
            self.assertFalse(gate(log.split('\n', 1)[1]))
            self.assertTrue(gate(log))

    def test_python_gate_requires_each_success(self):
        required = ('test_missing_action_is_not_zero_latency',
                    'test_gate_rejects_zero_or_skipped',
                    'test_marker_absent_across_publications')

        def run(names, skipped=()):
            def check(case):
                if case._testMethodName in skipped:
                    case.skipTest('negative control')

            cases = type('GuidedConsentTests', (unittest.TestCase,),
                         {'__module__': 'test_guided_consent', **dict.fromkeys(names, check)})
            suite = unittest.defaultTestLoader.loadTestsFromTestCase(cases)
            return gates.python_gate(suite, stream=io.StringIO())

        self.assertTrue(run(required))
        self.assertFalse(run(()))
        self.assertFalse(run(required, required))
        for name in required:
            with self.subTest(name=name):
                self.assertFalse(run([other for other in required if other != name]))
                self.assertFalse(run(required, [name]))

    def test_panel_gate_requires_executed_cases(self):
        with tempfile.TemporaryDirectory() as work:
            path = Path(work) / 'panel.xml'
            cases = ''.join(f'<testcase name="{name}"></testcase>' for name in (
                'guided_discards_late_session_response', 'guided_no_actions_for_unknown_revision',
                'guided_idle_has_no_polling', 'guided_revision_reconnect_and_verify_only'))
            xml = f'<testsuite>{cases}</testsuite>'
            path.write_text(xml, encoding='utf-8')
            gates.panel_gate(path)
            for tag in ('skipped', 'failure', 'error'):
                path.write_text(xml.replace('</testcase>', f'<{tag}/></testcase>', 1), encoding='utf-8')
                with self.assertRaises(ValueError):
                    gates.panel_gate(path)

    def test_marker_absent_across_publications(self):
        marker = 'ghp_0123456789abcdefghijklmnopqrstuvwx'
        with tempfile.TemporaryDirectory() as work:
            path = Path(work) / 'core.log'
            published = 'tail [REDACTED:github]\nreplay withheld\nerror withheld\nresume verified\n'
            path.write_text(published, encoding='utf-8')
            self.assertNotIn(marker, gates.checked_log(path))
            for split in range(len(marker)):
                path.write_text(published + marker[:split] + '\n' + marker[split:], encoding='utf-8')
                with self.assertRaises(ValueError):
                    gates.checked_log(path)

    def test_prebuilt_candidate_verifies_digest_and_revision_without_build(self):
        with tempfile.TemporaryDirectory() as work:
            exe = Path(work) / 'pair.exe'
            exe.write_bytes(b'candidate')
            digest = guided.sha256(exe)
            revision = guided.subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=guided.ROOT, text=True).strip()
            entry = guided.prebuilt(exe, digest, revision[:10])
            self.assertEqual(entry['driver_revision'], revision)
            self.assertEqual(entry['sha256'], digest)
            with patch.object(guided, 'build', side_effect=AssertionError), \
                    patch.object(guided, 'driver', side_effect=RuntimeError('entered')):
                with self.assertRaisesRegex(RuntimeError, 'entered'):
                    guided.run('ipc', 1, candidate=entry)
            exe.write_bytes(b'changed')
            with self.assertRaises(ValueError):
                guided.prebuilt(exe, digest, guided.BASE)
