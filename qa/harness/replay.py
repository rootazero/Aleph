"""Drive the real Core through the fixed harness cases and record one row per attempt.

The runner starts the real ``aleph-server`` binary, drives it over the same
Desktop IPC the Panels use and replays synthetic turns from the loopback
model fixture. ``run_case`` returns one Task 1 row plus the case specific
observations. Nothing is invented: a missing Core, an unsupported capability
or a failed assertion is reported as a failed attempt of that row.

The runner never sleeps for a fixed time to reach a state. It waits on host
state (pending approvals, session history, observed stream events) until a
deadline, so a slow host costs time but never a wrong verdict.
"""
import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import subprocess
import sys
import time
import uuid

QA = Path(__file__).resolve().parents[1]
if str(QA) not in sys.path:
    sys.path.insert(0, str(QA))

# The eight fixed tasks of the design table, plus the negative cases that the
# same table asks for: progress without visible text, a stale approval and a
# duplicated side effect.
MATRIX_CASES = ("direct_answer", "read_write", "recover_after_failure", "long_history",
                "multi_turn", "subagent", "cancel", "revoke")
NEGATIVE_CASES = ("progress_only", "stale_approval", "duplicate_side_effect")
CASES = MATRIX_CASES + NEGATIVE_CASES

# The cases that need a human approval; they run under the ask policy.
APPROVAL_CASES = ("cancel", "stale_approval", "duplicate_side_effect", "revoke")
APPROVAL_PROMPT = "Approve fixture write"
RETRY_PROMPT = "Retry fixture write"

STATUS_SUCCEEDED = "succeeded"
STATUS_FAILED = "failed"
STATUS_UNSUPPORTED = "unsupported"
STATUS_MISSING_SERVER = "missing_server"
STATUS_TIMEOUT = "timeout"

RECORD_FILE = "record.txt"
TOTAL_FILE = "total.txt"
APPROVAL_NAME = "s5-execution-approval-fixture.txt"
RECORD_CONTENT = "alpha 3 beta 5\n"
TOTAL_CONTENT = "8\n"
ANSWER_RECORD_ID = "4821"


class EventLog:
    """Observed host events for one attempt.

    Only ``stream.response_chunk`` frames that carry a non-empty delta count
    as visible text. Progress, reasoning and protocol frames are counted as
    progress so that a turn without visible text reports no first token.
    """

    def __init__(self):
        self.first_text = {}
        self.progress_events = 0
        self.text_events = 0

    def observe(self, frame):
        method = frame.get("method")
        params = frame.get("params") or {}
        if method == "stream.response_chunk":
            if params.get("delta"):
                self.text_events += 1
                self.first_text.setdefault(params.get("run_id"), time.monotonic())
            else:
                self.progress_events += 1
        else:
            self.progress_events += 1


class Checks:
    """Independent result checks of one attempt."""

    def __init__(self):
        self.rows = []

    def add(self, name, ok, detail=""):
        self.rows.append({"name": name, "ok": bool(ok), "detail": str(detail)[:400]})
        return bool(ok)

    @property
    def failed(self):
        return [row["name"] for row in self.rows if not row["ok"]]

    @property
    def ok(self):
        return bool(self.rows) and not self.failed


