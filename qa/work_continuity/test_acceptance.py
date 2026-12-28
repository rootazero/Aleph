"""Synthetic observer fixtures only. These are never release evidence."""

import copy
import json
import subprocess
import sys
import tempfile
import unittest
from itertools import product
from pathlib import Path

if __package__:
    from . import acceptance
else:
    import acceptance

HERE = Path(__file__).resolve().parent


def synthetic_report(platforms=("Linux",)):
    rows = []
    cases = product(
        platforms, acceptance.MACHINES, acceptance.BACKENDS, acceptance.POINTS
    )
    for seed, (platform, kind, backend, point) in enumerate(cases):
        machine = dict(
            os=platform,
            filesystem="fixture",
            device="fake",
            cache="enabled",
            sync="FULL",
        )
        rows.append(
            dict(
                platform=platform,
                kind=kind,
                backend=backend,
                point=point,
                machine=machine,
                seed=seed,
                observer="external",
                log="DOES-NOT-EXIST",
                acknowledged=["a"],
                effects=["e"],
                receipts=["e"],
                visible=["a"],
                unauthorized_reads=0,
            )
        )
    return dict(
        observations=rows,
        performance={
            side: dict(durability="FULL", samples=[1, 2, 3, 4, 5])
            for side in ("before", "after")
        },
    )


def events(row, commit):
    fields = ("platform", "kind", "backend", "point", "seed", "machine", "observer")
    header = {key: row[key] for key in fields}
    return [
        dict(event="start", commit=commit, **header),
        dict(event="ack", id="a"),
        dict(event="effect", id="e"),
        dict(event="receipt", id="e"),
        dict(event="fault", kind=row["kind"], point=row["point"]),
        dict(
            event="restart_readback", visible=["a"], refusals=[], unauthorized_reads=0
        ),
    ]


def write_events(path, records):
    path.write_text(
        "".join(json.dumps(event) + "\n" for event in records), encoding="utf-8"
    )


class ReleaseTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.commit = subprocess.check_output(
            ["git", "rev-parse", "HEAD"], cwd=HERE, text=True
        ).strip()

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name) / "package"
        self.root.mkdir()
        self.path = self.root / "report.json"

    def package(self, platforms=("Linux",)):
        report = synthetic_report(platforms)
        report["commit"] = self.commit
        for i, row in enumerate(report["observations"]):
            row.update(log=f"case-{i}.jsonl", refusals=[])
            write_events(self.root / row["log"], events(row, self.commit))
        return report

    def release(self, report, *args, ok=False):
        if report is not None:
            self.path.write_text(json.dumps(report), encoding="utf-8")
        path = ["--report", self.path] if report is not None else []
        result = subprocess.run(
            [sys.executable, HERE / "acceptance.py", "--release", *path, *args],
            cwd=self.root,
            text=True,
            capture_output=True,
            timeout=10,
        )
        self.assertEqual(
            result.returncode, 0 if ok else 1, result.stderr or result.stdout
        )
        failures = json.loads(result.stdout)["failures"]
        self.assertEqual(bool(failures), not ok)
        return failures

    def test_missing_external_logs_and_commit(self):
        report = synthetic_report()
        self.assertEqual(len(report["observations"]), 32)
        self.release(report, "--platform", "Linux")

    def test_matching_report_and_logs_must_match_checkout(self):
        self.commit = ("0" if self.commit[0] != "0" else "1") + self.commit[1:]
        failures = self.release(self.package(), "--platform", "Linux")
        self.assertEqual(failures, ["report commit does not match checkout"])

    def test_platforms_and_missing_report(self):
        self.assertIn("missing external observations", self.release(None))
        self.assertIn(
            "missing external observations", self.release(None, "--report", self.path)
        )
        linux = self.package()
        self.release(linux, "--platform", "Linux", ok=True)
        self.release(linux, "--platform", "Windows")
        self.release(linux)
        self.release(self.package(["Linux", "macOS", "Windows"]), ok=True)

    def test_delayed_receipt_and_repeated_effect(self):
        report = self.package()
        row = report["observations"][0]
        path = self.root / row["log"]
        records = events(row, self.commit)
        records[3], records[4] = records[4], records[3]
        write_events(path, records)
        self.release(report, "--platform", "Linux", ok=True)
        records.insert(4, records[2])
        write_events(path, records)
        self.assertIn(
            "duplicate effect", self.release(report, "--platform", "Linux")[0]
        )

    def test_new_effect_after_fault(self):
        report = self.package()
        row = report["observations"][0]
        records = events(row, self.commit)
        records[-1:-1] = [
            dict(event="effect", id="e2"),
            dict(event="receipt", id="e2"),
        ]
        row["effects"].append("e2")
        row["receipts"].append("e2")
        write_events(self.root / row["log"], records)
        self.assertEqual(
            self.release(report, "--platform", "Linux"),
            ["invalid observation 0: unexpected effect after fault"],
        )

    def test_record_each_event_in_separate_processes(self):
        report = self.package()
        row = report["observations"][0]
        path = self.root / row["log"]
        path.unlink()
        command = [
            sys.executable,
            HERE / "observer.py",
            "--root",
            self.root,
            "--log",
            row["log"],
        ]
        records = events(row, self.commit)
        records.insert(2, dict(event="ack", id="b"))
        records[-1].update(visible=["b", "a"], refusals=["unavailable"])
        for i, event in enumerate(records):
            subprocess.run(
                [*command, "--event", json.dumps(event)], check=True, timeout=10
            )
            actual = list(
                map(json.loads, path.read_text(encoding="utf-8").splitlines())
            )
            self.assertEqual(actual, records[: i + 1])
        summary = subprocess.check_output(
            [*command, "--commit", self.commit], timeout=10
        )
        row.update(
            acknowledged=["a", "b"], visible=["b", "a"], refusals=["unavailable"]
        )
        self.assertEqual(json.loads(summary), row)
        self.release(report, "--platform", "Linux", ok=True)
        row["acknowledged"].reverse()
        self.release(report, "--platform", "Linux")

    def test_missing_duplicate_or_invalid_case(self):
        report = self.package()
        rows = report["observations"]
        self.release(dict(report, observations=rows[1:]), "--platform", "Linux")
        self.release(dict(report, observations=rows + rows[:1]), "--platform", "Linux")
        self.release(dict(report, commit="0" * 40), "--platform", "Linux")
        for key, value in [
            ("observer", "self"),
            ("kind", "process_kill"),
            ("log", rows[1]["log"]),
            ("machine", dict(rows[0]["machine"], sync="NORMAL")),
            ("machine", dict(rows[0]["machine"], os="Windows")),
            ("machine", dict(rows[0]["machine"], device="other")),
            ("seed", 5),
            ("refusals", ["missing"]),
            ("unauthorized_reads", 1),
            ("visible", ["a", "other"]),
            ("effects", ["e", "e"]),
            ("refusals", [""]),
        ]:
            with self.subTest(key=key, value=value):
                modified = copy.deepcopy(report)
                modified["observations"][0][key] = value
                self.release(modified, "--platform", "Linux")

    def test_log_must_be_in_package(self):
        report = self.package()
        row = report["observations"][0]
        outside = self.root.parent / "outside.jsonl"
        (self.root / row["log"]).rename(outside)
        self.release(report, "--platform", "Linux")
        for name in (str(outside), "../outside.jsonl"):
            row["log"] = name
            self.release(report, "--platform", "Linux")
        row["log"] = "linked.jsonl"
        (self.root / row["log"]).symlink_to(outside)
        self.release(report, "--platform", "Linux")

    def test_incomplete_or_unrelated_log(self):
        report = self.package()
        row = report["observations"][0]
        path = self.root / row["log"]
        records = events(row, self.commit)
        for invalid in [
            [],
            [row],
            records[:-1],
            records[:4] + records[5:],
            records + records[-1:],
            records[::-1],
            events(report["observations"][1], self.commit),
        ]:
            with self.subTest(length=len(invalid)):
                write_events(path, invalid)
                self.release(report, "--platform", "Linux")
        for i, field, value in [
            (0, "observer", "self"),
            (0, "commit", "0" * 40),
            (0, "seed", False),
            (1, "id", "other"),
            (2, "id", "other"),
            (3, "id", "other"),
            (4, "kind", "process_kill"),
            (4, "point", "input_later"),
            (5, "visible", []),
            (5, "refusals", ["unexpected"]),
            (5, "unauthorized_reads", False),
        ]:
            with self.subTest(field=field):
                modified = copy.deepcopy(records)
                modified[i][field] = value
                write_events(path, modified)
                self.release(report, "--platform", "Linux")
