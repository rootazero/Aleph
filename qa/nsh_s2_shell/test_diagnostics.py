"""Bounded fixture delegation: reruns and tool results must never fan out forever."""

import json
from pathlib import Path
from contextlib import closing
import sqlite3
import tempfile
import unittest

from diagnostics import DiagnosticsModel, read_scoped_audit
from diagnostics_fixture import CHILD_TASK, SECOND_CHILD_TASK, ROOT_PROMPT, TRANSCRIPT_TEXT


class DiagnosticsModelTests(unittest.IsolatedAsyncioTestCase):
    async def reply(self, model, prompt, result=False, tools=True):
        messages = [{"role": "user", "content": prompt}]
        if result:
            messages += [{"role": "assistant", "content": [{"type": "tool_use", "id": "review", "name": "subagent", "input": {}}]},
                         {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "review", "content": "Review finished."}]}]
        received = []
        model.respond = lambda writer, body, content_type: received.append((body, content_type))
        await model.respond_model(None, {"model": "release-review-model", "messages": messages,
                                       "tools": [{"name": "subagent"}] if tools else []}, "")
        body, content_type = received[0]
        self.assertEqual(content_type, "text/event-stream")
        return [json.loads(line.removeprefix("data: ")) for line in body.decode().splitlines() if line.startswith("data: ")]

    async def test_two_principals_can_delegate_the_same_natural_prompt(self):
        model = DiagnosticsModel()
        for _ in range(2):
            events = await self.reply(model, ROOT_PROMPT)
            partial = next(event["delta"]["partial_json"] for event in events
                           if event.get("delta", {}).get("type") == "input_json_delta")
            self.assertEqual(json.loads(partial)["batch_tasks"], [{"task": CHILD_TASK}, {"task": SECOND_CHILD_TASK}])

    async def test_tool_result_stops_delegation(self):
        events = await self.reply(DiagnosticsModel(), ROOT_PROMPT, result=True)
        self.assertFalse(any(event.get("content_block", {}).get("type") == "tool_use" for event in events))
        self.assertTrue(any(event.get("delta", {}).get("text") == TRANSCRIPT_TEXT for event in events))

    async def test_internal_request_without_tools_cannot_delegate(self):
        events = await self.reply(DiagnosticsModel(), ROOT_PROMPT, tools=False)
        self.assertFalse(any(event.get("content_block", {}).get("type") == "tool_use" for event in events))
        self.assertTrue(any(event.get("delta", {}).get("text") == "[]" for event in events))

    async def test_authorized_sibling_tasks_are_terminal(self):
        model = DiagnosticsModel()
        for task in (CHILD_TASK, SECOND_CHILD_TASK):
            events = await self.reply(model, task)
            self.assertFalse(any(event.get("content_block", {}).get("type") == "tool_use" for event in events))
            self.assertTrue(any(event.get("delta", {}).get("text") == TRANSCRIPT_TEXT for event in events))


class ScopedAuditEvidenceTests(unittest.TestCase):
    def test_scoped_read_evidence_requires_actor_session_run_and_event(self):
        expected = {"actor": "operator", "session_id": "member-session", "run_id": "member-run",
                    "methods": ["trace.list", "trace.get"]}
        with tempfile.TemporaryDirectory() as root:
            database = Path(root) / "security.db"
            with closing(sqlite3.connect(database)) as db, db:
                db.execute("CREATE TABLE security_audit_log (event_type TEXT, actor_user TEXT, session_id TEXT, detail TEXT)")
                db.executemany("INSERT INTO security_audit_log VALUES (?,?,?,?)", [
                    ("scoped_content_read", "someone-else", "member-session", "trace.get: read run member-run"),
                    ("scoped_content_read", "operator", "another-session", "trace.get: read run member-run"),
                    ("authority_change", "operator", "member-session", "trace.get: read run member-run"),
                    ("scoped_content_read", "operator", "member-session", "trace.get: read run member-run-extra"),
                ])
            self.assertEqual(read_scoped_audit(database, expected), [])
            with closing(sqlite3.connect(database)) as db, db:
                db.executemany("INSERT INTO security_audit_log VALUES (?,?,?,?)", [
                    ("scoped_content_read", "operator", "member-session", "trace.list: page includes run member-run the caller cannot reach"),
                    ("scoped_content_read", "operator", "member-session", "trace.get: private content is excluded; read run member-run"),
                ])
            evidence = read_scoped_audit(database, expected)
            self.assertEqual(evidence, [{"method": method, "actor": "operator", "session_id": "member-session",
                                         "run_id": "member-run"} for method in expected["methods"]])


if __name__ == "__main__":
    unittest.main()
