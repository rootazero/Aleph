import json
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

from mode_round2 import run as runner

from mode_round2.pairs import compare, pair_runs


def run(group, side, timings, **extra):
    rows = [
        dict(
            session=0,
            turn=i + 1,
            run_id=f"{group}-{side}-{i}",
            first_ms=ms,
            eligible=True,
            reason="model",
            calls=1,
            mode="design",
        )
        for i, ms in enumerate(timings)
    ]
    return dict(group=group, side=side, rows=rows, **extra)


class SizeScope(unittest.TestCase):
    def test_scope_is_independent_of_working_directory(self):
        from contextlib import chdir

        try:
            from mode_profiles_size import sources
        except ModuleNotFoundError as e:
            if e.name in {"tree_sitter", "tree_sitter_rust"}:
                self.skipTest("Install the size parser to verify the production scope")
            raise
        qa = Path(__file__).resolve().parent
        with chdir(qa.parent):
            root = dict(sources("HEAD"))
        self.assertIn("src/tools/tool_search.rs", root)
        with chdir(qa):
            self.assertEqual(dict(sources("HEAD")), root)


class LinuxResources(unittest.TestCase):
    def test_ticks_and_kib_with_parentheses_and_spaces_in_comm(self):
        from mode_round2.probe import linux_resources

        with tempfile.TemporaryDirectory() as tmp:
            proc = Path(tmp)
            (proc / "stat").write_text("42 (my ) app) S " + "0 " * 10 + "250 50 99 99")
            (proc / "status").write_text("VmHWM:	2048 kB\nVmRSS: 512 kB\n")
            self.assertEqual(
                linux_resources(proc, 250), dict(cpu_ms=1200, peak_mib=2, rss_mib=0.5)
            )