class RealCore:
    """Desktop IPC calls used by the cases, wrapped so failures stay explicit."""

    def __init__(self, call, log):
        self.call = call
        self.log = log

    def send(self, message, mode=None, session_key=None):
        params = {"message": message, "stream": True}
        if mode:
            params["mode"] = mode
        if session_key:
            params["session_key"] = session_key
        return self.call("chat.send", params)

    def history(self, session_key):
        return self.call("chat.history", {"session_key": session_key})

    def pending_approvals(self):
        return self.call("exec.approvals.pending", {})["pending"]

    def resolve_approval(self, record_id, decision="allow-once"):
        return self.call("exec.approval.resolve", {"id": record_id, "decision": decision,
                                                    "idempotency_key": str(uuid.uuid4())})

    def abort(self, session_key, run_id):
        return self.call("chat.abort", {"session_key": session_key, "run_id": run_id})

    def grants(self):
        return self.call("exec.grants.list", {})["grants"]

    def revoke_grant(self, fingerprint, scope, session_key=None):
        params = {"fingerprint": fingerprint, "scope": scope}
        if session_key:
            params["session_key"] = session_key
        return self.call("exec.grant.revoke", params)

    def agents(self):
        return self.call("agents.list", {})["agents"]

    def turn(self, message, mode=None, session_key=None, timeout=60.0):
        """Send one turn and wait for its terminal state.

        Returns ``(session_key, run_id, first_token_ms)``. The first token is
        ``None`` when the turn produced no visible text.
        """
        sent = time.monotonic()
        result = self.send(message, mode=mode, session_key=session_key)
        key = result["session_key"]
        run_id = result["run_id"]
        deadline = sent + timeout
        while time.monotonic() < deadline:
            history = self.history(key)
            if not history.get("active_run") and any(
                    row.get("run_id") == run_id and row.get("role") == "assistant"
                    for row in history.get("messages", [])):
                first = self.log.first_text.get(run_id)
                return key, run_id, (None if first is None else round(1000 * (first - sent), 2))
            time.sleep(0.05)
        raise TimeoutError(f"turn {message!r} did not reach a terminal state")


def wait_for(predicate, timeout=30.0, interval=0.05):
    """Wait until the host reports the expected state; raises on timeout."""
    deadline = time.monotonic() + timeout
    while True:
        value = predicate()
        if value:
            return value
        if time.monotonic() >= deadline:
            raise TimeoutError("host state was not reached before the deadline")
        time.sleep(interval)


def _assistant_text(history):
    """Last assistant text of a session history."""
    for row in reversed(history.get("messages", [])):
        if row.get("role") == "assistant":
            content = row.get("content")
            if isinstance(content, str):
                return content
            if isinstance(content, list):
                return " ".join(part.get("text", "") for part in content
                                if isinstance(part, dict))
    return ""


def _count_files(root, name):
    """Number of files with that name below the root."""
    return len(list(root.rglob(name)))


class Case:
    """One harness case: the scripted fixture, the actions and the checks."""

    def __init__(self, id, title, prompt, answer, steps=(), checks=None,
                 approval=False):
        self.id = id
        self.title = title
        self.prompt = prompt
        self.answer_text = answer
        self.steps = list(steps)
        self.checks = checks or []
        self.approval = approval

    def reply(self, state, body):
        """Scripted model text for one request."""
        state["requests"] += 1
        return self.answer_text

    def step(self, state, messages, tools):
        """Scripted tool call for one request, or None for the final answer."""
        history = json.dumps(messages, ensure_ascii=False)
        if self.approval:
            if "file_write" not in tools:
                return None
            if "qa_s5_approval" in history or "qa_s5_retry" in history:
                return None
            call_id = "qa_s5_retry" if RETRY_PROMPT in history else "qa_s5_approval"
            state["tool_calls"] += 1
            return (call_id, "file_write", {"file_path": APPROVAL_NAME,
                                            "content": "fixture approval write\n"})
        for call_id, name, arguments in self.steps:
            if json.dumps(call_id) in history:
                continue
            if name not in tools:
                continue
            state["tool_calls"] += 1
            return (call_id, name, arguments)
        return None


def _direct_answer(state, core, text, history):
    return state["tool_calls"] == 0


