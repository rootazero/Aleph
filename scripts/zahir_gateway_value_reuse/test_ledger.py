import unittest
from ledger import build_ledger, delta, receipt
from service import NAMES


class Ledger(unittest.TestCase):
    def test_gap_and_repeat(self):
        ops = [dict(id=i, status="applied", epoch="o", delta={"a": i}) for i in (1, 2)]
        case = dict(anchor={"a": 12}, final={"a": 15}, epoch="o", operations=ops)
        self.assertTrue(build_ledger(case)["unknown"])
        self.assertFalse(build_ledger(case)["batches"])
        case["final"]["a"] = 14
        self.assertEqual(
            [b["ordinal"] for b in build_ledger(case)["batches"]], [0, 1, 2]
        )
        for key, value in [("epoch", "old"), ("id", 1)]:
            self.assertTrue(
                build_ledger(
                    dict(case, operations=[ops[0], dict(ops[1], **{key: value})])
                )["contradictions"]
            )
        for status in ("failed-refresh", "restart", "withdrawal"):
            self.assertTrue(
                build_ledger(dict(case, operations=[dict(ops[0], status=status)]))[
                    "unknown"
                ]
            )

    def test_retained_rows(self):
        self.assertEqual(delta({"x": 9, "y": 1}, {"x": 1}, 10), {"x": 10, "y": 1})
        for status in ("noop", "rollback", "exhausted"):
            op = dict(id=1, status=status, epoch="o", delta={}, verified=False)
            case = dict(anchor={"x": 12}, final={"x": 12}, epoch="o", operations=[op])
            self.assertTrue(build_ledger(case)["unknown"])
            op["verified"] = True
            self.assertFalse(build_ledger(case)["unknown"])

    def test_wrong_receipt(self):
        d = [
            dict(
                new_value=100,
                old_value=99,
                path="search.backends." + k + ".min_request_interval_ms",
            )
            for k in NAMES
        ]
        r = dict(
            diff=d,
            success=True,
            live_applied=["search"],
            applied_sections=["search"],
            warnings=[],
            reload_impact=dict(kind="live"),
        )
        receipt(r, 99, 100)
        for v in [
            dict(r, diff=d[1:]),
            dict(r, diff=d[1:] + d[1:2]),
            dict(r, live_applied=[]),
        ]:
            with self.assertRaises(ValueError):
                receipt(v, 99, 100)
