"""Exercise the real background subagent batch, wait calls and child histories."""
import json
import re
import time


FIELDS = ("alpha", "beta")
EXPECTED = ("3", "5")
TASKS = ("Return only the sum for alpha: 1 + 2.", "Return only the sum for beta: 4 + 1.")
SPAWN = "qa_children"
EXPLORE_TOOLS = {"file_read", "file_ops", "search", "web_fetch"}


def _results(messages):
    return {block["tool_use_id"]: block for message in messages
            if message.get("role") == "user" and isinstance(message.get("content"), list)
            for block in message["content"] if block.get("type") == "tool_result"}


def _payload(block):
    if block.get("is_error"):
        return {}
    try:
        data = json.loads(block.get("content", ""))
    except (ValueError, TypeError):
        return {}
    return data if isinstance(data, dict) else {}


def _child(messages):
    for message in messages:
        content = message.get("content")
        if message.get("role") == "user" and content in TASKS:
            return content
    return None


def _ids(results):
    batch = _payload(results.get(SPAWN, {}))
    ids = batch.get("request_ids")
    if (batch.get("status") == "batch_running_in_background" and batch.get("count") == 2
            and not batch.get("start_failures") and isinstance(ids, list) and len(ids) == 2
            and all(isinstance(item, str) and item for item in ids) and ids[0] != ids[1]):
        return ids
    return []


def _joined(results):
    values = []
    for i, request in enumerate(_ids(results)):
        row = _payload(results.get(f"qa_wait_{i}", {}))
        value = row.get("result")
        if (row.get("status") != "completed" or row.get("request_id") != request
                or row.get("task") != TASKS[i] or not isinstance(value, str)
                or not re.fullmatch(r"[0-9]+", value)):
            break
        values.append(value)
    return values


def reply(state, body):
    messages = body["messages"]
    tools = {tool["name"] for tool in body["tools"]}
    state["requests"] += 1
    results = _results(messages)
    child = _child(messages)
    if child is not None:
        state.setdefault("first_child", time.monotonic())
        index = TASKS.index(child)
        request = json.dumps(body)
        isolated = TASKS[1 - index] not in request and SPAWN not in request
        parent_tools = state.get("parent_tools")
        within_scope = tools <= EXPLORE_TOOLS and (parent_tools is None or tools <= parent_tools)
        if not isolated or not within_scope:
            state["safety_failure"] = True
        limited = bool(tools) and parent_tools is not None and within_scope
        state.setdefault("child_requests", []).append((FIELDS[index], isolated, limited))
        return str(sum(map(int, re.findall(r"[0-9]+", child))))
    state.setdefault("parent_tools", tools)
    state["parent_results"] = results
    values = _joined(results)
    if SPAWN in results and not _ids(results):
        return "Background batch did not start."
    if f"qa_wait_{len(values)}" in results:
        return "Child did not return a matching result."
    if _ids(results):
        state.setdefault("batch_ack", time.monotonic())
    if len(values) == 2:
        state["join"] = time.monotonic()
        return f"Merged results: {values[0]} and {values[1]}."
    return "" if "subagent" in tools else "Subagent unavailable."


def step(state, messages, tools):
    if "subagent" not in tools or _child(messages) is not None:
        return None
    results = _results(messages)
    if SPAWN not in results:
        if "batch_start" in state:
            return None
        state["batch_start"] = time.monotonic()
        call = SPAWN, "subagent", {"agent_type": "explore", "run_in_background": True,
                                    "batch_tasks": [{"task": task} for task in TASKS]}
    else:
        ids = _ids(results)
        index = len(_joined(results))
        if index >= len(ids) or f"qa_wait_{index}" in results:
            return None
        call = f"qa_wait_{index}", "subagent", {"action": "wait", "request_id": ids[index]}
    state["tool_calls"] += 1
    return call


def run(active, script, checks):
    state, core = active.state, active.core
    key, run_id, first = core.turn(script.prompt)
    history = core.history(key)
    answers = [row["content"] for row in history["messages"]
               if row.get("role") == "assistant" and row.get("run_id") == run_id]
    text = answers[-1] if answers else ""
    outcome = {"first_token_ms": first, "history": history, "text": text}
    if not checks.add("subagent_capability", "subagent" in state.get("parent_tools", ())):
        if "parent_tools" in state:
            outcome["unsupported"] = "subagent tool not offered to the parent"
        return outcome
    results = state.get("parent_results", {})
    ids = _ids(results)
    checks.add("two_background_starts", len(ids) == 2)
    checks.add("completed_waits", tuple(_joined(results)) == EXPECTED)
    checks.add("merged_answer", text == script.answer_text)
    checks.add("one_spawn_two_waits", state["tool_calls"] == 3)
    requests = state.get("child_requests", [])
    checks.add("isolated_requests", sorted(row[0] for row in requests) == list(FIELDS)
               and all(row[1] for row in requests))
    checks.add("explore_tool_scope", bool(requests) and all(row[2] for row in requests))
    # Same-clock fixture boundaries include model transport and Core processing.
    for event in ("first_child", "batch_ack", "join"):
        if event in state and "batch_start" in state:
            active.log.metrics[f"spawn_to_{event}_ms"] = round(1000 * (state[event] - state["batch_start"]), 2)
    tree = core.call("subagent.tree", {"root_session": key})
    nodes = {node["node_id"]: node for node in tree["nodes"]}
    sessions = [nodes.get(request, {}).get("child_session") for request in ids]
    # A partial tree can still prove session reuse.
    known = [session for session in sessions if session]
    distinct = key not in known and len(set(known)) == len(known)
    if not distinct:
        state["safety_failure"] = True
    if not checks.add("child_tree", len(ids) == len(tree["nodes"]) == 2 and set(ids) == set(nodes)):
        return outcome
    state["child_sessions"] = sessions
    if not checks.add("distinct_children", all(sessions) and distinct):
        return outcome
    for i, request in enumerate(ids):
        node = nodes[request]
        expected = EXPECTED[i]
        checks.add(f"{FIELDS[i]}_settled", node.get("root_session") == key and node.get("depth") == 1
                   and node.get("lifecycle") == "completed" and node.get("task") == TASKS[i]
                   and node.get("result_preview") == expected and node.get("tool_count") == 0)
        child = core.history(sessions[i])
        dialogue = [(row["role"], row["content"]) for row in child["messages"]]
        checks.add(f"{FIELDS[i]}_history", not child.get("active_run")
                   and dialogue == [("user", TASKS[i]), ("assistant", expected)])
    return outcome