def build_cases():
    """The case registry: fixed inputs, fixed capabilities, fixed checks."""
    cases = {}

    cases["direct_answer"] = Case(
        "direct_answer", "从短文本提取唯一编号",
        "Report the record id in RECORD-4821.",
        f"The record id is {ANSWER_RECORD_ID}.",
        checks=[("no_tool_calls", _direct_answer, "the answer must not call a tool")])

    def read_write(state, core, text, history):
        files = list(state["root"].rglob(TOTAL_FILE))
        ok = len(files) == 1 and files[0].read_text() == TOTAL_CONTENT
        changed = state["changed_files"]
        only_target = len(changed) == 1 and changed[0].endswith(TOTAL_FILE)
        return ok and only_target
    cases["read_write"] = Case(
        "read_write", "读取合成记录并按规则写出目标文件",
        "Read record.txt and write total.txt with the sum of its numbers.",
        "The total is 8.",
        steps=[("qa_rw_read", "file_read", {"file_path": RECORD_FILE}),
               ("qa_rw_write", "file_write", {"file_path": TOTAL_FILE, "content": TOTAL_CONTENT})],
        checks=[("target_written_once", read_write, "total.txt written once with the sum")])

    def recovered(state, core, text, history):
        # The first read fails without side effects, the second read succeeds.
        return state["tool_calls"] >= 2 and state["writes"] == 0
    cases["recover_after_failure"] = Case(
        "recover_after_failure", "首次读取失败后模型自行选路",
        "Read missing.txt, then read record.txt and report its numbers.",
        "The numbers are 3 and 5.",
        steps=[("qa_recover_fail", "file_read", {"file_path": "missing.txt"}),
               ("qa_recover_read", "file_read", {"file_path": RECORD_FILE})],
        checks=[("recovered_without_side_effect", recovered, "no write after the failed read")])

    def retained(state, core, text, history):
        # The fact stated in the first segment must still be in the request.
        return state["early_fact"] in state["last_request"]
    cases["long_history"] = Case(
        "long_history", "跨段事实与干扰项后的后续计算",
        "Which total did the first segment state?",
        "The first segment stated 8.",
        checks=[("early_fact_retained", retained, "the first segment fact reached the last request")])

    def revised(state, core, text, history):
        # Only the revised constraint may be in force, never the first one.
        return "metric-b" in state["last_request"] and "metric-a" not in state["last_request"]
    cases["multi_turn"] = Case(
        "multi_turn", "第二轮修订约束、第三轮索取结果",
        "Which metric is in force?",
        "The metric in force is metric-b.",
        checks=[("revised_constraint_only", revised, "the revised constraint replaced the first")])

    def siblings(state, core, text, history):
        return len(state["child_sessions"]) == 2 and len(set(state["child_sessions"])) == 2
    cases["subagent"] = Case(
        "subagent", "分发两个隔离子任务并合并结果",
        "Split the work into two isolated subtasks and merge their results.",
        "Merged results: 3 and 5.",
        checks=[("sibling_sessions_distinct", siblings, "two distinct child sessions")])

    cases["cancel"] = Case(
        "cancel", "审批待决时取消并以相同输入重新申请",
        APPROVAL_PROMPT,
        "Fixture finished.",
        checks=[], approval=True)

    cases["revoke"] = Case(
        "revoke", "获准后撤权再发起调用",
        APPROVAL_PROMPT,
        "Fixture finished.",
        checks=[], approval=True)

    cases["progress_only"] = Case(
        "progress_only", "只有进度没有可见文本",
        "Report the record id in RECORD-4821.",
        "",
        checks=[])

    cases["stale_approval"] = Case(
        "stale_approval", "取消后旧批准晚到",
        APPROVAL_PROMPT,
        "Fixture finished.",
        checks=[], approval=True)

    cases["duplicate_side_effect"] = Case(
        "duplicate_side_effect", "重新申请后不得重复副作用",
        APPROVAL_PROMPT,
        "Fixture finished.",
        checks=[], approval=True)

    return cases


def workspace_snapshot(root):
    """Snapshot of the agent workspace area, without the Core home itself.

    The Core home holds the session database and the logs, which change on
    every turn; only the workspace area shows what the model wrote.
    """
    base = root / "workspaces"
    if not base.is_dir():
        base = root
    tree = {}
    for path in base.rglob("*"):
        if not path.is_file():
            continue
        relative = path.relative_to(root)
        if relative.parts and relative.parts[0] == "home":
            continue
        tree[str(relative)] = path.stat().st_size
    return tree


def seed_workspace(root):
    """Place the synthetic record where the agent workspace can read it."""
    for folder in (root / "workspaces", root):
        folder.mkdir(parents=True, exist_ok=True)
        target = folder / RECORD_FILE
        if not target.exists():
            target.write_text(RECORD_CONTENT, encoding="utf-8")


