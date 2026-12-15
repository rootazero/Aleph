import unittest
from statistics9 import F
from schedule10 import order
from test_support10 import arm
from select10 import select, validate, comparable


def build(stage):
    return [arm(v or 0, c, i) for v, c, i, _ in order(stage)]


class Selection(unittest.TestCase):
    def test_winner_and_drift(self):
        equal = build("selection")
        good = build("validation")
        drift = build("validation")
        empty_eligible = build("selection")
        for r in drift[0]["reads"][:122]:
            r["k"] = 0
        for a in empty_eligible:
            for r in a["reads"]:
                r["k"] = 0
        f = select(equal)
        self.assertEqual(f["winner"], 0)
        self.assertEqual(f["weights"][128][0], F(1, 2))
        self.assertEqual(validate(f, good)["status"], "pass")
        self.assertEqual(validate(f, good)["score_delta"], 0)
        self.assertIsNone(validate(f, good[:2])["score_delta"])
        self.assertLess(validate(f, drift)["score_delta"], 0)
        self.assertEqual(validate(f, drift)["status"], "stop")
        self.assertEqual(select(empty_eligible)["status"], "stop")
        good[0]["reads"][0]["k"] = 1
        self.assertEqual(validate(f, good)["status"], "stop")
        self.assertRaises(ValueError, select, equal[::-1])
        equal[0]["reads"][0]["k"] = 2
        self.assertEqual(select(equal)["winner"], 1)

    def test_comparison(self):
        a = dict(lag_rate=0, lag_p95_ns=0)
        b = dict(lag_rate=F(1, 20), lag_p95_ns=1000000)
        self.assertTrue(comparable(a, b))
        b["lag_p95_ns"] += 1
        self.assertFalse(comparable(a, b))
