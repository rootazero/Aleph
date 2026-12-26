"""Tests for the harness replay runner.

The runner is exercised against a scripted host double, so the checks on the
recorded row (no first token without visible text, no write while an
approval is withdrawn, exactly one write after a new grant) are verified
without a Core binary. The Core level behaviour needs the real
``aleph-server`` and is covered by the preflight run of the runner itself.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
from types import SimpleNamespace
import unittest
from unittest.mock import mock_open, patch

QA = Path(__file__).resolve().parents[1]
HARNESS = Path(__file__).resolve().parent
if str(HARNESS) not in sys.path:
    sys.path.insert(0, str(HARNESS))

import e2e
import replay


class ArtifactPathsTests(unittest.TestCase):
    def test_qa_outputs_leave_graphify_directory_untouched(self):
        import benchmark

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder).resolve()
            with patch.object(replay, "__file__", str(root / "qa/harness/replay.py")), \
                    patch.dict(os.environ, {"TMPDIR": "", "ALEPH_QA_IPC_DIR": ""}):
                replay._prepare_environment()
                for key in ("TMPDIR", "ALEPH_QA_IPC_DIR"):
                    self.assertTrue(Path(os.environ[key]).is_dir())
            samples = {case: [1] for case in benchmark.CALLS}
            with patch.object(benchmark.subprocess, "check_output", return_value=""), \
                    patch.object(benchmark, "measure", return_value=samples), patch("builtins.print"):
                benchmark.paired(root, {"baseline": "old", "after": "new"})
                with patch.object(sys, "argv", ["benchmark.py", "--root", str(root), "--label", "baseline"]):
                    benchmark.main()
            self.assertFalse((root / "graphify-out").exists())
            for name in ("paired.json", "baseline.json"):
                self.assertTrue((root / "target/qa/harness" / name).is_file())


class TelemetryTests(unittest.TestCase):
    def test_same_size_overwrite_and_repeat_completion(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            path = root / "total.txt"
            path.write_text("8")
            before = replay.workspace_snapshot(root)
            path.write_text("9")
            self.assertTrue(replay.tree_delta(before, replay.workspace_snapshot(root)))
        log = replay.EventLog()
        for _ in range(2):
            log.observe({"method": "stream.chat_tool", "params": {
                "tool_call_id": "qa_rw_write", "change": {"kind": "finished", "success": True}}})
        self.assertEqual(log.completed, [("qa_rw_write", True)] * 2)

    def test_observed_stage_times_and_usage_reset_between_attempts(self):
        log = replay.EventLog()
        log.observe({"method": "stream.agent_trace", "params": {"event": {
            "kind": "provider_usage", "input_tokens": 100, "output_tokens": 12}}})
        log.observe({"method": "stream.chat_tool", "params": {"change": {
            "kind": "finished", "duration_ms": 5, "success": False}}})
        log.observe({"method": "stream.run_complete", "params": {"total_duration_ms": 17}})
        self.assertEqual(log.metrics["input_tokens"], 100)
        self.assertEqual(log.metrics["output_tokens"], 12)
        self.assertEqual(log.metrics["tool_ms"], [5])
        self.assertEqual(log.metrics["turn_ms"], [17])
        log.reset()
        self.assertEqual(log.metrics["turn_ms"], [])
        self.assertEqual(log.metrics["input_tokens"], 0)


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

    def send(self, message, mode=None, session_key=None):
        self.runs += 1
        self.sent.append(message)
        self.state["last_request"] = message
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


def fake_runner(root, case, host):
    """Run one case against the host double and return the row."""
    binary = Path(root) / "aleph-server"
    binary.write_text("placeholder", encoding="utf-8")
    output = Path(root) / "out" / case
    return replay.run_case(binary, case, output, host=host)


class ResourceTests(unittest.TestCase):
    def test_signed_storage_changes_keep_absolute_scorer_fields(self):
        with tempfile.TemporaryDirectory() as folder:
            host = FakeHost(folder)
            data, logs = host.home / "data", host.home / "logs"
            data.mkdir()
            logs.mkdir()
            (data / "session.db").write_bytes(b"a")
            (data / "session.db-wal").write_bytes(b"abcd")
            (data / "session.db-shm").write_bytes(b"ignored")
            (data / "index.bin").write_bytes(b"xy")

            def turn(*args):
                (data / "session.db").write_bytes(b"abc")
                (data / "session.db-wal").write_bytes(b"a")
                (data / "index.bin").unlink()
                (logs / "core.log").write_bytes(b"hello")
                return "session-1", "run-1", 5.0

            with patch.object(host, "turn", turn):
                row = fake_runner(folder, "direct_answer", host)
            again = fake_runner(folder, "direct_answer", host)
        self.assertEqual(row["status"], replay.STATUS_SUCCEEDED)
        self.assertEqual(again["status"], replay.STATUS_SUCCEEDED)
        e2e._validate([row])
        for name, before, after in (("db", 1, 3), ("wal", 4, 1), ("index", 2, 0), ("log", 0, 5)):
            self.assertEqual(row[f"{name}_bytes"], after)
            self.assertEqual(row[f"{name}_before_bytes"], before)
            self.assertEqual(row[f"{name}_after_bytes"], after)
            self.assertEqual(row[f"{name}_delta_bytes"], after - before)
            self.assertEqual(again[f"{name}_delta_bytes"], 0)

    def test_unavailable_storage_does_not_replace_the_attempt_result(self):
        with tempfile.TemporaryDirectory() as folder, \
                patch.object(replay, "storage_bytes", side_effect=PermissionError):
            row = fake_runner(folder, "direct_answer", FakeHost(folder))
        self.assertEqual(row["status"], replay.STATUS_SUCCEEDED)
        self.assertIsNone(row["db_delta_bytes"])
        self.assertEqual(row["rss_samples"], 0)
        e2e._validate([row])

    def test_timeout_keeps_mid_turn_peak_and_stops_sampling(self):
        sampled = threading.Event()
        worker = []
        caller = threading.current_thread()

        def rss(pid):
            if threading.current_thread() is caller:
                return 15 if sampled.is_set() else 10
            worker.append(threading.current_thread())
            sampled.set()
            return 30

        def timeout(*args):
            if not sampled.wait(1):
                raise RuntimeError("no mid-turn sample")
            raise TimeoutError("test timeout")

        with tempfile.TemporaryDirectory() as folder, patch.object(replay, "rss_bytes", rss):
            host = FakeHost(folder)
            host.process = SimpleNamespace(pid=os.getpid())
            host.turn = timeout
            row = fake_runner(folder, "direct_answer", host)
            self.assertEqual(row["status"], replay.STATUS_TIMEOUT)
            self.assertEqual(row["peak_rss_bytes"], 30)
            self.assertEqual(row["rss_at_end_bytes"], 15)
            self.assertGreaterEqual(row["rss_samples"], 3)
            self.assertFalse(worker[0].is_alive())

    def test_linux_statm_resident_pages_and_exited_process(self):
        statm = mock_open(read_data=b"30 12 4 5 0 2 0\n")
        with patch.object(sys, "platform", "linux"), \
                patch.object(replay, "_PAGE_SIZE", 16384, create=True), \
                patch("builtins.open", statm):
            self.assertEqual(replay.rss_bytes(42), 12 * 16384)
            statm.assert_called_once_with("/proc/42/statm", "rb")
            statm.side_effect = FileNotFoundError
            self.assertIsNone(replay.rss_bytes(42))

    @unittest.skipUnless(sys.platform in ("darwin", "linux"), "requires process RSS support")
    def test_current_process_rss_without_subprocess(self):
        with patch.object(subprocess, "Popen", side_effect=AssertionError("spawned ps")):
            self.assertGreater(replay.rss_bytes(os.getpid()), 0)
            self.assertIsNone(replay.rss_bytes(2147483647))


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


class EvidenceTest(unittest.TestCase):
    def test_revision_keeps_history_but_only_applies_latest_instruction(self):
        case = replay.build_cases()["multi_turn"]
        self.assertEqual(case.prompt, replay.replay_multi.QUESTION)
        self.assertIs(replay.DRIVERS[case.id], replay.replay_multi)
        self.assertIn("metric-b", case.answer_text)
        self.assertNotIn("metric-a", case.answer_text)

    def test_two_attempts_without_results_do_not_prove_recovery(self):
        verify = replay.build_cases()["recover_after_failure"].checks[0][1]
        self.assertFalse(verify({"tool_calls": 2, "writes": 0}, None, "", {}))


class TransportTest(unittest.TestCase):
    def test_host_wraps_desktop_rpc(self):
        from contextlib import nullcontext
        from unittest.mock import Mock, patch
        import auto_mode_gateway as gateway

        rpc = Mock(return_value={"messages": []})
        with tempfile.TemporaryDirectory() as folder, \
                patch.object(gateway, "desktop_profile", return_value=nullcontext((Path(folder), 0))), \
                patch.object(gateway, "start_desktop", return_value=nullcontext((rpc, None))), \
                replay.Host("server", folder) as host:
            self.assertEqual(host.core.history("one"), {"messages": []})
            rpc.assert_called_once_with("chat.history", {"session_key": "one"})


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
