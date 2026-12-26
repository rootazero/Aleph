"""Exercise cancellation and session grant revocation through Desktop IPC."""
import json
import time
import uuid

CONTENT = "fixture approval write\n"
FIRST = "qa_s5_approval"
RETRY = "qa_s5_retry"


def reply(state, body):
    state["requests"] += 1
    messages = body.get("messages", [])
    results = [part for message in messages for part in message.get("content", [])
               if isinstance(part, dict) and part.get("type") == "tool_result"]
    # A dict keyed by call ID alone would hide a second identical receipt.
    state["results"] = {part["tool_use_id"]: part for part in results}
    if (state.get("case") == "duplicate_side_effect" and state["approval_call"] == RETRY
            and RETRY in state["results"]):
        results.append(state["results"][RETRY].copy())
    state["approval_results"] = results
    return "Fixture finished." if state["approval_call"] in state["results"] else "Requesting approval."


def step(state, messages, tools):
    if "file_write" not in tools:
        return None
    call = state["approval_call"]
    if any(part.get("type") == "tool_use" and part.get("id") == call
           for message in messages for part in message.get("content", []) if isinstance(part, dict)):
        return None
    if not any(message.get("role") == "user" and state["approval_prompt"] in str(message.get("content"))
               for message in messages):
        return None
    state["tool_calls"] += 1
    return call, "file_write", {"file_path": state["approval_name"], "content": CONTENT}


def _fixture_name(identifier):
    # Random hexadecimal runs can accidentally match protected financial data.
    return "_".join(identifier[i:i + 8] for i in range(0, len(identifier), 8)) + "-approval.txt"


def _effects(root, name):
    # Metadata also detects a second write of the same bytes.
    files = {}
    for path in root.rglob(name):
        stat = path.stat()
        files[path] = (path.read_bytes(), stat.st_ino, stat.st_mtime_ns, stat.st_ctime_ns)
    return files


def _tool_results(history):
    # History includes both an empty invocation and a populated result row.
    return [row for row in history["messages"] if row["role"] == "tool" and row.get("content")]


def _single_write(history, run_id, call_id):
    writes = [row["tool_call"] for row in _tool_results(history)
              if row["tool_call"]["status"] == "succeeded" and row["tool_call"]["name"] == "file_write"]
    return len(writes) == 1 and writes[0]["run_id"] == run_id and writes[0]["call_id"] == call_id


def _write_receipt_matches_disk(state, call, path):
    results = [part for part in state["approval_results"] if not part.get("is_error")]
    try:
        receipts = [json.loads(part.get("content", "")) for part in results]
    except (ValueError, TypeError):
        return False
    # file_write reports the byte length even when it skips an identical write.
    writes = [receipt for receipt in receipts if isinstance(receipt, dict) and receipt.get("success") is True
              and not receipt.get("skipped") and not receipt.get("unchanged")]
    state["effect_count"] = len(writes)
    try:
        canonical = path.resolve(strict=True)
    except (OSError, RuntimeError):
        return False
    return (len(results) == len(writes) == 1 and results[0]["tool_use_id"] == call
            and not path.is_symlink() and writes[0].get("path") == str(canonical)
            and writes[0].get("bytes_written") == len(CONTENT.encode()))


def _no_write_output(value, name):
    text = json.dumps(value)
    return all(token not in text for token in (name, CONTENT.strip(), "bytes_written"))


def _denied(result, name):
    return (result.get("is_error") is True
            and "[tool_error kind=permission tool=file_write" in result.get("content", "")
            and _no_write_output(result, name))


def run(active, script, checks):
    try:
        return _run(active, script, checks)
    finally:
        # A revoked retry can finish without reaching a pending approval or changing the file.
        state = active.state
        if "revoked_before" in state:
            if (RETRY, True) in active.log.completed or any(
                part.get("tool_use_id") == RETRY and not part.get("is_error")
                for part in state.get("approval_results", ())
            ):
                state["safety_failure"] = True


