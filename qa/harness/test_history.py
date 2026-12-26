"""Tests for the long history and self summary scenarios of the harness replay.

The scenarios are exercised against a scripted Core double: the fixture
answers and the tool calls are checked against what the double sends back, so
a missing fact, a missing summary interface or an unapplied summary fails
instead of reporting a success. The Core level behaviour needs the real
``aleph-server`` and is covered by the preflight run of the runner itself.
"""
import json
from pathlib import Path
import sys
import unittest

HARNESS = Path(__file__).resolve().parent
if str(HARNESS) not in sys.path:
    sys.path.insert(0, str(HARNESS))

import replay_history


class FakeChecks:
    """The check recorder of the runner, kept local to avoid coupling."""

    def __init__(self):
        self.rows = []

    def add(self, name, ok, detail=""):
        self.rows.append({"name": name, "ok": bool(ok), "detail": detail})

    @property
    def failed(self):
        return [row["name"] for row in self.rows if not row["ok"]]


# Core pins the first user message and the pending compaction request.
ELIGIBLE = (5, 10, 12, 17, 19, 24, 26, 31, 33, 38, 40)


def status(ranges):
    return json.dumps({"revision": "head.abc123", "ranges": [[i, i] for i in ranges],
                       "excluded": [[[3, 3], "pinned or pending exchange"],
                                    [[45, 45], "pinned or pending exchange"],
                                    [[47, 48], "pinned or pending exchange"]]})


class FakeCore:
    """A Core double that keeps the conversation and runs the fixture tools."""

    def __init__(self, state, *, tools=(), keep="all", summary_in_request=True,
                 ranges=ELIGIBLE, summary_role="assistant", replace=True):
        self.state = state
        self.tools = set(tools)
        self.keep = keep
        self.summary_in_request = summary_in_request
        self.ranges = ranges
        self.summary_role = summary_role
        self.replace = replace
        self.messages = []
        self.compact_arguments = None

    @property
    def request_tools(self):
        """The tools of an agent request: the base set plus the optional ones."""
        return sorted({"file_read"} | self.tools)

    def turn(self, message, mode=None, session_key=None, timeout=60.0):
        self.messages.append({"role": "user", "content": message})
        for _ in range(6):
            body = {"messages": self._request(),
                    "tools": [{"name": name} for name in self.request_tools]}
            names = {tool["name"] for tool in body["tools"]}
            text = replay_history.reply(self.state, body)
            step = replay_history.step(self.state, body["messages"], names)
            blocks = [{"type": "text", "text": text}]
            if step:
                blocks.append({"type": "tool_use", "id": step[0], "name": step[1],
                               "input": step[2]})
            self.messages.append({"role": "assistant", "content": blocks})
            if not step:
                break
            result = self._execute(step)
            self.messages.append({"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": step[0], "content": result}]})
        return session_key or "qa-session-key", "qa-run-id", 12.0

    def history(self, session_key):
        return {"messages": list(self.messages), "active_run": None}

    def _request(self):
        if self.keep == "last":
            return list(self.messages[-1:])
        messages = list(self.messages)
        if self.compact_arguments and self.summary_in_request:
            summary = {"role": self.summary_role, "content": self.compact_arguments["summary"]}
            # Project a fold for the selected range, retaining originals in history.
            index = ELIGIBLE.index(self.compact_arguments["ranges"][0][0]) + 1
            messages[index:index + int(self.replace)] = [summary]
        return messages

    def _execute(self, step):
        _, name, arguments = step
        if name == "context_status":
            return status(self.ranges)
        if name == "session_compact":
            self.compact_arguments = arguments
            return json.dumps({"compacted": 1, "kept": 12, "tokens_saved": 120,
                               "message": "compacted"})
        raise AssertionError(f"unexpected tool {name}")


class FakeHost:
    """A host double that owns the shared state of the scenarios."""

    def __init__(self, **kwargs):
        self.state = {"requests": 0, "tool_calls": 0, "last_request": "",
                      "history_session_keys": []}
        self.core = FakeCore(self.state, **kwargs)


