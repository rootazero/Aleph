"""Tests for the harness admission storage cost measurement.

The measurement separates the write cost of the admission indexes from the
query cost they buy: the same rows are written to an on-disk database with and
without the two indexes used by the admission query, so the extra index
creation, insert and disk cost can be attributed.
"""
from pathlib import Path
import sys
import unittest

HARNESS = Path(__file__).resolve().parent
if str(HARNESS) not in sys.path:
    sys.path.insert(0, str(HARNESS))

import admission


class StorageCostTest(unittest.TestCase):
    def test_indexed_and_plain_runs_hold_the_same_rows(self):
        indexed = admission.storage_cost(64, True)
        plain = admission.storage_cost(64, False)
        self.assertEqual(indexed["rows"], plain["rows"])
        self.assertEqual(indexed["rows"], 64 * 3)

    def test_indexes_occupy_disk_only_when_they_exist(self):
        indexed = admission.storage_cost(64, True)
        plain = admission.storage_cost(64, False)
        self.assertGreater(indexed["index_bytes"], 0)
        self.assertEqual(plain["index_bytes"], 0)
        self.assertGreater(indexed["file_bytes"], plain["file_bytes"])

    def test_every_phase_is_measured(self):
        measured = admission.storage_cost(8, True)
        for phase in ("create_ms", "index_ms", "insert_ms", "commit_ms"):
            self.assertGreaterEqual(measured[phase], 0)
        self.assertGreater(measured["disk_bytes"], 0)
        self.assertEqual(measured["indexed"], True)
        self.assertEqual(measured["count"], 8)


if __name__ == "__main__":
    unittest.main()
