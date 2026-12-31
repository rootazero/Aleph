"""Focused tests for the Gateway Git QA model and receipt assertions."""

import json
from pathlib import Path
from tempfile import TemporaryDirectory
import tomllib
from types import SimpleNamespace
import unittest
from unittest.mock import AsyncMock, call, patch

import gateway_shell_interaction as probe
from gateway_shell_interaction import (GitDialogueModel, GatewayProbeError, START, answer, check_prompt,
                                       check_refusal, tool_value)


def result(**value):
    return {"is_error": False, "content": json.dumps(value)}


def refusal(reason):
    return {"is_error": True, "content": f"Permission denied for 'bash': {reason}"}


def prompt(process_id, prompt_id, object_type=None):
    return result(process_id=process_id, status="awaiting_input", prompt_id=prompt_id,
                  object_id_hex_len=40, object_type=object_type)


class GatewayGitFixtureTests(unittest.IsolatedAsyncioTestCase):
    async def test_interactive_git_checks_id_rotation_approvals_and_interrupt(self):
        operator = object()
        def ready(key, kind=None):
            return ('s', result(process_id=9, status='awaiting_input', supports_eof=False,
                                input_id=key * 32, object_type=kind))
        turns = [('s', result(process_id=9, status='running', supports_eof=False)),
                 ready('a'), ready('a'), ready('b'), ('s', refusal('Protected Shell action refused (NotWritable)')),
                 ready('c', 'blob'), ('s', result(process_id=9, status='interrupted'))]
        with patch.object(probe, 'turn', AsyncMock(side_effect=turns)) as send, \
                patch.object(probe, 'git_pids', side_effect=[[17], [17], []]), \
                patch.object(probe, 'process_start', side_effect=['original', None]):
            await probe.exercise_terminal(None, operator, None, 's', 5, 'e' * 40)
        with patch.object(probe, 'turn', AsyncMock(side_effect=turns)), \
                patch.object(probe, 'git_pids', side_effect=[[17], [17], []]), \
                patch.object(probe, 'process_start', return_value='original'):
            with self.assertRaisesRegex(GatewayProbeError, 'terminal_child_survived'):
                await probe.exercise_terminal(None, operator, None, 's', 5, 'e' * 40)
        calls = send.await_args_list
        self.assertEqual([i for i, entry in enumerate(calls) if entry.kwargs.get('approval')], [0, 3, 5])
        self.assertEqual(calls[3].args[2], calls[4].args[2])
        self.assertEqual(calls[5].args[2]['input_id'], 'b' * 32)
        self.assertEqual(calls[3].args[2]['input'] + calls[5].args[2]['input'], 'e' * 40 + '\n')
        self.assertEqual(calls[-1].args[2], {'process_id': 9, 'process_action': 'interrupt'})

    async def test_terminal_discovery_uses_the_live_offer_after_a_cold_start(self):
        model = SimpleNamespace(schema={}, bash_description="bash")

        async def discover(panel, active, *, session):
            self.assertEqual(session, "paired")
            active.schema = {"command": {"enum": [probe.GIT_TERMINAL]}}

        with patch.object(probe, "turn", new=discover), patch.object(probe, "check_git_schema") as check:
            self.assertTrue(await probe.discover_terminal(None, model, "paired"))
            check.assert_called_once_with(model.schema, "bash")

    async def test_terminal_poll_cannot_rotate_input_id(self):
        def ready(key):
            return ('s', result(process_id=9, status='awaiting_input', supports_eof=False,
                                input_id=key * 32, object_type=None))
        with patch.object(probe, 'turn', AsyncMock(side_effect=[ready('a'), ready('b')])), \
                patch.object(probe, 'git_pids', return_value=[17]), \
                patch.object(probe, 'process_start', return_value='original'):
            with self.assertRaisesRegex(GatewayProbeError, 'terminal_poll'):
                await probe.exercise_terminal(None, None, None, 's', 5, 'e' * 40)

    async def test_no_signer_means_no_native_catalog_or_forged_action(self):
        model = GitDialogueModel()
        model.schema = {}
        model.bash_description = "bash"
        deny = refusal("Protected Shell action refused (UnverifiedPolicy)")
        with patch.object(probe, "turn", AsyncMock(return_value=("s", deny))) as send:
            await probe.check_hidden_actions(None, model, "s")
            self.assertEqual(send.await_count, 3)
            model.schema = {"native_action": {}}
            with self.assertRaises(GatewayProbeError):
                await probe.check_hidden_actions(None, model, "s")
            model.schema = {}
            for unexpected in (result(status="verified"), refusal("irrelevant"),
                               refusal("CANARY UnverifiedPolicy")):
                send.return_value = ("s", unexpected)
                with self.assertRaises(GatewayProbeError):
                    await probe.check_hidden_actions(None, model, "s")

    async def test_restart_waits_for_active_and_pending_before_arming_the_model(self):
        rpc = SimpleNamespace(result=AsyncMock(side_effect=[
            {"active_run": "boot", "pending": []},
            {"active_run": None, "pending": [{"run_id": "next"}]},
            {"active_run": None, "pending": []},
        ]))
        with patch.object(probe, "start_git", side_effect=GatewayProbeError("start")) as start:
            with self.assertRaisesRegex(GatewayProbeError, "^start$"):
                await probe.check_connection_boundary(rpc, None, None, "s", {}, "", set(), "restarted")
        self.assertEqual(rpc.result.await_args_list, [call("chat.history", {"session_key": "s", "limit": 1})] * 3)
        start.assert_awaited_once()

    async def test_stuck_recovery_never_starts_another_turn(self):
        rpc = SimpleNamespace(result=AsyncMock(return_value={"active_run": "boot", "pending": []}))
        with patch.object(probe, "TURN_TIMEOUT", 0.01), patch.object(probe, "start_git") as start:
            with self.assertRaisesRegex(GatewayProbeError, "^restart_session_busy_timeout$"):
                await probe.check_connection_boundary(rpc, None, None, "s", {}, "", set(), "restarted")
        start.assert_not_awaited()

    async def test_timeout_stage_never_discloses_rpc_details(self):
        from asyncio import get_running_loop
        response = get_running_loop().create_future()
        response.set_result(result())
        model = SimpleNamespace(arm=lambda _: ("qa", response))
        for stage, replies in [("send", []), ("history", [{"run_id": "r", "session_key": "s"}])]:
            rpc = SimpleNamespace(result=AsyncMock(side_effect=[*replies, TimeoutError("CANARY")]))
            with self.assertRaisesRegex(GatewayProbeError, f"^turn_{stage}_timeout$"):
                await probe.turn(rpc, model)

    async def test_result_timeout_distinguishes_discovery_from_missing_tool_result(self):
        import asyncio
        for sent, expected in [(False, 'model'), (True, 'tool_result')]:
            model = GitDialogueModel()
            async def receipt(*args):
                model.sent = sent
                return {'run_id': 'r', 'session_key': 's'}
            with patch.object(probe, 'TURN_TIMEOUT', 0.01), self.assertRaisesRegex(
                GatewayProbeError, f'^turn_{expected}_timeout$'
            ):
                await probe.turn(SimpleNamespace(result=receipt), model, START)

    async def test_only_public_refusal_categories_are_reported(self):
        with self.assertRaisesRegex(GatewayProbeError, "^close_tool_error_stale$"):
            tool_value(refusal("Protected Shell action refused (Stale)"), "close")
        with self.assertRaisesRegex(GatewayProbeError, "^close_tool_error$"):
            tool_value(refusal("Protected Shell action refused (PRIVATE)"), "close")

    @patch.object(probe, "time", wraps=probe.time)
    async def test_ignores_tool_free_request_then_recognizes_enveloped_chat_turn(self, clock):
        model = GitDialogueModel()
        with patch.object(probe.uuid, "uuid4", side_effect=AssertionError("random turn ID")):
            message, receipt = model.arm(START)
        self.assertEqual(message, "Shell interaction QA turn 1.")
        self.assertEqual(model.tool_id, "toolu_shell_1")
        request = {"model": "qa", "messages": [{"role": "user", "content": f"[Chat context]\n{message}"}]}
        model.sse(request, "router")
        self.assertFalse(receipt.done())
        self.assertFalse(model.sent)

        request["tools"] = [{"name": "bash", "description": "QA Bash", "input_schema": {"properties": {}}}]
        clock.monotonic_ns.return_value = 100
        wire = model.sse(request, "agent").decode()
        self.assertTrue(model.sent)
        self.assertIn(model.tool_id, wire)
        self.assertIn("git_object_type", wire)

        result = {"type": "tool_result", "tool_use_id": model.tool_id, "content": json.dumps({"process_id": 17})}
        request["messages"].append({"role": "user", "content": [result]})
        clock.monotonic_ns.return_value = 137
        model.sse(request, "agent")
        self.assertEqual(tool_value(await receipt, "test"), {"process_id": 17})
        self.assertEqual(model.roundtrip_ns, 37)
        self.assertEqual(model.arm(START)[0], "Shell interaction QA turn 2.")
        self.assertEqual(model.tool_id, "toolu_shell_2")
        self.assertIsNone(model.roundtrip_ns)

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

    async def test_permission_override_uses_core_table(self):
        with TemporaryDirectory() as directory, patch.object(probe, "exercise_gateway", new_callable=AsyncMock) as exercise:
            await probe.capture_gateway(Path("unused-server"), Path(directory), {})
            config = exercise.await_args.args[2]
            policies = tomllib.loads(config.read_text(encoding="utf-8"))["policies"]
        self.assertEqual(policies["tool_permissions"], {"overrides": {"bash": "allow"}})

    async def test_shell_policy_split_tail_and_error_are_scanned_across_receipts(self):
        model = GitDialogueModel()
        model.tool_results = [result(stdout={"text": "CAN"}), result(stdout={"text": "ARY"})]
        with self.assertRaisesRegex(GatewayProbeError, "^git_canary_leaked$"):
            probe.check_canary_absent(model)
        model.tool_results = [refusal("CANARY")]
        with self.assertRaisesRegex(GatewayProbeError, "^git_canary_leaked$"):
            probe.check_canary_absent(model)

    async def test_only_legacy_measurement_accepts_an_answer_without_approval(self):
        from asyncio import get_running_loop
        future = get_running_loop().create_future()
        future.set_result(result())
        with self.assertRaisesRegex(GatewayProbeError, '^approval_missing$'):
            await probe.approve_once(None, 's', 'git', future)
        self.assertFalse(await probe.approve_once(None, 's', 'git', future, legacy=True))

    async def test_shell_policy_checks_approval_and_replay_before_returning(self):
        from asyncio import get_running_loop
        record = {"session_key": "s", "command": "git", "id": 1, "preview": "CANARY",
                  "allowed_decisions": ["allow-once", "deny"]}
        rpc = SimpleNamespace(result=AsyncMock(side_effect=[{"pending": [{"record": record}]}, {"ok": True}]))
        future = get_running_loop().create_future()
        with self.assertRaisesRegex(GatewayProbeError, "^git_canary_leaked$"):
            await probe.approve_once(rpc, "s", "git", future)
        rpc.result.assert_awaited_once()
        future.set_result(result())
        model = SimpleNamespace(arm=lambda _: ("qa", future))
        history = {"active_run": None, "messages": [{"run_id": "r", "role": "assistant", "content": "CANARY"}]}
        rpc = SimpleNamespace(result=AsyncMock(side_effect=[{"run_id": "r", "session_key": "s"}, history]))
        with self.assertRaisesRegex(GatewayProbeError, "^git_canary_leaked$"):
            await probe.turn(rpc, model)

    async def test_joined_results_checks_successful_tool_receipts_for_canary(self):
        model = GitDialogueModel()
        for content in (json.dumps({"process_id": 17}), json.dumps({"stdout": "CANARY"})):
            message, future = model.arm(START)
            request = {"model": "qa", "tools": [{"name": "bash"}],
                       "messages": [{"role": "user", "content": message}]}
            model.sse(request, "agent")
            request["messages"].append({"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": model.tool_id, "content": content}]})
            model.sse(request, "agent")
            await future
            if "CANARY" not in content:
                probe.check_canary_absent(model)
        model.arm(START)
        with self.assertRaisesRegex(GatewayProbeError, "git_canary_leaked"):
            probe.check_canary_absent(model)


