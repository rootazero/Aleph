"""Tests for the harness replay runner.

The runner is exercised against a scripted host double, so the checks on the
recorded row (no first token without visible text, no write while an
approval is withdrawn, exactly one write after a new grant) are verified
without a Core binary. The Core level behaviour needs the real
``aleph-server`` and is covered by the preflight run of the runner itself.
"""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

QA = Path(__file__).resolve().parents[1]
HARNESS = Path(__file__).resolve().parent
if str(HARNESS) not in sys.path:
    sys.path.insert(0, str(HARNESS))

import e2e
import replay


class FakeHost:
    """A host double that records what the runner asked the Core to do."""

    def __init__(self, root, visible_text="The record id is 4821.", progress_only=False):
        self.root = Path(root)
        self.home = self.root / "home"
        self.home.mkdir(parents=True, exist_ok=True)
        (self.root / "workspaces").mkdir(parents=True, exist_ok=True)
        self.state = {"requests": 0, "steps": 0, "tool_calls": 0, "last_request": "",
                      "child_sessions": [], "early_fact": "", "session_key": None,
                      "first_token_ms": None, "writes": 0, "root": self.root,
                      "changed_files": []}
        self.log = replay.EventLog()
        self.process = None
        self.core = self
        self.visible_text = "" if progress_only else visible_text
        self.progress_only = progress_only
        self.sent = []
        self.runs = 0
        self.pending = []
        self.grant_rows = []
        self.resolved = []
        self.rejected = []

    # Desktop IPC surface used by the runner.
    def send(self, message, mode=None, session_key=None):
        self.runs += 1
        self.sent.append(message)
        self.state["last_request"] = message
        if not self.pending:
            self.pending = [{"record": {"id": f"approval-{self.runs}"}}]
        return {"session_key": session_key or "session-1", "run_id": f"run-{self.runs}"}

    def turn(self, message, mode=None, session_key=None, timeout=60.0):
        sent = self.send(message, mode=mode, session_key=session_key)
        first = None if self.progress_only else 5.0
        return sent["session_key"], sent["run_id"], first

    def history(self, session_key):
        return {"active_run": None,
                "messages": [{"role": "assistant", "content": self.visible_text,
                              "run_id": f"run-{self.runs}"}],
                "session": {"session_key": session_key}}

    def pending_approvals(self):
        return list(self.pending)

    def resolve_approval(self, record_id, decision="allow-once"):
        if not self.pending or self.pending[0]["record"]["id"] != record_id:
            self.rejected.append(record_id)
            raise RuntimeError("Approval not found or already resolved")
        self.pending = []
        self.resolved.append((record_id, decision))
        if decision == "allow-once":
            (self.root / "workspaces" / replay.APPROVAL_NAME).write_text("fixture write\n",
                                                                        encoding="utf-8")
        return {"ok": True}

    def abort(self, session_key, run_id):
        self.pending = []
        return {"aborted": True}

    def grants(self):
        return list(self.grant_rows)

    def revoke_grant(self, fingerprint, scope, session_key=None):
        self.grant_rows = []
        return {"ok": True}

    def agents(self):
        return [{"id": "main"}]


def fake_runner(root, case, host):
    """Run one case against the host double and return the row."""
    binary = Path(root) / "aleph-server"
    binary.write_text("placeholder", encoding="utf-8")
    output = Path(root) / "out" / case
    return replay.run_case(binary, case, output, host=host)


class ReplayRegistryTest(unittest.TestCase):
    def test_the_design_table_cases_are_registered(self):
        cases = replay.build_cases()
        for case in replay.MATRIX_CASES:
            self.assertIn(case, cases)
        for case in replay.NEGATIVE_CASES:
            self.assertIn(case, cases)

    def test_unknown_case_is_rejected(self):
        with tempfile.TemporaryDirectory() as root:
            binary = Path(root) / "aleph-server"
            binary.write_text("placeholder", encoding="utf-8")
            with self.assertRaises(ValueError):
                replay.run_case(binary, "no_such_case", Path(root) / "out")


class MissingServerTest(unittest.TestCase):
    def test_a_missing_core_is_not_a_success(self):
        with tempfile.TemporaryDirectory() as root:
            row = replay.run_case(Path(root) / "absent", "direct_answer",
                                  Path(root) / "out")
        self.assertEqual(row["status"], replay.STATUS_MISSING_SERVER)
        self.assertNotEqual(row["status"], replay.STATUS_SUCCEEDED)
        self.assertIsNone(row["first_token_ms"])

    def test_the_row_is_accepted_by_the_task_one_scorer(self):
        with tempfile.TemporaryDirectory() as root:
            row = replay.run_case(Path(root) / "absent", "direct_answer",
                                  Path(root) / "out")
        e2e._validate([row])
        for field in e2e.REQUIRED_FIELDS:
            self.assertIn(field, row)


class ProgressOnlyTest(unittest.TestCase):
    def test_a_turn_without_visible_text_has_no_first_token(self):
        with tempfile.TemporaryDirectory() as root:
            host = FakeHost(root, progress_only=True)
            row = fake_runner(root, "progress_only", host)
        self.assertIsNone(row["first_token_ms"])
        self.assertEqual(row["status"], replay.STATUS_FAILED)

    def test_a_turn_with_visible_text_reports_the_first_token(self):
        with tempfile.TemporaryDirectory() as root:
            host = FakeHost(root)
            row = fake_runner(root, "direct_answer", host)
        self.assertEqual(row["first_token_ms"], 5.0)
        self.assertEqual(row["status"], replay.STATUS_SUCCEEDED)


class ApprovalTest(unittest.TestCase):
    def _run(self, root, case):
        host = FakeHost(root)
        host.pending = [{"record": {"id": "approval-1"}}]
        row = fake_runner(root, case, host)
        return host, row

    def test_the_withdrawn_approval_writes_nothing(self):
        with tempfile.TemporaryDirectory() as root:
            host, row = self._run(root, "stale_approval")
        self.assertEqual(row["writes_after_cancel"], 0)
        self.assertIn("approval-1", host.rejected)

    def test_the_new_approval_writes_exactly_once(self):
        with tempfile.TemporaryDirectory() as root:
            host, row = self._run(root, "duplicate_side_effect")
        self.assertEqual(row["writes_after_new_grant"], 1)
        self.assertEqual(len(host.resolved), 1)


class CommandLineTest(unittest.TestCase):
    def test_the_command_writes_rows_and_reports_a_missing_core(self):
        with tempfile.TemporaryDirectory() as root:
            rows = Path(root) / "rows.jsonl"
            result = subprocess.run(
                [sys.executable, "-B", str(HARNESS / "replay.py"),
                 "--server", str(Path(root) / "absent"),
                 "--out", str(Path(root) / "out"), "--rows", str(rows),
                 "--cases", "direct_answer,read_write"],
                capture_output=True, text=True)
            self.assertEqual(result.returncode, 1, result.stderr)
            written = [json.loads(line) for line in rows.read_text().splitlines() if line.strip()]
        self.assertEqual(len(written), 2)
        for row in written:
            self.assertEqual(row["status"], replay.STATUS_MISSING_SERVER)
            self.assertEqual(row["version"], "current")
            self.assertEqual(row["mode"], "cold")
            self.assertEqual(row["cache"], "cold")


if __name__ == "__main__":
    unittest.main()
