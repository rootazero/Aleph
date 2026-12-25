"""Unit tests for the paired end-to-end scorer."""
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import e2e


def row(version, duration_ms, status="succeeded", scenario="read_write",
        mode="replay", cache="warm", pair_id="p1", **metrics):
    return e2e.new_row(version, scenario, mode, cache, pair_id, status, duration_ms,
                       **metrics)


class SummarizeTest(unittest.TestCase):
    def test_matrix_details_keep_failed_batches_and_flatten_observed_turns(self):
        import matrix_details
        rows = [row("baseline", 10, batch=1, turn_ms=[2, 4]),
                row("candidate", 5, batch=1, first_token_ms=None),
                row("baseline", 10, batch=2, pair_id="p2"),
                row("candidate", 1, "failed", batch=2, pair_id="p2", first_token_ms=1)]
        result = matrix_details.describe(rows)
        self.assertIsNone(result["paired"]["speedup"])
        self.assertEqual(result["batches"], {1: 2, 2: None})
        self.assertEqual(result["baseline"]["turn_ms"], [2, 4])
        self.assertIsNone(result["candidate"]["first_token_ms"])

    def test_matrix_details_select_versions_before_grouping(self):
        import matrix_details
        rows = [row("historical", 40, batch=2), row("baseline", 10, batch=2),
                row("candidate", 5, batch=2)]
        result = matrix_details.summarize(rows, "historical", "candidate")
        self.assertEqual(result["warm"]["aggregate"]["batches"], {2: 8})
        self.assertIn("read_write", result["warm"]["scenarios"])
        with self.assertRaises(ValueError):
            matrix_details.summarize(rows, "baseline", "current")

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

    def test_breakdown_withholds_speedup_when_a_pair_is_missing(self):
        rows = [row("baseline", 1000.0, mode="replay", cache="warm"),
                row("candidate", 500.0, mode="replay", cache="warm"),
                row("baseline", 1000.0, mode="replay", cache="warm", pair_id="p2")]
        result = e2e.summarize(rows)
        self.assertIsNone(result["speedup"])
        self.assertIn("missing_pairs", result["unsound"])
        self.assertIsNone(result["by_mode"]["replay"]["speedup"])
        self.assertIsNone(result["by_cache"]["warm"]["speedup"])
        self.assertIn("missing_pairs", result["by_mode"]["replay"]["unsound"])
        self.assertIsNone(result["scenarios"]["replay/read_write/warm"]["speedup"])

    def test_breakdown_withholds_speedup_when_success_rate_drops(self):
        rows = [row("baseline", 1000.0, mode="replay", cache="warm"),
                row("candidate", 500.0, mode="replay", cache="warm"),
                row("baseline", 900.0, mode="replay", cache="warm", pair_id="p2"),
                row("candidate", 700.0, mode="replay", cache="warm", pair_id="p2",
                    status="failed")]
        result = e2e.summarize(rows)
        self.assertIn("success_rate_dropped", result["unsound"])
        self.assertIn("success_rate_dropped", result["by_mode"]["replay"]["unsound"])
        self.assertIsNone(result["scenarios"]["replay/read_write/warm"]["speedup"])

    def test_group_success_rate_drop_cannot_be_offset_by_another_scenario(self):
        rows = []
        for scenario, failed_version in (("a", "candidate"), ("b", "baseline")):
            for version, duration in (("baseline", 100), ("candidate", 50)):
                rows.append(row(version, duration, scenario=scenario))
                status = "failed" if version == failed_version else "succeeded"
                rows.append(row(version, duration, status, scenario=scenario, pair_id="p2"))
        result = e2e.summarize(rows)
        self.assertEqual(result["success_rate_by_version"], {"baseline": .75, "candidate": .75})
        for report in (result, result["by_mode"]["replay"], result["by_cache"]["warm"]):
            self.assertIn("success_rate_dropped", report["unsound"])
            for field in ("speedup", "speedup_ci95", "duration_difference_ms",
                          "duration_difference_ci95"):
                self.assertIsNone(report[field])
        self.assertEqual(result["scenarios"]["replay/b/warm"]["speedup"], 2)

    def test_crossed_modes_and_caches_only_estimate_matching_subsets(self):
        rows = [row(version, duration, mode=mode, cache=cache)
                for mode in ("replay", "real") for cache in ("cold", "warm")
                for version, duration in (("baseline", 100), ("candidate", 50))]
        result = e2e.summarize(rows)
        for report in (result, result["by_mode"]["replay"], result["by_cache"]["warm"]):
            self.assertIsNone(report["speedup"])
            self.assertIsNone(report["speedup_ci95"])
            self.assertIsNone(report["duration_difference_ms"])
            self.assertIsNone(report["duration_difference_ci95"])
            self.assertTrue(report["unsound"])
        subset = result["by_mode"]["replay"]["by_cache"]["warm"]
        self.assertEqual(subset["speedup_ci95"], (2, 2))
        self.assertEqual(subset["duration_difference_ci95"], (50, 50))

    def test_rejects_incomplete_row(self):
        broken = row("baseline", 1000.0)
        del broken["pair_id"]
        with self.assertRaises(ValueError):
            e2e.summarize([broken])

    def test_rejects_single_version(self):
        with self.assertRaises(ValueError):
            e2e.summarize([row("baseline", 1000.0)])

    def test_rejects_duplicate_pair_for_one_version(self):
        rows = [row("baseline", 1000.0), row("baseline", 900.0),
                row("candidate", 500.0)]
        with self.assertRaises(ValueError):
            e2e.summarize(rows)

    def test_rejects_negative_duration(self):
        with self.assertRaises(ValueError):
            e2e.summarize([row("baseline", -1.0), row("candidate", 500.0)])

    def test_rejects_non_finite_duration(self):
        with self.assertRaises(ValueError):
            e2e.summarize([row("baseline", float("nan")), row("candidate", 500.0)])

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
        rows = [row("baseline", 1000.0, cost_source="billed", cost_usd=0.25,
                    input_tokens=100),
                row("candidate", 500.0, cost_source="billed", cost_usd=0.10,
                    input_tokens=80)]
        result = e2e.summarize(rows)
        raw = result["scenarios"]["replay/read_write/warm"]["raw"]
        self.assertAlmostEqual(raw["cost_usd"], 0.35, places=6)
        self.assertEqual(raw["input_tokens"], 180)
        self.assertEqual(raw["cost_sources"], ["billed"])


