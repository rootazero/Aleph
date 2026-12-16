import unittest
from collections import Counter
from schedule10 import period, slots, order


class Schedule(unittest.TestCase):
    def test_continuous_grid(self):
        self.assertEqual(period([99] * 5 + [100] * 15 + [101] * 15), 100)
        a = slots(500_000_000, 100_000_000, 0, "natural")
        self.assertEqual(len(a), 1620)
        self.assertEqual(a[0]["plan"], 490_000_000)
        self.assertEqual(
            next(x["plan"] for x in a if x["round"] == 5 and x["socket"] == 1),
            2_099_000_000,
        )
        s = order("selection")
        self.assertEqual([x[:2] for x in s[10:]], [x[:2] for x in reversed(s[:10])])

    def test_balance(self):
        for v in range(5):
            a = slots(0, 100, v, "natural")
            for j in (1, 2, 3):
                for start in (5, 205):
                    counts = Counter(
                        x["plan"] - 80000000 * x["round"]
                        for x in a
                        if x["socket"] == j and start <= x["round"] < start + 200
                    )
                    self.assertEqual(list(counts.values()), [20] * 10)

    def test_rounding(self):
        for n in (100, 101):
            self.assertEqual(period([1] * 5 + [n] * 15 + [n + 1] * 15), n + n % 2)
        for bad in ([], [0] * 35, [True] * 35):
            self.assertRaises(ValueError, period, bad)
        for bad in (-1, 5, True):
            self.assertRaises(ValueError, slots, 0, 90, bad, "natural")
        self.assertEqual(slots(0, 105, 0, "natural")[0]["plan"], -10)

    def test_controls(self):
        for mode, n in [
            ("delay", 16),
            ("estimate", 35),
            ("sync", 1620),
            ("readonly", 1215),
        ]:
            self.assertEqual(len(slots(0, 100, 0, mode)), n)
        self.assertEqual([x[1] for x in order("validation")], [128, 0, 0, 128])
        a = order("calibration")
        self.assertEqual(len(a), 20)
        self.assertEqual(
            [(x[1], x[3]) for x in a[:4]], [(x[1], x[3]) for x in a[7:3:-1]]
        )
