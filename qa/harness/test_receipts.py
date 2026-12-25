"""Negative controls for synthetic model responses and observable effects."""
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import replay
from test_replay import FakeHost, fake_runner


class ReceiptTests(unittest.TestCase):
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

    def test_streamed_sensitive_output_is_detected_across_chunks(self):
        log = replay.EventLog()
        log.watch_output = ("sensitive",)
        for delta in ["sens", "itive"]:
            log.observe({"method": "stream.response_chunk", "params": {"delta": delta}})
        self.assertTrue(log.output_leaked)
