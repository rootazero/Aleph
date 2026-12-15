import unittest
from fractions import Fraction as F
from statistics9 import quantile, freeze, calibrate, stable, arrival_ok, supported, draw

half = {-1: F(1, 2), 0: F(1, 2)}


def arm(label, n=300, x=100):
    return dict(
        label=label, rows=[(-1 if i % 600 < n else 0, x, 0) for i in range(1200)]
    )


class Statistics(unittest.TestCase):
    def test_cdf_step(self):
        self.assertEqual(quantile([(-1, 10), (0, 100)], half, F(1, 2)), 10)
        self.assertEqual(quantile([(-1, 10), (0, 100)], half, F(51, 100)), 100)

    def test_support(self):
        for size in (400, 800):
            for n in (size - 1, size):
                self.assertEqual(supported({0: n}, {0: F(1)}, size), n == size)
        for n in (29, 30, 59, 60):
            self.assertEqual(
                supported(
                    {0: n, 1: 1200 - n},
                    {0: F(1, 20), 1: F(19, 20)},
                    400 if n < 40 else 800,
                ),
                n in (30, 60),
            )
        a = arm("A1")
        b = arm("A2")
        self.assertTrue(freeze([a, b])["eligible"])
        b["rows"][0] = (-3, 50, 0)
        self.assertFalse(freeze([a, b])["eligible"])
        self.assertFalse(calibrate([(a, b)] * 5, half, [])["eligible"])
        self.assertFalse(calibrate([(arm("A2"), a)] * 5, half, [])["eligible"])

    def test_noise_boundary(self):
        self.assertTrue(stable([F(x, 100) for x in (95, 105, 105, 110, 111)]))
        self.assertFalse(stable([F(x, 100) for x in (95, 105, 105, 111, 111)]))
        a, b = arm("A1"), arm("A2")
        pairs = [(a, b)] * 5
        self.assertTrue(calibrate(pairs, half, [[0] * 5])["eligible"])
        b["rows"][0:20] = [(-1, 130, 0)] * 20
        self.assertFalse(calibrate(pairs, half, [[0] * 5])["eligible"])
        a["rows"][600:] = b["rows"][600:] = arm("A1", x=111)["rows"][600:]
        self.assertIn("drift", str(calibrate(pairs, half, [])["reasons"]))
        self.assertEqual(len(draw()[0]), 10000)

    def test_arrival_joint(self):
        self.assertFalse(arrival_ok([(0, 0)] * 3 + [(F(6, 100), 0), (0, 1000001)]))
        self.assertTrue(arrival_ok([(F(5, 100), 1000000)] * 4 + [(1, 9999999)]))