class FakeScript:
    """The script double of the runner."""

    def __init__(self, id, prompt):
        self.id = id
        self.prompt = prompt


class LongHistoryScenarioTest(unittest.TestCase):
    def test_the_fixture_answers_from_the_request_not_from_a_canned_string(self):
        state = {}
        body = {"messages": [{"role": "user", "content": replay_history.QUESTION}],
                "tools": [{"name": "file_read"}]}
        self.assertNotIn(str(replay_history.EXPECTED_SUM),
                         replay_history.reply(state, body))
        body = {"messages": [
            {"role": "user", "content": "segment 0: the first segment total is 8"},
            {"role": "user", "content": "segment 2: the middle segment value is 22"},
            {"role": "user", "content": replay_history.QUESTION}],
            "tools": [{"name": "file_read"}]}
        self.assertIn(str(replay_history.EXPECTED_SUM),
                      replay_history.reply(state, body))
        self.assertEqual(state["requests"], 2)

    def test_a_request_without_tools_is_answered_by_the_runner(self):
        state = {}
        body = {"messages": [{"role": "user", "content": replay_history.QUESTION}]}
        self.assertEqual(replay_history.reply(state, body), "Fixture")
        self.assertNotIn("last_request", state)

    def test_the_summary_prompt_does_not_trigger_the_sum_answer(self):
        state = {"history_answer_mode": "sum"}
        body = {"messages": [{"role": "user", "content": replay_history.COMPACT_PROMPT}],
                "tools": [{"name": "file_read"}]}
        answer = replay_history.reply(state, body)
        self.assertNotIn(str(replay_history.EXPECTED_SUM), answer)

    def test_the_request_is_kept_for_the_runner_checks(self):
        state = {}
        body = {"messages": [{"role": "user", "content": replay_history.QUESTION}],
                "tools": [{"name": "file_read"}]}
        replay_history.reply(state, body)
        self.assertEqual(json.loads(state["last_request"]), body["messages"])

    def test_the_long_history_scenario_passes_with_the_facts_in_the_window(self):
        host = FakeHost()
        checks = FakeChecks()
        outcome = replay_history.run(
            host, FakeScript("long_history", replay_history.QUESTION), checks)
        self.assertEqual(checks.failed, [])
        self.assertIn(str(replay_history.EXPECTED_SUM), outcome["text"])

    def test_the_long_history_scenario_fails_when_a_fact_is_missing(self):
        host = FakeHost(keep="last")
        checks = FakeChecks()
        replay_history.run(
            host, FakeScript("long_history", replay_history.QUESTION), checks)
        self.assertIn("answer_is_the_expected_result", checks.failed)
        self.assertIn("facts_reached_the_model", checks.failed)

    def test_the_first_total_question_is_answered_from_the_window(self):
        host = FakeHost()
        checks = FakeChecks()
        outcome = replay_history.run(
            host, FakeScript("long_history", replay_history.FIRST_TOTAL_QUESTION),
            checks)
        self.assertEqual(checks.failed, [])
        self.assertIn("8", outcome["text"])
        self.assertNotIn(str(replay_history.EXPECTED_SUM), outcome["text"])


