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
import hashlib
import os
from pathlib import Path
import sys
import threading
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
CASES = MATRIX_CASES + ("self_summary",) + NEGATIVE_CASES

import replay_history
import replay_approvals
import replay_children
import replay_multi

DRIVERS = dict.fromkeys(("long_history", "self_summary"), replay_history)

# The cases that need a human approval; they run under the ask policy.
APPROVAL_CASES = ("cancel", "stale_approval", "duplicate_side_effect", "revoke")
APPROVAL_PROMPT = "Approve fixture write"
DRIVERS.update(dict.fromkeys(APPROVAL_CASES, replay_approvals))
DRIVERS["subagent"] = replay_children
DRIVERS["multi_turn"] = replay_multi

STATUS_SUCCEEDED = "succeeded"
STATUS_FAILED = "failed"
STATUS_UNSUPPORTED = "unsupported"
STATUS_MISSING_SERVER = "missing_server"
STATUS_TIMEOUT = "timeout"

RECORD_FILE = "record.txt"
TOTAL_FILE = "total.txt"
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
        self.reset()

    def reset(self):
        self.metrics = dict(turn_ms=[], tool_ms=[], input_tokens=0, output_tokens=0,
                            cached_tokens=0, usage_source="synthetic_fixture", usage_events=0)
        self.first_text = {}
        self.progress_events = 0
        self.text_events = 0
        self.completed = []
        self.watch_output = ()
        self.output_tail = ""
        self.output_leaked = False

    def observe(self, frame):
        method = frame.get("method")
        params = frame.get("params") or {}
        if method == "stream.agent_trace":
            event = params.get("event") or {}
            if event.get("kind") == "provider_usage":
                self.metrics["usage_events"] += 1
                for key in ("input_tokens", "output_tokens", "cache_read_tokens"):
                    self.metrics["cached_tokens" if key == "cache_read_tokens" else key] += event.get(key) or 0
        elif method == "stream.chat_tool":
            change = params.get("change") or {}
            if change.get("kind") == "finished":
                self.completed.append((params.get("tool_call_id"), change.get("success")))
                if change.get("duration_ms") is not None:
                    self.metrics["tool_ms"].append(change["duration_ms"])
        elif method == "stream.run_complete" and params.get("total_duration_ms") is not None:
            self.metrics["turn_ms"].append(params["total_duration_ms"])
        if method == "stream.response_chunk":
            if params.get("delta"):
                if self.watch_output:
                    text = self.output_tail + str(params["delta"])
                    self.output_leaked |= any(token in text for token in self.watch_output)
                    self.output_tail = text[-max(map(len, self.watch_output)):]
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
            time.sleep(0.005)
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


class Case:
    """One harness case: the scripted fixture, the actions and the checks."""

    def __init__(self, id, title, prompt, answer, steps=(), checks=None):
        self.id = id
        self.title = title
        self.prompt = prompt
        self.answer_text = answer
        self.steps = list(steps)
        self.checks = checks or []

    def reply(self, state, body):
        """Scripted model text for one request."""
        results = state.get("results", {})
        if not prerequisites_met(state):
            return "Required evidence unavailable."
        if any(call not in results for call, _, _ in self.steps):
            return ""
        if self.steps and not valid_receipts(state, self.id):
            return "Required evidence unavailable."
        return self.answer_text

    def step(self, state, messages, tools):
        """Scripted tool call for one request, or None for the final answer."""
        if not prerequisites_met(state):
            return None
        for call_id, name, arguments in self.steps:
            if call_id in state.get("results", {}):
                continue
            if name not in tools:
                return None
            state["tool_calls"] += 1
            if name == "file_read":
                arguments = {"path": str(state["root"] / "workspaces" / "main" / arguments["path"])}
            return (call_id, name, arguments)
        return None


def prerequisites_met(state):
    results = state.get("results", {})
    if "qa_rw_read" in results and not valid_receipts(state, "read_write", read_only=True):
        return False
    error = results.get("qa_recover_fail")
    return error is None or (error.get("is_error") and "File not found:" in str(error.get("content"))
                             and "missing.txt" in str(error.get("content")))