class PerVersionReportTest(unittest.TestCase):
    def test_reports_costs_and_durations_per_version_including_failures(self):
        rows = [row("baseline", 1000.0, cost_source="billed", cost_usd=0.10),
                row("baseline", 500.0, status="failed", pair_id="p2",
                    cost_source="billed", cost_usd=0.05),
                row("candidate", 400.0, cost_source="billed", cost_usd=0.02)]
        result = e2e.summarize(rows)
        base = result["per_version"]["baseline"]
        self.assertEqual(base["attempts"], 2)
        self.assertEqual(base["successes"], 1)
        self.assertEqual(base["failures"], 1)
        self.assertEqual(base["success_rate"], 0.5)
        self.assertEqual(base["total_duration_ms"], 1500.0)
        self.assertEqual(base["failure_duration_ms"], 500.0)
        self.assertAlmostEqual(base["cost_usd"], 0.15, places=6)
        self.assertAlmostEqual(base["duration_per_success_ms"], 1500.0, places=6)
        self.assertAlmostEqual(base["cost_per_success_usd"], 0.15, places=6)
        self.assertEqual(result["success_rate_by_version"]["baseline"], 0.5)
        self.assertEqual(result["success_rate_by_version"]["candidate"], 1.0)

    def test_unknown_fee_reports_null_cost(self):
        rows = [row("baseline", 1000.0, cost_usd=0.10),
                row("candidate", 500.0, cost_source="billed", cost_usd=0.02)]
        result = e2e.summarize(rows)
        base = result["per_version"]["baseline"]
        self.assertIsNone(base["cost_usd"])
        self.assertIsNone(base["cost_per_success_usd"])
        self.assertEqual(base["unknown_cost_attempts"], 1)
        self.assertEqual(base["cost_sources"], ["unknown"])
        self.assertAlmostEqual(result["per_version"]["candidate"]["cost_usd"], 0.02,
                               places=6)

    def test_zero_success_marks_cost_per_success_unavailable(self):
        rows = [row("baseline", 1000.0, status="failed"),
                row("candidate", 500.0, cost_source="billed", cost_usd=0.02)]
        result = e2e.summarize(rows)
        base = result["per_version"]["baseline"]
        self.assertIsNone(base["duration_per_success_ms"])
        self.assertIsNone(base["cost_per_success_usd"])


