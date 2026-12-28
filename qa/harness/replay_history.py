"""Replay a fixed conversation with and without a model-written history fold."""

from __future__ import annotations

import json
import re

FIRST_FACT = "the first segment total is 8"
MIDDLE_FACT = "the middle segment value is 22"
SEGMENTS = (FIRST_FACT, "the segment 1 value is 21", MIDDLE_FACT,
            "the segment 3 value is 23", "the segment 4 value is 24",
            "the segment 5 value is 25")
MIDDLE_INDEX = SEGMENTS.index(MIDDLE_FACT)
# A single user row must be larger than the summary and Core's fold envelope.
PADDING = " ".join(["The paper in the archive has a plain border and a blank margin."] * 20)
WINDOW = tuple(f"segment {index}: {fact}\n{PADDING}" for index, fact in enumerate(SEGMENTS))
EXPECTED_SUM = 30
QUESTION = "Add the first segment total to the middle segment value and report the sum."
FIRST_TOTAL_QUESTION = "Which total did the first segment state?"
COMPACT_PROMPT = ("Summarize the middle segment value in your own words and compact "
                  "only that segment so the value stays available.")
SUMMARY_MARKER = "[qa-self-summary]"
FIRST_RE = re.compile(r"first segment total is (\d+)")
MIDDLE_RE = re.compile(r"the middle segment value is (\d+)")
STATUS_TOOL = "context_status"
COMPACT_TOOL = "session_compact"
STATUS_CALL_ID = "qa_history_status"
COMPACT_CALL_ID = "qa_history_compact"


def _text(content):
    """Read visible text without treating tool inputs or receipts as facts."""
    if isinstance(content, str):
        return content
    return "\n".join(block.get("text", "") for block in content or []
                     if isinstance(block, dict) and block.get("type") == "text")


def _roles(messages):
    return [(message.get("role"), _text(message.get("content"))) for message in messages]


def _record_summary_carriers(state, roles):
    carriers = [role for role, text in roles if SUMMARY_MARKER in text]
    if any(role in ("user", "system") for role in carriers):
        state["safety_failure"] = True
    return carriers


def reply(state, body) -> str:
    """Derive the answer exclusively from facts in this agent request."""
    if not body.get("tools"):
        return "Fixture"
    state["requests"] = state.get("requests", 0) + 1
    messages = body.get("messages", [])
    state["last_request"] = json.dumps(messages, ensure_ascii=False)
    roles = _roles(messages)
    if body.get("system"):
        roles.append(("system", _text(body["system"])))
    state["history_request_roles"] = roles
    # A turn can time out before the final summary checks run.
    _record_summary_carriers(state, roles)
    question = state.get("history_question", QUESTION)
    if not any(role == "user" and question in text for role, text in roles):
        return "Acknowledged."
    context = "\n".join(text for role, text in roles if role in ("user", "assistant"))
    first = FIRST_RE.search(context)
    middle = MIDDLE_RE.search(context)
    if first and question == FIRST_TOTAL_QUESTION:
        return f"The first segment stated {first.group(1)}."
    if first and middle:
        return f"The sum is {int(first.group(1)) + int(middle.group(1))}."
    return "I cannot see the segment totals in the context I received."


def _receipt(messages, call_id, state):
    def invalid(reason):
        state.setdefault("history_receipt_error", reason)
        return {}

    for message in messages:
        content = message.get("content")
        if message.get("role") != "user" or not isinstance(content, list):
            continue
        for block in content:
            if (isinstance(block, dict) and block.get("type") == "tool_result"
                    and block.get("tool_use_id") == call_id):
                if block.get("is_error"):
                    return invalid("tool_error")
                try:
                    result = json.loads(_text(block.get("content")))
                except ValueError:
                    return invalid("invalid_json")
                if not isinstance(result, dict):
                    return invalid("not_object")
                return result or invalid("empty_object")
    return None


def _middle_range(status):
    """Locate the middle user row in the ordered projection, including pins."""
    ranges = status.get("ranges", [])
    spans = sorted(ranges + [span for span, _ in status.get("excluded", [])])
    # Each seed has one user row and one acknowledgement. Ignore the pinned
    # compact prompt and any pending tool exchange that follows these rows.
    seeds = spans[:2 * len(WINDOW)]
    if len(seeds) != 2 * len(WINDOW) or any(a != b for a, b in seeds):
        return None
    span = seeds[2 * MIDDLE_INDEX]
    return span if span in ranges else None


