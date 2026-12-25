"""Negative controls for same-ID tool calls across a constraint revision."""
import json
from pathlib import Path
import sys
from types import SimpleNamespace
import unittest

HARNESS = Path(__file__).resolve().parent
if str(HARNESS) not in sys.path:
    sys.path.insert(0, str(HARNESS))

import replay
import replay_multi as multi


class MultiCore:
    def __init__(self, fault=None):
        self.fault = fault
        self.state = {"root": Path("/fixture"), "requests": 0, "tool_calls": 0}
        self.log = SimpleNamespace(completed=[])
        self.messages = []
        self.rows = []
        self.calls = []
        self.prompts = []
        self.core = self

    def turn(self, prompt, session_key=None):
        index = len(self.prompts)
        self.prompts.append(prompt)
        run = f"run-{index}"
        if index == 1 and self.fault == "same_run":
            run = "run-0"
        self.rows.append(dict(role="user", content=prompt))
        self.messages.append(dict(role="user", content=prompt))
        if index == 2 and self.fault == "lost_revision":
            self.messages[4] = dict(role="assistant", content=self.prompts[1])
        if index == 2 and self.fault == "restored_stale":
            self.messages[6] = self.messages[2]
        tools = {"grep"}
        body = dict(messages=self.messages, tools=tools)
        text = multi.reply(self.state, body)
        call = multi.step(self.state, self.messages, tools)
        if call:
            self.calls.append(call)
            call_id, name, args = call
            self.log.completed.append((call_id, True))
            use = dict(type="tool_use", id=call_id, name=name, input=args)
            self.messages.append(dict(role="assistant", content=[use]))
            payload = json.dumps(dict(success=True, pattern=("alpha", "beta")[index],
                                      matches=("record.txt", "record.txt:1: alpha 3 beta 5")[index]))
            receipt = dict(type="tool_result", tool_use_id=call_id, content=payload)
            meta = dict(call_id=call_id, run_id=run, name=name, status="succeeded")
            if index == 1:
                if self.fault == "live_stale":
                    receipt = self.messages[2]["content"][0]
                if self.fault == "missing":
                    receipt = None
                if self.fault == "error":
                    receipt["is_error"] = True
                if self.fault == "stored_stale":
                    payload = self.messages[2]["content"][0]["content"]
                if self.fault == "wrong_run":
                    meta["run_id"] = "run-0"
                if self.fault == "wrong_id":
                    meta["call_id"] = "other"
            self.messages.append(dict(role="user", content=[receipt] if receipt else []))
            self.rows.append(dict(role="tool", tool_call=meta, content=json.dumps(payload)))
            text = multi.reply(self.state, body)
            # Restore valid input for the next turn to isolate the live check.
            if index == 1 and self.fault == "missing":
                self.messages[-1]["content"] = [dict(type="tool_result", tool_use_id=call_id,
                                                      content=payload)]
        if index == 2 and self.fault == "old_answer":
            text = "The metric in force is metric-a."
        self.messages.append(dict(role="assistant", content=text))
        self.rows.append(dict(role="assistant", content=text, run_id=run))
        return "session", run, 42

    def history(self, session_key):
        return {"messages": self.rows}


class MultiTurnTests(unittest.TestCase):
    def attempt(self, fault=None):
        core = MultiCore(fault)
        checks = replay.Checks()
        outcome = multi.run(core, SimpleNamespace(prompt="Which metric is in force?"), checks)
        return core, checks, outcome

    def test_same_id_different_inputs_and_revised_answer(self):
        core, checks, outcome = self.attempt()
        self.assertTrue(checks.ok, checks.failed)
        self.assertEqual(core.prompts, ["Use metric-a for the report.",
                                        "Change the metric to metric-b.", "Which metric is in force?"])
        first, second = core.calls
        self.assertEqual(first[:2], second[:2])
        self.assertNotEqual(first[2], second[2])
        self.assertEqual(outcome["text"], "The metric in force is metric-b.")
        self.assertEqual(outcome["first_token_ms"], 42)

    def test_missing_live_receipt_fails_even_when_later_restored(self):
        _, checks, outcome = self.attempt("missing")
        self.assertEqual(outcome["text"], multi.ANSWER)
        self.assertIn("round_2_model_history", checks.failed)

    def test_live_results_and_restored_revision_are_required_to_answer(self):
        for fault in ("live_stale", "error", "lost_revision", "restored_stale"):
            with self.subTest(fault=fault):
                _, checks, outcome = self.attempt(fault)
                self.assertFalse(checks.ok)
                self.assertNotEqual(outcome["text"], "The metric in force is metric-b.")

    def test_rejects_misattributed_history_or_stale_delivery(self):
        for fault in ("same_run", "stored_stale", "wrong_run", "wrong_id", "old_answer"):
            with self.subTest(fault=fault):
                _, checks, _ = self.attempt(fault)
                self.assertFalse(checks.ok)
