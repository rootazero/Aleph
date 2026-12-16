import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import measure


class MeasurementTests(unittest.TestCase):
    def test_summary(self):
        self.assertEqual(measure.summary([1, 2, 3, 4, 5])['p95'], 5)
        self.assertEqual(measure.summary([3, 9, 1, 5])['p50'], 3)
        self.assertEqual(measure.summary(list(range(1, 21)))['p95'], 19)
        self.assertIsNone(measure.summary([])['p50'])

    def test_interruption_never_leaves_a_partial_speedup(self):
        for completed, target in [(1, 5), (5, 6), (5, 5)]:
            with self.subTest(completed=completed, target=target), tempfile.TemporaryDirectory() as folder:
                out = Path(folder)
                argv = ['measure.py', '--base', __file__, '--candidate', measure.__file__,
                        '--pairs', str(target), '--out', folder]

                def run(binary, path, receipt):
                    if path.name == f'{completed + 1:02d}-base':
                        raise KeyboardInterrupt
                    receipt['samples']['start_ms'] = 200 if binary.name == 'test_measure.py' else 2

                with (patch('sys.argv', argv), patch('measure.size', return_value={}),
                      patch('dual.run', run), patch('measure.os', wraps=measure.os) as host,
                      contextlib.redirect_stdout(io.StringIO())):
                    if completed == target:
                        host.getloadavg = lambda: (1.0, 0.5, 0.25)
                    else:
                        del host.getloadavg
                    if completed < target:
                        with self.assertRaises(KeyboardInterrupt):
                            measure.main()
                    else:
                        self.assertEqual(measure.main(), 0)
                report = json.loads((out / 'summary.json').read_text())
                self.assertEqual(report['load'], [1.0, 0.5, 0.25] if completed == target else None)
                metric = report['metrics']['start_ms']
                self.assertEqual(metric['base']['count'], completed)
                self.assertEqual(metric['speedup'], 100 if completed == target else None)
                self.assertIs(metric['reached_100x'], True if completed == target else None)
                self.assertEqual(report['target_pairs'], target)
                self.assertEqual(report['completed_pairs'], completed)
                self.assertIs(report['complete'], completed == target)

    def test_fewer_than_five_pairs_cannot_claim_speedup(self):
        runs = {'base': [{'samples': {'start_ms': 200}, 'errors': []}] * 4,
                'candidate': [{'samples': {'start_ms': 2}, 'errors': []}] * 4}
        self.assertIsNone(measure.compare(runs)['start_ms']['speedup'])
        self.assertIsNone(measure.compare(runs, 4)['start_ms']['speedup'])

    def test_cli_rejects_short_runs(self):
        with tempfile.TemporaryDirectory() as folder:
            argv = ['measure.py', '--base', __file__, '--candidate', __file__, '--pairs', '4', '--out', folder]
            with patch('sys.argv', argv), contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as err:
                measure.main()
            self.assertEqual(err.exception.code, 2)
            self.assertFalse((Path(folder) / 'summary.json').exists())

    def test_missing_or_failed_samples_do_not_count_as_speedups(self):
        runs = {'base': [{'samples': {'start_ms': 200}, 'errors': []} for _ in range(5)],
                'candidate': [{'samples': {'start_ms': 2, 'switch_ms': 1}, 'errors': []} for _ in range(5)]}
        runs['base'][0]['unsupported'] = ['sessions.directory']
        report = measure.compare(runs)
        self.assertIsNone(report['switch_ms']['speedup'])
        self.assertEqual(report['start_ms']['speedup'], 100)
        self.assertTrue(report['start_ms']['reached_100x'])
        runs['candidate'].append({'samples': {}, 'errors': ['timeout']})
        self.assertIsNone(measure.compare(runs)['start_ms']['speedup'])
        runs['candidate'].pop()
        runs['base'][0]['errors'] = ['wrong file']
        self.assertIsNone(measure.compare(runs)['start_ms']['speedup'])

    def test_bytes_and_unsupported_candidate_have_no_speedup(self):
        runs = {'base': [{'samples': {'peak_rss_bytes': 200, 'start_ms': 8}, 'errors': []} for _ in range(5)],
                'candidate': [{'samples': {'peak_rss_bytes': 80, 'start_ms': 2}, 'errors': []} for _ in range(5)]}
        self.assertIsNone(measure.compare(runs)['peak_rss_bytes']['speedup'])
        runs['candidate'][0]['unsupported'] = ['sessions.directory']
        self.assertIsNone(measure.compare(runs)['start_ms']['speedup'])

    def test_failed_launch_keeps_partial_receipts_and_marks_failure(self):
        def fail(binary, out, report):
            report['samples']['start_ms'] = 13
            raise RuntimeError('disconnected')

        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder) / 'one'
            receipt = measure.trial(Path('server'), out, fail)
            self.assertIn('disconnected', receipt['errors'][0])
            self.assertEqual(receipt['samples']['start_ms'], 13)
            self.assertTrue((out / 'run.json').is_file())

    def test_production_scope_keeps_both_ends_of_moves_and_splits_tests(self):
        frozen = {'src/existing.rs'}
        changed = {'src/new.rs', 'src/old.rs', 'interfaces/panel/x.test.tsx',
                   'src/generated/schema.rs', 'docs/plan.md', 'qa/project_cwd/dual.py'}
        scope = measure.scope(frozen, changed)
        self.assertEqual(scope['production'], ['src/existing.rs', 'src/new.rs', 'src/old.rs'])
        self.assertEqual(scope['tests'], ['interfaces/panel/x.test.tsx', 'qa/project_cwd/dual.py'])
        self.assertEqual(scope['generated'], ['src/generated/schema.rs'])