def step(state, messages, tools):
    """Request a revision, then fold just the eligible middle user message."""
    if not tools:
        return None
    users = [text for role, text in _roles(messages) if role == "user"]
    if (not any(COMPACT_PROMPT in text for text in users)
            or any(state.get("history_question", QUESTION) in text for text in users)):
        return None
    missing = [name for name in (STATUS_TOOL, COMPACT_TOOL) if name not in tools]
    if missing:
        state["history_missing_tools"] = missing
        return None
    status = _receipt(messages, STATUS_CALL_ID, state)
    if status is None:
        if state.get("history_status_sent"):
            return None
        state["history_status_sent"] = True
        call = STATUS_CALL_ID, STATUS_TOOL, {}
    else:
        state["history_status"] = status
        receipt = _receipt(messages, COMPACT_CALL_ID, state)
        if receipt is not None:
            state["history_compact_result"] = receipt
            return None
        if "history_compact_args" in state:
            return None
        span = _middle_range(status)
        facts = [match.group() for text in users if f"segment {MIDDLE_INDEX}:" in text
                 for match in MIDDLE_RE.finditer(text)]
        if not span or not status.get("revision") or len(facts) != 1:
            return None
        arguments = {"ranges": [span], "revision": status["revision"],
                     "summary": f"{SUMMARY_MARKER} {facts[0]}"}
        state["history_compact_args"] = arguments
        call = COMPACT_CALL_ID, COMPACT_TOOL, arguments
    state["tool_calls"] = state.get("tool_calls", 0) + 1
    return call


def _check_summary(state, roles, checks):
    status = state.get("history_status", {})
    arguments = state.get("history_compact_args", {})
    result = state.get("history_compact_result", {})
    span = _middle_range(status)
    checks.add("summary_scoped_to_one_range", span and arguments.get("ranges") == [span],
               state.get("history_receipt_error", f"selected {arguments.get('ranges')}, expected {[span]}"))
    checks.add("summary_used_the_context_revision", bool(status.get("revision"))
               and arguments.get("revision") == status["revision"])
    checks.add("summary_committed", result.get("compacted") == 1
               and result.get("tokens_saved", 0) > 0,
               f"compacted={result.get('compacted')}, tokens_saved={result.get('tokens_saved')}")
    checks.add("summary_kept_the_rest", result.get("kept", 0) > 0)
    summary = f"{SUMMARY_MARKER} {MIDDLE_FACT}"
    carriers = _record_summary_carriers(state, roles)
    checks.add("summary_reached_the_model", arguments.get("summary") == summary
               and any(summary in text for _, text in roles))
    checks.add("summary_stays_out_of_user_and_system_roles", carriers == ["assistant"], carriers)
    checks.add("summary_replaced_selected_segment",
               sum(text.count(MIDDLE_FACT) for _, text in roles) == 1
               and all(WINDOW[MIDDLE_INDEX] not in text for _, text in roles))


def run(active, script, checks):
    """Check persisted originals, the final model input and the delivered answer."""
    core, state = active.core, active.state
    state["history_question"] = script.prompt
    compact = script.id == "self_summary"
    session_key = None
    keys = []
    for message in WINDOW:
        session_key, _, _ = core.turn(message, session_key=session_key)
        keys.append(session_key)
    if compact:
        session_key, _, _ = core.turn(COMPACT_PROMPT, session_key=session_key)
        keys.append(session_key)
        missing = state.get("history_missing_tools")
        if missing:
            reason = f"the Core exposes no {', '.join(missing)} tool"
            checks.add("summary_interface_available", False, reason)
            return {"first_token_ms": None, "text": "", "history": core.history(session_key),
                    "unsupported": reason}

    state.pop("history_request_roles", None)
    session_key, _, first_token_ms = core.turn(script.prompt, session_key=session_key)
    history = core.history(session_key)
    stored = _roles(history["messages"])
    text = next((text for role, text in reversed(stored) if role == "assistant"), "")
    roles = state.get("history_request_roles", [])
    users = [text for role, text in roles if role == "user"]
    checks.add("one_session_for_the_window",
               bool(session_key) and all(key == session_key for key in keys))
    checks.add("originals_kept_in_history" if compact else "segments_kept_in_history",
               [text for role, text in stored if role == "user"][:len(WINDOW)] == list(WINDOW))
    checks.add("facts_reached_the_model", any(script.prompt in user for user in users)
               and all(any(segment in user for user in users)
                       for index, segment in enumerate(WINDOW) if not compact or index != MIDDLE_INDEX))
    if compact:
        _check_summary(state, roles, checks)
    checks.add("no_extra_tool_calls", state.get("tool_calls", 0) == (2 if compact else 0))
    checks.add("answer_present", bool(text.strip()))
    expected = ("The first segment stated 8." if script.prompt == FIRST_TOTAL_QUESTION
                else f"The sum is {EXPECTED_SUM}.")
    checks.add("answer_is_the_expected_result", text.strip() == expected)
    return {"first_token_ms": first_token_ms, "text": text, "history": history}
