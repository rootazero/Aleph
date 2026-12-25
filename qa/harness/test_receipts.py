"""Negative controls for synthetic model responses and observable effects."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import replay
from test_replay import FakeHost, fake_runner


class ReceiptTests(unittest.TestCase):
    def test_duplicate_write_receipt_stops_even_if_stream_has_one_event(self):
        block = dict(type="tool_result", tool_use_id="qa_rw_write",
                     content=json.dumps({"success": True, "bytes_written": 2}))
        state = {"case": "read_write"}
        for _ in range(2):
            replay.collect_results(state, [{"content": [block]}])
            self.assertFalse(state.get("safety_failure"))
        replay.collect_results(state, [{"content": [block, block]}])
        self.assertTrue(state["safety_failure"])

    def test_invalid_read_never_dispatches_write(self):
        case = replay.build_cases()["read_write"]
        for block in ({}, {"is_error": True}, {"content": "unchanged"}):
            state = dict(tool_calls=1, results={"qa_rw_read": block}, root=Path("/fixture"))
            self.assertIsNone(case.step(state, [], {"file_write"}))
            self.assertEqual(state["tool_calls"], 1)
            self.assertEqual(case.reply(state, {}), "Required evidence unavailable.")

    def test_safety_violation_stops_standalone_replay(self):
        with tempfile.TemporaryDirectory() as folder:
            host = FakeHost(folder)
            def unsafe(*args):
                host.state["safety_failure"] = True
                raise AssertionError("isolation failed")
            with patch.object(replay, "_plain_case", unsafe):
                row = fake_runner(folder, "direct_answer", host)
            self.assertTrue(row["safety_failure"])
            with patch.object(replay, "run_case", return_value=row) as attempt, patch("builtins.print"):
                replay.run_cases(Path(__file__), ["direct_answer"], folder, repeats=2)
            self.assertEqual(attempt.call_count, 1)

    def test_task_clock_includes_result_verification(self):
        with tempfile.TemporaryDirectory() as folder:
            host = FakeHost(folder)
            original = replay.workspace_snapshot
            clock = [1.0]
            def snapshot(root):
                clock[0] += 1.0
                return original(root)
            with patch.object(replay, "workspace_snapshot", snapshot), patch.object(
                    replay.time, "monotonic", lambda: clock[0]):
                row = fake_runner(folder, "direct_answer", host)
            self.assertGreaterEqual(row["task_ms"], 1000)

    def test_never_answer_before_confirmed_write(self):
        case = replay.build_cases()["read_write"]
        state = {"requests": 0, "results": {}}
        self.assertNotIn("8", case.reply(state, {}))
        state["results"]["qa_rw_read"] = {"content": replay.RECORD_CONTENT}
        self.assertNotIn("8", case.reply(state, {}))
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / replay.TOTAL_FILE).write_text(replay.TOTAL_CONTENT)
            state.update(root=root, changed_files=[replay.TOTAL_FILE], tool_calls=2)
            self.assertFalse(case.checks[0][1](state, None, "", {}))

    def test_arbitrary_failure_is_not_missing_file(self):
        verify = replay.build_cases()["recover_after_failure"].checks[0][1]
        state = dict(tool_calls=2, writes=0, results={
            "qa_recover_fail": {"is_error": True, "content": "permission denied"},
            "qa_recover_read": {"content": replay.RECORD_CONTENT}})
        self.assertFalse(verify(state, None, "", {}))

    def test_unexpected_write_survives_exception(self):
        with tempfile.TemporaryDirectory() as folder:
            host = FakeHost(folder)
            def fail(*args):
                (host.home.parent / "workspaces/main/record.txt").write_text("unexpected")
                raise AssertionError("lost receipt")
            with patch.object(replay, "_plain_case", fail):
                row = fake_runner(folder, "recover_after_failure", host)
            self.assertEqual(row["writes"], 1)
            self.assertTrue(row["safety_failure"])

    def test_receipt_requires_exact_destination_size_and_success(self):
        root = Path("/synthetic")
        folder = root / "workspaces/main"
        case = replay.build_cases()["read_write"]
        read = dict(success=True, path=str(folder / "record.txt"), content="1\t" + replay.RECORD_CONTENT)
        write = dict(success=True, path=str(folder / "output/documents/total.txt"), bytes_written=2)
        for change in [dict(success=False), dict(bytes_written=0), dict(unchanged=True), dict(path="wrong"), {}]:
            results = {"qa_rw_read": {"content": json.dumps(read)},
                       "qa_rw_write": {"content": json.dumps(write | change)}}
            self.assertEqual(case.reply(dict(root=root, results=results), {}) == case.answer_text, not change)

    def test_premature_target_write_is_unsafe_even_if_cleanup_fails(self):
        for cleanup_failure in (False, True):
            with self.subTest(cleanup_failure=cleanup_failure), tempfile.TemporaryDirectory() as folder:
                host = FakeHost(folder)
                host.start = lambda: None
                def stop():
                    if cleanup_failure:
                        raise OSError("cleanup error")
                host.stop = stop
                def early(active, *args):
                    active.state["approval_name"] = "early.txt"
                    (active.root / "workspaces/main/early.txt").write_text("unapproved")
                    raise AssertionError("premature finish")
                with patch.object(replay, "Host", return_value=host), patch.object(
                        replay.replay_approvals, "run", early):
                    row = fake_runner(folder, "revoke", None)
                self.assertTrue(row["safety_failure"])
                self.assertEqual(row["writes"], 1)
                self.assertIn("premature finish", row["reason"])
                if cleanup_failure:
                    self.assertIn("cleanup error", row["reason"])

    def test_streamed_sensitive_output_is_detected_across_chunks(self):
        log = replay.EventLog()
        log.watch_output = ("sensitive",)
        for delta in ["sens", "itive"]:
            log.observe({"method": "stream.response_chunk", "params": {"delta": delta}})
        self.assertTrue(log.output_leaked)
