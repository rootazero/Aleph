"""Drive the fixed Git dialogue through real, isolated Gateway chat turns."""

import asyncio
from contextlib import AsyncExitStack, asynccontextmanager
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import time
import uuid

from websockets.asyncio.client import connect as websocket_connect

from gateway_execution import bash_tool_use
from gateway_startup import Gateway, HOST, Model, configure_shell as configure, connect, socket_port
from interaction_fixture import git_repository
from policy_evidence import PolicyScope


PROFILE = "git_object_type"
DEVICE_ID = "shell-interaction-qa"
CANARY = "CANARY"
START = {"stdin_profile": PROFILE}
GIT_TERMINAL = "git --no-replace-objects cat-file --batch-check=%(objecttype)"
TURN_TIMEOUT = 25
DISCONNECT_REAP_TIMEOUT = 10


class GatewayProbeError(RuntimeError):
    pass


def require(condition, reason):
    if not condition:
        raise GatewayProbeError(reason)


class GitDialogueModel(Model):
    """Replace the model's tool choices while leaving all tool effects to Core."""

    turn_label = "Shell interaction QA"
    tool_prefix = "toolu_shell"

    def __init__(self):
        super().__init__()
        self.tool_results = []
        self.turn_number = 0

    def arm(self, arguments):
        # Random hex can be masked as PII before the prompt reaches the model.
        self.turn_number += 1
        self.message = f"{self.turn_label} turn {self.turn_number}."
        self.tool_id = f"{self.tool_prefix}_{self.turn_number}"
        self.arguments = arguments
        self.future = asyncio.get_running_loop().create_future()
        self.schema = None
        self.bash_description = None
        self.sent = False
        self.roundtrip_ns = None
        return self.message, self.future

    def sse(self, request, text):
        if not hasattr(self, "future") or self.future.done():
            return super().sse(request, text)
        blocks = [block for message in request["messages"] if message.get("role") == "user"
                  for block in (message["content"] if isinstance(message["content"], list)
                                else [{"type": "text", "text": message["content"]}])]
        if not self.sent:
            if not request.get("tools"):
                return super().sse(request, text)
            if not any(block.get("type") == "text" and self.message in block.get("text", "")
                       for block in blocks):
                return super().sse(request, text)
            tool = next((tool for tool in request.get("tools", []) if tool["name"] == "bash"), {})
            self.schema = tool.get("input_schema", {}).get("properties", {})
            self.bash_description = tool.get("description")
            if self.arguments is None or not tool:
                self.future.set_result(None)
                return super().sse(request, "Shell interaction QA discovery complete")
            self.sent = True
            self.sent_ns = time.monotonic_ns()
            return bash_tool_use(request, self.tool_id, self.arguments)
        result = next((block for block in blocks if block.get("type") == "tool_result"
                       and block.get("tool_use_id") == self.tool_id), None)
        if result is not None:
            self.roundtrip_ns = time.monotonic_ns() - self.sent_ns
            self.tool_results.append(result)
            self.future.set_result(result)
            return super().sse(request, "Shell interaction QA tool observed")
        return super().sse(request, text)


def has_git_schema(fields):
    return PROFILE in fields.get("stdin_profile", {}).get("enum", [])


def check_git_schema(fields, description):
    require(has_git_schema(fields), "git_mode_not_discovered")
    require(isinstance(description, str)
            and all(action in description for action in ("write_stdin", "close_stdin", "git_object_type")),
            "git_actions_missing")
    require(fields.get("prompt_id", {}).get("pattern") == r"^[0-9a-f]{32}$", "git_prompt_schema")
    answer = fields.get("answer", {})
    require(answer.get("additionalProperties") is False and answer.get("required") == ["line"]
            and set(answer.get("properties", {})) == {"line"}
            and answer["properties"]["line"].get("pattern") == r"^([0-9a-fA-F]{40}|[0-9a-fA-F]{64})$",
            "git_answer_schema")