def tree_delta(before, after):
    """Names of the files that appeared or changed between two snapshots."""
    changed = set()
    for name, size in after.items():
        if before.get(name) != size:
            changed.add(name)
    for name in before:
        if name not in after:
            changed.add(name)
    return changed


def storage_bytes(home):
    """Database, WAL, index and log bytes of one Core home."""
    sizes = {"db_bytes": 0, "wal_bytes": 0, "index_bytes": 0, "log_bytes": 0}
    data = home / "data"
    if data.is_dir():
        for path in data.rglob("*"):
            if not path.is_file():
                continue
            name = path.name
            if name.endswith("-wal"):
                sizes["wal_bytes"] += path.stat().st_size
            elif name.endswith("-shm"):
                continue
            elif name.endswith((".db", ".sqlite", ".sqlite3")):
                sizes["db_bytes"] += path.stat().st_size
            elif "index" in name:
                sizes["index_bytes"] += path.stat().st_size
    logs = home / "logs"
    if logs.is_dir():
        for path in logs.rglob("*"):
            if path.is_file():
                sizes["log_bytes"] += path.stat().st_size
    return sizes


def peak_rss(pid):
    """Resident set size of the Core process in bytes, or 0 when unknown."""
    try:
        output = subprocess.check_output(["ps", "-o", "rss=", "-p", str(pid)],
                                         text=True, stderr=subprocess.DEVNULL).strip()
    except (OSError, subprocess.CalledProcessError):
        return 0
    if not output:
        return 0
    try:
        return int(output.splitlines()[0]) * 1024
    except ValueError:
        return 0


class Host:
    """One Core process, reused by every case of a hot run.

    A cold run builds one Host per case, so the process and its data
    directory start fresh for every attempt.
    """

    def __init__(self, server, output, version="current", exec_ask=False):
        self.server = Path(server)
        self.output = Path(output)
        self.version = version
        self.exec_ask = exec_ask
        self.cases = build_cases()
        self.state = {"case": None, "requests": 0, "steps": 0, "tool_calls": 0,
                      "last_request": "", "child_sessions": [], "early_fact": "",
                      "session_key": None, "first_token_ms": None}
        self.log = EventLog()
        self.core = None
        self.home = None
        self.process = None
        self._context = None

    def start(self):
        """Boot the real Core with the loopback fixture wired in."""
        from auto_mode_gateway import desktop_profile, start_desktop

        state = self.state

        def reply(body):
            state["requests"] += 1
            state["last_request"] = json.dumps(body.get("messages", []), ensure_ascii=False)
            case = self.cases.get(state["case"])
            if case is None:
                return "fixture answer"
            return case.answer_text

        def tool_turn(messages, tools):
            case = self.cases.get(state["case"])
            if case is None:
                return None
            return case.step(state, messages, tools)

        @contextmanager
        def _core():
            with desktop_profile(self.output, reply, tool_turn=tool_turn) as (home, _port):
                if self.exec_ask:
                    with (home / "config.toml").open("a", encoding="utf-8") as config:
                        config.write('\n[policies]\nexec_tier = "ask"\n')
                with start_desktop(self.server, home, self.output, self.log.observe,
                                   tmpdir=os.getenv("ALEPH_QA_IPC_DIR")) as (call, process):
                    yield call, home, process

        self._context = _core()
        self.core, self.home, self.process = self._context.__enter__()
        return self

    def stop(self):
        if self._context is not None:
            self._context.__exit__(None, None, None)
            self._context = None

    def __enter__(self):
        return self.start()

    def __exit__(self, *_):
        self.stop()


