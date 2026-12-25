"""Unit tests for the paired end-to-end scorer."""
import json
import tempfile
import unittest
from pathlib import Path

import e2e


def row(version, duration_ms, status="succeeded", scenario="read_write",
        mode="replay", cache="warm", pair_id="p1", **metrics):
    return e2e.new_row(version, scenario, mode, cache, pair_id, status, duration_ms,
                       **metrics)


class SummarizeTest(unittest.TestCase):
    def test_successful_pair_reports_speedup(self):
        result = e2e.summarize([row("baseline", 1000.0), row("candidate", 500.0)])
        self.assertIsNotNone(result["speedup"])
        self.assertAlmostEqual(result["speedup"], 2.0, places=6)
        self.assertEqual(result["failures"], 0)
        self.assertEqual(result["attempts"], 2)
        self.assertEqual(result["success_rate"], 1.0)
        self.assertEqual(result["missing_pairs"], [])

    def test_faster_failure_reports_no_speedup(self):
        result = e2e.summarize([row("baseline", 1000.0),
                                row("candidate", 50.0, status="failed")])
        self.assertIsNone(result["speedup"])
        self.assertIsNone(result["speedup_ci95"])
        self.assertEqual(result["failures"], 1)

    def test_missing_pair_reports_no_speedup(self):
        result = e2e.summarize([row("baseline", 1000.0),
                                row("candidate", 500.0, pair_id="p2")])
        self.assertIsNone(result["speedup"])
        self.assertEqual(result["missing_pairs"], ["p1", "p2"])
        self.assertEqual(result["scenarios"]["replay/read_write/warm"]["successful_pairs"], 0)

    def test_failed_baseline_only_also_blocks_speedup(self):
        result = e2e.summarize([row("baseline", 1000.0, status="timeout"),
                                row("candidate", 500.0)])
        self.assertIsNone(result["speedup"])
        self.assertEqual(result["failures"], 1)

    def test_paired_quantiles_and_bootstrap_interval(self):
        rows = []
        for index, (base, cand) in enumerate([(1000, 900), (1200, 600), (800, 700)]):
            rows.append(row("baseline", base, pair_id=f"p{index}"))
            rows.append(row("candidate", cand, pair_id=f"p{index}"))
        result = e2e.summarize(rows)
        group = result["scenarios"]["replay/read_write/warm"]
        self.assertEqual(group["successful_pairs"], 3)
        self.assertEqual(group["paired_diff_ms"]["p50"], -100.0)
        low, high = result["speedup_ci95"]
        self.assertLessEqual(low, result["speedup"])
        self.assertGreaterEqual(high, result["speedup"])
        self.assertEqual(result["speedup_ci95"], e2e.summarize(rows)["speedup_ci95"])
        self.assertAlmostEqual(result["duration_difference_ms"], 300.0, places=6)
        diff_low, diff_high = result["duration_difference_ci95"]
        self.assertLessEqual(diff_low, result["duration_difference_ms"])
        self.assertGreaterEqual(diff_high, result["duration_difference_ms"])

    def test_equal_weight_over_scenarios(self):
        rows = [row("baseline", 1000.0, scenario="a"), row("candidate", 500.0, scenario="a"),
                row("baseline", 1000.0, scenario="b"), row("candidate", 800.0, scenario="b")]
        result = e2e.summarize(rows)
        # Per-scenario medians are 1000/500 and 1000/800; equal weight mean ratio.
        self.assertAlmostEqual(result["speedup"], 1000.0 / ((500.0 + 800.0) / 2), places=6)

    def test_by_mode_and_cache_breakdown(self):
        rows = [row("baseline", 1000.0, mode="replay", cache="cold"),
                row("candidate", 500.0, mode="replay", cache="cold"),
                row("baseline", 900.0, mode="real", cache="warm"),
                row("candidate", 700.0, mode="real", cache="warm")]
        result = e2e.summarize(rows)
        self.assertIn("replay", result["by_mode"])
        self.assertIn("real", result["by_mode"])
        self.assertIn("cold", result["by_cache"])
        self.assertIn("warm", result["by_cache"])
        self.assertAlmostEqual(result["by_mode"]["replay"]["speedup"], 2.0, places=6)

    def test_breakdown_withholds_speedup_when_a_pair_fails(self):
        rows = [row("baseline", 1000.0, mode="replay", cache="warm"),
                row("candidate", 500.0, mode="replay", cache="warm"),
                row("baseline", 900.0, mode="replay", cache="warm", pair_id="p2"),
                row("candidate", 700.0, mode="replay", cache="warm", pair_id="p2",
                    status="failed")]
        result = e2e.summarize(rows)
        self.assertIsNone(result["by_mode"]["replay"]["speedup"])

    def test_rejects_incomplete_row(self):
        broken = row("baseline", 1000.0)
        del broken["pair_id"]
        with self.assertRaises(ValueError):
            e2e.summarize([broken])

    def test_rejects_single_version(self):
        with self.assertRaises(ValueError):
            e2e.summarize([row("baseline", 1000.0)])

    def test_historical_current_labels(self):
        result = e2e.summarize([row("historical", 1000.0), row("current", 500.0)])
        self.assertEqual(result["baseline"], "historical")
        self.assertEqual(result["candidate"], "current")
        self.assertAlmostEqual(result["speedup"], 2.0, places=6)

    def test_explicit_baseline_label(self):
        result = e2e.summarize([row("v1", 1000.0), row("v2", 500.0)], baseline="v1")
        self.assertEqual(result["baseline"], "v1")
        self.assertEqual(result["candidate"], "v2")

    def test_rejects_unknown_cost_source(self):
        broken = row("baseline", 1000.0)
        broken["cost_source"] = "guess"
        with self.assertRaises(ValueError):
            e2e.summarize([broken])

    def test_raw_metrics_are_kept(self):
        rows = [row("baseline", 1000.0, cost_usd=0.25, input_tokens=100),
                row("candidate", 500.0, cost_usd=0.10, input_tokens=80)]
        result = e2e.summarize(rows)
        raw = result["scenarios"]["replay/read_write/warm"]["raw"]
        self.assertAlmostEqual(raw["cost_usd"], 0.35, places=6)
        self.assertEqual(raw["input_tokens"], 180)
        self.assertEqual(raw["cost_sources"], ["unknown"])


