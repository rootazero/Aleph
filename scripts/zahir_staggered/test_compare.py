import unittest
from compare import classify, balanced, pair, threshold, verdict, interference, layout


class CompareTests(unittest.TestCase):
    def test_frozen_floor(self):
        self.assertEqual(threshold(0.02, 0.01), 0.10)
        self.assertEqual(threshold(0.123456, 0.09), 0.246912)
        self.assertEqual(threshold(0.05, 0.125), 0.25)

    def test_ties_and_single_cell_veto(self):
        self.assertEqual(classify([0.989, 0.99, 1.01, 1.011]), (1, 2, 1))
        for stage, limit, total in [
            ("screen", 4, 5),
            ("formal", 16, 20),
            ("repeat", 4, 5),
        ]:
            yes = [0.7] * limit + [1.0] * (total - limit)
            bad = yes.copy()
            bad[0] = 1.0
            self.assertFalse(verdict(stage, bad, 0.1, 0.9))
            self.assertTrue(verdict(stage, yes, 0.1, 0.9))
            if stage != "screen":
                self.assertFalse(verdict(stage, yes, 0.1, 1.0))
                self.assertFalse(verdict(stage, yes, 0.31, 0.9))
            with self.assertRaises(ValueError):
                verdict(stage, yes[:-1], 0.1, 0.9)

    def test_match(self):
        a = dict(pid=1, output=("digest", 1), mount="extra", mode="stagger", index=1)
        b = dict(a, pid=2)
        pair(a, b)
        for k, v in [
            ("pid", 1),
            ("output", ("other", 1)),
            ("mount", "default"),
            ("index", 0),
            ("mode", "idle"),
        ]:
            with self.assertRaises(ValueError):
                pair(a, dict(b, **{k: v}))

    def test_equal_weight(self):
        self.assertEqual(balanced([1] * 99, [3]), [1, 3, 3])
        self.assertIsNone(balanced([], [1]))

    def test_interference(self):
        h = dict(time=1, swap=2, busy=[], pressure=1)
        self.assertFalse(interference([h, dict(h, time=2)]))
        for key, value in [("swap", 3), ("busy", ["cargo"]), ("pressure", 4)]:
            self.assertTrue(interference([h, dict(h, time=2, **{key: value})]))
        with self.assertRaises(ValueError):
            interference([h, h])

    def test_order(self):
        jobs = list(layout("B", "screen"))
        self.assertEqual(len(jobs), 20)
        self.assertEqual([x[-1] for x in jobs[:2]], ["A", "B"])
        self.assertEqual([x[-1] for x in jobs[4:6]], ["B", "A"])
