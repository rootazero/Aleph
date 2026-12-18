import unittest
from qa.incremental_edits.crossover.report import paired, summarize
from qa.incremental_edits.crossover.matrix import schedule


class Report(unittest.TestCase):
    def test_paired(self):
        r = paired([1, 2, 100], [3, 101, 101])
        self.assertEqual(r["delta"], 99)
        self.assertEqual(r["pairs"]["median"], 2)
        r = paired([1] * 7, [2] * 6 + [50])
        self.assertEqual(r["pairs"]["outliers"], [49])
        self.assertEqual(r["pairs"]["iqr"], 0)

    def rows(self):
        return [
            r
            | dict(
                seconds=1
                + int(r["version"] == "new" and r["edit"] == "N" and r["round"] <= 6),
                rebuilt=[],
            )
            for r in schedule()
        ]

    def test_gate(self):
        rows = self.rows()
        self.assertTrue(summarize(rows)["gate"])
        for r in rows:
            if (
                r["phase"] == 1
                and r["edit"] == "N"
                and r["round"] == 6
                and r["order"] == "-"
            ):
                r["seconds"] = 1
        self.assertFalse(summarize(rows)["gate"])
        rows = self.rows()
        for r in rows:
            if r["edit"] == "hot" and r["round"] > 3:
                r["seconds"] = 2
        self.assertFalse(summarize(rows)["gate"])

    def test_rebuild(self):
        rows = self.rows()
        for bad in (rows[:-1], rows + [rows[0]]):
            with self.assertRaises(ValueError):
                summarize(bad)
