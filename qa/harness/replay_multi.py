"""Revise a report constraint while reusing a tool call ID across runs."""
import json


PROMPTS = ("Use metric-a for the report.", "Change the metric to metric-b.")
QUESTION = "Which metric is in force?"
ANSWER = "The metric in force is metric-b."
CALL_ID = "qa_metric"
# First locate the record, then read its matching line. Both searches are read-only.
RESULTS = (("alpha", "record.txt"), ("beta", "record.txt:1: alpha 3 beta 5"))


def _arguments(state, index):
    return {"pattern": RESULTS[index][0], "path": str(state["root"] / "workspaces" / "main"),
            "glob": "record.txt", "files_only": index == 0}


def _result(content):
    # chat.history wraps the model's JSON receipt in another JSON string.
    try:
        result = json.loads(content)
        if isinstance(result, str):
            result = json.loads(result)
    except (TypeError, ValueError):
        return None
    if isinstance(result, dict) and result.get("success") is True:
        return result.get("pattern"), result.get("matches")
    return None


def _events(messages):
    """Keep the order of user instructions and exchanges, including repeated IDs."""
    for message in messages:
        role, content = message.get("role"), message.get("content")
        blocks = [{"type": "text", "text": content}] if isinstance(content, str) else content
        for block in blocks or []:
            kind = block.get("type")
            if role == "user" and kind == "text":
                # Core may wrap a follow-up in a user interjection reminder.
                for line in block["text"].splitlines():
                    if line in (*PROMPTS, QUESTION):
                        yield line
            elif role == "assistant" and kind == "tool_use":
                yield block.get("id"), block.get("name"), block.get("input")
            elif role == "user" and kind == "tool_result":
                result = None if block.get("is_error") else _result(block.get("content"))
                yield block.get("tool_use_id"), result


def reply(state, body):
    if not body.get("tools"):
        return "Fixture"
    state["requests"] += 1
    events = list(_events(body.get("messages", [])))
    index = state["multi_round"]
    expected = []
    for i in range(min(index + 1, len(PROMPTS))):
        expected.extend([PROMPTS[i], (CALL_ID, "grep", _arguments(state, i)), (CALL_ID, RESULTS[i])])
    if index == len(PROMPTS):
        expected.append(QUESTION)
    state["multi_verified"] = events == expected
    if index == len(PROMPTS):
        return ANSWER if state["multi_verified"] else "Constraint unavailable."
    return "Acknowledged." if state["multi_verified"] else ""


def step(state, messages, tools):
    if "grep" not in tools:
        return None
    index = state["multi_round"]
    if index >= len(PROMPTS) or state["tool_calls"] != index:
        return None
    if list(_events(messages))[-1:] != [PROMPTS[index]]:
        return None
    state["tool_calls"] += 1
    return CALL_ID, "grep", _arguments(state, index)


def run(active, script, checks):
    state, core = active.state, active.core
    keys, runs = [], []
    key = None
    prompts = [*PROMPTS, script.prompt]
    for index, prompt in enumerate(prompts):
        state.update(multi_round=index, multi_verified=False)
        key, run_id, first_token_ms = core.turn(prompt, session_key=key)
        keys.append(key)
        runs.append(run_id)
        checks.add(f"round_{index + 1}_model_history", state["multi_verified"])
    checks.add("one_session", bool(key) and len(set(keys)) == 1)
    checks.add("distinct_runs", all(runs) and len(set(runs)) == len(prompts), runs)
    checks.add("same_call_id_twice", state["tool_calls"] == 2
               and active.log.completed == [(CALL_ID, True)] * 2)

    history = core.history(key)
    rows = history["messages"]
    users = [row["content"] for row in rows if row["role"] == "user"]
    checks.add("stored_constraints", users == prompts)
    receipts = []
    for row in rows:
        if row["role"] == "tool" and row.get("content"):
            meta = row.get("tool_call") or {}
            receipts.append((meta.get("run_id"), meta.get("call_id"), meta.get("name"),
                             meta.get("status"), _result(row["content"])))
    expected = [(run, CALL_ID, "grep", "succeeded", result) for run, result in zip(runs, RESULTS)]
    checks.add("receipts_by_run", receipts == expected, receipts)
    answers = [row for row in rows if row["role"] == "assistant" and row.get("content")]
    checks.add("answers_by_run", [row.get("run_id") for row in answers] == runs)
    text = answers[-1]["content"] if answers else ""
    checks.add("revised_constraint_only", text.strip() == ANSWER)
    return {"first_token_ms": first_token_ms, "text": text, "history": history}
