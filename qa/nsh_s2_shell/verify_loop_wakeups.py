"""Exercise session wakeups and Cron through an isolated production Gateway."""

import argparse
import asyncio
from contextlib import asynccontextmanager, nullcontext
import json
import os
from pathlib import Path
import sqlite3
import ssl
import sys
import tempfile
import time
import uuid

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "memory"))
from graph_provider_lifecycle import (  # noqa: E402
    Gateway, HOST, Model, configure, connect, socket_port, websockets,
)
from run import pairing_ticket  # noqa: E402


def most_recent_user_input(messages):
    interjection = "<system-reminder>\nThe user sent the following message:\n"
    end = "\n\nPlease address this message and continue with your tasks.\n</system-reminder>"
    for index in reversed(range(len(messages))):
        message = messages[index]
        content = message["content"]
        if message["role"] != "user" or not isinstance(content, str):
            continue
        if content.startswith(interjection) and content.endswith(end):
            return index, content.removeprefix(interjection).removesuffix(end)
        if not content.startswith(("<system-reminder>", "<live-status>\nReference data, not user input.\n")):
            return index, content
    return len(messages), ""


class WakeupModel(Model):
    def __init__(self):
        super().__init__()
        self.requests = []
        self.adaptive_updated = False
        self.held_turn_entered = asyncio.Event()
        self.release_held_turn = asyncio.Event()
        self.admitted_wake_entered = asyncio.Event()
        self.release_admitted_wake = asyncio.Event()

    async def respond_model(self, writer, request, text):
        messages = request["messages"]
        user_index, prompt = most_recent_user_input(messages)
        if prompt == "QA hold the manual turn":
            self.held_turn_entered.set()
            await self.release_held_turn.wait()
        if prompt.startswith("Scheduled session wakeup (") and prompt.endswith("QA interrupt admitted wake"):
            self.admitted_wake_entered.set()
            await self.release_admitted_wake.wait()
        tools = {tool["name"] for tool in request.get("tools", [])}
        if prompt in {"QA launch quiet command", "QA launch failing command"} and "bash" in tools:
            has_result = any(isinstance(message["content"], list) and any(
                block.get("type") == "tool_result" for block in message["content"]
            ) for message in messages[user_index + 1:])
            if not has_result:
                command, idle_ms = ("sleep 6", 1000) if "quiet" in prompt else ("exit 7", None)
                arguments = {"cmd": command, "background": True,
                             "monitor": {"prompt": f"{prompt} wake", "idle_ms": idle_ms}}
                self.requests.append(messages)
                self.respond(writer, self.tool_use(request, "bash", arguments), "text/event-stream")
                return
        if (prompt.startswith("Scheduled session wakeup (") and prompt.endswith("QA adaptive budget wake")
                and "loop" in tools and not self.adaptive_updated):
            self.adaptive_updated = True
            self.requests.append(messages)
            self.respond(writer, self.tool_use(request, "loop", {"action": "update", "next_wake": "6s"}),
                         "text/event-stream")
            return
        await super().respond_model(writer, request, text)

    def sse(self, request, text):
        self.requests.append(request["messages"])
        return super().sse(request, "Session wakeup QA reply")

    def tool_use(self, request, name, arguments):
        turn = len(self.requests)
        events = [
            ("message_start", {"message": {"id": f"qa-{turn}", "type": "message", "role": "assistant",
             "model": request["model"], "content": [], "stop_reason": None, "stop_sequence": None,
             "usage": {"input_tokens": 1, "output_tokens": 0}}}),
            ("content_block_start", {"index": 0, "content_block": {
                 "type": "tool_use", "id": f"toolu_qa_{turn}", "name": name, "input": {},
             }}),
            ("content_block_delta", {"index": 0, "delta": {
                 "type": "input_json_delta", "partial_json": json.dumps(arguments),
             }}),
            ("content_block_stop", {"index": 0}),
            ("message_delta", {"delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 4}}),
            ("message_stop", {}),
        ]
        return "".join(f"event: {kind}\ndata: {json.dumps(fields | {'type': kind})}\n\n"
                       for kind, fields in events).encode()


async def connect_fixture_tls(process, root, port):
    certificate = root / "home/.aleph/data/tls/cert.pem"
    async with asyncio.timeout(75):
        while process.returncode is None:
            try:
                context = ssl.create_default_context(cafile=str(certificate))
                return await websockets.connect(f"wss://{HOST}:{port}/ws", proxy=None, ssl=context)
            except (ConnectionRefusedError, FileNotFoundError):
                await asyncio.sleep(0.05)
    raise RuntimeError(f"Gateway exited with {process.returncode} before accepting TLS connections")


@asynccontextmanager
async def gateway(server, root, env, port, label, *, desktop_endpoint=None, abrupt=False, tls=False):
    with (root / f"{label}.log").open("wb") as log:
        args = [str(server), "--port", str(port)]
        if desktop_endpoint is not None:
            args.extend(["--desktop-ipc", str(desktop_endpoint)])
        process = await asyncio.create_subprocess_exec(
            *args, "start", cwd=root, env=env, stdout=log, stderr=log,
        )
        try:
            connection = await connect_fixture_tls(process, root, port) if tls else await connect(process, port)
            async with connection as socket:
                rpc = Gateway(socket)
                ticket = await asyncio.to_thread(pairing_ticket, server, root, env)
                await rpc.result("connect", {
                    "client_type": "cli", "bootstrap_ticket": ticket,
                    "device_id": f"qa-loop-{uuid.uuid4()}", "device_name": "Loop QA",
                })
                yield rpc
                if not abrupt:
                    await rpc.result("daemon.shutdown")
            if abrupt:
                process.kill()
                assert await asyncio.wait_for(process.wait(), timeout=20) == -9
            else:
                assert await asyncio.wait_for(process.wait(), timeout=20) == 0
        finally:
            if process.returncode is None:
                process.kill()
                await process.wait()


async def wait_until(read, condition, label, timeout=25):
    deadline = time.monotonic() + timeout
    while True:
        value = await read()
        if condition(value):
            return value
        if time.monotonic() >= deadline:
            raise AssertionError(f"{label}: {value!r}")
        await asyncio.sleep(0.2)


@asynccontextmanager
async def desktop_peer(endpoint, *, terminals=None):
    reader, writer = await asyncio.open_unix_connection(endpoint)
    session_updates = set()

    async def call(method, params, *, expected_error=None):
        request_id = str(uuid.uuid4())
        body = json.dumps({"jsonrpc": "2.0", "id": request_id, "method": method, "params": params}).encode()
        writer.write(len(body).to_bytes(4, "big") + body)
        await writer.drain()
        async with asyncio.timeout(10):
            while True:
                size = int.from_bytes(await reader.readexactly(4), "big")
                assert 0 < size <= 8 * 1024 * 1024, size
                reply = json.loads(await reader.readexactly(size))
                assert reply.get("jsonrpc") == "2.0", (method, reply)
                if "method" in reply:
                    assert "id" not in reply, (method, reply)
                    if terminals is not None and reply["method"] in ("stream.run_complete", "stream.run_error"):
                        terminals[reply["params"]["run_id"]] = reply
                    if reply["method"] == "stream.session_updated":
                        session_updates.add(reply["params"]["session_key"])
                    continue
                if expected_error is not None:
                    if (reply.get("id") != request_id or "result" in reply
                            or reply.get("error", {}).get("code") != expected_error):
                        raise AssertionError((method, "unexpected IPC result"))
                    return reply["error"]
                assert reply.get("id") == request_id and "result" in reply and "error" not in reply, (method, reply)
                return reply["result"]

    try:
        hello = await call("system.hello", {
            "protocol": {"major": 1, "minor": 0},
            "client": {"name": "loop-qa", "version": "1", "platform": "desktop", "ui_runtime": "test"},
            "features": ["live_events"],
        })
        assert "live_events" in hello["features"], hello
        yield call, session_updates
    finally:
        writer.close()
        await writer.wait_closed()


async def scenario(server, root, *, extended=False):
    model = WakeupModel()
    with tempfile.TemporaryDirectory(prefix="aleph-wakeup-socket-") as socket_dir:
        endpoint = Path(socket_dir) / "panel.sock" if extended else None
        return await gateway_scenario(server, root, model, extended=extended, endpoint=endpoint)


async def gateway_scenario(server, root, model, *, extended, endpoint):
    async with await asyncio.start_server(model.handle, HOST, 0) as model_server:
        port = socket_port()
        config, env = configure(root, port, model_server.sockets[0].getsockname()[1])
        config.write_text(
            config.read_text().replace("[cron]\nenabled = false", "[cron]\nenabled = true\ncheck_interval_secs = 1")
            .replace("[memory]\nenabled = true", "[memory]\nenabled = false")
            .replace("timeout_seconds = 5\n", "timeout_seconds = 20\n", 1)
            .replace("[skills]\nenabled = false\n", "")
            + '\n[policies.tool_permissions.overrides]\nbash = "allow"\nsubagent = "allow"\n',
            encoding="utf-8",
        )

        async with (
            gateway(server, root, env, port, "gateway-first", desktop_endpoint=endpoint) as rpc,
            (desktop_peer(endpoint) if endpoint else nullcontext()) as desktop,
        ):
            identity = await rpc.result("users.me")
            seeded = await rpc.result("chat.send", {"message": "QA original context", "channel": "gui:loop-qa"})
            session = seeded["session_key"]

            async def chat(message):
                return await rpc.result("chat.send", {"message": message, "session_key": session})

            async def row():
                return (await rpc.result("loop.wakeup.manage", {"action": "status", "session": session}))["row"]

            await wait_until(read_model(model), lambda requests: any(
                "QA original context" in json.dumps(messages) for messages in requests
            ), "Original context never reached the provider")
            await chat("/loop 2s QA fixed wake")
            first = await wait_until(row, lambda current: current and current["iterations_used"] >= 1,
                                     "The fixed wake never acquired an actual run slot")
            await wait_until(read_model(model), lambda requests: any(
                "QA original context" in json.dumps(messages) and "QA fixed wake" in json.dumps(messages)
                for messages in requests
            ), "No real provider turn inherited the original conversation")
            present = await rpc.result("loop.list")
            assert any(item["key"] == first["key"] for item in present["rows"]), present

            principal = await rpc.result("users.create", {"display_name": "Wakeup QA Member", "role": "member"})
            ticket = await rpc.result("gateway.ticket.create", {"user_id": principal["user"]["user_id"]})
            async with websockets.connect(f"ws://{HOST}:{port}/ws", proxy=None) as socket:
                member = Gateway(socket)
                await member.result("connect", {"client_type": "panel", "bootstrap_ticket": ticket["ticket"],
                                                "device_id": "qa-loop-member", "device_name": "Loop QA"})
                visible = await member.result("loop.list")
                assert all(item["key"] != first["key"] for item in visible["rows"]), visible
                denied = await member.call("loop.wakeup.manage", {"action": "stop", "session": session})
                assert "error" in denied, denied

            if desktop is None:
                await rpc.result("loop.wakeup.manage", {"action": "pause", "session": session})
            else:
                call_desktop, session_updates = desktop
                # Reuse the connection that received live events during the initial chat and wake.
                params = {"action": "pause", "session": session, "idempotency_key": str(uuid.uuid4())}
                paused = await call_desktop("loop.wakeup.manage", params)
                assert paused["success"] and paused["row"]["key"] == first["key"], paused
                assert await call_desktop("loop.wakeup.manage", params) == paused
                assert session in session_updates, session_updates
            paused = await wait_until(row, lambda current: current["status"] == "paused" and not current["cleanup_pending"],
                                      "The fixed loop never finished pausing")
            await chat('/cron manage create --name "QA independent Cron" --prompt "QA cron tick" '
                       '--schedule \'{"type":"every","every_ms":3600000}\'')
            cron_list = lambda: rpc.result("cron.list")
            cron = await wait_until(cron_list, lambda result: any(
                job["name"] == "QA independent Cron" for job in result["jobs"]
            ), "Slash-created job never reached the Cron RPC projection")
            job = next(item for item in cron["jobs"] if item["name"] == "QA independent Cron")
            job_id = job["id"]
            await chat(f"/cron manage run {job_id}")

            async def history():
                return (await rpc.result("cron.runs", {"job_id": job_id}))["runs"]

            runs = await wait_until(history, lambda entries: any(entry.get("ended_at") for entry in entries),
                                    "Manually triggered Cron job never reached history")
            await wait_until(read_model(model), lambda requests: any(
                "QA cron tick" in json.dumps(messages) and "QA original context" not in json.dumps(messages)
                for messages in requests
            ), "Cron did not use an independent conversation")
            receipt = {"session": session, "creator": identity["user"]["user_id"], "loop_key": first["key"],
                       "cron_job": job_id, "cron_runs": runs, "iterations_after_pause": paused["iterations_used"]}

        async with gateway(server, root, env, port, "gateway-restarted") as rpc:
            async def recovered():
                return (await rpc.result("loop.wakeup.manage", {"action": "status", "session": session}))["row"]

            restored = await recovered()
            assert restored["key"] == first["key"] and restored["status"] == "paused", restored
            assert restored["iterations_used"] == paused["iterations_used"], restored
            await rpc.result("loop.wakeup.manage", {"action": "resume", "session": session})
            resumed = await wait_until(recovered, lambda current: current["iterations_used"] > restored["iterations_used"],
                                       "The persisted loop did not fire after resume")
            await rpc.result("loop.wakeup.manage", {"action": "stop", "session": session})
            await wait_until(recovered, lambda current: current["status"] == "stopped" and not current["cleanup_pending"],
                             "The loop never settled after stop")
            receipt["iterations_after_resume"] = resumed["iterations_used"]

            team_id = (await rpc.result("teams.create", {"name": "Wakeup QA", "leader_id": "main"}))["team_id"]
            task = (await rpc.result("teams.create_task", {"team_id": team_id, "subject": "QA settlement"}))["task"]
            await rpc.result("loop.wakeup.manage", {
                "action": "start", "session": session, "prompt": "QA task wake",
                "max_iterations": 1,
                "trigger": {"kind": "event", "source": "task_settlement", "id": task["id"]},
            })
            watching = await recovered()
            assert watching["iterations_used"] == 0 and watching["key"] != first["key"], watching
            await rpc.result("teams.update_task", {"task_id": task["id"], "status": "completed", "result": "done"})
            task_wake = await wait_until(recovered, lambda current: current["iterations_used"] == 1 and not current["cleanup_pending"],
                                         "A committed task did not yield exactly one settled wakeup")
            await wait_until(read_model(model), lambda requests: any(
                "QA original context" in json.dumps(messages) and "QA task wake" in json.dumps(messages)
                for messages in requests
            ), "Task settlement did not reach the original conversation")
            await rpc.result("loop.wakeup.manage", {
                "action": "start", "session": session, "prompt": "QA terminal snapshot must not wake",
                "trigger": {"kind": "event", "source": "task_settlement", "id": task["id"]},
            })
            await asyncio.sleep(2.0)
            terminal_snapshot = await recovered()
            assert terminal_snapshot["iterations_used"] == 0 and not terminal_snapshot["cleanup_pending"], terminal_snapshot
            await rpc.result("loop.wakeup.manage", {"action": "stop", "session": session})
            receipt["task_wake"] = task_wake["key"]
            receipt["terminal_task_snapshot"] = terminal_snapshot["observed_status"]

            await rpc.result("loop.wakeup.manage", {
                "action": "start", "session": session, "prompt": "QA workflow wake",
                "trigger": {"kind": "workflow", "team_id": team_id, "selection": {
                    "mode": "stages", "objective": "QA single objective", "stages": [
                        {"agent": "main", "prompt": "QA first workflow stage"},
                        {"agent": "main", "prompt": "QA second workflow stage"},
                    ],
                }},
            })
            ordered = await recovered()

            async def workflow_tasks():
                result = await rpc.result("teams.list_tasks", {"team_id": team_id})
                return [entry for entry in result["tasks"] if entry["id"] != task["id"]]

            stages = await wait_until(workflow_tasks, lambda tasks: len(tasks) == 2,
                                      "Ordered workflow tasks were not materialized together")
            lead, tail = sorted(stages, key=lambda entry: len(entry["dependencies"]))
            assert lead["dependencies"] == [] and tail["dependencies"] == [lead["id"]], stages
            await wait_until(recovered, lambda current: current["iterations_used"] == 1 and not current["cleanup_pending"],
                             "Ordered workflow did not settle and wake its conversation", timeout=60)
            await wait_until(read_model(model), lambda requests: any(
                "QA original context" in json.dumps(messages) and "QA workflow wake" in json.dumps(messages)
                for messages in requests
            ), "Workflow settlement did not reach the original conversation")
            await rpc.result("loop.wakeup.manage", {"action": "stop", "session": session})
            receipt["workflow_wake"] = ordered["key"]
            receipt["ordered_tasks"] = [lead["id"], tail["id"]]

            for source_prompt, settled, iterations in (
                ("QA launch quiet command", "succeeded", 2),
                ("QA launch failing command", "failed", 1),
            ):
                await rpc.result("chat.send", {"message": source_prompt, "session_key": session})
                monitored = await wait_until(recovered, lambda row: (
                    row.get("observed_status") == settled and row["iterations_used"] == iterations
                    and not row["cleanup_pending"]
                ), f"Monitored command did not reach {settled} with {iterations} wake(s)")
                await wait_until(read_model(model), lambda requests: any(
                    f"{source_prompt} wake" in json.dumps(messages) for messages in requests
                ), "Managed process wake did not reach the model")
                await rpc.result("loop.wakeup.manage", {"action": "stop", "session": session})
                receipt[f"process_{settled}"] = monitored["key"]

            batch_tasks = ["QA native batch alpha", "QA native batch beta"]
            await rpc.result("loop.wakeup.manage", {
                "action": "start", "session": session, "prompt": "QA aggregated batch wake",
                "max_iterations": 1,
                "trigger": {"kind": "batch", "items": [{"task": task} for task in batch_tasks]},
            })
            batch = await wait_until(recovered, lambda row: row["iterations_used"] == 1 and not row["cleanup_pending"],
                                     "Native batch did not converge to one wakeup", timeout=60)
            await wait_until(read_model(model), lambda requests: all(any(
                task in json.dumps(messages) for messages in requests
            ) for task in batch_tasks) and any(
                "QA aggregated batch wake" in json.dumps(messages) for messages in requests
            ), "Native children or the aggregated parent wake did not reach the provider")
            receipt["batch_wake"] = batch["key"]
            if extended:
                await extended_scenario(rpc, model, root, session, team_id, recovered, receipt)
        if extended:
            receipt["interrupted_budget_wake"] = await interrupted_wake(server, root, env, port, model, session)
            receipt["withdrawn_task_source"] = await withdrawn_task_source(
                server, env, port, root, team_id, model,
            )
    return receipt


async def withdrawn_task_source(server, env, port, root, team_id, model):
    diagnostic = "capability_projection_diagnostics"
    diagnostic_env = dict(env, ALEPH_CAPABILITY_DIAGNOSTICS="1", ALEPH_GATEWAY_TOOLS_ALLOW=diagnostic)
    prompt = "QA revoked task source must never wake"

    async def read_row(rpc):
        return (await rpc.result("loop.wakeup.manage", {"action": "status", "session": session}))["row"]

    async with gateway(server, root, diagnostic_env, port, "gateway-revoke-task-source") as rpc:
        seed = await rpc.result("chat.send", {
            "message": "QA revocable subscription session", "channel": "gui:loop-source-withdrawal",
        })
        session = seed["session_key"]
        await wait_until(read_model(model), lambda requests: any(
            "QA revocable subscription session" in json.dumps(messages) for messages in requests
        ), "Task-source fixture session did not reach the model")
        task = (await rpc.result("teams.create_task", {"team_id": team_id, "subject": "QA revocable subscription"}))["task"]
        started = await rpc.result("loop.wakeup.manage", {
            "action": "start", "session": session, "prompt": prompt,
            "trigger": {"kind": "event", "source": "task_settlement", "id": task["id"]},
        })
        assert started["success"] and started["row"]["observed_status"] == "pending", started
        revoked = await rpc.result("tools.invoke", {
            "tool_name": diagnostic,
            "arguments": {"operation": "revoke_tool", "tool_name": "session_wakeup_task_settlement"},
        })
        assert revoked["ok"], revoked
        await rpc.result("teams.update_task", {"task_id": task["id"], "status": "completed", "result": "done"})
        closed = await wait_until(lambda: read_row(rpc), lambda row: row["observed_status"] == "source_withdrawn",
                                  "Revoked task subscription accepted a producer update")
        assert closed["iterations_used"] == 0 and not closed["cleanup_pending"], closed

    async with gateway(server, root, env, port, "gateway-recheck-withdrawn-task-source") as rpc:
        await asyncio.sleep(2.5)
        reloaded = await read_row(rpc)
        assert reloaded["key"] == closed["key"] and reloaded["observed_status"] == "source_withdrawn", reloaded
        assert reloaded["iterations_used"] == 0 and not reloaded["cleanup_pending"], reloaded
        assert all(prompt not in json.dumps(messages) for messages in model.requests), reloaded
        return reloaded["key"]


async def interrupted_wake(server, root, env, port, model, session):
    try:
        async with gateway(server, root, env, port, "gateway-interrupted", abrupt=True) as rpc:
            result = await rpc.result("loop.wakeup.manage", {
                "action": "start", "session": session, "prompt": "QA interrupt admitted wake",
                "trigger": {"kind": "adaptive"}, "next_wake": "2s", "token_budget": 500,
            })
            assert result["success"], result
            key = result["row"]["key"]
            await asyncio.wait_for(model.admitted_wake_entered.wait(), timeout=20)
            pending = (await rpc.result("loop.wakeup.manage", {"action": "status", "session": session}))["row"]
            assert pending["iterations_used"] == 1 and pending["cleanup_pending"], pending
    finally:
        model.release_admitted_wake.set()

    async with gateway(server, root, env, port, "gateway-recovered-interruption") as rpc:
        async def read_row():
            return (await rpc.result("loop.wakeup.manage", {"action": "status", "session": session}))["row"]

        settled = await wait_until(read_row, lambda row: row["status"] == "paused" and not row["cleanup_pending"],
                                   "Interrupted wake did not settle on restart")
        assert settled["key"] == key and settled["iterations_used"] == 1, settled
        assert "token usage is uncertain" in settled["stop_reason"], settled
        refused = await rpc.result("loop.wakeup.manage", {"action": "resume", "session": session})
        assert not refused["success"], refused
        await asyncio.sleep(3)
        after = await read_row()
        assert after["status"] == "paused" and after["iterations_used"] == 1, after
        return after


async def extended_scenario(rpc, model, root, session, team_id, row, receipt):
    async def manage(action, **fields):
        result = await rpc.result("loop.wakeup.manage", {"action": action, "session": session, **fields})
        assert result["success"], result
        return result["row"]

    await wait_until(row, lambda current: current["status"] == "stopped"
                     and not current["cleanup_pending"], "Batch did not stop after its one wake")
    task = (await rpc.result("teams.create_task", {"team_id": team_id, "subject": "QA retained settlement"}))["task"]
    watched = await manage("start", prompt="QA reopened task wake", max_iterations=1,
                           trigger={"kind": "event", "source": "task_settlement", "id": task["id"]})
    database, = root.rglob("coord.db")
    with sqlite3.connect(database) as store:
        store.execute("UPDATE coord_tasks SET status = 'completed' WHERE id = ?", (task["id"],))
        store.execute("UPDATE coord_tasks SET status = 'pending' WHERE id = ?", (task["id"],))
    wake = await wait_until(row, lambda current: current["status"] == "stopped" and current["iterations_used"] == 1,
                            "A committed terminal transition was lost after the task reopened")
    assert wake["key"] == watched["key"] and wake["observed_status"] == "completed", wake
    receipt["retained_task_wake"] = wake["key"]

    # The fixture reports five tokens per response. The pacing tool adds one
    # response to the first wake, so the second wake exceeds the 14-token cap.
    await manage("start", prompt="QA adaptive budget wake", trigger={"kind": "adaptive"},
                 next_wake="2s", token_budget=14)
    first = await wait_until(row, lambda current: (
        model.adaptive_updated and current["iterations_used"] == 1 and not current["cleanup_pending"]
        and current.get("next_wake_ms") is not None
    ), "The admitted wake did not schedule its model-selected delay")
    assert 0 < first["next_wake_ms"] - int(time.time() * 1000) < 6500, first
    for message in ("QA unrelated usage A", "QA unrelated usage B"):
        await rpc.result("chat.send", {"message": message, "session_key": session})
        await wait_until(read_model(model), lambda requests: any(
            message in json.dumps(messages) for messages in requests
        ), f"Manual input did not reach the model ({message})")
    spent = await wait_until(row, lambda current: current["status"] == "stopped" and not current["cleanup_pending"],
                             "Measured wake usage did not stop the token-bounded loop")
    assert spent["iterations_used"] == 2 and "token budget" in spent["stop_reason"], spent
    with sqlite3.connect(root / "home/.aleph/data/loops.db") as store:
        (saved,), = store.execute("SELECT state_json FROM session_loops WHERE session_id = ?", (session,))
    assert json.loads(saved)["settled_tokens"] == 15, saved
    receipt["adaptive_budget"] = spent

    await manage("start", prompt="QA coalesced clock wake", max_iterations=1,
                 trigger={"kind": "fixed", "interval_ms": 2000})
    try:
        await rpc.result("chat.send", {"message": "QA hold the manual turn", "session_key": session})
        await asyncio.wait_for(model.held_turn_entered.wait(), timeout=10)
        await asyncio.sleep(5)
        held = await row()
        assert held["iterations_used"] == 0 and held["status"] == "active", held
    finally:
        model.release_held_turn.set()
    coalesced = await wait_until(row, lambda current: current["status"] == "stopped"
                                 and not current["cleanup_pending"],
                                 "The pending clock wake did not run after the manual turn released its slot")
    assert coalesced["iterations_used"] == 1, coalesced
    receipt["busy_coalesced_wake"] = coalesced["key"]


def read_model(model):
    async def read():
        return model.requests

    return read


async def browser_scenario(server, root, panel_dir, node_modules):
    model = WakeupModel()
    async with await asyncio.start_server(model.handle, HOST, 0) as model_server:
        port = socket_port()
        config, env = configure(root, port, model_server.sockets[0].getsockname()[1])
        config.write_text(config.read_text().replace(
            f"port = {port}\n", f"port = {port}\npanel_web_dir = {json.dumps(str(panel_dir))}\n"
            '[gateway.tls]\nenabled = true\n', 1,
        ).replace("[memory]\nenabled = true", "[memory]\nenabled = false")
            .replace("[skills]\nenabled = false\n", ""), encoding="utf-8")
        async with gateway(server, root, env, port, "gateway-panel", tls=True) as rpc:
            seed = await rpc.result("chat.send", {"message": "QA browser seed", "channel": "gui:loop-browser"})
            await wait_until(read_model(model), lambda requests: any(
                "QA browser seed" in json.dumps(messages) for messages in requests
            ), "Panel fixture session did not reach the model")
            session = seed["session_key"]
            owner = (await rpc.result("users.me"))["user"]["user_id"]
            ticket = (await rpc.result("gateway.ticket.create", {"user_id": owner}))["ticket"]
            browser_env = dict(os.environ, NODE_PATH=str(node_modules))
            script = Path(__file__).with_name("session_wakeups_web.cjs")
            browser = await asyncio.create_subprocess_exec(
                "node", str(script), f"https://{HOST}:{port}", session, str(root),
                stdin=asyncio.subprocess.PIPE, env=browser_env,
            )
            try:
                await asyncio.wait_for(browser.communicate(ticket.encode()), timeout=90)
            finally:
                if browser.returncode is None:
                    browser.kill()
                    await browser.wait()
            assert browser.returncode == 0, f"Packaged Panel journey failed ({browser.returncode})"
            result = await rpc.result("loop.wakeup.manage", {"action": "status", "session": session})
            assert result["row"]["status"] == "stopped", result
            assert result["row"]["prompt"] == "QA browser-edited wakeup", result
            return {"panel_wakeup": result["row"]["key"], "status": "stopped",
                    "prompt": result["row"]["prompt"]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--extended", action="store_true")
    mode.add_argument("--panel-dir", type=Path, help="Run Chromium against this packaged Panel instead")
    parser.add_argument("--node-modules", type=Path, help="Directory containing Playwright for --panel-dir")
    args = parser.parse_args()
    if args.panel_dir and not args.node_modules:
        parser.error("--panel-dir requires --node-modules")
    evidence = args.out.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="aleph-wakeups-qa-", dir=evidence))
    print(f"Isolated wakeup evidence: {root}", flush=True)
    if args.panel_dir:
        receipt = asyncio.run(browser_scenario(
            args.server.resolve(), root, args.panel_dir.resolve(), args.node_modules.resolve(),
        ))
        message = "PASS packaged Web Panel create, edit, refresh, pause, resume, and stop over V1"
    else:
        receipt = asyncio.run(scenario(args.server.resolve(), root, extended=args.extended))
        message = "PASS real Gateway slash, same-session wake, scope, Cron and restart"
    (root / "report.json").write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
    print(message)


if __name__ == "__main__":
    main()