class PairedRuns(unittest.TestCase):
    def test_overlapping_spans(self):
        from mode_round2.report import covered_us

        self.assertEqual(covered_us([("core", 4, 9), ("core", 0, 6)]), 9)
        self.assertEqual(covered_us([("core", 1, 2), ("core", 4, 7)]), 4)
        self.assertEqual(covered_us([]), 0)
        with self.assertRaises(ValueError):
            covered_us([("core", 0, 6), ("client", 4, 9)])
        with self.assertRaises(ValueError):
            covered_us([("core", 6, 0)])

    def test_first_and_repeat_costs_stay_paired_within_each_workload(self):
        from mode_round2.report import report

        samples = []
        for side, costs in [("control", [9, 10]), ("candidate", [33, 10])]:
            sample = run(1, side, [1, 2, 3])
            for n, row in enumerate(sample["rows"]):
                row.update(turn=n, answer_ms=4, cpu_ms=2, search_ms=costs[:n])
            samples.append(sample)
        result = report(samples)
        self.assertEqual(result[1]["query_1_ms"]["delta"], (24, 24))
        self.assertEqual(result[2]["query_1_ms"]["delta"], (24, 24))
        self.assertEqual(result[2]["query_2_ms"]["delta"], (0, 0))

    def test_driver_keeps_success_and_only_marks_failed_side(self):
        for error in [None, TimeoutError()]:
            with self.subTest(error=error), tempfile.TemporaryDirectory() as tmp:
                out = Path(tmp) / "paired"
                binary = Path(__file__)
                args = SimpleNamespace(
                    control=binary,
                    candidate=binary,
                    search=True,
                    sessions=1,
                    start=1,
                    pairs=1,
                    output=out,
                )
                success = dict(rows=[{"turn": 0}], error=None)
                with (
                    patch.object(runner.sys, "platform", "win32"),
                    patch.object(
                        runner,
                        "search",
                        side_effect=[success.copy(), error or success.copy()],
                    ),
                    patch.object(runner.traceback, "print_exc"),
                ):
                    self.assertEqual(runner.run(args), bool(error))
                a, b = [
                    json.loads(line)
                    for line in (out / "samples.jsonl").read_text().splitlines()
                ]
                self.assertEqual(a["rows"], success["rows"])
                self.assertFalse(a["error"])
                self.assertEqual(bool(b["error"]), bool(error))

    def test_matches_by_process_session_and_turn_not_file_order(self):
        a = run(1, "control", [10, 100])
        b = run(1, "candidate", [5, 90])
        b["rows"].reverse()
        pairs, failed = pair_runs([b, run(0, "control", [9, 9]), a])
        self.assertFalse(failed)
        self.assertEqual(
            pairs, {1: [(a["rows"][0], b["rows"][1]), (a["rows"][1], b["rows"][0])]}
        )

    def test_rejects_mismatched_duplicate_and_incomplete_runs(self):
        a = run(1, "control", [10])
        b = run(1, "candidate", [9])
        b["rows"][0]["session"] = 1
        with self.assertRaises(ValueError):
            pair_runs([a, b])
        with self.assertRaises(ValueError):
            pair_runs([a, a])
        with self.assertRaises(ValueError):
            pair_runs([a])

    def test_rejects_mixed_transports_and_partial_metadata(self):
        samples = [
            run(1, side, [10], transport="web-v1") for side in ("control", "candidate")
        ]
        for transport in ("desktop-ipc", None, "unknown"):
            samples[1]["transport"] = transport
            with (
                self.subTest(transport=transport),
                self.assertRaisesRegex(ValueError, "transport"),
            ):
                pair_runs(samples)

    def test_rejects_changed_executable_across_measurement_batches(self):
        first = [run(1, "control", [10], exe="a"), run(1, "candidate", [9], exe="b")]
        for digest in ("rebuilt", None):
            later = [
                run(2, "control", [8], exe="a"),
                run(2, "candidate", [7], exe=digest),
            ]
            with (
                self.subTest(digest=digest),
                self.assertRaisesRegex(ValueError, "candidate"),
            ):
                pair_runs(first + later)

    def test_rejects_changed_tool_view_or_search_output(self):
        for key in ("inventory", "schema", "hits", "saved"):
            with self.subTest(field=key):
                a = run(1, "control", [10])
                b = run(1, "candidate", [9])
                a["rows"][0][key] = "expected"
                b["rows"][0][key] = "changed"
                with self.assertRaisesRegex(ValueError, key):
                    pair_runs([a, b])

    def test_preserves_slow_samples_and_excludes_whole_failed_pair(self):
        pairs, failed = pair_runs(
            [
                run(1, "control", [10, 2000]),
                run(1, "candidate", [8, 1000]),
                run(2, "control", [100]),
                run(2, "candidate", [], error=["TimeoutError"]),
            ]
        )
        self.assertEqual(failed, [2])
        result = compare(pairs, draws=50)
        self.assertEqual(result["control"]["p95"], 2000)
        self.assertEqual(result["ci"]["p95"], [-1000, -1000])
        self.assertEqual(result["ci"]["median"], [-501, -501])

    def test_single_session_sample_has_no_second_session_summary(self):
        samples = [run(1, side, [30, 12, 10]) for side in ("control", "candidate")]
        for sample in samples:
            for row in sample["rows"]:
                row.update(routing_ms=2, eligible=row["turn"] < 3)
        result = runner.summary(samples)
        self.assertNotIn("new_session", result)
        self.assertEqual(result["auto"]["candidate"]["count"], 2)

    def test_fresh_session_first_turns_complete_the_auto_partition(self):
        samples = []
        for side in ["control", "candidate"]:
            sample = run(1, side, [30, 12, 10, 20, 11, 9])
            for i, row in enumerate(sample["rows"]):
                row.update(
                    session=i // 3, turn=i % 3 + 1, routing_ms=2, eligible=i % 3 != 2
                )
            samples.append(sample)
        result = runner.summary(samples)
        for side in ["control", "candidate"]:
            self.assertEqual(result["new_session"][side]["median"], 20)
            parts = ["first", "new_session", "later_auto"]
            self.assertEqual(
                sum(result[k][side]["count"] for k in parts),
                result["auto"][side]["count"],
            )

    def test_resamples_intact_process_pairs(self):
        pairs, _ = pair_runs(
            [
                run(1, "control", [10, 100]),
                run(1, "candidate", [5, 105]),
                run(2, "control", [10, 100]),
                run(2, "candidate", [5, 105]),
            ]
        )
        self.assertEqual(compare(pairs, draws=100)["ci"]["median"], [0, 0])
