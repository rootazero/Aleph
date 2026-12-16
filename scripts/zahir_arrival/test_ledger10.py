import unittest
from ledger10 import decide
from history import judge
from test_history import case, oracle


class Ledger(unittest.TestCase):
    def test_drained_history(self):
        a = case((1, 2, 3, 4), (1, 4))
        a["reads"][1]["write"] = 1
        for r in a["reads"]:
            r["end"] = 95
        p = decide(a, "delay")
        self.assertEqual(p["verdict"], "unique")
        self.assertEqual({z["k"] for z in p["assignments"]}, {-3, 3})
        self.assertEqual(decide(a, "delay", 0)["verdict"], "unknown")
        a["unknown"] = ["gap"]
        self.assertEqual(decide(a, "delay")["verdict"], "unknown")
        a["operations"][0]["status"] = "noop"
        self.assertRaises(ValueError, decide, a, "delay")

    def test_histories(self):
        for vals in [(1, 1), (0, 2), (1, 2)]:
            for reads in [(1,), (2, 1), (3,)]:
                a = case(vals, reads)
                self.assertEqual(judge(a)["verdict"], oracle(a)["verdict"])
        a = case()
        a["edges"] = [(1, 2), (2, 1)]
        self.assertEqual(judge(a)["verdict"], "violation")

    def test_missing(self):
        self.assertRaises(ValueError, decide, case(), "natural")