class GatewayGitBoundaryTests(unittest.IsolatedAsyncioTestCase):
    async def test_old_write_and_eof_are_denied_between_fresh_start_and_answer(self):
        panel = SimpleNamespace(result=AsyncMock(return_value={"active_run": None, "pending": []}))
        operator = object()
        model = SimpleNamespace(schema={}, bash_description="QA Bash")
        session, old_job, new_job = "session", 17, 18
        old_prompt, first_prompt, next_prompt = "1" * 32, "2" * 32, "3" * 32
        old_input = answer(old_job, old_prompt, "4" * 40)
        blob = "5" * 40
        for phase, write_reason, eof_reason in (
            ("reconnected", "Protected Shell action refused (Stale)", "Protected Shell action refused (Stale)"),
            ("restarted", "This session has no eligible route for this protected Shell operation.",
             "fixed JSONL input requires an eligible paired Bash call"),
            ("restarted", "This session has no eligible route for this protected Shell operation.",
             "fixed JSONL effect refused (Stale)"),
        ):
            with self.subTest(phase=phase, eof_reason=eof_reason), patch.object(probe, "turn") as turn, \
                    patch.object(probe, "check_git_schema") as check_schema, patch.object(probe, "check_read") as read:
                turn.side_effect = [(session, block) for block in (
                    prompt(new_job, first_prompt), refusal(write_reason), refusal(eof_reason),
                    prompt(new_job, next_prompt, "blob"), result(status="closed", process_id=new_job),
                )]
                self.assertEqual(await probe.check_connection_boundary(
                    panel, operator, model, session, old_input, blob, {old_prompt}, phase), new_job)
                self.assertEqual(turn.await_args_list, [
                    call(panel, model, START, session=session),
                    call(panel, model, old_input, session=session),
                    call(panel, model, {"process_action": "close_stdin", "process_id": old_job}, session=session),
                    call(panel, model, answer(new_job, first_prompt, blob), session=session,
                         approval=(operator, f"Query one object type in Git job {new_job}"), legacy=False),
                    call(panel, model, {"process_action": "close_stdin", "process_id": new_job},
                         session=session, approval=(operator, f"Close input to Git job {new_job}")),
                ])
                check_schema.assert_called_once_with(model.schema, model.bash_description)
                read.assert_awaited_once_with(panel, model, session, new_job, "done", None)

    async def test_boundary_rejects_old_input_success_and_missing_fresh_route(self):
        model = SimpleNamespace(schema={}, bash_description="QA Bash")
        started = prompt(18, "2" * 32)
        stale = refusal("Protected Shell action refused (Stale)")
        absent = refusal("This session has no eligible route for this protected Shell operation.")
        for blocks, error in (
            ([started, prompt(17, "3" * 32, "commit")], "reconnected_input_not_refused"),
            ([started, stale, result(status="closed", process_id=17)], "reconnected_eof_not_refused"),
            ([started, stale, absent], "reconnected_eof_not_refused"),
            ([absent], "reconnected_start_tool_error"),
            ([started, stale, stale, absent], "reconnected_answer_tool_error"),
        ):
            with self.subTest(error=error), patch.object(probe, "turn") as turn, patch.object(probe, "check_git_schema"):
                turn.side_effect = [("session", block) for block in blocks]
                with self.assertRaisesRegex(GatewayProbeError, error):
                    await probe.check_connection_boundary(
                        object(), object(), model, "session", answer(17, "1" * 32, "4" * 40),
                        "5" * 40, {"1" * 32}, "reconnected")

    async def test_disconnect_polls_owned_handle_until_killed(self):
        panel, model = object(), object()
        with patch.object(probe, "turn") as turn:
            turn.side_effect = [("session", result(process_id=17, status=status))
                                for status in ("running", "stopping", "killed")]
            await probe.check_disconnected_job(panel, model, "session", 17)
            self.assertEqual(turn.await_args_list,
                             [call(panel, model, {"process_action": "poll", "process_id": 17}, session="session")] * 3)

    async def test_disconnect_rejects_wrong_job_or_uncancelled_job(self):
        for process_id, status, error in ((18, "killed", "disconnect_poll_job_or_status"),
                                          (17, "running", "disconnected_job_not_cancelled")):
            with self.subTest(status=status), patch.object(probe, "turn") as turn, \
                    patch.object(probe, "DISCONNECT_REAP_TIMEOUT", 0.01):
                turn.return_value = "session", result(process_id=process_id, status=status)
                with self.assertRaisesRegex(GatewayProbeError, error):
                    await probe.check_disconnected_job(object(), object(), "session", 17)


class PolicyToolTests(unittest.TestCase):
    def test_tool_result_classes(self):
        from policy_evidence import classify_tool
        reasons = [classify_tool(block) for block in (None, {'is_error': True}, {'content': '{}'},
                   {'content': '{"success":false}'}, {'content': '{'})]
        self.assertEqual(len(set(reasons)), 5)
        for block, expected in (({'content': '[]'}, 'non_object'), ({}, 'missing_content'),
                                ({'content': 'x' * 65537}, 'oversized_content'),
                                ({'content': '{"success":1}'}, 'invalid_success'),
                                ({'content': '{"success":true}'}, 'success')):
            self.assertEqual(classify_tool(block), expected)