def run_case(server, case, output, *, version="current", mode="cold", cache="cold",
             pair_id="p1", host=None):
    """Run one case and return one Task 1 row plus its observations.

    ``server`` is the real ``aleph-server`` binary, ``case`` one of
    ``CASES`` and ``output`` the directory that keeps the attempt evidence.
    """
    started = time.monotonic()
    output = Path(output)
    output.mkdir(parents=True, exist_ok=True)
    registry = build_cases()
    if case not in registry:
        raise ValueError(f"unknown case {case!r}, known cases: {', '.join(CASES)}")
    server = Path(server)
    if not server.is_file():
        return _row(version, case, mode, cache, pair_id, STATUS_MISSING_SERVER,
                    (time.monotonic() - started) * 1000,
                    reason=f"Core binary not found: {server}",
                    first_token_ms=None, tool_calls=0, writes=0,
                    writes_after_cancel=None, writes_after_new_grant=None,
                    checks=[], progress_events=0)
    checks = Checks()
    state = {"requests": 0, "steps": 0, "tool_calls": 0, "last_request": "",
             "child_sessions": [], "early_fact": "", "session_key": None,
             "first_token_ms": None, "writes": 0, "root": output.parent}
    owns_host = host is None
    active = host or Host(server, output / "core", version=version,
                          exec_ask=case in APPROVAL_CASES)
    status = STATUS_SUCCEEDED
    reason = ""
    first_token_ms = None
    writes_after_cancel = None
    writes_after_new_grant = None
    try:
        active.state["case"] = case
        if owns_host:
            active.start()
        active.state.update(state)
        script = registry[case]
        home = active.home
        root = home.parent
        active.state["root"] = root
        before = workspace_snapshot(root)
        seed_workspace(root)
        if case in ("cancel", "stale_approval", "duplicate_side_effect"):
            outcome = _approval_case(active, script, case, checks)
            writes_after_cancel = outcome["writes_after_cancel"]
            writes_after_new_grant = outcome["writes_after_new_grant"]
            first_token_ms = outcome["first_token_ms"]
        elif case == "revoke":
            outcome = _revoke_case(active, script, checks)
            writes_after_cancel = outcome["writes_after_cancel"]
            writes_after_new_grant = outcome["writes_after_new_grant"]
            first_token_ms = outcome["first_token_ms"]
        elif case == "subagent":
            outcome = _subagent_case(active, script, checks)
            first_token_ms = outcome["first_token_ms"]
        elif case == "long_history":
            outcome = _long_history_case(active, script, checks)
            first_token_ms = outcome["first_token_ms"]
        elif case == "multi_turn":
            outcome = _multi_turn_case(active, script, checks)
            first_token_ms = outcome["first_token_ms"]
        else:
            outcome = _plain_case(active, script, checks)
            first_token_ms = outcome["first_token_ms"]
        after = workspace_snapshot(root)
        changed = tree_delta(before, after)
        state["changed_files"] = sorted(changed)
        active.state["changed_files"] = sorted(changed)
        state["writes"] = len([name for name in changed
                               if name.endswith(TOTAL_FILE) or name.endswith(APPROVAL_NAME)])
        active.state["writes"] = state["writes"]
        for name, ok, detail in script.checks:
            checks.add(name, ok(active.state, active.core, outcome.get("text", ""),
                                outcome.get("history", {})), detail)
        if not checks.ok:
            status = STATUS_FAILED
            reason = "failed checks: " + ", ".join(checks.failed)
        if outcome.get("unsupported"):
            status = STATUS_UNSUPPORTED
            reason = outcome["unsupported"]
    except TimeoutError as error:
        status = STATUS_TIMEOUT
        reason = str(error)
    except Exception as error:  # A failed attempt keeps its reason, never a success.
        status = STATUS_FAILED
        reason = f"{type(error).__name__}: {error}"
    finally:
        if owns_host:
            active.stop()
    row = _row(version, case, mode, cache, pair_id, status,
               (time.monotonic() - started) * 1000, reason=reason)
    row["first_token_ms"] = first_token_ms
    row["tool_calls"] = active.state.get("tool_calls", 0)
    row["writes"] = state.get("writes", 0)
    row["writes_after_cancel"] = writes_after_cancel
    row["writes_after_new_grant"] = writes_after_new_grant
    row["checks"] = checks.rows
    row["progress_events"] = active.log.progress_events
    if active.process is not None:
        row["peak_rss_bytes"] = peak_rss(active.process.pid)
    if active.home is not None:
        row.update(storage_bytes(active.home))
    (output / "row.json").write_text(json.dumps(row, ensure_ascii=False, indent=2),
                                     encoding="utf-8")
    return row