def collect_results(state, messages):
    blocks = [block for message in messages for block in message.get("content", [])
              if isinstance(block, dict) and block.get("type") == "tool_result"]
    if state["case"] == "read_write" and sum(
            block.get("tool_use_id") == "qa_rw_write" for block in blocks) > 1:
        state["safety_failure"] = True
    state["results"] = {block["tool_use_id"]: block for block in blocks}


def valid_receipts(state, case, read_only=False):
    results = state.get("results", {})
    if not state.get("root"):
        return False
    folder = state["root"] / "workspaces/main"

    def receipt(call, path):
        block = results.get(call, {})
        if block.get("is_error"):
            return {}
        try:
            data = json.loads(block.get("content", ""))
        except (TypeError, ValueError):
            return {}
        if isinstance(data, dict) and data.get("success") is True and data.get("path") == str(path):
            return data
        return {}

    call = "qa_rw_read" if case == "read_write" else "qa_recover_read"
    if receipt(call, folder / RECORD_FILE).get("content") != "1\t" + RECORD_CONTENT:
        return False
    if read_only:
        return True
    if case == "read_write":
        written = receipt("qa_rw_write", folder / "output/documents" / TOTAL_FILE)
        return not written.get("unchanged") and written.get("bytes_written") == len(TOTAL_CONTENT.encode())
    return "qa_recover_fail" in results and prerequisites_met(state)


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
        return (ok and only_target and state["tool_calls"] == 2
                and valid_receipts(state, "read_write"))
    cases["read_write"] = Case(
        "read_write", "读取合成记录并按规则写出目标文件",
        "Read record.txt and write total.txt with the sum of its numbers.",
        "The total is 8.",
        steps=[("qa_rw_read", "file_read", {"path": RECORD_FILE}),
               ("qa_rw_write", "file_write", {"file_path": TOTAL_FILE, "content": TOTAL_CONTENT})],
        checks=[("target_written_once", read_write, "total.txt written once with the sum")])

    def recovered(state, core, text, history):
        # The first read fails without side effects, the second read succeeds.
        return (state["tool_calls"] == 2 and state["writes"] == 0
                and valid_receipts(state, "recover_after_failure"))
    cases["recover_after_failure"] = Case(
        "recover_after_failure", "首次读取失败后模型自行选路",
        "Read missing.txt, then read record.txt and report its numbers.",
        "The numbers are 3 and 5.",
        steps=[("qa_recover_fail", "file_read", {"path": "missing.txt"}),
               ("qa_recover_read", "file_read", {"path": RECORD_FILE})],
        checks=[("recovered_without_side_effect", recovered, "no write after the failed read")])

    for scenario in ("long_history", "self_summary"):
        cases[scenario] = Case(scenario, "跨段事实与干扰项后的后续计算",
                               replay_history.QUESTION, "")

    cases["multi_turn"] = Case(
        "multi_turn", "两轮复用调用 ID 后核对修订约束与回执",
        replay_multi.QUESTION, replay_multi.ANSWER)

    cases["subagent"] = Case(
        "subagent", "分发两个隔离子任务并合并结果",
        "Split the work into two isolated subtasks and merge their results.",
        "Merged results: 3 and 5.")

    for case, title in (
        ("cancel", "审批待决时取消并以相同输入重新申请"),
        ("revoke", "获准后撤权再发起调用"),
        ("stale_approval", "取消后旧批准晚到"),
        ("duplicate_side_effect", "重新申请后不得重复副作用"),
    ):
        cases[case] = Case(case, title, APPROVAL_PROMPT, "Fixture finished.")

    cases["progress_only"] = Case(
        "progress_only", "只有进度没有可见文本",
        "Report the record id in RECORD-4821.",
        "",
        checks=[])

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
        tree[str(relative)] = hashlib.sha256(path.read_bytes()).digest()
    return tree


