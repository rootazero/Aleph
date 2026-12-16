import unittest
from statistics9 import F, draw, stable
from test_support10 import arm
from test_select10 import build
from select10 import select
from calibration10 import calibrate


def pairs():
    return {
        c: [
            tuple(dict(arm(0, c, i), label=label) for label in ("A1", "A2"))
            for i in range(1, 6)
        ]
        for c in (0, 128)
    }


class Calibration(unittest.TestCase):
    def test_omission_order(self):
        from calibration10 import interval

        self.assertEqual(
            interval([F(i) for i in range(5)], [[0] * 5] * 10000)["leave_one_out"],
            [F(5, 2), F(5, 2), 2, F(3, 2), F(3, 2)],
        )

    def test_joint_veto(self):
        f = select(build("selection"))
        held = build("validation")
        balanced, split_lag, common_drift, last_tail = [pairs() for _ in range(4)]
        for i in (0, 1):
            for r in split_lag[0][i][1]["reads"][:61]:
                r["plan"] -= 1000001 + i
        for r in split_lag[0][0][0]["reads"]:
            r["plan"] -= 1000000
        for r in split_lag[0][1][0]["reads"][:60]:
            r["plan"] -= 1000001
        for a, b in common_drift[0]:
            for x in (a, b):
                for r in x["reads"][:600]:
                    r["end"] += 11
        for a, b in last_tail[128]:
            for r in b["reads"][:7]:
                r["end"] += 6
        self.assertEqual(len(draw()[0]), 10_000)
        self.assertTrue(stable([F(21, 20)] * 3 + [F(11, 10), F(6, 5)]))
        self.assertEqual(calibrate(f, held, balanced)["status"], "pass")
        for case in (split_lag, common_drift, last_tail):
            self.assertEqual(calibrate(f, held, case)["status"], "stop")