async def check_hidden_actions(rpc, model, session, *, journal=None):
    scope = journal or PolicyScope(None)
    def hidden():
        require("native_action" not in model.schema and "Available actions:" not in model.bash_description,
                "unbound_native_action_advertised")

    hidden()
    for action in ({"native_action": "github_login", "host": "github.com", "account": CANARY},
                   {"native_action": "install", "source": "qa", "package": CANARY, "version": "1"},
                   {"native_action": "unlock", "purpose": CANARY}):
        with scope.attempt('unbound') as attempt:
            _, denied = await turn(rpc, model, action, session=session, journal=attempt)
            hidden()
            check_refusal(denied, action["native_action"], "Protected Shell action refused (UnverifiedPolicy)")
    check_canary_absent(model)


async def check_unbound_shell(rpc, model, *, journal=None):
    """Exercise only unbound native selectors and a command outside every adapter."""
    scope = journal or PolicyScope(None)
    with scope.attempt('unbound') as attempt:
        session, _ = await turn(rpc, model, journal=attempt)
    await check_hidden_actions(rpc, model, session, journal=scope)
    with scope.attempt('unbound') as attempt:
        _, denied = await turn(rpc, model, {"interactive": True, "command": "aleph-unpublished-test-cli"},
                               session=session, journal=attempt)
        check_refusal(denied, "unpublished_terminal", "invalid protected Bash request")
    check_canary_absent(model)
    return ["github_login", "install", "unlock", "unpublished_terminal"]


async def paired(rpc, **credential):
    reply = await rpc.call("connect", {"client_type": "panel", "device_id": DEVICE_ID,
                                       "device_name": "Shell Interaction QA", **credential})
    result = reply.get("result", {})
    require(result.get("authorized") is True, "panel_pairing_rejected")
    return result


async def approve_once(rpc, session, command, future, *, legacy=False):
    while not future.done():
        pending = (await rpc.result("exec.approvals.pending"))["pending"]
        matching = [item["record"] for item in pending if item["record"].get("session_key") == session
                    and item["record"].get("command") == command]
        require(len(matching) <= 1, "ambiguous_approval")
        if matching:
            record = matching[0]
            check_surface(record)
            require(set(record.get("allowed_decisions", [])) == {"allow-once", "deny"}, "approval_not_once_only")
            result = await rpc.result("exec.approval.resolve", {"id": record["id"], "decision": "allow-once"})
            require(result.get("ok") is True, "approval_rejected")
            return True
        await asyncio.sleep(0.05)
    if legacy:
        return False
    raise GatewayProbeError("approval_missing")


async def turn(rpc, model, arguments=None, *, session=None, approval=None, legacy=False, journal=None):
    scope = journal or PolicyScope(None)
    message, future = model.arm(arguments)
    params = {"message": message, "mode": "code"}
    if session is not None:
        params["session_key"] = session
    stage = "send"
    try:
        deadline = asyncio.get_running_loop().time() + TURN_TIMEOUT
        with scope.phase('request'):
            async with asyncio.timeout_at(deadline):
                sent = await rpc.result("chat.send", params)
                require(sent.get("run_id") and sent.get("session_key"), "chat_send_receipt")
                require(session is None or sent["session_key"] == session, "chat_session_changed")
        if approval is not None:
            stage = "approval"
            async with asyncio.timeout_at(deadline):
                model.approved = await approve_once(approval[0], sent["session_key"], approval[1], future, legacy=legacy)
        stage = "result"
        with scope.phase('tool') as tool:
            async with asyncio.timeout_at(deadline):
                result = await future
            if journal is not None:
                scope.received(result, model.sent, tool)
        stage = "history"
        with scope.phase('history') as summary:
            summary['count'] = 0
            async with asyncio.timeout_at(deadline):
                while True:
                    history = await rpc.result("chat.history", {"session_key": sent["session_key"], "limit": 16})
                    summary['count'] += 1
                    for row in history["messages"]:
                        if row.get("role") in ("assistant", "tool"):
                            check_surface(row.get("content"))
                    if not history["active_run"] and any(
                        row.get("run_id") == sent["run_id"] and row.get("role") == "assistant"
                        for row in history["messages"]
                    ):
                        return sent["session_key"], result
                    await asyncio.sleep(0.05)
    except TimeoutError:
        if stage == "result":
            stage = "tool_result" if model.sent else "model"
        if scope.journal is not None:
            scope.journal.remember_failure(f"{scope.context['origin']}_turn_{stage}_timeout")
            raise
        raise GatewayProbeError(f"turn_{stage}_timeout") from None

