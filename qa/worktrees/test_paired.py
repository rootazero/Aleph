import unittest

import paired


class PairedTests(unittest.TestCase):
    def test_balance_and_pool_only_warm_samples(self):
        self.assertEqual(list(paired.order(2)), ['base', 'head', 'head', 'base'] * 2)
        runs = [{'gateway': {'pty_attach': {'cold_ms': 999, 'warm_ms': [a, a + 1]}}}
                for a in (1, 3)]
        summary = paired.pool(runs, 'gateway', 'pty_attach')
        self.assertEqual(summary['count'], 4)
        self.assertEqual(summary['p50'], 2)
        self.assertLessEqual(summary['p95'], 4)
