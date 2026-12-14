from unittest import TestCase
from decision import decide, retry_status, slots


class DecisionTests(TestCase):
    def test_combined(self):
        stages = {
            k: dict(arm="B", stage=k, eligible=True)
            for k in ("screen", "formal", "repeat")
        }
        self.assertEqual(decide(stages, True, True), "qualified")
        self.assertEqual(decide(stages, True, None), "unknown")
        self.assertEqual(decide(stages, False, True), "reject")
        for k in stages:
            self.assertEqual(
                decide(stages | {k: dict(stages[k], eligible=False)}, True, True),
                "reject",
            )
            self.assertEqual(
                decide({s: r for s, r in stages.items() if s != k}, True, True),
                "unknown",
            )
            with self.assertRaises(ValueError):
                decide(stages | {k: dict(stages[k], arm="C")}, True, True)

    def test_retries(self):
        self.assertEqual(retry_status([True, True, True]), "unknown")
        self.assertEqual(retry_status([True, True, False]), "accepted")
        with self.assertRaises(ValueError):
            retry_status([False, True, False])
        with self.assertRaises(ValueError):
            retry_status([True] * 3 + [False])

    def test_fixed_slots(self):
        self.assertEqual(
            [slots(i, r) for i in range(5, 105) for r in range(3)].count(100), 30
        )
