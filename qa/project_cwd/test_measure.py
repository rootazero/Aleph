import tempfile
import unittest
from pathlib import Path

import measure


class MeasurementTests(unittest.TestCase):
    def test_summary(self):
        self.assertEqual(measure.summary([1, 2, 3, 4, 5])['p95'], 5)
        self.assertEqual(measure.summary([3, 9, 1, 5])['p50'], 3)
        self.assertEqual(measure.summary(list(range(1, 21)))['p95'], 19)
        self.assertIsNone(measure.summary([])['p50'])

    def test_missing_or_failed_samples_do_not_count_as_speedups(self):
        runs = {'base': [{'samples': {'start_ms': 200}, 'errors': []}],
                'candidate': [{'samples': {'start_ms': 2, 'switch_ms': 1}, 'errors': []}]}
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
        runs = {'base': [{'samples': {'peak_rss_bytes': 200, 'start_ms': 8}, 'errors': []}],
                'candidate': [{'samples': {'peak_rss_bytes': 80, 'start_ms': 2}, 'errors': []}]}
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
