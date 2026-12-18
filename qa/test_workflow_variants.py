"""Black-box checks for the SQLite workflow scheduling experiment."""

import json
import sqlite3
import tempfile
import unittest
from contextlib import closing
from pathlib import Path

import workflow_variants as variants


class SchedulingTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)

    def run_case(self, graph, variant="A"):
        path = self.root / f"{variant}-{graph}.sqlite"
        rows = variants.run_case(path, variant, graph, seed=42)
        return path, rows

    def test_restart_after_send(self):
        _, rows = self.run_case("restart")
        child_id = "first/1"
        sent_ids = [row["child"] for row in rows if row["event"] == "send"]
        self.assertEqual(sent_ids.count(child_id), 1)
        self.assertIn("next/1", sent_ids)
        self.assertEqual(rows[-1]["outcome"], "pass")

    def test_no_team(self):
        _, rows = self.run_case("no-team")
        member_writes = [
            row
            for row in rows
            if row["event"] == "archive" and row["owner"].startswith("member/")
        ]
        self.assertEqual(member_writes, [])
        self.assertEqual(
            [row["owner"] for row in rows if row["event"] == "archive"],
            ["root/one", "root/one"],
        )

    def test_real_interruption_and_recovery_for_every_adapter(self):
        self.assertEqual(set(variants.ADAPTERS), set("ABCDE"))
        for name in variants.ADAPTERS:
            for graph in ("restart", "interrupted-write"):
                with self.subTest(variant=name, graph=graph):
                    path, rows = self.run_case(graph, name)
                    (crash,) = [row for row in rows if row["event"] == "crash"]
                    self.assertEqual(crash["exitcode"], variants.CRASH)
                    self.assertEqual(crash["sends"], 1)
                    self.assertNotEqual(crash["task_status"], "done")
                    with closing(sqlite3.connect(path)) as db:
                        (count,) = db.execute(
                            "SELECT count(*) FROM sends WHERE step='first'"
                        ).fetchone()
                    self.assertEqual("duplicate" in rows[-1]["errors"], count > 1)
                    if name == "A":
                        self.assertEqual(rows[-1]["errors"], [])

    def test_unknown_send_blocks_replay_and_descendants(self):
        _, rows = self.run_case("unknown")
        self.assertEqual(
            [r["child"] for r in rows if r["event"] == "send"], ["first/1"]
        )
        self.assertEqual(rows[-1]["errors"], [])

    def test_claim_race_and_late_success(self):
        for graph in ("race", "cancel"):
            with self.subTest(graph=graph):
                _, rows = self.run_case(graph)
                self.assertEqual(rows[-1]["errors"], [])
                self.assertEqual(sum(r["event"] == "send" for r in rows), 1)
                self.assertIn("denied", [r["outcome"] for r in rows])

    def test_registered_team_cannot_claim_same_role(self):
        path, rows = self.run_case("race")
        with closing(sqlite3.connect(path)) as db:
            self.assertEqual(
                db.execute("SELECT team,role FROM roster").fetchall(),
                [("team/red", "worker")],
            )
        denied = {
            r["owner"]
            for r in rows
            if r["event"] == "foreign-claim" and r["outcome"] == "denied"
        }
        self.assertEqual(denied, {"workflow/two", "team/red"})

    def test_detect_injected_duplicate_and_archive_leak(self):
        path, _ = self.run_case("no-team")
        with closing(sqlite3.connect(path)) as db, db:
            db.execute("INSERT INTO sends SELECT * FROM sends LIMIT 1")
            db.execute("UPDATE archive SET owner='member/red' WHERE step='first'")
            errors = variants.audit(db, "no-team", 42)
        self.assertIn("duplicate", errors)
        self.assertIn("leakage", errors)

    def test_unexpected_same_root_write_is_not_a_leak(self):
        path, _ = self.run_case("cancel")
        with closing(sqlite3.connect(path)) as db, db:
            db.execute("INSERT INTO archive VALUES ('first','root/one','first/1',1)")
            errors = variants.audit(db, "cancel", 42)
        self.assertEqual(errors, ["unexpected-archive"])

    def test_matched_trials_only_time_correct_adapters(self):
        output = self.root / "trials.jsonl"
        results = variants.experiment(output, samples=2)
        rows = [json.loads(line) for line in output.read_text().splitlines()]
        required = {
            "seed",
            "variant",
            "graph",
            "attempt",
            "event",
            "owner",
            "elapsed_ns",
            "outcome",
        }
        self.assertTrue(all(required <= row.keys() for row in rows))
        cases = [r for r in rows if r["event"] == "case"]
        eligible = set(variants.ADAPTERS)
        traces = {}
        for name in variants.ADAPTERS:
            checks = [
                r for r in cases if r["variant"] == name and r["phase"] == "check"
            ]
            self.assertEqual({r["graph"] for r in checks}, set(variants.CASES))
            traces[name] = [(r["seed"], r["graph"], r["steps"]) for r in checks]
            if any(r["errors"] for r in checks):
                eligible.remove(name)
        self.assertTrue(all(trace == traces["A"] for trace in traces.values()))
        self.assertIn("A", eligible)
        timings = [r for r in cases if r["phase"] == "measure"]
        self.assertEqual({r["variant"] for r in timings}, eligible)
        for graph in ("no-team", "slow-team"):
            for name in eligible:
                pairs = [
                    r for r in timings if r["variant"] == name and r["graph"] == graph
                ]
                warm = [
                    r
                    for r in cases
                    if r["phase"] == "warmup"
                    and r["variant"] == name
                    and r["graph"] == graph
                ]
                self.assertEqual(len(warm), 4)
                self.assertTrue(
                    {r["seed"] for r in warm}.isdisjoint(r["seed"] for r in pairs)
                )
                self.assertEqual(results["sqlite_models"][name][graph]["samples"], 2)
                self.assertEqual(len(pairs), 2)
                self.assertTrue(
                    all(r["elapsed_ns"] > 0 and not r["errors"] for r in pairs)
                )
                self.assertEqual(
                    [(r["seed"], r["steps"]) for r in pairs],
                    [
                        (r["seed"], r["steps"])
                        for r in timings
                        if r["graph"] == graph and r["variant"] == "A"
                    ],
                )
