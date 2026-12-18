import unittest
from qa.incremental_edits.crossover.matrix import (
    schedule,
    manifest,
    validate_rows,
    sources,
)
from qa.incremental_edits.edits import variants, digest


class Matrix(unittest.TestCase):
    def test_balance(self):
        rows = schedule()
        self.assertEqual(len(rows), 140)
        for phase in [1, 2]:
            block = [r for r in rows if r["phase"] == phase]
            for v in ["old", "new"]:
                self.assertEqual(
                    sum(r["edit"] == "hot" and r["version"] == v for r in block), 7
                )
            for n in range(1, 8):
                run = [r for r in block if r["round"] == n and r["edit"] != "hot"]
                labels = ["N+", "C-", "N-", "C+"]
                k = (n - 1) % 4
                labels = labels[k:] + labels[:k]
                self.assertEqual(
                    [r["edit"] + r["order"] for r in run[::2]],
                    labels if phase == 1 else labels[::-1],
                )
                for r in run:
                    self.assertEqual(
                        r["direction"], "AB" if (phase + n) % 2 == 0 else "BA"
                    )
                    self.assertEqual(
                        r["slot"] == "X", (r["version"] == "old") == (phase == 1)
                    )

    def test_keys(self):
        rows = schedule()
        validate_rows(rows)
        for bad in (rows[:-1], rows + rows[:1], [rows[70]] + rows[1:]):
            with self.assertRaises(ValueError):
                validate_rows(bad)

    def test_inputs(self):
        self.assertEqual(set(manifest()), {"N", "C", "rpc"})
        for e in ["N", "C"]:
            s = sources()[e]
            self.assertEqual(len(s["A"]), len(s["B"]))
            self.assertNotEqual(s["A"], s["B"])
        for sha in ("bad", digest(b"xx")):
            with self.assertRaises(ValueError):
                variants(b"xx", dict(anchor="x", sha=sha))