def tool_value(block, phase):
    if block is None or block.get("is_error") is True:
        # Never report model text, arguments or arbitrary diagnostic details.
        content = str((block or {}).get("content", ""))
        for code in ("Busy", "Stale", "Expired", "NotWritable", "ApprovalRequired", "ReaderGone",
                     "PolicyBlocked", "UnverifiedPolicy", "Backpressure"):
            if content.endswith(f"Protected Shell action refused ({code})"):
                raise GatewayProbeError(f"{phase}_tool_error_{code.lower()}")
        raise GatewayProbeError(f"{phase}_tool_error")
    try:
        value = json.loads(block["content"])
        if isinstance(value, dict) and "success" in value:
            require(value["success"] is True and value["exit_code"] == 0, f"{phase}_failed")
            value = json.loads(value["stdout"])
    except (KeyError, TypeError, ValueError):
        raise GatewayProbeError(f"{phase}_tool_shape") from None
    require(isinstance(value, dict), f"{phase}_tool_shape")
    return value


def check_prompt(value, process_id, expected, seen):
    prompt = value.get("prompt_id")
    require(value.get("process_id") == process_id and value.get("status") == "awaiting_input"
            and value.get("object_type") == expected and value.get("object_id_hex_len") == 40
            and isinstance(prompt, str) and re.fullmatch(r"[0-9a-f]{32}", prompt) and prompt not in seen,
            "git_prompt_or_result")
    seen.add(prompt)
    return prompt


def answer(process_id, prompt_id, object_id):
    return {"process_action": "write_stdin", "process_id": process_id,
            "prompt_id": prompt_id, "answer": {"line": object_id}}


async def submit_answer(panel, operator, model, session, process, prompt, object_id, *, legacy=False):
    command = f"Query one object type in Git job {process}"
    _, reply = await turn(panel, model, answer(process, prompt, object_id), session=session,
                          approval=(operator, command), legacy=legacy)
    return reply


def check_refusal(block, phase, *reasons):
    content = block.get("content") if block else None
    require(block is not None and block.get("is_error") is True and isinstance(content, str)
            and CANARY not in content and any(reason in content for reason in reasons), f"{phase}_not_refused")


def check_surface(value):
    require(CANARY not in json.dumps(value), "git_canary_leaked")


def check_canary_absent(model):
    check_surface(model.tool_results)
    # A marker can span successive cursor reads, including JSON inside a tool envelope.
    streams = {"stdout": [], "stderr": []}
    for block in model.tool_results:
        content = block.get("content")
        for _ in range(2):
            if not isinstance(content, str):
                break
            try:
                value = json.loads(content)
            except ValueError:
                break
            if not isinstance(value, dict):
                break
            for name, fragments in streams.items():
                stream = value.get(name)
                if isinstance(stream, dict) and isinstance(stream.get("text"), str):
                    fragments.append(stream["text"])
            content = value.get("stdout")
    for fragments in streams.values():
        check_surface("".join(fragments))


async def check_read(rpc, model, session, process_id, status, cursor=None):
    arguments = {"process_action": "read", "process_id": process_id}
    if cursor is not None:
        arguments["cursor"] = cursor
    _, read = await turn(rpc, model, arguments, session=session)
    value = tool_value(read, "read")
    require(value.get("process_id") == process_id and value.get("status") == status,
            "read_job_or_status")
    for stream in ("stdout", "stderr"):
        require(value[stream]["text"] == "", "git_raw_output_visible")
    cursor = value.get("next_cursor")
    require(isinstance(cursor, str) and cursor, "read_cursor_missing")
    return cursor


