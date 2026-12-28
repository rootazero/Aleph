import unittest

from fixed_cost import covered_ns, discovery


class TimingTests(unittest.TestCase):
    def test_overlapping_intervals(self):
        self.assertEqual(covered_ns([(1, 5), (3, 8)]), 7)
        self.assertEqual(covered_ns([(12, 15), (1, 8), (2, 4)]), 10)
        with self.assertRaises(ValueError):
            covered_ns([(4, 3)])

    def test_first_poll_ready(self):
        self.assertEqual(covered_ns([]), 0)
        result = discovery([(11, 18)])
        self.assertEqual(result['between_queries_ns'], 0)
        self.assertEqual(result['status_ns'], 7)
        self.assertEqual(result['lag_bounds_ns'], [0, None])

    def test_last_negative_only_bounds_readiness(self):
        result = discovery([(2, 6), (56, 67), (117, 122)])
        self.assertEqual(result['status_ns'], 20)
        self.assertEqual(result['between_queries_ns'], 100)
        self.assertEqual(result['lag_bounds_ns'], [0, 66])
        for invalid in ([], [(8, 7)], [(1, 4), (3, 6)]):
            with self.assertRaises(ValueError):
                discovery(invalid)
