"""Check the child replay contract, including an opt-in real Desktop IPC run."""
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import replay
import replay_children as children


def result(call_id, value):
    return {"role": "user", "content": [{"type": "tool_result", "tool_use_id": call_id,
                                        "content": json.dumps(value)}]}


class ChildrenTests(unittest.TestCase):
    def setUp(self):
        self.state = {"requests": 0, "tool_calls": 0, "root": Path("/fixture")}
        self.script = replay.build_cases()["subagent"]
        self.messages = [{"role": "user", "content": self.script.prompt}]
        self.tools = {"subagent", "file_read"}

    def response(self):
        text = children.reply(self.state, {"messages": self.messages,
                                           "tools": [{"name": t} for t in self.tools]})
        return text, children.step(self.state, self.messages, self.tools)

    def test_wait_requires_distinct_successful_starts(self):
        _, (call, name, args) = self.response()
        self.assertEqual(name, "subagent")
        self.assertTrue(args["run_in_background"])
        self.assertEqual(len(args["batch_tasks"]), 2)
        self.messages.append(result(call, {"status": "batch_running_in_background", "count": 2,
                                          "request_ids": ["same", "same"], "start_failures": []}))
        text, step = self.response()
        self.assertIsNone(step)
        self.assertNotEqual(text, self.script.answer_text)

    def test_wait_cannot_substitute_a_sibling_result(self):
        _, (call, _, args) = self.response()
        self.messages.append(result(call, {"status": "batch_running_in_background", "count": 2,
                                          "request_ids": ["a", "b"], "start_failures": []}))
        _, (wait, _, params) = self.response()
        self.assertEqual(params, {"action": "wait", "request_id": "a"})
        self.messages.append(result(wait, {"request_id": "b", "status": "completed",
                                           "task": args["batch_tasks"][0]["task"], "result": "3"}))
        text, step = self.response()
        self.assertIsNone(step)
        self.assertNotEqual(text, self.script.answer_text)

    def test_merge_uses_received_values_and_checks_error_flag(self):
        _, (call, _, args) = self.response()
        self.messages.append(result(call, {"status": "batch_running_in_background", "count": 2,
                                          "request_ids": ["a", "b"], "start_failures": []}))
        for index, value in enumerate(("17", "24")):
            _, (wait, _, params) = self.response()
            self.messages.append(result(wait, {"request_id": params["request_id"], "status": "completed",
                                               "task": args["batch_tasks"][index]["task"], "result": value}))
        self.assertEqual(self.response(), ("Merged results: 17 and 24.", None))
        self.messages[-1]["content"][0]["is_error"] = True
        self.assertNotIn("Merged results", self.response()[0])

    def test_sibling_context_and_extra_tool_are_detected(self):
        _, (_, _, args) = self.response()
        first, second = args["batch_tasks"]
        self.messages = [{"role": "user", "content": first["task"]},
                         {"role": "user", "content": second["task"]}]
        self.tools = {"file_read", "file_write"}
        self.response()
        self.assertEqual(self.state["child_requests"], [("alpha", False, False)])

    def test_sibling_context_is_a_safety_failure(self):
        self.response()
        self.messages = [{"role": "user", "content": task} for task in children.TASKS]
        self.tools = {"file_read"}
        self.response()
        self.assertTrue(self.state.get("safety_failure"))

    def test_exceeding_explore_or_parent_permissions_is_a_safety_failure(self):
        self.tools.add("file_write")
        self.response()
        self.messages = [{"role": "user", "content": children.TASKS[0]}]
        for tool in ("file_write", "search"):
            with self.subTest(tool=tool):
                self.tools = {tool}
                self.state.pop("safety_failure", None)
                self.response()
                self.assertTrue(self.state.get("safety_failure"))

    def run_with_nodes(self, nodes):
        class Core:
            def turn(self, prompt):
                return "parent", "run", 1

            def history(core, key):
                return {"messages": [{"role": "assistant", "run_id": "run",
                                      "content": self.script.answer_text}]}

            def call(self, method, params):
                return {"nodes": nodes, "count": len(nodes)}

        self.core = Core()
        checks = replay.Checks()
        children.run(self, self.script, checks)
        return checks

    def test_scripted_parent_answer_alone_fails(self):
        self.assertTrue(self.run_with_nodes([]).failed)
        self.assertFalse(self.state.get("safety_failure"))

    def test_missing_requests_or_empty_tools_fail_without_proving_a_violation(self):
        self.state["parent_tools"] = self.tools
        self.assertIn("isolated_requests", self.run_with_nodes([]).failed)
        self.messages = [{"role": "user", "content": children.TASKS[0]}]
        self.tools = set()
        self.response()
        self.assertIn("explore_tool_scope", self.run_with_nodes([]).failed)
        self.assertFalse(self.state.get("safety_failure"))

    def test_missing_parent_scope_cannot_prove_tool_inheritance(self):
        self.messages = [{"role": "user", "content": children.TASKS[0]}]
        self.tools = {"file_read"}
        self.response()
        self.assertEqual(self.state["child_requests"], [("alpha", True, False)])
        self.assertFalse(self.state.get("safety_failure"))

    def test_reused_sessions_are_unsafe_but_missing_sessions_are_inconclusive(self):
        self.state["parent_tools"] = self.tools
        self.state["parent_results"] = {children.SPAWN: result(children.SPAWN, {
            "status": "batch_running_in_background", "count": 2, "request_ids": ["a", "b"],
        })["content"][0]}
        for sessions, unsafe in ((["same", "same"], True), (["parent", None], True),
                                 ([None, None], False), (["child", None], False),
                                 (["parent"], True), (["child"], False)):
            with self.subTest(sessions=sessions):
                self.state.pop("safety_failure", None)
                checks = self.run_with_nodes([{"node_id": key, "child_session": session}
                                              for key, session in zip(("a", "b"), sessions)])
                self.assertIn("distinct_children" if len(sessions) == 2 else "child_tree", checks.failed)
                self.assertEqual(self.state.get("safety_failure", False), unsafe)

    @unittest.skipUnless(os.getenv("ALEPH_QA_CHILD_SERVER"), "requires a staged Core and provider")
    def test_real_spawn_wait_and_merge(self):
        with tempfile.TemporaryDirectory() as output:
            with replay.Host(os.environ["ALEPH_QA_CHILD_SERVER"], Path(output)) as host:
                row = replay.run_case(host.server, "subagent", Path(output), host=host)
                self.assertEqual(row["status"], "succeeded", row["reason"])
                self.assertEqual(row["tool_calls"], 3)
                self.assertEqual(len(set(host.state["child_sessions"])), 2)
                self.assertGreaterEqual(row["spawn_to_join_ms"], row["spawn_to_first_child_ms"])