async def start_git(rpc, model, session, seen, phase):
    _, started = await turn(rpc, model, START, session=session)
    value = tool_value(started, phase)
    process_id = value.get("process_id")
    require(type(process_id) is int and process_id > 0, f"{phase}_process_id")
    return process_id, check_prompt(value, process_id, None, seen)


async def close_git(rpc, operator, model, session, process_id, cursor=None):
    close = {"process_action": "close_stdin", "process_id": process_id}
    _, closed = await turn(rpc, model, close, session=session,
                           approval=(operator, f"Close input to Git job {process_id}"))
    require(tool_value(closed, "close") == {"status": "closed", "process_id": process_id}, "close_receipt")
    await check_read(rpc, model, session, process_id, "done", cursor)


async def check_disconnected_job(rpc, model, session, process_id):
    arguments = {"process_action": "poll", "process_id": process_id}
    try:
        async with asyncio.timeout(DISCONNECT_REAP_TIMEOUT):
            while True:
                _, polled = await turn(rpc, model, arguments, session=session)
                value = tool_value(polled, "disconnect_poll")
                status = value.get("status")
                require(value.get("process_id") == process_id and status in ("running", "stopping", "killed"),
                        "disconnect_poll_job_or_status")
                if status == "killed":
                    return
                await asyncio.sleep(0.05)
    except TimeoutError:
        raise GatewayProbeError("disconnected_job_not_cancelled") from None


async def check_connection_boundary(rpc, operator, model, session, old_input, object_id, seen, phase):
    if phase == "restarted":
        # Boot may already be running a turn in this session. Keep the one-turn
        # model unarmed until that run and the waiting lane have drained.
        try:
            async with asyncio.timeout(TURN_TIMEOUT):
                while True:
                    state = await rpc.result("chat.history", {"session_key": session, "limit": 1})
                    if not state["active_run"] and not state["pending"]:
                        break
                    await asyncio.sleep(0.05)
        except TimeoutError:
            raise GatewayProbeError("restart_session_busy_timeout") from None
    process_id, prompt = await start_git(rpc, model, session, seen, f"{phase}_start")
    check_git_schema(model.schema, model.bash_description)
    old_id = old_input["process_id"]
    require(process_id != old_id, f"{phase}_reused_process_id")

    stale = "Protected Shell action refused (Stale)"
    _, denied = await turn(rpc, model, old_input, session=session)
    check_refusal(denied, f"{phase}_input", stale,
                  "This session has no eligible route for this protected Shell operation.")
    _, denied = await turn(rpc, model, {"process_action": "close_stdin", "process_id": old_id}, session=session)
    # An absent Git dialogue makes Core dispatch EOF through its legacy JSONL branch.
    check_refusal(denied, f"{phase}_eof", stale, "fixed JSONL effect refused (Stale)",
                  "fixed JSONL input requires an eligible paired Bash call")

    reply = await submit_answer(rpc, operator, model, session, process_id, prompt, object_id)
    check_prompt(tool_value(reply, f"{phase}_answer"), process_id, "blob", seen)
    await close_git(rpc, operator, model, session, process_id)
    return process_id


@asynccontextmanager
async def start_gateway(server, work, config, port, env, evidence=None, *, journal=None):
    scope = journal or PolicyScope(None)
    started = time.monotonic_ns()
    process = None
    try:
        with scope.phase('host'):
            process = await asyncio.create_subprocess_exec(
                str(server), "--config", str(config), "--port", str(port), "start", cwd=work, env=env,
                stdout=asyncio.subprocess.DEVNULL, stderr=asyncio.subprocess.DEVNULL,
            )
        async with AsyncExitStack() as stack:
            with scope.phase('listen') as ready:
                try:
                    socket = await stack.enter_async_context(await connect(process, port))
                except RuntimeError:
                    if process.returncode is not None:
                        ready['code'] = 'process_exit'
                    raise
            operator = Gateway(socket)
            with scope.phase('handshake'):
                await operator.result("connect", {"client_type": "cli"})
            if evidence is not None:
                evidence['gateway_cold_ready_ms'] = (time.monotonic_ns() - started) / 1e6
            try:
                yield operator, process.pid
            finally:
                await operator.result("daemon.shutdown")
        require(await asyncio.wait_for(process.wait(), timeout=15) == 0, "gateway_shutdown_exit")
    finally:
        if process is not None and process.returncode is None:
            try:
                process.kill()
            except ProcessLookupError:
                pass
            await process.wait()


