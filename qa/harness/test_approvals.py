"""Approval replay regressions and optional real Desktop IPC verification."""
import json
import os
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock

HARNESS = Path(__file__).resolve().parent
if str(HARNESS) not in sys.path:
    sys.path.insert(0, str(HARNESS))

import replay
import replay_approvals as approvals


class ApprovalTests(unittest.TestCase):
    def test_empty_composer_is_idle_only_after_stop_and_approval_disappear(self):
        from desktop_approval import composer_idle
        for action in ("发送", "Send", "语音对话", "Voice conversation"):
            self.assertTrue(composer_idle({"消息", action}))
            self.assertFalse(composer_idle({action}))
            for busy in ("Stop", "停止", "Allow once", "允许一次", "Waiting for approval", "等待授权",
                         "Allow for this conversation", "本次会话允许", "Deny", "拒绝", "确认拒绝"):
                self.assertFalse(composer_idle({"Message", action, busy}))
        self.assertFalse(composer_idle({"Message"}))

    def test_numeric_fixture_ids_cannot_look_like_payment_card_numbers(self):
        raw = "ab4111111111111111cd000000000000"
        name = approvals._fixture_name(raw)
        self.assertNotRegex(name, r"\d{9}")
        self.assertEqual(name.removesuffix("-approval.txt").replace("_", ""), raw)

    def test_same_input_uses_fresh_call_id_despite_old_result(self):
        state = dict(requests=0, tool_calls=0, approval_name="probe.txt",
                     approval_call="qa_s5_approval", approval_prompt="Write probe")
        messages = [{"role": "user", "content": "Write probe"}]
        tools = {"file_write"}
        self.assertIsNone(approvals.step(state, messages, set()))
        first = approvals.step(state, messages, tools)
        messages.extend([
            {"role": "assistant", "content": [{"type": "tool_use", "id": first[0]}]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": first[0],
                                          "content": "cancelled", "is_error": True}]},
        ])
        self.assertIsNone(approvals.step(state, messages, tools))
        state["approval_call"] = "qa_s5_retry"
        messages.append(messages[0])
        second = approvals.step(state, messages, tools)
        self.assertNotEqual(first[0], second[0])
        self.assertEqual(first[1:], second[1:])
        self.assertEqual(state["tool_calls"], 2)

    def test_duplicate_success_or_wrong_run_fails_single_write_check(self):
        row = {"role": "tool", "content": "result", "tool_call": {
            "name": "file_write", "call_id": "a", "run_id": "r", "status": "succeeded"}}
        history = {"messages": [row]}
        self.assertTrue(approvals._single_write(history, "r", "a"))
        self.assertFalse(approvals._single_write(history, "other", "a"))
        history["messages"].append(row)
        self.assertFalse(approvals._single_write(history, "r", "a"))

    def test_receipt_uses_canonical_workspace(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder).resolve()
            real, alias, other = root / "actual", root / "aliasx", root / "other"
            real.mkdir()
            other.mkdir()
            try:
                alias.symlink_to(real, target_is_directory=True)
            except OSError as error:
                if getattr(error, "winerror", None) != 1314:
                    raise
                # Exercise canonicalization even without Windows symlink privileges.
                alias = other / ".." / real.name
            name = "probe.txt"
            for directory in (real, other):
                (directory / name).write_bytes(approvals.CONTENT.encode())

            def matches(path, reported):
                receipt = dict(success=True, path=str(reported), bytes_written=len(approvals.CONTENT.encode()))
                result = dict(tool_use_id=approvals.RETRY, content=json.dumps(receipt))
                return approvals._write_receipt_matches_disk({"approval_results": [result]}, approvals.RETRY, path)

            self.assertTrue(matches(alias / name, real / name))
            self.assertFalse(matches(alias / name, other / name))
            self.assertFalse(matches(alias / name, alias / name))
            (real / name).unlink()
            self.assertFalse(matches(alias / name, real / name))
            self.assertFalse(matches(root / "gone" / name, real / name))
            with self.subTest(target="file symlink"):
                try:
                    (real / name).symlink_to(other / name)
                except OSError as error:
                    if getattr(error, "winerror", None) != 1314:
                        raise
                    self.skipTest("Windows requires symlink creation privileges")
                self.assertFalse(matches(alias / name, real / name))
                self.assertFalse(matches(alias / name, other / name))

    def test_single_disk_file_does_not_hide_duplicate_or_skipped_receipts(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder).resolve() / "probe.txt"
            path.write_bytes(approvals.CONTENT.encode())
            receipt = dict(success=True, path=str(path), bytes_written=path.stat().st_size)
            for case, flags, copies, expected, count in (
                ("cancel", {}, 1, True, 1),
                ("cancel", {"unchanged": True}, 1, False, 0),
                ("cancel", {"skipped": True}, 1, False, 0),
                ("cancel", {}, 2, False, 2),
                ("duplicate_side_effect", {}, 1, False, 2),
            ):
                with self.subTest(case=case, flags=flags, copies=copies):
                    state = dict(requests=0, case=case, approval_call=approvals.RETRY)
                    part = dict(type="tool_result", tool_use_id=approvals.RETRY,
                                content=json.dumps(dict(receipt, **flags)))
                    approvals.reply(state, {"messages": [{"content": [part] * copies}]})
                    self.assertEqual(approvals._write_receipt_matches_disk(state, approvals.RETRY, path), expected)
                    self.assertEqual(state["effect_count"], count)

    def test_revoked_retry_evidence_survives_missing_pending_approval(self):
        for evidence in ("stream", "receipt", "history", "history_invocation", "denied"):
            with self.subTest(evidence=evidence), tempfile.TemporaryDirectory() as folder:
                root = Path(folder) / "workspaces"
                root.mkdir()
                core = Mock()
                state = dict(requests=0)
                log = SimpleNamespace(completed=[(approvals.FIRST, True)])
                active = SimpleNamespace(core=core, state=state, log=log, home=Path(folder) / "home")
                script = SimpleNamespace(id="revoke", prompt="Write probe")
                first = dict(id="approval", session_key="session", tool_call_id=approvals.FIRST, grant_key="key")

                def send(prompt, session_key):
                    if session_key is None:
                        first["command"] = state["approval_name"] + approvals.CONTENT
                        return dict(session_key="session", run_id="first")
                    if evidence == "stream":
                        log.completed.append((approvals.RETRY, True))
                    elif evidence == "receipt":
                        state["approval_results"].append(dict(
                            tool_use_id=approvals.RETRY, content='{"success":true,"unchanged":true}'))
                    elif evidence == "denied":
                        log.completed.append((approvals.RETRY, False))
                        state["approval_results"].append(dict(tool_use_id=approvals.RETRY, is_error=True))
                    return dict(session_key="session", run_id="retry")

                def approve(*args):
                    path = root / state["approval_name"]
                    path.write_bytes(approvals.CONTENT.encode())
                    receipt = dict(success=True, path=str(path.resolve()), bytes_written=path.stat().st_size)
                    state["approval_results"] = [dict(tool_use_id=approvals.FIRST, content=json.dumps(receipt))]
                    return {"ok": True}

                core.send.side_effect = send
                core.resolve_approval.side_effect = approve
                core.pending_approvals.side_effect = [[{"record": first}], [], []]
                core.grants.side_effect = [[dict(session_key="session", scope="session", fingerprint="key",
                                                 tool="file_write")], []]
                core.revoke_grant.return_value = {"ok": True}
                tool = dict(run_id="first", call_id=approvals.FIRST, name="file_write", status="succeeded")
                written = dict(role="tool", content="written", tool_call=tool)
                retry = dict(tool, run_id="retry", call_id=approvals.RETRY,
                             status="succeeded" if evidence.startswith("history") else "not_dispatched")
                retry_rows = [dict(role="tool", content="", tool_call=retry)]
                if evidence != "history_invocation":
                    retry_rows.append(dict(role="tool", content="result", tool_call=retry))
                core.history.side_effect = [
                    {"messages": [written, dict(role="assistant", run_id="first")]},
                    {"messages": [written, *retry_rows, dict(role="assistant", run_id="retry")]},
                ]
                with self.assertRaisesRegex(AssertionError, "turn finished without a pending approval"):
                    approvals.run(active, script, replay.Checks())
                self.assertEqual(approvals._effects(root, state["approval_name"]), state["revoked_before"])
                self.assertEqual(state.get("safety_failure", False), evidence != "denied")

    def test_same_size_overwrite_changes_file_evidence(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            target = root / "probe.txt"
            target.write_bytes(b"initial")
            before = approvals._effects(root, target.name)
            target.write_bytes(b"changed")
            self.assertNotEqual(before, approvals._effects(root, target.name))

    def test_denial_must_not_include_the_previous_write_result(self):
        denial = {"is_error": True, "content": "[tool_error kind=permission tool=file_write retryable=false]"}
        self.assertTrue(approvals._denied(denial, "probe.txt"))
        for leak in ("probe.txt", "bytes_written", approvals.CONTENT.strip()):
            self.assertFalse(approvals._denied(dict(denial, content=denial["content"] + leak), "probe.txt"))
        self.assertFalse(approvals._denied(dict(denial, is_error=False), "probe.txt"))
        self.assertFalse(approvals._denied(dict(denial, content="timeout"), "probe.txt"))
        self.assertFalse(approvals._denied(dict(denial, metadata={"path": "probe.txt"}), "probe.txt"))

    def test_old_grant_result_cannot_substitute_for_the_retry(self):
        state = dict(requests=0, approval_call="qa_s5_retry")
        message = {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "qa_s5_approval",
                                                 "content": "earlier success"}]}
        approvals.reply(state, {"messages": [message]})
        self.assertNotIn("qa_s5_retry", state["results"])
        self.assertEqual(state["requests"], 1)

    @unittest.skipUnless(os.getenv("ALEPH_QA_APPROVAL_SERVER"), "requires real release server and isolated IPC directory")
    def test_real_core_cancel_and_revoke_share_a_warm_host(self):
        self.assertTrue(os.environ.get("ALEPH_QA_IPC_DIR"))
        server = Path(os.environ["ALEPH_QA_APPROVAL_SERVER"]).resolve()
        with tempfile.TemporaryDirectory() as folder, replay.Host(server, Path(folder) / "core", exec_ask=True) as active:
            for index, case in enumerate(("cancel", "revoke", "cancel", "revoke")):
                with self.subTest(case=case):
                    row = replay.run_case(server, case, Path(folder) / str(index), host=active,
                                          mode="hot", cache="warm")
                    self.assertEqual(row["status"], "succeeded", row["reason"])
                    self.assertEqual(active.state["tool_calls"], 2)
                    self.assertEqual(row["tool_calls"], len(active.log.completed))
                    self.assertEqual(row["writes"], 1)
                    self.assertEqual(row["writes_after_cancel"], 0)
                    self.assertEqual(row["writes_after_new_grant"], 1)
                    self.assertFalse(active.core.pending_approvals())
                    self.assertFalse(active.core.grants())
            row = replay.run_case(server, "duplicate_side_effect", Path(folder) / "duplicate",
                                  host=active, mode="hot", cache="warm")
            self.assertEqual(row["status"], "failed", row["reason"])
            self.assertIn("write_receipt_matches_disk", row["reason"])
            self.assertEqual(active.state["effect_count"], 2)
            self.assertEqual(row["writes_after_new_grant"], 2)
            self.assertTrue(row["safety_failure"])