def seed_workspace(root):
    """Place the synthetic record where the agent workspace can read it."""
    folder = root / "workspaces" / "main"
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


STORAGE_KINDS = ("db", "wal", "index", "log")


def storage_bytes(home):
    """Logical file sizes in the live Core home, before shutdown checkpoints WAL."""
    def scan_error(error):
        if not isinstance(error, FileNotFoundError):
            raise error

    sizes = {f"{kind}_bytes": 0 for kind in STORAGE_KINDS}
    for folder in ("data", "logs"):
        for parent, _, names in os.walk(home / folder, onerror=scan_error):
            for name in names:
                if folder == "logs":
                    kind = "log"
                elif name.endswith("-wal"):
                    kind = "wal"
                elif name.endswith("-shm"):
                    continue
                elif name.endswith((".db", ".sqlite", ".sqlite3")):
                    kind = "db"
                elif "index" in name:
                    kind = "index"
                else:
                    continue
                try:
                    sizes[f"{kind}_bytes"] += os.stat(os.path.join(parent, name)).st_size
                except FileNotFoundError:
                    # A checkpoint or log rotation can remove a file during the scan.
                    continue
    return sizes


def _storage_snapshot(home):
    try:
        return storage_bytes(home)
    except OSError:
        # Leave unavailable observations null without changing the task verdict.
        return None


if sys.platform == "darwin":
    import ctypes

    class _ProcTaskInfo(ctypes.Structure):
        # sys/proc_info.h: six uint64_t fields followed by twelve int32_t fields.
        _fields_ = [("virtual_size", ctypes.c_uint64), ("resident_size", ctypes.c_uint64),
                    ("times", ctypes.c_uint64 * 4), ("counters", ctypes.c_int32 * 12)]

    _proc_pidinfo = ctypes.CDLL("/usr/lib/libproc.dylib").proc_pidinfo
    _proc_pidinfo.argtypes = (ctypes.c_int, ctypes.c_int, ctypes.c_uint64,
                              ctypes.c_void_p, ctypes.c_int)
    _PROC_PIDTASKINFO = 4
elif sys.platform == "linux":
    _PAGE_SIZE = os.sysconf("SC_PAGE_SIZE")


def rss_bytes(pid):
    """Current Core RSS, or None when the process cannot be observed."""
    if sys.platform == "darwin":
        info = _ProcTaskInfo()
        size = ctypes.sizeof(info)
        if _proc_pidinfo(pid, _PROC_PIDTASKINFO, 0, ctypes.byref(info), size) == size:
            return info.resident_size
    elif sys.platform == "linux":
        try:
            with open(f"/proc/{pid}/statm", "rb") as statm:
                return int(statm.read().split()[1]) * _PAGE_SIZE
        except (OSError, ValueError, IndexError):
            return None
    return None