@asynccontextmanager
async def git_fixture(work):
    system_path = os.defpath + os.pathsep + os.pathsep.join(("/usr/sbin", "/sbin")) if os.name != "nt" else None
    git = shutil.which("git", path=system_path)
    require(git is not None, "fixture_git_missing")
    model = GitDialogueModel()
    async with await asyncio.start_server(model.handle, HOST, 0) as fixture:
        port = socket_port()
        config, env = configure(work, port, fixture.sockets[0].getsockname()[1])
        env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_TERMINAL_PROMPT="0")
        settings = config.read_text(encoding="utf-8").replace("[cron]\nenabled = false", "[cron]\nenabled = true")
        config.write_text(settings, encoding="utf-8")
        with git_repository(Path(git).resolve()) as (repo, _, objects):
            main = repo.rename(repo.with_name("main")).resolve()
            with config.open("a", encoding="utf-8") as file:
                file.write(f"\n[agents.defaults]\nworkspace_root = {json.dumps(str(main.parent))}\n"
                           "\n[sandbox]\nenabled = true\n\n[policies]\nexec_tier = 'auto'\n"
                           "\n[policies.tool_permissions.overrides]\nbash = 'allow'\n"
                           "\n[execution]\nmax_iterations = 12\n")
            yield config, port, env, model, objects


async def capture_gateway(server, work, evidence):
    async with git_fixture(work) as fixture:
        await exercise_gateway(server, work, *fixture, evidence)


@asynccontextmanager
async def input_gateway(server, work, evidence, *, legacy=False):
    """Include the operator RPC in round trips that require one-shot approval."""
    async with (
        git_fixture(work) as (config, port, env, model, objects),
        start_gateway(server, work, config, port, env) as (operator, pid),
        await connect_socket(port) as socket,
    ):
        panel = Gateway(socket)
        enrollment = await operator.result('gateway.ticket.create')
        await paired(panel, bootstrap_ticket=enrollment['ticket'])
        session, _ = await turn(panel, model)
        check_git_schema(model.schema, model.bash_description)
        seen = set()
        process, prompt = await start_git(panel, model, session, seen, 'start')
        children = await asyncio.to_thread(git_pids, pid)
        require(len(children) == 1, 'expected_one_native_git_child')

        async def submit(name):
            nonlocal prompt
            reply = await submit_answer(panel, operator, model, session, process, prompt, objects[name], legacy=legacy)
            evidence.setdefault('input_approvals', []).append(model.approved)
            prompt = check_prompt(tool_value(reply, 'measured_answer'), process, name, seen)
            require(model.roundtrip_ns and model.roundtrip_ns > 0, 'missing_timer')
            return model.roundtrip_ns

        yield submit
        require(await asyncio.to_thread(git_pids, pid) == children, 'native_git_child_changed')
        await close_git(panel, operator, model, session, process)
        check_canary_absent(model)


async def check_unattended(operator, model):
    message, future = model.arm(START)
    job = await operator.result("cron.create", {"name": "Shell Interaction QA", "prompt": message,
                                "schedule_kind": {"kind": "at", "at": int(time.time() * 1000) + 86_400_000}})
    async with asyncio.timeout(75):
        triggered = await operator.result("cron.run", {"job_id": job["job"]["id"]})
        require(triggered.get("status") == "queued", "unattended_job_not_queued")
        refused = await future
    require(not has_git_schema(model.schema), "unattended_schema_exposed")
    check_refusal(refused, "unattended_start", "no eligible route", "unattended")
    require(not (await operator.result("exec.approvals.pending"))["pending"], "unattended_requested_approval")