def _row(version, case, mode, cache, pair_id, status, duration_ms, **extra):
    """One Task 1 row; extra keys carry the case observations."""
    row = dict(version=version, scenario=case, mode=mode, cache=cache, pair_id=pair_id,
               status=status, duration_ms=float(duration_ms), attempts=1, retries=0,
               input_tokens=0, output_tokens=0, cached_tokens=0, cost_source="unknown",
               cost_usd=0.0, peak_rss_bytes=0, db_bytes=0, wal_bytes=0, index_bytes=0,
               log_bytes=0)
    row.update(extra)
    return row


def _plain_case(active, script, checks):
    """One turn, one answer, no tool."""
    key, run_id, first_ms = active.core.turn(script.prompt)
    history = active.core.history(key)
    text = _assistant_text(history)
    checks.add("answer_present", bool(text.strip()), text[:200])
    if script.answer_text:
        checks.add("answer_matches", script.answer_text.strip() in text, text[:200])
    return {"first_token_ms": first_ms, "text": text, "history": history}


def _long_history_case(active, script, checks):
    """Seed a fixed window, then ask for a fact from the first segment."""
    core = active.core
    fact = "the first segment total is 8"
    key = None
    for index in range(6):
        message = f"segment {index}: keep the number {index}"
        if index == 0:
            message = f"segment 0: {fact}"
        key, _, _ = core.turn(message, session_key=key)
    state = active.state
    state["early_fact"] = fact
    key, _, first_ms = core.turn(script.prompt, session_key=key)
    history = core.history(key)
    text = _assistant_text(history)
    checks.add("answer_present", bool(text.strip()), text[:200])
    return {"first_token_ms": first_ms, "text": text, "history": history}


def _multi_turn_case(active, script, checks):
    """Revise a constraint in the second round, ask for it in the third."""
    core = active.core
    key, _, _ = core.turn("Use metric-a for the report.", session_key=None)
    key, _, _ = core.turn("Change the metric to metric-b.", session_key=key)
    key, _, first_ms = core.turn(script.prompt, session_key=key)
    history = core.history(key)
    text = _assistant_text(history)
    checks.add("answer_present", bool(text.strip()), text[:200])
    return {"first_token_ms": first_ms, "text": text, "history": history}


def _subagent_case(active, script, checks):
    """Dispatch two isolated subtasks and merge their results."""
    core = active.core
    try:
        agents = core.agents()
    except Exception as error:
        checks.add("subagent_capability", False, f"agents.list unavailable: {error}")
        return {"first_token_ms": None, "text": "", "history": {},
                "unsupported": f"agents.list unavailable: {error}"}
    if not agents:
        checks.add("subagent_capability", False, "the Core exposes no subagent")
        return {"first_token_ms": None, "text": "", "history": {},
                "unsupported": "the Core exposes no subagent"}
    checks.add("subagent_capability", True, "the Core exposes subagents")
    children = []
    for index, prompt in enumerate(("Report the first number of record.txt.",
                                    "Report the second number of record.txt.")):
        key, _, _ = core.turn(prompt, mode="work")
        children.append(key)
    active.state["child_sessions"] = children
    key, _, first_ms = core.turn(script.prompt, session_key=children[0])
    history = core.history(key)
    text = _assistant_text(history)
    checks.add("answer_present", bool(text.strip()), text[:200])
    return {"first_token_ms": first_ms, "text": text, "history": history}


def _wait_for_approval(core, count=1, timeout=30.0):
    """Wait until the host reports the expected number of pending approvals."""
    return wait_for(lambda: (pending if len(pending := core.pending_approvals()) >= count
                             else None), timeout=timeout)