class ThreeVersionTest(unittest.TestCase):
    def test_pairwise_requires_roles_for_opaque_revisions(self):
        rows = [row(label, 10) for label in ("9908d56957", "38db376889", "candidate")]
        with self.assertRaisesRegex(ValueError, "role"):
            e2e.summarize_all(rows)
        with self.assertRaisesRegex(ValueError, "role"):
            e2e.summarize(rows[:2])
        with self.assertRaisesRegex(ValueError, "different"):
            e2e.summarize(rows, baseline="candidate", candidate="candidate")

    def _rows(self):
        rows = []
        for index, (base, current, cand) in enumerate([(1000, 800, 400),
                                                        (1200, 900, 500)]):
            rows.append(row("historical", base, pair_id=f"p{index}"))
            rows.append(row("current", current, pair_id=f"p{index}"))
            rows.append(row("candidate", cand, pair_id=f"p{index}"))
        return rows

    def test_three_versions_need_a_selected_candidate(self):
        with self.assertRaises(ValueError) as caught:
            e2e.summarize(self._rows())
        self.assertIn("candidate", str(caught.exception))

    def test_selected_candidate_compares_two_versions(self):
        result = e2e.summarize(self._rows(), candidate="candidate")
        self.assertEqual(result["baseline"], "current")
        self.assertEqual(result["candidate"], "candidate")
        self.assertAlmostEqual(result["speedup"], 850.0 / 450.0, places=6)

    def test_pairwise_scores_every_version_pair(self):
        report = e2e.summarize_all(self._rows())
        self.assertEqual(report["versions"], ["historical", "current", "candidate"])
        self.assertEqual(sorted(report["comparisons"]),
                         ["current->candidate", "historical->candidate",
                          "historical->current"])
        historical = report["comparisons"]["historical->current"]
        self.assertAlmostEqual(historical["speedup"], 1100.0 / 850.0, places=6)
        self.assertEqual(historical["unsound"], [])

    def test_three_versions_report_separate_cold_and_hot_intervals(self):
        rows = [row(version, duration, mode=mode, cache=cache)
                for mode, cache, durations in (("cold", "cold", (120, 60, 30)),
                                               ("hot", "warm", (90, 30, 10)))
                for version, duration in zip(("historical", "current", "candidate"), durations)]
        comparisons = e2e.summarize_all(rows)["comparisons"]
        for pair, cold, hot in (("historical->current", (2, 60), (3, 60)),
                                ("current->candidate", (2, 30), (3, 20)),
                                ("historical->candidate", (4, 90), (9, 80))):
            report = comparisons[pair]
            self.assertIsNone(report["speedup"])
            self.assertIsNone(report["duration_difference_ci95"])
            for mode, cache, (ratio, diff) in (("cold", "cold", cold), ("hot", "warm", hot)):
                for subset in (report["by_mode"][mode], report["by_cache"][cache]):
                    self.assertEqual(subset["unsound"], [])
                    self.assertEqual(subset["speedup"], ratio)
                    self.assertEqual(subset["speedup_ci95"], (ratio, ratio))
                    self.assertEqual(subset["duration_difference_ms"], diff)
                    self.assertEqual(subset["duration_difference_ci95"], (diff, diff))

    def test_cli_reports_pairwise_for_three_versions(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "rows.jsonl"
            path.write_text("".join(json.dumps(item) + "\n" for item in self._rows()))
            out = Path(tmp) / "summary.json"
            subprocess.run([sys.executable, str(Path(e2e.__file__)), "--rows", str(path),
                            "--out", str(out)], check=True, capture_output=True, text=True)
            report = json.loads(out.read_text())
        self.assertEqual(report["versions"], ["historical", "current", "candidate"])
        self.assertEqual(len(report["comparisons"]), 3)
        self.assertIn("environment", report)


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