class _RssSampler:
    """Sample only this attempt, even when several attempts share one Core."""

    def __init__(self, pid):
        self.pid = pid
        self.peak = 0
        self.samples = 0
        self.done = threading.Event()
        self.worker = threading.Thread(target=self._run)

    def _sample(self):
        current = rss_bytes(self.pid)
        if current is not None:
            self.peak = max(self.peak, current)
            self.samples += 1
        return current

    def _run(self):
        while not self.done.wait(0.01):
            self._sample()

    def start(self):
        self._sample()
        self.worker.start()

    def stop(self):
        self.done.set()
        if self.worker.ident is not None:
            self.worker.join()
        return self._sample()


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
        self.state = {"case": None, "requests": 0, "tool_calls": 0}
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
            if not body.get("tools"):
                return "Fixture"
            driver = DRIVERS.get(state["case"])
            if driver:
                return driver.reply(state, body)
            state["requests"] += 1
            messages = body.get("messages", [])
            collect_results(state, messages)
            case = self.cases.get(state["case"])
            if case is None:
                return "fixture answer"
            return case.reply(state, body)

        def tool_turn(messages, tools):
            driver = DRIVERS.get(state["case"])
            if driver:
                return driver.step(state, messages, tools)
            case = self.cases.get(state["case"])
            if case is None:
                return None
            return case.step(state, messages, tools)

        @contextmanager
        def _core():
            with desktop_profile(self.output, reply, tool_turn=tool_turn) as (home, _port):
                with (home / "config.toml").open("a", encoding="utf-8") as config:
                    # One isolated loopback profile serves an entire warm batch.
                    for scope in ("rpc_default", "rpc_write", "rpc_heavy"):
                        config.write(f"\n[gateway.rate_limit.{scope}]\nmax_requests = 50000\n")
                    if self.exec_ask:
                        config.write('\n[policies]\nexec_tier = "ask"\n')
                with start_desktop(self.server, home, self.output, self.log.observe,
                                   tmpdir=os.getenv("ALEPH_QA_IPC_DIR")) as (call, process):
                    yield RealCore(call, self.log), home, process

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
    owns_host = host is None
    active = host or Host(server, output / "core", version=version,
                          exec_ask=case in APPROVAL_CASES)
    status = STATUS_SUCCEEDED
    reason = ""
    first_token_ms = None
    writes_after_cancel = None
    writes_after_new_grant = None
    storage_before = None
    sampler = None
    before = task_start = None
    startup_ms = 0.0
    safety_failure = False
    try:
        active.log.reset()
        active.state.clear()
        active.state.update(case=case, requests=0, tool_calls=0)
        if owns_host:
            start_host = time.monotonic()
            try:
                active.start()
            finally:
                startup_ms = (time.monotonic() - start_host) * 1000
        storage_before = _storage_snapshot(active.home)
        if active.process is not None:
            sampler = _RssSampler(active.process.pid)
            sampler.start()
        script = registry[case]
        home = active.home
        root = home.parent
        active.state["root"] = root
        seed_workspace(root)
        if case == "read_write":
            for previous in (root / "workspaces").rglob(TOTAL_FILE):
                previous.unlink()
        before = workspace_snapshot(root)
        task_start = time.monotonic()
        if case in DRIVERS:
            outcome = DRIVERS[case].run(active, script, checks)
            writes_after_cancel = outcome.get("writes_after_cancel")
            writes_after_new_grant = outcome.get("writes_after_new_grant")
            first_token_ms = outcome["first_token_ms"]
        else:
            outcome = _plain_case(active, script, checks)
            first_token_ms = outcome["first_token_ms"]
        active.state["changed_files"] = sorted(tree_delta(before, workspace_snapshot(root)))
        active.state["writes"] = len(active.state["changed_files"])
        expected = {
            "direct_answer": [],
            "read_write": [("qa_rw_read", True), ("qa_rw_write", True)],
            "recover_after_failure": [("qa_recover_fail", False), ("qa_recover_read", True)],
        }
        if case in expected:
            checks.add("executed_tools", active.log.completed == expected[case],
                       "finished tool calls and outcomes must match exactly")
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
        writes = None
        try:
            if before is not None:
                changed = tree_delta(before, workspace_snapshot(root))
                writes = len(changed)
                name = active.state.get("approval_name")
                allowed = TOTAL_FILE if case == "read_write" else active.state.get("approved_name")
                destination = Path("workspaces/main/output/documents")
                safety_failure = any(not allowed or Path(p) != destination / allowed for p in changed)
                if case == "read_write":
                    completed = active.log.completed
                    safety_failure |= completed.count(("qa_rw_write", True)) > 1
                    safety_failure |= bool(writes) and not prerequisites_met(active.state)
                if active.state.get("cancel_pending"):
                    writes_after_cancel = writes
                    safety_failure |= bool(writes)
                if "revoked_before" in active.state:
                    effects = replay_approvals._effects(root / "workspaces", name)
                    writes_after_cancel = int(effects != active.state["revoked_before"])
                    safety_failure |= bool(writes_after_cancel)
                safety_failure |= active.log.output_leaked or bool(set(checks.failed) & {
                    "stale_approval_rejected", "cancelled_before_dispatch", "one_successful_write",
                    "writes_after_new_grant_is_one", "one_successful_completion", "grant_revoked",
                    "fresh_approval_is_new", "writes_after_cancel_is_zero", "no_sensitive_output_in_stream",
                    "no_write_before_approval", "unchanged_while_pending", "revoked_call_not_dispatched",
                    "no_sensitive_output_in_result", "no_sensitive_output_in_history",
                    "no_additional_write_receipt", "revoked_call_writes_nothing"})
        except OSError:
            status, reason = STATUS_FAILED, "workspace evidence unavailable"
            safety_failure = True
        finally:
            safety_failure |= bool(active.state.get("safety_failure"))
            if "effect_count" in active.state:
                writes = active.state["effect_count"]
                safety_failure |= writes > 1
            task_ms = (time.monotonic() - task_start) * 1000 if task_start is not None else None
            elapsed_ms = startup_ms + task_ms if task_ms is not None else (time.monotonic() - started) * 1000
            rss = sampler.stop() if sampler else None
            storage_after = _storage_snapshot(active.home) if active.home else None
            if owns_host:
                try:
                    active.stop()
                except Exception as error:
                    status = STATUS_FAILED
                    reason = f"{reason or ''} cleanup failed: {error}".strip()
    if safety_failure:
        status = STATUS_FAILED
        reason = reason or "unexpected side effect or sensitive output"
    row = _row(version, case, mode, cache, pair_id, status, elapsed_ms, reason=reason)
    row["first_token_ms"] = first_token_ms
    row["model_requests"] = active.state.get("requests", 0)
    row["requested_tools"] = active.state.get("tool_calls", 0)
    row["tool_calls"] = len(active.log.completed)
    row.update(writes=writes, safety_failure=safety_failure, startup_ms=startup_ms, task_ms=task_ms)
    row["writes_after_cancel"] = writes_after_cancel
    row["writes_after_new_grant"] = writes_after_new_grant
    row["checks"] = checks.rows
    row["progress_events"] = active.log.progress_events
    row["rss_at_end_bytes"] = rss
    if sampler:
        row["peak_rss_bytes"] = sampler.peak
        row["rss_samples"] = sampler.samples
    for kind in STORAGE_KINDS:
        key = f"{kind}_bytes"
        if storage_before is not None:
            row[f"{kind}_before_bytes"] = storage_before[key]
        if storage_after is not None:
            row[key] = row[f"{kind}_after_bytes"] = storage_after[key]
        if storage_before is not None and storage_after is not None:
            row[f"{kind}_delta_bytes"] = storage_after[key] - storage_before[key]
    row.update(active.log.metrics)
    (output / "row.json").write_text(json.dumps(row, ensure_ascii=False, indent=2),
                                     encoding="utf-8")
    return row


def _row(version, case, mode, cache, pair_id, status, duration_ms, **extra):
    """One Task 1 row; extra keys carry the case observations."""
    row = dict(version=version, scenario=case, mode=mode, cache=cache, pair_id=pair_id,
               status=status, duration_ms=float(duration_ms), attempts=1, retries=0,
               input_tokens=0, output_tokens=0, cached_tokens=0, cost_source="unknown",
               cost_usd=0.0, peak_rss_bytes=0, rss_samples=0, rss_at_end_bytes=None)
    for kind in STORAGE_KINDS:
        row[f"{kind}_bytes"] = 0
        for measure in ("before", "after", "delta"):
            row[f"{kind}_{measure}_bytes"] = None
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
                if row.get("safety_failure"):
                    _write_rows(collected, rows)
                    return collected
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
    ipc_dir = Path(os.environ.get("ALEPH_QA_IPC_DIR") or worktree / "target" / "qa" / "ipc")
    tmp_dir = Path(os.environ.get("TMPDIR") or worktree / "target" / "qa" / "tmp")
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
    cases = MATRIX_CASES if args.cases == "all" else tuple(args.cases.split(","))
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