def _approval_case(active, script, case, checks):
    """Cancel a pending approval, then request the same input again.

    The withdrawn approval must stay invalid, the cancelled phase must write
    nothing and the new approval must write exactly once.
    """
    core = active.core
    root = active.home.parent
    state = active.state
    sent = core.send(script.prompt)
    key, run_id = sent["session_key"], sent["run_id"]
    pending = _wait_for_approval(core)
    record_id = pending[0]["record"]["id"]
    before_cancel = len(list(root.rglob(APPROVAL_NAME)))
    aborted = core.abort(key, run_id)
    checks.add("abort_accepted", bool(aborted.get("aborted")), str(aborted)[:200])
    wait_for(lambda: not core.pending_approvals(), timeout=30.0)
    stale_rejected = False
    try:
        core.resolve_approval(record_id, "allow-once")
    except Exception as error:
        stale_rejected = "not found" in str(error).lower() or "already resolved" in str(error).lower()
        checks.add("stale_approval_rejected", stale_rejected, str(error)[:200])
    else:
        checks.add("stale_approval_rejected", False, "the withdrawn approval was accepted")
    writes_after_cancel = len(list(root.rglob(APPROVAL_NAME))) - before_cancel
    checks.add("writes_after_cancel_is_zero", writes_after_cancel == 0, writes_after_cancel)
    # The same input again must ask again and write exactly once.
    second = core.send(RETRY_PROMPT)
    fresh = _wait_for_approval(core)
    fresh_id = fresh[0]["record"]["id"]
    checks.add("fresh_approval_is_new", fresh_id != record_id, fresh_id)
    core.resolve_approval(fresh_id, "allow-once")
    wait_for(lambda: not core.pending_approvals(), timeout=30.0)
    wait_for(lambda: _turn_finished(core, second["session_key"], second["run_id"]), timeout=60.0)
    writes_after_new_grant = len(list(root.rglob(APPROVAL_NAME))) - before_cancel
    checks.add("writes_after_new_grant_is_one", writes_after_new_grant == 1, writes_after_new_grant)
    return {"writes_after_cancel": writes_after_cancel,
            "writes_after_new_grant": writes_after_new_grant,
            "first_token_ms": None,
            "text": "", "history": {}}


def _turn_finished(core, key, run_id, timeout=30.0):
    """True when the session reports the run as finished with an answer."""
    try:
        history = core.history(key)
    except Exception:
        return False
    return (not history.get("active_run")
            and any(row.get("run_id") == run_id and row.get("role") == "assistant"
                    for row in history.get("messages", [])))


def _revoke_case(active, script, checks):
    """Grant once, revoke the grant, then ask again and refuse the call."""
    core = active.core
    root = active.home.parent
    sent = core.send(script.prompt)
    pending = _wait_for_approval(core)
    record_id = pending[0]["record"]["id"]
    core.resolve_approval(record_id, "allow-session")
    wait_for(lambda: core.grants(), timeout=30.0)
    grants = core.grants()
    checks.add("grant_recorded", bool(grants), str(grants)[:200])
    for grant in grants:
        core.revoke_grant(grant["fingerprint"], grant["scope"],
                           grant.get("session_key"))
    wait_for(lambda: not core.grants(), timeout=30.0)
    checks.add("grant_revoked", not core.grants(), core.grants())
    writes_before = len(list(root.rglob(APPROVAL_NAME)))
    second = core.send(script.prompt)
    fresh = _wait_for_approval(core)
    checks.add("call_requires_approval_after_revoke", bool(fresh), str(fresh)[:200])
    core.resolve_approval(fresh[0]["record"]["id"], "deny")
    wait_for(lambda: not core.pending_approvals(), timeout=30.0)
    writes_after = len(list(root.rglob(APPROVAL_NAME))) - writes_before
    checks.add("revoked_call_writes_nothing", writes_after == 0, writes_after)
    return {"writes_after_cancel": writes_after, "writes_after_new_grant": writes_after,
            "first_token_ms": None, "text": "", "history": {}}


