import unittest

from workflow_compare import comparable, execution_result, summarize


class Comparison(unittest.TestCase):
    def test_unmatched_samples(self):
        a = {'side': 'baseline', 'case': 'describe', 'sample': 0, 'result': {'template': 't'}, 'ns': 8}
        b = dict(a, side='candidate', ns=4)
        self.assertTrue(comparable([a, b]))
        for patch in ({'side': 'baseline'}, {'result': {}}, {'sample': 1}, {'case': 'list'},
                      {'ns': 0}, {'error': 'not found'}):
            self.assertFalse(comparable([a, dict(b, **patch)]))
        self.assertFalse(comparable([a]))
        self.assertTrue(comparable([b, a]))

    def test_execution_requires_equivalent_work(self):
        task = ('run', 'qa-probe', 'check', 'explore', 'team', 'Inspect qa-input and reply with OK.',
                'completed', 'QA workflow OK')
        before = execution_result(task, 'team')
        after = execution_result((*task[:4], None, *task[5:]), None)
        self.assertEqual(before, after)
        for column, wrong in enumerate(('', 'other', 'other', 'main', None, 'other', 'failed', 'unexpected')):
            with self.subTest(column=column), self.assertRaises(ValueError):
                execution_result((*task[:column], wrong, *task[column + 1:]), 'team')

    def test_nearest_rank_and_throughput(self):
        stats = summarize(list(range(1, 21)))
        self.assertEqual(stats['p95_ns'], 19)
        self.assertEqual(stats['median_ns'], 10.5)
        self.assertAlmostEqual(stats['ops_s'], 20e9 / 210)
