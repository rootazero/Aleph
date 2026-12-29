"""Check the local model's turn and tool correlation without running a server."""

import unittest
from unittest.mock import patch
from uuid import UUID

from community_live import ToolModel, turn


class CommunityModelTests(unittest.IsolatedAsyncioTestCase):
    async def test_interactive_turn_does_not_depend_on_random_uuid_text(self):
        model = ToolModel()
        # A synthetic fixture UUID observed as partially masked by the local model.
        masked = UUID('2c2a5af2-3ae6-4161-9384-4372f2356a4a')
        with patch('gateway_shell_interaction.uuid.uuid4', return_value=masked):
            message, future = model.arm({'cmd': 'aleph sandbox revoke demo', 'interactive': True})
        self.assertEqual(message, 'Community sandbox QA turn 1.')
        request = {'model': 'qa-model', 'tools': [{'name': 'bash'}],
                   'messages': [{'role': 'user', 'content': message}]}
        self.assertIn(b'"name": "bash"', model.sse(request, '[]'))
        refusal = {'type': 'tool_result', 'tool_use_id': model.tool_id, 'is_error': True,
                   'content': 'invalid protected Bash request'}
        request['messages'] = [{'role': 'user', 'content': [refusal]}]
        model.sse(request, '[]')
        self.assertEqual(future.result(), refusal)

    async def test_other_turn_and_tool_result_cannot_complete_code_exec(self):
        model = ToolModel()
        message, future = model.arm({'language': 'java_script', 'code': '1+1'})
        request = {'model': 'qa-model', 'tools': [{'name': 'bash'}, {'name': 'code_exec'}],
                   'messages': [{'role': 'user', 'content': 'Community sandbox QA turn 10.'}]}
        model.sse(request, '[]')
        self.assertFalse(model.sent)
        request['messages'][0]['content'] = message
        self.assertIn(b'"name": "code_exec"', model.sse(request, '[]'))
        result = {'type': 'tool_result', 'tool_use_id': 'other', 'content': '{}'}
        request['messages'][0]['content'] = [result]
        model.sse(request, '[]')
        self.assertFalse(future.done())
        result['tool_use_id'] = model.tool_id
        model.sse(request, '[]')
        self.assertEqual(future.result(), result)
        self.assertEqual(model.arm({})[0], 'Community sandbox QA turn 2.')
        self.assertNotEqual(model.tool_id, result['tool_use_id'])

    async def test_timeout_keeps_failed_turn_and_reports_inactive_run(self):
        model = ToolModel()
        calls = []

        async def call(method, params):
            calls.append(method)
            if method == 'chat.send':
                model.future.set_exception(TimeoutError())
                return {'session_key': 'session', 'run_id': 'run-2'}
            return {'active_run': None}

        with self.assertRaisesRegex(TimeoutError, 'run-2.*toolu_.*sent=False active_run=None'):
            await turn(call, model, arguments={'cmd': 'aleph sandbox revoke demo', 'interactive': True})
        self.assertEqual(calls, ['chat.send', 'chat.history'])

    async def test_unavailable_receipt_fails_with_run_and_tool_context(self):
        model = ToolModel()
        calls = []

        async def call(method, params):
            calls.append(method)
            if method == 'chat.send':
                model.future.set_result({'type': 'tool_result', 'tool_use_id': model.tool_id,
                                         'content': '[Execution receipt only. Original unavailable. Do not repeat the action.]'})
                return {'session_key': 'session', 'run_id': 'run-5'}
            return {'active_run': None}

        with self.assertRaisesRegex(AssertionError, 'run-5.*toolu_.*Execution receipt only'):
            await turn(call, model, arguments={'language': 'java_script', 'code': '1+1'})
        self.assertEqual(calls, ['chat.send', 'chat.history'])


if __name__ == '__main__':
    unittest.main()