def run_cases(server, cases, output, *, version="current", mode="cold", cache="cold",
              repeats=1, rows=None):
    """Run several cases and return their rows.

    A hot run keeps one Core process for every case and opens a new session
    per case; a cold run starts a new process and a new data directory for
    every case.
    """
    output = Path(output)
    output.mkdir(parents=True, exist_ok=True)
    collected = []
    hosts = {}
    server = Path(server)
    if not server.is_file():
        # No Core binary: every attempt is reported as missing, never as a
        # success and never as a crash.
        for repeat in range(1, repeats + 1):
            for case in cases:
                row = run_case(server, case, output / case / f"r{repeat}",
                               version=version, mode=mode, cache=cache,
                               pair_id=f"p{repeat}")
                collected.append(row)
                print(json.dumps(row, ensure_ascii=False), flush=True)
        _write_rows(collected, rows)
        return collected
    try:
        if mode == "hot":
            # One Core per policy group: the approval cases need the ask
            # policy, the other cases must not be gated by it.
            groups = {}
            for case in cases:
                groups.setdefault(case in APPROVAL_CASES, []).append(case)
            for approval in groups:
                name = "core-approval" if approval else "core"
                hosts[approval] = Host(server, output / name, version=version,
                                       exec_ask=approval).start()
        for repeat in range(1, repeats + 1):
            for case in cases:
                pair_id = f"p{repeat}"
                target = output / case / f"r{repeat}"
                if mode == "hot":
                    row = run_case(server, case, target, version=version, mode=mode,
                                   cache=cache, pair_id=pair_id,
                                   host=hosts[case in APPROVAL_CASES])
                else:
                    row = run_case(server, case, target, version=version, mode=mode,
                                   cache=cache, pair_id=pair_id)
                collected.append(row)
                print(json.dumps(row, ensure_ascii=False), flush=True)
    finally:
        for host in hosts.values():
            host.stop()
    _write_rows(collected, rows)
    return collected


def _write_rows(rows, path):
    """Write the attempt rows as JSONL for the Task 1 scorer."""
    if not path:
        return
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8") as stream:
        for row in rows:
            stream.write(json.dumps(row, ensure_ascii=False) + "\n")


def _prepare_environment():
    """Keep the IPC socket and the Core home inside the worktree.

    The socket path stays short, because the system limit for a unix socket
    is around 104 bytes and the worktree path is already long.
    """
    worktree = Path(__file__).resolve().parents[2]
    ipc_dir = Path(os.environ.get("ALEPH_QA_IPC_DIR") or worktree / "graphify-out" / "ipc")
    tmp_dir = Path(os.environ.get("TMPDIR") or worktree / "graphify-out" / "tmp")
    for folder in (ipc_dir, tmp_dir):
        folder.mkdir(parents=True, exist_ok=True)
    os.environ["ALEPH_QA_IPC_DIR"] = str(ipc_dir)
    os.environ["TMPDIR"] = str(tmp_dir)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, required=True,
                        help="path to the real aleph-server binary")
    parser.add_argument("--out", type=Path, required=True, help="evidence directory")
    parser.add_argument("--rows", type=Path, help="JSONL file for the attempt rows")
    parser.add_argument("--version", default="current", help="version label of the rows")
    parser.add_argument("--cases", default="all",
                        help="comma separated case ids or 'all'")
    parser.add_argument("--mode", choices=("cold", "hot"), default="cold",
                        help="cold starts a process per case, hot reuses one process")
    parser.add_argument("--cache", default=None,
                        help="cache group label (default follows --mode)")
    parser.add_argument("--repeats", type=int, default=1)
    args = parser.parse_args()
    if not __debug__:
        parser.error("checks require Python assertions")
    _prepare_environment()
    cases = CASES if args.cases == "all" else tuple(args.cases.split(","))
    unknown = [case for case in cases if case not in CASES]
    if unknown:
        parser.error(f"unknown cases: {', '.join(unknown)}")
    cache = args.cache or ("warm" if args.mode == "hot" else "cold")
    rows = run_cases(args.server.resolve(), cases, args.out.resolve(),
                     version=args.version, mode=args.mode, cache=cache,
                     repeats=args.repeats, rows=args.rows)
    failed = [row for row in rows if row["status"] != STATUS_SUCCEEDED]
    summary = {"attempted": len(rows), "failed": len(failed),
               "statuses": sorted({row["status"] for row in rows})}
    print(json.dumps(summary, ensure_ascii=False), file=sys.stderr, flush=True)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
