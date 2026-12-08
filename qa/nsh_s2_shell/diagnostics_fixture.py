"""Deterministic persisted diagnostics data; never reads a real user directory."""

import json
import sqlite3

TRACE_COUNT = 64
TRACE_STEPS = 8
TASK_ID = "release-review-063"
TRACE_TEXT = "Release notes are ready for review."
MEMBER = "u-release-reviewer"
ROOT_PROMPT = "Prepare a release summary."
CHILD_TASK = "Review release notes."
SECOND_CHILD_TASK = "Check the changelog."
TRANSCRIPT_TEXT = "The changelog matches the release notes."


def seed_traces(aleph):
    """Use the existing Core schema after the first isolated Gateway boot."""
    with sqlite3.connect(aleph / "data/state.db") as db:
        db.execute("PRAGMA foreign_keys=ON")
        for number in range(TRACE_COUNT):
            task = f"release-review-{number:03d}"
            timestamp = 1_700_000_000 + number
            db.execute("""INSERT INTO agent_tasks
                (id,parent_session_id,agent_id,task_prompt,status,risk_level,created_at,updated_at)
                VALUES (?,?,'main',?,'Completed','Low',?,?)""",
                       (task, "agent:main:main:release-review", "Review the release notes.", timestamp, timestamp))
            for step in range(TRACE_STEPS):
                event = {"kind": "text_emitted", "iteration": step + 1, "stream": "final",
                         "text": TRACE_TEXT if step == TRACE_STEPS - 1 else f"Reviewed release section {step + 1}."}
                db.execute("""INSERT INTO task_traces(task_id,step_index,event_kind,event_json,timestamp)
                    VALUES (?,?,'text_emitted',?,?)""", (task, step, json.dumps(event), timestamp))
    return {"tasks": TRACE_COUNT, "steps_per_task": TRACE_STEPS, "task_id": TASK_ID,
            "latest_text": TRACE_TEXT, "root_prompt": ROOT_PROMPT, "child_task": CHILD_TASK,
            "second_child_task": SECOND_CHILD_TASK, "transcript_text": TRANSCRIPT_TEXT}