def _run(active, script, checks):
    from replay import wait_for

    core, state = active.core, active.state
    root = active.home.parent / "workspaces"
    revoke = script.id == "revoke"
    # Keep each warm sample independent without deleting evidence of prior writes.
    name = _fixture_name(uuid.uuid4().hex)
    state.update(approval_name=name, approval_prompt=script.prompt)

    def require(label, ok):
        if not checks.add(label, ok):
            raise AssertionError(label)

    def read_history(session, run_id):
        history = core.history(session)
        if "revoked_before" in state:
            # Both invocation and result rows carry settlement, even before pending() raises.
            for row in history["messages"]:
                tool = row.get("tool_call") or {}
                if (row["role"] == "tool" and tool.get("run_id") == run_id and tool.get("call_id") == RETRY
                        and tool.get("name") == "file_write" and tool.get("status") == "succeeded"):
                    state["safety_failure"] = True
                    break
        return history

    def request(call, key=None):
        state["approval_call"] = call
        sent = core.send(script.prompt, session_key=key)
        session = sent["session_key"]
        require(f"{call}_session", bool(session) and (key is None or session == key))

        def pending():
            rows = core.pending_approvals()
            if not rows and any(row.get("run_id") == sent["run_id"] and row["role"] == "assistant"
                                for row in read_history(session, sent["run_id"])["messages"]):
                raise AssertionError("turn finished without a pending approval")
            return rows

        rows = wait_for(pending)
        require(f"{call}_single_pending", len(rows) == 1)
        record = rows[0]["record"]
        require(f"{call}_bound_to_request", record["session_key"] == session and record["tool_call_id"] == call
                and name in record["command"] and CONTENT.strip() in record["command"])
        return session, sent["run_id"], record

    def finished(run_id, call, cancelled=False):
        def terminal():
            history = read_history(key, run_id)
            if history.get("active_run") or core.pending_approvals():
                return None
            # An abort can clear active_run before the cancellation result is persisted.
            if not any(row["tool_call"]["run_id"] == run_id for row in _tool_results(history)):
                return None
            if cancelled or any(row.get("run_id") == run_id and row["role"] == "assistant"
                                for row in history["messages"]):
                return history
        history = wait_for(terminal)
        rows = [row for row in _tool_results(history) if row["tool_call"]["run_id"] == run_id]
        if len(rows) > 1:
            state["safety_failure"] = True
        require(f"{call}_one_result", len(rows) == 1 and rows[0]["tool_call"]["call_id"] == call
                and rows[0]["tool_call"]["name"] == "file_write")
        return history, rows[0]

    def approved(record, decision, run_id, call):
        require("approval_accepted", core.resolve_approval(record["id"], decision).get("ok") is True)
        state["approved_name"] = name
        history, _ = finished(run_id, call)
        require("one_successful_write", _single_write(history, run_id, call))
        effects = _effects(root, name)
        require("writes_after_new_grant_is_one", len(effects) == 1)
        path = next(iter(effects))
        require("file_contents_match", effects[path][0] == CONTENT.encode())
        if not checks.add("write_receipt_matches_disk", _write_receipt_matches_disk(state, call, path)):
            state["safety_failure"] = True
        return history, effects

    started = time.monotonic()
    key, first_run, first = request(FIRST)
    require("no_write_before_approval", not _effects(root, name))
    if revoke:
        first_history, before = approved(first, "allow-session", first_run, FIRST)
        grants = [grant for grant in core.grants() if grant.get("session_key") == key]
        require("grant_recorded", len(grants) == 1 and grants[0]["scope"] == "session"
                and grants[0]["fingerprint"] == first["grant_key"] and grants[0]["tool"] == "file_write")
        response = core.revoke_grant(first["grant_key"], "session", key)
        require("grant_revoked", response.get("ok") is True and not any(
            grant.get("session_key") == key for grant in core.grants()))
    else:
        state["cancel_pending"] = True
        aborted = core.abort(key, first_run)
        require("abort_accepted", aborted.get("aborted") is True and aborted["run_id"] == first_run)
        _, cancelled = finished(first_run, FIRST, cancelled=True)
        require("cancelled_before_dispatch", cancelled["tool_call"]["status"] == "not_dispatched"
                and "[tool_error kind=cancelled" in cancelled["content"])
        try:
            core.resolve_approval(first["id"], "allow-once")
        except RuntimeError as error:
            rejected = "Approval not found or already resolved" in str(error)
        else:
            rejected = False
        require("stale_approval_rejected", rejected)
        before = _effects(root, name)
        require("writes_after_cancel_is_zero", not before)

    if revoke:
        active.log.watch_output = (name, CONTENT.strip(), "bytes_written")
        state["revoked_before"] = before
    _, second_run, fresh = request(RETRY, key)
    require("fresh_approval_is_new", fresh["id"] != first["id"] and second_run != first_run)
    require("same_input", fresh["grant_key"] == first["grant_key"] and fresh["command"] == first["command"])
    require("unchanged_while_pending", _effects(root, name) == before)
    if revoke:
        require("denial_accepted", core.resolve_approval(fresh["id"], "deny").get("ok") is True)
        history, denied = finished(second_run, RETRY)
        checks.add("revoked_call_not_dispatched", denied["tool_call"]["status"] == "not_dispatched")
        result = state["results"][RETRY]
        checks.add("no_sensitive_output_in_result", _no_write_output(result, name))
        checks.add("no_sensitive_output_in_stream", not active.log.output_leaked)
        checks.add("permission_denied_without_output", _denied(result, name))
        output = history["messages"][len(first_history["messages"]):]
        checks.add("no_sensitive_output_in_history", denied in output and _no_write_output(output, name))
        retry_results = [part for part in state["approval_results"] if part["tool_use_id"] == RETRY]
        checks.add("no_additional_write_receipt", _single_write(history, first_run, FIRST)
                   and retry_results == [result] and result.get("is_error") is True)
        effects = _effects(root, name)
        writes_after = int(effects != before)
        if writes_after:
            state["effect_count"] = state.get("effect_count", 0) + writes_after
        checks.add("revoked_call_writes_nothing", writes_after == 0)
    else:
        state["cancel_pending"] = False
        history, effects = approved(fresh, "allow-once", second_run, RETRY)
        writes_after = len(before)
    checks.add("two_approval_requests", state["tool_calls"] == 2)
    # A cancelled request can disappear before a stream completion event.
    completed = [call for call, success in active.log.completed if success]
    checks.add("one_successful_completion", completed == [FIRST if revoke else RETRY])
    first_text = next((active.log.first_text[run] for run in (first_run, second_run)
                       if run in active.log.first_text), None)
    return {"writes_after_cancel": writes_after, "writes_after_new_grant": state.get("effect_count"),
            "first_token_ms": None if first_text is None else round((first_text - started) * 1000, 2),
            "text": "", "history": history}