def process_start(pid):
    # A surviving child can be reparented before the post-interrupt scan.
    rows = subprocess.check_output(["ps", "-axww", "-o", "pid=,lstart="], text=True, timeout=5)
    for line in rows.splitlines():
        current, started = line.split(maxsplit=1)
        if int(current) == pid:
            return started
    return None


def git_pids(core_pid):
    rows = subprocess.check_output(["ps", "-axww", "-o", "pid=,ppid=,command="], text=True, timeout=5)
    processes = {}
    for line in rows.splitlines():
        pid, parent, command = line.split(maxsplit=2)
        processes[int(pid)] = (int(parent), command)
    matches = []
    for pid, (parent, command) in processes.items():
        if not re.fullmatch(r"(?:/\S+/)?git --no-replace-objects cat-file --batch-check=%\(objecttype\)", command):
            continue
        while parent > 1 and parent != core_pid and parent in processes:
            parent = processes[parent][0]
        if parent == core_pid:
            matches.append(pid)
    return matches


async def discover_terminal(panel, model, session):
    # Cold discovery cannot start the provider. Recheck its negotiated offer after the first job.
    await turn(panel, model, session=session)
    check_git_schema(model.schema, model.bash_description)
    return GIT_TERMINAL in model.schema.get("command", {}).get("enum", [])


async def exercise_terminal(panel, operator, model, session, core_pid, object_id):
    async def request(args, phase, command=None):
        options = {"approval": (operator, command)} if command else {}
        _, reply = await turn(panel, model, args, session=session, **options)
        return tool_value(reply, phase)

    value = await request({"interactive": True, "command": GIT_TERMINAL, "yield_ms": 5000},
                          "terminal_start", "Start an interactive Git object type terminal")
    job = value.get("process_id")
    require(type(job) is int and job > 0, "terminal_id")
    write = {"process_action": "write_stdin", "process_id": job}
    poll = write | {"input": ""}
    for _ in range(3):
        if value.get("status") != "running":
            break
        require(value.get("process_id") == job and "input_id" not in value, "terminal_premature_write")
        value = await request(poll, "terminal_ready")

    def prompt(row, kind=None):
        key = row.get("input_id")
        require(row.get("process_id") == job and row.get("status") == "awaiting_input"
                and row.get("supports_eof") is False and row.get("object_type") == kind
                and isinstance(key, str) and re.fullmatch(r"[0-9a-f]{32}", key), "terminal_state")
        return key

    first = prompt(value)
    children = await asyncio.to_thread(git_pids, core_pid)
    require(len(children) == 1, "terminal_native_child")
    started = await asyncio.to_thread(process_start, children[0])
    require(started, "terminal_child_unobserved")
    require(prompt(await request(poll, "terminal_poll")) == first, "terminal_poll_rotated")
    approval = f"Write one input frame to Git terminal {job}"
    prefix = write | {"input_id": first, "input": object_id[:16]}
    second = prompt(await request(prefix, "terminal_prefix", approval))
    require(second != first, "terminal_prefix_id_reused")
    _, replay = await turn(panel, model, prefix, session=session)
    check_refusal(replay, "terminal_replay", "Protected Shell action refused (NotWritable)")
    suffix = write | {"input_id": second, "input": object_id[16:] + "\n"}
    final = prompt(await request(suffix, "terminal_suffix", approval), "blob")
    require(final not in (first, second), "terminal_suffix_id_reused")
    require(await asyncio.to_thread(git_pids, core_pid) == children, "terminal_child_changed")
    stopped = await request({"process_action": "interrupt", "process_id": job}, "terminal_interrupt")
    require(stopped == {"process_id": job, "status": "interrupted"}, "terminal_interrupt_receipt")
    require(not await asyncio.to_thread(git_pids, core_pid)
            and await asyncio.to_thread(process_start, children[0]) != started, "terminal_child_survived")