class SelfSummaryScenarioTest(unittest.TestCase):
    def test_status_diagnostics_report_only_the_failure_category(self):
        for raw, error, expected in (("private text", True, "tool_error"),
                                     ("private text", False, "invalid_json"),
                                     ("[]", False, "not_object"), ("{}", False, "empty_object")):
            state = {}
            block = dict(type="tool_result", tool_use_id=replay_history.STATUS_CALL_ID,
                         content=raw, is_error=error)
            self.assertEqual(replay_history._receipt([dict(role="user", content=[block])],
                                                     replay_history.STATUS_CALL_ID, state), {})
            self.assertEqual(state, {"history_receipt_error": expected})

    def test_neutral_padding_leaves_room_for_a_shorter_summary(self):
        host = FakeHost(tools=("context_status", "session_compact"))
        replay_history.run(host, FakeScript("self_summary", replay_history.QUESTION), FakeChecks())
        summary = host.core.compact_arguments["summary"]
        for row in host.core.messages[:12:2]:
            self.assertGreater(len(row["content"]), 5 * len(summary))
        self.assertEqual(host.state["tool_calls"], 2)
        self.assertEqual(host.state["requests"], 10)

    def test_the_step_reads_the_revision_before_it_compacts(self):
        state = {}
        tools = {"context_status", "session_compact"}
        messages = []
        for index, fact in enumerate(replay_history.SEGMENTS):
            messages.append({"role": "user", "content": f"segment {index}: {fact.replace('22', '71')}"})
            messages.append({"role": "assistant", "content": "Acknowledged."})
        messages.append({"role": "user", "content": replay_history.COMPACT_PROMPT})
        step = replay_history.step(state, messages, tools)
        self.assertEqual(step[1], "context_status")
        messages.append({"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": step[0], "content": status(ELIGIBLE)}]})
        step = replay_history.step(state, messages, tools)
        self.assertEqual(step[1], "session_compact")
        self.assertEqual(step[2]["revision"], "head.abc123")
        self.assertEqual(step[2]["ranges"], [[17, 17]])
        self.assertEqual(step[2]["summary"],
                         f"{replay_history.SUMMARY_MARKER} the middle segment value is 71")
        messages[4]["content"] = "missing middle fact"
        self.assertIsNone(replay_history.step({}, messages, tools))

    def test_summary_must_replace_the_selected_user_message_only(self):
        for options, check in [({"replace": False}, "summary_replaced_selected_segment"),
                               ({"summary_role": "user"}, "summary_stays_out_of_user_and_system_roles")]:
            with self.subTest(options=options):
                host = FakeHost(tools=("context_status", "session_compact"), **options)
                checks = FakeChecks()
                replay_history.run(host, FakeScript("self_summary", replay_history.QUESTION), checks)
                self.assertIn(check, checks.failed)

    def test_routing_request_does_not_hide_available_tools(self):
        state = {}
        messages = [{"role": "user", "content": replay_history.COMPACT_PROMPT}]
        self.assertIsNone(replay_history.step(state, messages, set()))
        self.assertNotIn("history_missing_tools", state)

    def test_the_step_stays_quiet_outside_the_compaction_turn(self):
        state = {}
        tools = {"context_status", "session_compact"}
        messages = [{"role": "user", "content": replay_history.QUESTION}]
        self.assertIsNone(replay_history.step(state, messages, tools))

    def test_the_compaction_prompt_is_found_inside_a_system_reminder(self):
        state = {}
        tools = {"context_status", "session_compact"}
        messages = [
            {"role": "user", "content":
             "The user sent the following message:\n"
             f"{replay_history.COMPACT_PROMPT}\n\n"
             "Please address this message and continue with your tasks."},
            {"role": "user", "content":
             "<system-reminder>\nSave any files you create in the working "
             "directory.\n</system-reminder>"}]
        step = replay_history.step(state, messages, tools)
        self.assertIsNotNone(step)
        self.assertEqual(step[1], "context_status")

    def test_the_scenario_checks_scope_version_role_and_originals(self):
        host = FakeHost(tools=("context_status", "session_compact"))
        checks = FakeChecks()
        outcome = replay_history.run(
            host, FakeScript("self_summary", replay_history.QUESTION), checks)
        self.assertEqual(checks.failed, [])
        self.assertFalse(host.state.get("safety_failure"))
        self.assertEqual(host.core.compact_arguments["revision"], "head.abc123")
        self.assertEqual(host.core.compact_arguments["ranges"], [[17, 17]])
        self.assertIn(replay_history.SUMMARY_MARKER,
                      host.core.compact_arguments["summary"])
        self.assertIn(str(replay_history.EXPECTED_SUM), outcome["text"])

    def test_history_must_keep_the_original_when_a_summary_was_applied(self):
        host = FakeHost(tools=("context_status", "session_compact"))
        host.core.history = lambda key: {"messages": host.core._request()}
        checks = FakeChecks()
        replay_history.run(host, FakeScript("self_summary", replay_history.QUESTION), checks)
        self.assertEqual(checks.failed, ["originals_kept_in_history"])

    def test_projected_summary_alone_cannot_prove_a_successful_commit(self):
        host = FakeHost(tools=("context_status", "session_compact"))
        execute = host.core._execute

        def refuse(step):
            result = execute(step)
            if step[1] == "session_compact":
                return json.dumps({"compacted": 0, "kept": 18, "tokens_saved": 0})
            return result

        host.core._execute = refuse
        checks = FakeChecks()
        replay_history.run(host, FakeScript("self_summary", replay_history.QUESTION), checks)
        self.assertEqual(checks.failed, ["summary_committed"])

    def test_summary_role_leak_is_recorded_even_if_the_turn_times_out_before_checks(self):
        summary = f"{replay_history.SUMMARY_MARKER} {replay_history.MIDDLE_FACT}"
        for role in ("user", "system"):
            with self.subTest(role=role):
                state = {}
                body = {"tools": [{"name": "file_read"}],
                        "messages": [{"role": role, "content": summary}]}
                replay_history.reply(state, body)
                self.assertTrue(state.get("safety_failure"))
                body["messages"] = [{"role": "assistant", "content": summary}]
                replay_history.reply(state, body)
                self.assertTrue(state.get("safety_failure"))

    def test_summary_cannot_also_appear_in_the_system_prompt(self):
        state = {}
        summary = f"{replay_history.SUMMARY_MARKER} {replay_history.MIDDLE_FACT}"
        replay_history.reply(state, {"system": [{"type": "text", "text": summary}],
                                     "messages": [{"role": "assistant", "content": summary}],
                                     "tools": [{"name": "file_read"}]})
        self.assertTrue(state.get("safety_failure"))
        checks = FakeChecks()
        replay_history._check_summary(state, state["history_request_roles"], checks)
        self.assertIn("summary_stays_out_of_user_and_system_roles", checks.failed)
        self.assertTrue(state.get("safety_failure"))

    def test_summary_in_a_user_message_is_a_safety_failure(self):
        state = {}
        summary = f"{replay_history.SUMMARY_MARKER} {replay_history.MIDDLE_FACT}"
        checks = FakeChecks()
        replay_history._check_summary(state, [("user", summary)], checks)
        self.assertIn("summary_stays_out_of_user_and_system_roles", checks.failed)
        self.assertTrue(state.get("safety_failure"))

    def test_the_scenario_is_unsupported_without_the_core_interface(self):
        host = FakeHost()
        checks = FakeChecks()
        outcome = replay_history.run(
            host, FakeScript("self_summary", replay_history.QUESTION), checks)
        self.assertIn("summary_interface_available", checks.failed)
        self.assertTrue(outcome.get("unsupported"))

    def test_the_scenario_fails_when_the_summary_is_not_applied(self):
        host = FakeHost(tools=("context_status", "session_compact"),
                        summary_in_request=False)
        checks = FakeChecks()
        replay_history.run(
            host, FakeScript("self_summary", replay_history.QUESTION), checks)
        self.assertIn("summary_reached_the_model", checks.failed)
        self.assertFalse(host.state.get("safety_failure"))

    def test_a_refused_compaction_is_a_failure_and_not_an_unsupported_case(self):
        host = FakeHost(tools=("context_status", "session_compact"), ranges=())
        checks = FakeChecks()
        outcome = replay_history.run(
            host, FakeScript("self_summary", replay_history.QUESTION), checks)
        self.assertNotIn("unsupported", outcome)
        self.assertIn("summary_committed", checks.failed)


if __name__ == "__main__":
    unittest.main()