class RowFormatTest(unittest.TestCase):
    def test_new_row_carries_every_required_field(self):
        row = e2e.new_row("baseline", "read_write", "replay", "warm", "p1", "succeeded", 12.5)
        for field in e2e.ROW_FIELDS:
            self.assertIn(field, row)
        self.assertEqual(row["cost_source"], "unknown")

    def test_new_row_accepts_metric_overrides(self):
        row = e2e.new_row("baseline", "read_write", "replay", "warm", "p1", "succeeded",
                           12.5, cost_source="list_price", cost_usd=0.01, retries=2)
        self.assertEqual(row["cost_source"], "list_price")
        self.assertEqual(row["retries"], 2)


class LoadRowsTest(unittest.TestCase):
    def test_loads_jsonl(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "rows.jsonl"
            path.write_text(json.dumps(row("baseline", 1000.0)) + "\n"
                            + json.dumps(row("candidate", 500.0)) + "\n")
            rows = e2e.load_rows(path)
        self.assertEqual(len(rows), 2)
        self.assertEqual(rows[0]["version"], "baseline")

    def test_rejects_malformed_line(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "rows.jsonl"
            path.write_text("{not json}\n")
            with self.assertRaises(ValueError):
                e2e.load_rows(path)


class EnvironmentTest(unittest.TestCase):
    def test_records_version_hardware_and_lock_digest(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "Cargo.lock").write_text("version = 3\n")
            info = e2e.record_environment(root)
        self.assertEqual(len(info["cargo_lock_sha256"]), 64)
        self.assertIn("machine", info)
        self.assertIn("revision", info)


if __name__ == "__main__":
    unittest.main()