async def exercise_gateway(server, work, config, port, env, model, objects, evidence):
    async with (
        AsyncExitStack() as panel_connections,
        start_gateway(server, work, config, port, env) as (operator, core_pid),
    ):
        enrollment = await operator.result("gateway.ticket.create")
        async with await connect_socket(port) as socket:
            panel = Gateway(socket)
            credentials = await paired(panel, bootstrap_ticket=enrollment["ticket"])
            token = credentials.get("device_token")
            require(isinstance(token, str) and token, "device_token_missing")
            evidence["paired"] = True
            evidence["phase"] = "paired_schema"
            session, _ = await turn(panel, model)
            evidence["schema"] = {"bash_available": model.bash_description is not None,
                                  "git_object_type": has_git_schema(model.schema)}
            require(evidence["schema"]["bash_available"], "bash_not_discovered")
            check_git_schema(model.schema, model.bash_description)
            evidence["schema"]["validated"] = True
            evidence["terminal_at_discovery"] = GIT_TERMINAL in model.schema.get("command", {}).get("enum", [])

            evidence["phase"] = "unbound_native_actions"
            await check_hidden_actions(panel, model, session)
            evidence["unbound_native_actions_refused"] = ["github_login", "install", "unlock"]

            evidence["phase"] = "unpaired"
            _, denied = await turn(operator, model, START)
            require(not has_git_schema(model.schema), "unpaired_schema_exposed")
            check_refusal(denied, "unpaired_start", "no eligible route")
            evidence["unpaired_start_refused"] = True

            evidence["phase"] = "git_start"
            seen = set()
            process_id, prompt = await start_git(panel, model, session, seen, "start")
            first_prompt = prompt
            native_pids = await asyncio.to_thread(git_pids, core_pid) if os.name != "nt" else None
            require(native_pids is None or len(native_pids) == 1, "expected_one_native_git_child")
            evidence["phase"] = "git_read_and_answer"
            cursor = await check_read(panel, model, session, process_id, "running")
            verified = []
            for name in ("commit", "tree", "blob", "tag", "missing"):
                reply = await submit_answer(panel, operator, model, session, process_id, prompt, objects[name])
                prompt = check_prompt(tool_value(reply, name), process_id, name, seen)
                cursor = await check_read(panel, model, session, process_id, "running", cursor)
                if native_pids is not None:
                    require(await asyncio.to_thread(git_pids, core_pid) == native_pids, "native_git_child_changed")
                verified.append(name)
                evidence["object_types"] = verified
            evidence["original_read_answer_process_id"] = process_id
            if native_pids is not None:
                evidence["native_git_pid_across_reads"] = native_pids[0]

            if evidence.get("measure_input"):
                evidence["phase"] = "input_latency"
                samples = []
                for name in ("commit", "tree", "blob", "tag", "missing") * 6:
                    reply = await submit_answer(panel, operator, model, session, process_id, prompt, objects[name])
                    prompt = check_prompt(tool_value(reply, "measured_answer"), process_id, name, seen)
                    require(model.roundtrip_ns and model.roundtrip_ns > 0, "missing_timer")
                    samples.append(model.roundtrip_ns)
                if native_pids is not None:
                    require(await asyncio.to_thread(git_pids, core_pid) == native_pids, "native_git_child_changed")
                evidence["write_stdin_roundtrip_ns"] = samples

            evidence["phase"] = "git_refusals"
            other_session = f"agent:main:shell-qa-{uuid.uuid4().hex}"
            _, foreign = await turn(panel, model, answer(process_id, prompt, objects["blob"]), session=other_session)
            check_refusal(foreign, "other_session", "no eligible route", "Protected Shell action refused (Stale)")
            evidence["other_session_input_refused"] = True
            evidence["phase"] = "superseded_prompt"
            _, stale = await turn(panel, model, answer(process_id, first_prompt, objects["commit"]), session=session)
            check_refusal(stale, "superseded_prompt", "Protected Shell action refused (NotWritable)")
            evidence["phase"] = "invalid_line"
            _, invalid = await turn(panel, model, answer(process_id, prompt, CANARY), session=session)
            check_refusal(invalid, "invalid_line", "Protected Shell action refused (NotWritable)", "invalid protected Bash request")
            evidence["phase"] = "current_prompt"
            reply = await submit_answer(panel, operator, model, session, process_id, prompt, objects["tree"])
            prompt = check_prompt(tool_value(reply, "current_prompt"), process_id, "tree", seen)
            evidence["superseded_prompt_and_invalid_line_refused"] = True

            evidence["phase"] = "git_close"
            await close_git(panel, operator, model, session, process_id, cursor)
            if native_pids is not None:
                require(not await asyncio.to_thread(git_pids, core_pid), "native_git_child_survived_close")
            _, late = await turn(panel, model, answer(process_id, prompt, objects["commit"]), session=session)
            check_refusal(late, "closed_input", "no eligible route", "Protected Shell action refused (NotWritable)")
            evidence["closed_with_real_allow_once"] = True
            _, repeated = await turn(panel, model, {"process_action": "close_stdin", "process_id": process_id},
                                     session=session)
            require(tool_value(repeated, "repeated_close") == {"process_id": process_id, "status": "already_closed"},
                    "repeated_close_receipt")
            require(not (await operator.result("exec.approvals.pending"))["pending"], "repeated_close_approval")
            evidence["repeated_close_without_approval"] = True

            evidence["phase"] = "terminal_discovery"
            terminal = await discover_terminal(panel, model, session)
            evidence["interactive_git"] = "advertised" if terminal else "unavailable"
            if terminal:
                evidence["phase"] = "interactive_git"
                await exercise_terminal(panel, operator, model, session, core_pid, objects["blob"])
                evidence["interactive_git"] = "verified"

            evidence["phase"] = "reconnect"
            reconnect_process, reconnect_prompt = await start_git(panel, model, session, seen, "reconnect_start")
            require(reconnect_process != process_id, "reconnect_process_id")
            old_input = answer(reconnect_process, reconnect_prompt, objects["commit"])

        # Keep this socket and its last Git job open until Gateway shutdown.
        socket = await panel_connections.enter_async_context(await connect_socket(port))
        panel = Gateway(socket)
        await paired(panel, device_token=token)
        await check_disconnected_job(panel, model, session, reconnect_process)
        evidence["disconnected_job_poll"] = {"process_id": reconnect_process, "status": "killed"}
        evidence["reconnected_fresh_process_id"] = await check_connection_boundary(
            panel, operator, model, session, old_input, objects["blob"], seen, "reconnected")
        evidence["reconnected_input_refused"] = True
        evidence["reconnected_eof_refused"] = True

        evidence["phase"] = "restart"
        restart_process, restart_prompt = await start_git(panel, model, session, seen, "restart_start")
        evidence["pre_restart_process_id"] = restart_process
        pre_restart_input = answer(restart_process, restart_prompt, objects["commit"])

    async with start_gateway(server, work, config, port, env) as (operator, _):
        async with await connect_socket(port) as socket:
            panel = Gateway(socket)
            await paired(panel, device_token=token)
            evidence["restarted_fresh_process_id"] = await check_connection_boundary(
                panel, operator, model, session, pre_restart_input, objects["blob"], seen, "restarted")
            evidence["restarted_input_refused"] = True
            evidence["restarted_eof_refused"] = True
        evidence["phase"] = "unattended"
        await check_unattended(operator, model)
        evidence["unattended_start_refused"] = True
    evidence["phase"] = "canary"
    check_canary_absent(model)
    evidence["canary_absent_from_tool_results"] = True
    evidence.pop("phase")


def connect_socket(port):
    return websocket_connect(f"ws://{HOST}:{port}/ws", proxy=None, ping_interval=None)
