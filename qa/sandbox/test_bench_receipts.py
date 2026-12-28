from pathlib import Path
import statistics
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from bench_receipts import percentile, summarize


def receipts(offset=0):
    lines = []
    for pair in range(35):
        for index in range(2):
            sequence = 2 * pair + index + 1
            allowed = index != pair % 2
            staged = (offset + pair + 1) * 1_000_000
            grant = 500_000 if allowed else 0
            total = staged + grant + 250_000
            lines.append(f"receipt,{pair},{sequence},{str(allowed).lower()},{staged},{grant},{total}")
    return lines


class BenchReceiptsTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)

    def log(self, name, lines):
        path = self.folder / name
        path.write_text("\n".join(["running 1 test", *lines, "test result: ok"]))
        return path

    def test_nearest_rank_and_invalid_samples(self):
        self.assertEqual(percentile(list(range(1, 21)), 95), 19)
        self.assertEqual(statistics.median([1, 2]), 1.5)
        self.assertEqual(percentile([3, 1, 2], 95), 3)
        for values, p in [([], 95), ([1], 0), ([1], 101)]:
            with self.subTest(values=values, p=p), self.assertRaises(ValueError):
                percentile(values, p)

    def test_incomplete_or_duplicate_pair(self):
        with self.assertRaises(ValueError):
            summarize([])
        lines = receipts()
        for name, invalid in {
            "empty": [],
            "missing_pair": lines[2:],
            "missing_decision": lines[1:],
            "duplicate_sequence": [lines[0], "receipt,0,1,true,1,2,3", *lines[2:]],
            "duplicate_decision": [lines[0], "receipt,0,2,false,1,0,3", *lines[2:]],
            "wrong_pair": ["receipt,1,1,false,1,0,3", *lines[1:]],
            "invalid_decision": ["receipt,0,1,no,1,0,3", *lines[1:]],
            "negative_staged": ["receipt,0,1,false,-1,0,3", *lines[1:]],
            "negative_grant": [lines[0], "receipt,0,2,true,1,-1,3", *lines[2:]],
            "negative_total": ["receipt,0,1,false,0,0,-1", *lines[1:]],
            "excess": [lines[0], "receipt,0,2,true,2,2,3", *lines[2:]],
            "malformed": [*lines, "receipt,0,2"],
        }.items():
            with self.subTest(name=name), self.assertRaises(ValueError):
                summarize([self.log(name, invalid)])

    def test_summarize_pools_samples_and_preserves_round_order(self):
        logs = [self.log("b.log", receipts(35)), self.log("a.log", receipts())]
        summary = summarize(logs)
        rounds = summary["rounds"]
        self.assertEqual([item["log"] for item in rounds], list(map(str, logs)))
        self.assertEqual(rounds[0]["allowed"]["count"], 35)
        self.assertEqual(rounds[1]["denied"]["staged_ms"], {"p50": 18, "p95": 34})
        allowed = summary["combined"]["allowed"]
        denied = summary["combined"]["denied"]
        self.assertEqual(allowed["count"], 70)
        self.assertEqual(denied["count"], 70)
        self.assertEqual(allowed["staged_ms"], {"p50": 35.5, "p95": 67})
        self.assertEqual(allowed["grant_ms"], {"p50": 0.5, "p95": 0.5})
        self.assertEqual(allowed["total_ms"], {"p50": 36.25, "p95": 67.75})
        self.assertEqual(denied["grant_ms"], {"p50": 0, "p95": 0})
        self.assertEqual(denied["total_ms"], {"p50": 35.75, "p95": 67.25})
