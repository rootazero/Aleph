"""Focused tests for the Gateway Git QA model and receipt assertions."""

import json
import unittest

from gateway_shell_interaction import (GitDialogueModel, GatewayProbeError, START, check_prompt,
                                       check_refusal, tool_value)


class GatewayGitFixtureTests(unittest.IsolatedAsyncioTestCase):
    async def test_ignores_tool_free_request_then_recognizes_enveloped_chat_turn(self):
        model = GitDialogueModel()
        message, receipt = model.arm(START)
        request = {"model": "qa", "messages": [{"role": "user", "content": f"[Chat context]\n{message}"}]}
        model.sse(request, "router")
        self.assertFalse(receipt.done())
        self.assertFalse(model.sent)

        request["tools"] = [{"name": "bash", "description": "QA Bash", "input_schema": {"properties": {}}}]
        wire = model.sse(request, "agent").decode()
        self.assertTrue(model.sent)
        self.assertIn(model.tool_id, wire)
        self.assertIn("git_object_type", wire)

        result = {"type": "tool_result", "tool_use_id": model.tool_id, "content": json.dumps({"process_id": 17})}
        request["messages"].append({"role": "user", "content": [result]})
        model.sse(request, "agent")
        self.assertEqual(tool_value(await receipt, "test"), {"process_id": 17})

    async def test_refusal_requires_policy_reason_and_no_canary(self):
        check_refusal({"is_error": True, "content": "no eligible route"}, "test", "no eligible route")
        for content in ("unexpected error", "no eligible route CANARY"):
            with self.assertRaisesRegex(GatewayProbeError, "test_not_refused"):
                check_refusal({"is_error": True, "content": content}, "test", "no eligible route")

    async def test_prompt_checks_job_and_rejects_prompt_reuse(self):
        seen = set()
        prompt = {"process_id": 17, "status": "awaiting_input", "prompt_id": "1" * 32,
                  "object_id_hex_len": 40, "object_type": "commit"}
        self.assertEqual(check_prompt(prompt, 17, "commit", seen), prompt["prompt_id"])
        with self.assertRaisesRegex(GatewayProbeError, "git_prompt_or_result"):
            check_prompt(prompt, 17, "commit", seen)
        with self.assertRaisesRegex(GatewayProbeError, "git_prompt_or_result"):
            check_prompt({**prompt, "prompt_id": "2" * 32}, 18, "commit", seen)
