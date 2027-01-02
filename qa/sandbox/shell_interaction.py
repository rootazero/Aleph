"""Capture a controlled Shell baseline through a local Gateway and bundled Sandbox provider."""

import argparse
import asyncio
from contextlib import AsyncExitStack, asynccontextmanager, contextmanager
from dataclasses import dataclass
from functools import partial
import json
import math
import os
from pathlib import Path
import platform
import subprocess
import sys
import tempfile
import time

from gateway_execution import bash_tool_use
from gateway_startup import Gateway, HOST, Model, configure_shell as configure, connect, socket_port
from release_lifecycle import installed_provider, sha256
from shell_security_native import percentile


JOB_TIMEOUT_S = 20
TURN_TIMEOUT_S = 35
RETRY_INTERVAL_S = 0.025
READ_ATTEMPTS = 40
LOADS = {"short": 1, "staged": 32, "cancel": 0}
OUTPUT_LOADS = ("short", "staged")
METRICS = {
    "launch_ack_ms": "launch tool sent to receipt of the reserved job ID",
    "first_output_ms": "launch tool sent to receipt of the first output in a live cursor read",
    "completion_ms": "launch tool sent to receipt of validated terminal output from wait",
    "incremental_read_ms": "cursor read tool sent to receipt of its second output after job exit",
}
MEASUREMENTS = (*METRICS, "first_read_attempts")


class MeasurementError(RuntimeError):
    pass


def metrics_for(name):
    return ("cancel_to_cleanup_ms",) if name == "cancel" else MEASUREMENTS


def build_evidence(server):
    provider = installed_provider(server)
    manifest = provider.parent / "manifest.json"
    digest = sha256(provider)
    if json.loads(manifest.read_bytes()).get("sha256") != digest:
        raise MeasurementError("provider_mismatch")
    return {"server_sha256": sha256(server), "provider_sha256": digest,
            "provider_manifest_sha256": sha256(manifest)}


@dataclass(frozen=True)
class Workload:
    name: str
    token: str
    shell: str
    whole_output: bool = False
    retry_interval_s: float = RETRY_INTERVAL_S

    @property
    def prompt(self):
        return f"Run the local Shell measurement {self.token}"

    @property
    def release_file(self):
        return f"{self.token}.release"

    @property
    def first(self):
        return "shell qa first output\n"

    @property
    def second(self):
        return "".join(f"shell qa second row {index:02d}\n" for index in range(LOADS[self.name]))

    def commands(self):
        first = self.first.strip()
        if self.name == "cancel":
            sleep = "Start-Sleep -Seconds 30" if self.shell == "powershell" else "sleep 30"
            output = "Write-Output" if self.shell == "powershell" else "echo"
            return f"{output} '{first}'; {sleep}", None
        rows = [f"'{line}'" for line in self.second.splitlines()]
        if self.shell == "powershell":
            arguments = ", ".join(rows)
            start = (f"Write-Output '{first}'; "
                     f"while (-not (Test-Path -LiteralPath '{self.release_file}')) "
                     "{ Start-Sleep -Milliseconds 20 }; "
                     f"Write-Output {arguments}")
            release = f"New-Item -ItemType File -Path '{self.release_file}' | Out-Null"
        else:
            arguments = " ".join(rows)
            start = (f"printf '%s\\n' '{first}'; "
                     f"while [ ! -f '{self.release_file}' ]; do sleep 0.02; done; "
                     f"printf '%s\\n' {arguments}")
            release = f": > '{self.release_file}'"
        return start, release


@dataclass(frozen=True)
class ToolReceipt:
    output: dict
    sent_ns: int
    received_ns: int

    @property
    def elapsed_ms(self):
        return milliseconds(self.sent_ns, self.received_ns)


def milliseconds(start, end):
    return (end - start) / 1_000_000


def tool_stdout(receipt, stage):
    output = receipt.output
    if (not isinstance(output, dict) or output.get("success") is not True
            or output.get("exit_code") != 0 or not isinstance(output.get("stdout"), str)
            or output.get("stderr") != "" or output.get("truncated")
            or output.get("stdout_truncated_bytes") or output.get("stderr_truncated_bytes")):
        raise MeasurementError(f"{stage}_tool")
    return output["stdout"].replace("\r\n", "\n")


def tool_object(receipt, stage):
    try:
        value = json.loads(tool_stdout(receipt, stage))
    except ValueError:
        raise MeasurementError(f"{stage}_shape") from None
    if not isinstance(value, dict):
        raise MeasurementError(f"{stage}_shape")
    return value


def read_result(receipt, stage, process_id, *, allow_pending=False):
    result = tool_object(receipt, stage)
    cursor = result.get("next_cursor")
    if result.get("process_id") != process_id or not isinstance(cursor, str) or not cursor:
        raise MeasurementError(f"{stage}_cursor")
    for name in ("stdout", "stderr"):
        stream = result.get(name)
        if (not isinstance(stream, dict) or "lost" not in stream or stream["lost"] is not None
                or stream.get("withheld") != [] or type(stream.get("pending")) is not bool
                or (stream["pending"] and (not allow_pending or stream.get("text") != ""))
                or not isinstance(stream.get("text"), str)):
            raise MeasurementError(f"{stage}_stream")
    if result["stderr"]["text"]:
        raise MeasurementError(f"{stage}_stderr")
    # An incomplete line is not a published byte. Wait for stderr before advancing the job.
    if result["stderr"]["pending"]:
        if result["stdout"]["text"]:
            raise MeasurementError(f"{stage}_stream")
        return result.get("status"), cursor, "", False
    return result.get("status"), cursor, result["stdout"]["text"].replace("\r\n", "\n"), result["stdout"]["pending"]


def measure_job(workload, *, read_ms=None):
    start, release = workload.commands()
    launch = yield {"cmd": start, "background": True, "timeout": JOB_TIMEOUT_S}, False
    reservation = tool_object(launch, "launch_ack")
    process_id = reservation.get("process_id")
    if type(process_id) is not int or process_id <= 0 or reservation.get("status") != "starting":
        raise MeasurementError("launch_ack_process")

    read = {"process_action": "read", "process_id": process_id}
    for attempt in range(1, READ_ATTEMPTS + 1):
        request = read.copy()
        if read_ms is not None:
            request["yield_ms"] = read_ms
        first = yield request, attempt > 1
        status, cursor, output, pending = read_result(first, "first_read", process_id, allow_pending=True)
        if status not in ("starting", "running"):
            raise MeasurementError("first_output_missing")
        if workload.whole_output:
            if output:
                raise MeasurementError("premature_output")
            if pending:
                break
        elif output == workload.first and cursor != read.get("cursor"):
            break
        if output:
            raise MeasurementError("first_output_mismatch")
        read["cursor"] = cursor
    else:
        raise MeasurementError("first_output_timeout")

    if workload.name == "cancel":
        cancel = yield {"process_action": "kill", "process_id": process_id}, False
        ack = tool_object(cancel, "cancel")
        if ack.get("process_id") != process_id or ack.get("status") not in ("stopping", "killed"):
            raise MeasurementError("cancel_ack")
        terminal = yield {"process_action": "wait", "process_id": process_id, "timeout": JOB_TIMEOUT_S}, False
        cleanup = tool_object(terminal, "cleanup")
        if cleanup.get("process_id") != process_id or cleanup.get("status") != "killed":
            raise MeasurementError("cleanup_unconfirmed")
        # Verify previously published output outside the cleanup timing window.
        reread = yield {"process_action": "read", "process_id": process_id}, False
        status, _, output, _ = read_result(reread, "cancel_readback", process_id)
        if status != "killed" or output != workload.first:
            raise MeasurementError("cancel_output_not_retained")
        return {"cancel_to_cleanup_ms": milliseconds(cancel.sent_ns, terminal.received_ns)}

    released = yield {"cmd": release, "timeout": JOB_TIMEOUT_S}, False
    tool_stdout(released, "release")
    terminal = yield {"process_action": "wait", "process_id": process_id, "timeout": JOB_TIMEOUT_S}, False
    if tool_stdout(terminal, "wait") != workload.first + workload.second:
        raise MeasurementError("terminal_output_mismatch")
    continuation = yield read | {"cursor": cursor}, False
    status, next_cursor, output, _ = read_result(continuation, "incremental_read", process_id)
    expected = workload.first + workload.second if workload.whole_output else workload.second
    if status != "done" or cursor == next_cursor or output != expected:
        raise MeasurementError("incremental_output_mismatch")
    return {
        "launch_ack_ms": launch.elapsed_ms,
        "first_output_ms": milliseconds(launch.sent_ns, (terminal if workload.whole_output else first).received_ns),
        "completion_ms": milliseconds(launch.sent_ns, terminal.received_ns),
        "incremental_read_ms": continuation.elapsed_ms,
        "first_read_attempts": attempt,
    }


class BaselineModel(Model):
    def arm(self, workload, job=measure_job):
        self.workload = workload
        self.job = job(workload)
        self.done = asyncio.get_running_loop().create_future()
        self.pending = None
        self.sequence = 0
        self.deferrals = 0
        return self.done

    async def respond_model(self, writer, request, text):
        self.respond(writer, await self.reply(request, text), "text/event-stream")

    async def reply(self, request, text):
        received_ns = time.monotonic_ns()
        if not hasattr(self, "done") or self.done.done():
            return self.sse(request, text)
        blocks = [block for message in request["messages"] if message.get("role") == "user"
                  for block in (message["content"] if isinstance(message["content"], list)
                                else [{"type": "text", "text": message["content"]}])]
        try:
            if self.pending is None:
                if not any(block.get("type") == "text" and block.get("text") == self.workload.prompt
                           for block in blocks):
                    return self.sse(request, text)
                if not any(tool["name"] == "bash" for tool in request.get("tools", [])):
                    raise MeasurementError("bash_unavailable")
                arguments, retry = next(self.job)
            else:
                tool_id, sent_ns, previous = self.pending
                block = next((block for block in blocks if block.get("type") == "tool_result"
                              and block.get("tool_use_id") == tool_id), None)
                if block is None:
                    return self.sse(request, text)
                output = None
                if not block.get("is_error") and isinstance(block.get("content"), str):
                    try:
                        output = json.loads(block["content"])
                    except ValueError:
                        pass
                if (isinstance(output, dict) and output.get("deferred") is True
                        and output.get("tool") == "bash" and previous.get("process_action") in ("read", "wait")):
                    self.deferrals += 1
                    if self.deferrals > 3:
                        raise MeasurementError("too_many_deferrals")
                    arguments, retry = previous, True
                else:
                    arguments, retry = self.job.send(ToolReceipt(output, sent_ns, received_ns))
        except StopIteration as complete:
            self.done.set_result(complete.value)
            return self.sse(request, "Shell QA measurement complete")
        except MeasurementError as error:
            self.done.set_exception(error)
            return self.sse(request, "Shell QA measurement failed")
        self.sequence += 1
        tool_id = f"toolu_{self.workload.token}_{self.sequence}"
        if retry:
            await asyncio.sleep(self.workload.retry_interval_s)
        self.pending = tool_id, time.monotonic_ns(), arguments
        return bash_tool_use(request, tool_id, arguments)


def distribution(values):
    return {"count": len(values), "p50": percentile(values, 0.50) if values else None,
            "p95": percentile(values, 0.95) if values else None}


def gateway_memory(pid):
    # Only the Gateway process. A current RSS snapshot is not a high-water mark.
    try:
        if os.name == "nt":
            value = subprocess.check_output([
                "powershell.exe", "-NoProfile", "-NonInteractive", "-Command",
                f"(Get-Process -Id {pid} -ErrorAction Stop).PeakWorkingSet64"], text=True, timeout=10)
            return {"gateway_peak_rss_bytes": int(value)}
        if sys.platform == "linux":
            for line in Path(f"/proc/{pid}/status").read_text().splitlines():
                if line.startswith("VmHWM:"):
                    return {"gateway_peak_rss_bytes": int(line.split()[1]) * 1024}
        value = subprocess.check_output(["ps", "-o", "rss=", "-p", str(pid)], text=True, timeout=5)
        return {"gateway_peak_rss_bytes": None, "gateway_final_rss_bytes": int(value) * 1024}
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        return {"gateway_peak_rss_bytes": None, "memory_error": type(error).__name__}


@asynccontextmanager
async def running_gateway(server, root, streaming, evidence):
    model = BaselineModel()
    async with await asyncio.start_server(model.handle, HOST, 0) as fixture:
        port = socket_port()
        config, env = configure(root, port, fixture.sockets[0].getsockname()[1])
        with config.open("a", encoding="utf-8") as file:
            file.write(f"\n[sandbox]\nenabled = true\n\n[execution]\nmax_iterations = {READ_ATTEMPTS + 6}\n")
            if streaming:
                file.write("\n[privacy]\npii_filtering = false\n")
        started = time.monotonic_ns()
        process = await asyncio.create_subprocess_exec(
            str(server), "--config", str(config), "--port", str(port), "start", cwd=root, env=env,
            stdout=asyncio.subprocess.DEVNULL, stderr=asyncio.subprocess.DEVNULL,
        )
        phase = "gateway_connect"
        try:
            async with await connect(process, port) as socket:
                rpc = Gateway(socket)
                await rpc.result("connect", {"client_type": "cli"})
                evidence["gateway_cold_ready_ms"] = milliseconds(started, time.monotonic_ns())
                phase = "chat_turn"
                try:
                    yield rpc, model
                finally:
                    evidence.update(await asyncio.to_thread(gateway_memory, process.pid))
                phase = "gateway_shutdown"
                await rpc.result("daemon.shutdown")
            if await asyncio.wait_for(process.wait(), 20) != 0:
                raise MeasurementError("gateway_shutdown_exit")
        except TimeoutError:
            raise MeasurementError(f"{phase}_timeout") from None
        finally:
            if process.returncode is None:
                try:
                    process.kill()
                except ProcessLookupError:
                    pass
                await process.wait()


def pair_sides(index, warmups):
    return ('base', 'candidate') if (index - warmups) % 2 == 0 else ('candidate', 'base')


def paired_order(count, warmups, streaming=False, *, loads=LOADS):
    shell = "powershell" if os.name == "nt" else "posix"
    order = []
    for index in range(warmups + count):
        sides = pair_sides(index, warmups)
        for name in loads:
            work = Workload(name, f"shell-qa-{index:04d}-{name}", shell, whole_output=not streaming)
            order.extend((side, work) for side in sides)
    return order


async def measure_turn(rpc, model, workload, warmups, evidence, loads=LOADS, *, job=measure_job):
    index = len(evidence["samples"])
    done = model.arm(workload, job)
    try:
        async with asyncio.timeout(TURN_TIMEOUT_S):
            sent = await rpc.result("chat.send", {"message": workload.prompt,
                                               "channel": f"gui:{workload.token}"})
            if not sent.get("run_id"):
                raise MeasurementError("missing_run_id")
            sample = await done
    finally:
        if not done.done():
            done.cancel()
        elif not done.cancelled():
            done.exception()
    evidence["samples"].append({"workload": workload.name, "trial": workload.token,
                                "deferrals": model.deferrals,
                                "warmup": index < warmups * len(loads),
                                "first_job_after_gateway_start": index == 0, **sample})


async def capture(server, root, workloads, warmups, evidence, *, loads=OUTPUT_LOADS, read_ms=None):
    async with running_gateway(server, root, not workloads[0].whole_output, evidence) as gateway:
        for workload in workloads:
            await measure_turn(*gateway, workload, warmups, evidence, loads,
                               job=partial(measure_job, read_ms=read_ms))


INPUT_KINDS = ('commit', 'tree', 'blob', 'tag', 'missing')


async def measure_inputs(gateways, count, warmups, evidence):
    for index in range(warmups + count):
        name = INPUT_KINDS[index % len(INPUT_KINDS)]
        for side in pair_sides(index, warmups):
            evidence['order'].append([side, index])
            elapsed = await gateways[side](name)
            evidence[side]['samples'].append({'trial': index, 'warmup': index < warmups,
                                              'object_type': name, 'input_ms': elapsed / 1_000_000})
    for side in gateways:
        item = evidence[side]
        item['input_ms'] = distribution([s['input_ms'] for s in item['samples'] if not s['warmup']])


@contextmanager
def fixture_directory(*, prefix):
    """Keep the first measurement error when a Windows child still holds the cwd."""
    directory = tempfile.TemporaryDirectory(prefix=prefix)
    try:
        yield directory.name
    except BaseException as failure:
        try:
            directory.cleanup()
        except OSError as cleanup:
            note = f"Fixture cleanup also failed ({type(cleanup).__name__})"
            failure.add_note(note)
            print(note, file=sys.stderr)
        raise
    else:
        directory.cleanup()


async def capture_pair(args, evidence):
    async with AsyncExitStack() as stack:
        gateways = {}
        for side in ("base", "candidate"):
            server = getattr(args, side).resolve(strict=True)
            item = evidence[side] = {"samples": [], **build_evidence(server)}
            root = Path(stack.enter_context(fixture_directory(prefix=f"aleph-shell-{side}-"))).resolve()
            if getattr(args, 'measure_input', False):
                from gateway_shell_interaction import input_gateway
                item.update(gateway_peak_rss_bytes=None, memory_error="input_gateway_pid_unavailable")
                gateway = input_gateway(server, root, item, legacy=side == "base")
            else:
                gateway = running_gateway(server, root, args.streaming, item)
            gateways[side] = await stack.enter_async_context(gateway)
        if getattr(args, 'measure_input', False):
            return await measure_inputs(gateways, args.count, args.warmups, evidence)
        for side, workload in paired_order(args.count, args.warmups, args.streaming):
            evidence["order"].append([side, workload.token])
            window = getattr(args, 'candidate_read_ms', None) if side == 'candidate' else None
            await measure_turn(*gateways[side], workload, args.warmups, evidence[side],
                               job=partial(measure_job, read_ms=window))
        for side in gateways:
            item = evidence[side]
            item["distributions"] = distributions(item["samples"])
            if any(dist["count"] != args.count for group in item["distributions"].values() for dist in group.values()):
                raise MeasurementError("incomplete_pair")


def matched_pairs(evidence):
    count, warmups = evidence["count"], evidence["warmups"]
    inputs = evidence["measure_input"]
    if inputs:
        order = [[side, i] for i in range(count + warmups) for side in pair_sides(i, warmups)]
    else:
        order = [[side, work.token] for side, work in paired_order(count, warmups)]
    if order != evidence["order"]:
        raise MeasurementError("incomplete_pair_order")
    groups = {name: None for name in (*LOADS, "git_input", "interactive_terminal")}
    loads = ("git_input",) if inputs else tuple(LOADS)
    summaries = {}
    for side in ("base", "candidate"):
        samples = evidence[side]["samples"]
        if len(samples) != (count + warmups) * len(loads):
            raise MeasurementError("incomplete_pair")
        for index, row in enumerate(samples):
            trial, pos = divmod(index, len(loads))
            name = loads[pos]
            expected = trial if inputs else f"shell-qa-{trial:04d}-{name}"
            if (row.get("trial") != expected or row.get("warmup") is not (trial < warmups)
                    or (inputs and row.get("object_type") != INPUT_KINDS[trial % len(INPUT_KINDS)])
                    or (not inputs and row.get("workload") != name)):
                raise MeasurementError("incomplete_pair_sample")
            for metric in (("input_ms",) if inputs else metrics_for(name)):
                value = row.get(metric)
                if type(value) not in (int, float) or not math.isfinite(value) or value < 0:
                    raise MeasurementError("incomplete_pair_metric")
        summaries[side] = ({"git_input": {"input_ms": distribution(
            [row["input_ms"] for row in samples if not row["warmup"]])}} if inputs else distributions(samples))
    if count < 30 or warmups != 5:
        # Preserve reduced smoke runs without reporting policy benchmark ratios.
        if evidence.get("pairs") is not None:
            raise MeasurementError("unsupported_sample_count")
        return None
    for name in loads:
        groups[name] = {}
        for metric, base in summaries["base"][name].items():
            candidate = summaries["candidate"][name][metric]
            groups[name][metric] = {
                f"{rank}_base_over_candidate": base[rank] / candidate[rank] if candidate[rank] else None
                for rank in ("p50", "p95")}
    if "pairs" in evidence and evidence["pairs"] != groups:
        raise MeasurementError("unsupported_or_mismatched_ratio")
    return groups


def compare(args):
    receipt = args.out / "compare.json"
    args.out.mkdir(parents=True, exist_ok=True)
    if receipt.exists():
        raise FileExistsError(receipt)
    result = {"status": "failed", "order": [], "streaming": args.streaming, "host": platform.platform(),
              "candidate_read_ms": getattr(args, 'candidate_read_ms', None),
              "count": args.count, "warmups": args.warmups, "runner_sha256": sha256(Path(__file__)),
              "measure_input": args.measure_input, "failure_count": 0,
              "timing": {"completion_ms": METRICS["completion_ms"],
                         "first_output_ms": METRICS["first_output_ms"] if args.streaming else METRICS["completion_ms"],
                         "cancel_to_cleanup_ms": "kill tool sent to wait receipt confirming killed for the same job",
                         "input_ms": "fixed Git input through validated reply including any one-shot approval RPC"}}
    try:
        asyncio.run(capture_pair(args, result))
        result["pairs"] = matched_pairs(result)
        result["status"] = "complete"
    except MeasurementError as error:
        result["failure"] = str(error)
    except Exception as error:
        result["failure"] = type(error).__name__
    if result["status"] == "failed":
        result["failure_count"] = 1  # Stop at the first failure, preserving partial samples.
    write_evidence(receipt, result)
    print(receipt)
    return 0 if result["status"] == "complete" else 1


def distributions(samples, loads=LOADS):
    return {
        name: {metric: distribution([row[metric] for row in samples
                                    if row["workload"] == name and not row["warmup"]])
               for metric in metrics_for(name)} for name in loads
    }


def write_evidence(path, evidence):
    data = json.dumps(evidence, indent=2, allow_nan=False) + "\n"
    with path.open("x", encoding="utf-8") as file:
        file.write(data)


def baseline(args):
    receipt = args.out / "baseline.json"
    args.out.mkdir(parents=True, exist_ok=True)
    if receipt.exists():
        raise FileExistsError(receipt)
    shell = "powershell" if os.name == "nt" else "posix"
    read_ms = getattr(args, "read_ms", None)
    loads = LOADS if read_ms is not None else OUTPUT_LOADS
    workloads = [Workload(name, f"shell-qa-{index:04d}-{name}", shell, whole_output=not args.streaming)
                 for index in range(args.warmups + args.count) for name in loads]
    evidence = {
        "schema_version": 1, "status": "failed", "build": {},
        "host": {"platform": platform.platform(), "logical_cpu_count": os.cpu_count(),
                 "python_version": platform.python_version()},
        "invocation": ["python3", "qa/sandbox/shell_interaction.py", "baseline", "--binary", "<server>",
                       "--out", "<evidence-dir>", "--count", str(args.count), "--warmups", str(args.warmups)],
        "gateway_argv": ["<server>", "--config", "<isolated-config>", "--port", "<loopback-port>", "start"],
        "shell": shell, "count_per_workload": args.count, "warmups_per_workload": args.warmups,
        "retry_interval_ms": RETRY_INTERVAL_S * 1000, "read_attempt_limit": READ_ATTEMPTS,
        "job_timeout_s": JOB_TIMEOUT_S, "turn_timeout_s": TURN_TIMEOUT_S,
        "publication": "streaming_synthetic" if args.streaming else "default_whole_output",
        "metric_definitions": dict(METRICS), "gateway_cold_ready_ms": None, "samples": [],
        "workloads": {},
    }
    if args.streaming:
        evidence["invocation"].append("--streaming")
    else:
        evidence["metric_definitions"].update(
            first_output_ms="launch tool sent to receipt of complete output from wait after release",
            incremental_read_ms="cursor read tool sent to receipt of both stages after job exit",
        )
    if read_ms is not None:
        evidence["invocation"].extend(["--read-ms", str(read_ms)])
    for name in loads:
        template = Workload(name, "TRIAL", shell)
        launch, release = template.commands()
        evidence["workloads"][name] = {"launch_command": launch, "release_command": release,
                                       "first_output": template.first, "second_output": template.second}
    try:
        phase = "build_artifacts"
        server = args.binary.resolve(strict=True)
        build = build_evidence(server)
        evidence["build"] = {"server_sha256": build["server_sha256"],
                             "sandbox_provider_sha256": build["provider_sha256"],
                             "sandbox_manifest_sha256": build["provider_manifest_sha256"],
                             "runner_sha256": sha256(Path(__file__))}
        phase = "gateway_run"
        with fixture_directory(prefix="aleph-shell-baseline-") as directory:
            asyncio.run(capture(server, Path(directory).resolve(), workloads, args.warmups, evidence,
                                loads=loads, read_ms=read_ms))
        evidence["status"] = "complete"
    except MeasurementError as error:
        evidence["failure"] = str(error)
    except Exception as error:
        evidence["failure"] = f"{phase}:{type(error).__name__}"
    evidence["distributions"] = distributions(evidence["samples"], loads)
    write_evidence(receipt, evidence)
    print(receipt)
    return 0 if evidence["status"] == "complete" else 1


async def capture_policy(server, evidence, *, gateway_only=False, journal=None, startup_order=None):
    from types import SimpleNamespace
    from gateway_shell_interaction import (GatewayProbeError, GitDialogueModel, check_unbound_shell, connect_socket,
                                           paired, start_gateway)
    from nsh_desktop_ipc_smoke import desktop_network_listeners, shell_policy_desktop
    from nsh_panel_gateway import (SHELL_ORIGINS, SHELL_TIERS, check_live_ingress,
                                   check_shell_policy, shell_policy_config, shell_policy_turn)
    from policy_evidence import PolicyScope

    rows, listeners = evidence["turns"], evidence["desktop_tcp_samples"]
    origins = ('gateway_panel',) if gateway_only else SHELL_ORIGINS
    order = origins if startup_order is None else tuple(startup_order)
    if sorted(order) != sorted(origins):
        raise ValueError('invalid_startup_order')
    run = journal or PolicyScope(None)

    def checked_call(rpc):
        async def invoke(method, params):
            if journal is not None and journal.recording_failed:
                raise OSError('recording_failed')
            return await rpc(method, params)
        return invoke

    async def close_endpoint(scope, stack):
        with scope.phase('cleanup'):
            await stack.aclose()

    for group, deny in enumerate((*SHELL_ORIGINS, 'global', 'agent'), 1):
        resources = AsyncExitStack()
        clients, scopes = {}, {}
        group_scope = PolicyScope(journal, group=group)
        try:
            with group_scope.phase('group'):
                for index, origin in enumerate(order, 1):
                    scope = scopes[origin] = run.endpoint(group, origin, (group - 1) * len(order) + index)
                    stack = AsyncExitStack()
                    resources.push_async_callback(close_endpoint, scope, stack)
                    with scope.phase('fixture'):
                        root = Path(stack.enter_context(fixture_directory(prefix='shell-policy-'))).resolve()
                        model = GitDialogueModel()
                        fixture = await stack.enter_async_context(await asyncio.start_server(model.handle, HOST, 0))
                        port = socket_port()
                        config, env = configure(root, port, fixture.sockets[0].getsockname()[1])
                        with config.open('a', encoding='utf-8') as file:
                            file.write(shell_policy_config(deny))
                    if origin == 'desktop_ipc':
                        rpc, child = stack.enter_context(shell_policy_desktop(
                            server, root, config, env, expected=evidence['build']['server_sha256'], journal=scope))

                        async def call(method, params):
                            return await asyncio.to_thread(rpc, method, params)
                    else:
                        operator, _ = await stack.enter_async_context(
                            start_gateway(server, root, config, port, env, journal=scope))
                        with scope.phase('connect'):
                            panel = Gateway(await stack.enter_async_context(await connect_socket(port)))
                        with scope.phase('pair'):
                            enrollment = await operator.result('gateway.ticket.create')
                            await paired(panel, bootstrap_ticket=enrollment['ticket'])
                        call = panel.result
                    clients[origin] = checked_call(call), model, root

                async def exercise(origin):
                    scope = scopes[origin]
                    layer = ('ingress' if deny == origin else None) if deny in SHELL_ORIGINS else deny
                    for tier in (('full',) if layer else SHELL_TIERS):
                        rows.append(await shell_policy_turn(*clients[origin], origin, tier, layer, journal=scope))
                    if layer is None:
                        call, model, _ = clients[origin]
                        with scope.phase('unbound'):
                            try:
                                refused = await check_unbound_shell(SimpleNamespace(result=call), model, journal=scope)
                            except GatewayProbeError as error:
                                if journal is None:
                                    raise MeasurementError(f'{origin}_{error}') from None
                                if len(error.args) == 1 and type(error.args[0]) is str:
                                    journal.remember_failure(f'{origin}_{error.args[0]}')
                                raise
                            evidence.setdefault('unbound_refusals', {})[origin] = refused
                        changes = await check_live_ingress(*clients[origin], origin, journal=scope)
                        evidence.setdefault('live_changes', {})[origin] = changes
                        approvals = evidence.setdefault('approval_checks', {}).setdefault(origin, [])
                        for reason in (None, 'restored'):
                            approvals.append(await shell_policy_turn(
                                *clients[origin], origin, 'ask', reason, approve_fixture=True, journal=scope))

                async def observed_exercise(origin):
                    with scopes[origin].phase('exercise'):
                        await exercise(origin)

                async def check_desktop():
                    with scopes['desktop_ipc'].phase('listeners') as observed:
                        listeners.append(await asyncio.to_thread(desktop_network_listeners, child.pid))
                        observed['count'] = listeners[-1]
                        if child.poll() is not None or listeners[-1]:
                            raise MeasurementError('desktop_not_isolated')

                if not gateway_only:
                    await check_desktop()
                async with asyncio.TaskGroup() as tasks:
                    for origin in clients:
                        tasks.create_task(observed_exercise(origin))
                if not gateway_only:
                    await check_desktop()
        finally:
            with run.phase('cleanup'):
                await resources.aclose()
    with run.phase('verify'):
        evidence.update(check_shell_policy(rows, listeners, gateway_only=gateway_only))


def policy(args):
    from policy_evidence import PolicyJournal, RECEIPT
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    journal = PolicyJournal(args.out)
    evidence = {'status': 'failed', 'turns': [], 'desktop_tcp_samples': [],
                'scope': 'gateway_only' if args.gateway_only else 'dual_transport',
                'native_consent': 'not_measured', 'shortcut_dispatch': 'not_observed'}
    try:
        with journal.phase('prepare', first_install=getattr(args, 'first_install', None)) as preparation:
            server = args.binary.resolve(strict=True)
            preparation['build'] = evidence['build'] = build_evidence(server)
        asyncio.run(capture_policy(server, evidence, gateway_only=args.gateway_only, journal=journal,
                                   startup_order=getattr(args, 'startup_order', None)))
        evidence['status'] = 'complete'
    except BaseException as error:
        journal.observe_uncaught(error)
        # The legacy receipt used the first leaf of a task group.
        first = error
        while isinstance(first, BaseExceptionGroup):
            first = first.exceptions[0]
        if type(first) is TimeoutError:
            journal.remember_failure('TimeoutError')
        elif type(error) in (MeasurementError, RuntimeError) and len(error.args) == 1:
            journal.remember_failure(error.args[0])
    finally:
        journal.finish(evidence)
    print(RECEIPT)
    return 0 if evidence['status'] == 'complete' else 1


def gateway(args):
    from gateway_shell_interaction import GatewayProbeError, capture_gateway

    args.out.mkdir(parents=True, exist_ok=True)
    receipt = args.out / "gateway.json"
    if receipt.exists():
        raise FileExistsError(receipt)
    evidence = {"schema_version": 1, "status": "failed", "build": {},
                "invocation": ["python3", "qa/sandbox/shell_interaction.py", "gateway", "--binary",
                               str(args.binary), "--out", str(args.out)]}
    phase = "build_artifacts"
    try:
        server = args.binary.resolve(strict=True)
        build = build_evidence(server)
        evidence["build"] = {"server_sha256": build["server_sha256"],
                             "sandbox_provider_sha256": build["provider_sha256"],
                             "sandbox_manifest_sha256": build["provider_manifest_sha256"]}
        phase = "gateway_run"
        if args.measure_input:
            evidence["measure_input"] = True
            evidence["invocation"].append("--measure-input")
        with fixture_directory(prefix="aleph-shell-gateway-") as directory:
            asyncio.run(capture_gateway(server, Path(directory).resolve(), evidence))
        evidence["status"] = "complete"
    except GatewayProbeError as error:
        evidence["failure"] = str(error)
    except Exception as error:
        evidence["failure"] = f"{phase}:{type(error).__name__}"
    write_evidence(receipt, evidence)
    if evidence["status"] != "complete":
        print(f"Gateway probe failed: {evidence['failure']}")
    print(receipt)
    return 0 if evidence["status"] == "complete" else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest="mode", required=True)
    command = modes.add_parser("baseline", help="capture one installed baseline or candidate build")
    command.add_argument("--binary", type=Path, required=True, help="aleph-server with installed Sandbox provider")
    command.add_argument("--read-ms", type=int,
                         help="run the strict streaming suite including cancellation with bounded initial reads")
    paired = modes.add_parser("compare", help="alternate isolated Gateway jobs in matched pairs")
    paired.add_argument('--measure-input', action='store_true',
                        help='alternate verified Git input round trips on macOS or Linux')
    paired.add_argument('--candidate-read-ms', type=int,
                        help='bound initial candidate reads without changing strict stream validation')
    paired.add_argument("--base", type=Path, required=True)
    paired.add_argument("--candidate", type=Path, required=True)
    for mode in (command, paired):
        mode.add_argument("--out", type=Path, required=True, help="new evidence directory")
        mode.add_argument("--count", type=int, default=30, help="measured trials per workload")
        mode.add_argument("--warmups", type=int, default=5, help="discarded warmup trials per workload")
        mode.add_argument("--streaming", action="store_true",
                         help="measure live output with PII filtering off only in this isolated synthetic fixture")
    inspect = modes.add_parser("inspect-policy", help="check existing policy evidence without running a probe")
    inspect.add_argument("--out", type=Path, required=True, help="existing policy evidence directory")
    policy_command = modes.add_parser("policy", help="run isolated Desktop IPC and paired Web Shell checks")
    policy_command.add_argument("--gateway-only", action="store_true",
                                help="check paired Web only, without claiming Desktop IPC coverage")
    policy_command.add_argument("--binary", type=Path, required=True, help="installed aleph-server")
    policy_command.add_argument("--out", type=Path, required=True, help="directory for policy.json")
    gateway_command = modes.add_parser("gateway", help="check the fixed Git interaction through live chat")
    gateway_command.add_argument("--binary", type=Path, required=True,
                                 help="aleph-server with installed Sandbox provider")
    gateway_command.add_argument("--measure-input", action="store_true",
                                 help="time 30 validated input round trips after the first five")
    gateway_command.add_argument("--out", type=Path, required=True, help="directory for gateway.json")
    args = parser.parse_args()
    if args.mode == 'inspect-policy':
        from policy_evidence import inspect_policy
        return inspect_policy(args.out)
    for option in ('read_ms', 'candidate_read_ms'):
        window = getattr(args, option, None)
        if window is not None and (not args.streaming or not 1 <= window <= 10000):
            parser.error(f"--{option.replace('_', '-')} requires --streaming and a value from 1 to 10000")
    if args.mode == 'compare' and args.measure_input and (sys.platform not in ('darwin', 'linux') or args.streaming):
        parser.error('input comparison requires macOS or Linux and cannot use --streaming')
    if args.mode in ("baseline", "compare") and (args.count < 1 or args.warmups < 0):
        command.error("--count must be positive and --warmups must be nonnegative")
    try:
        return {"gateway": gateway, "baseline": baseline, "compare": compare, "policy": policy}[args.mode](args)
    except OSError as error:
        parser.exit(1, f"Could not write {args.mode} evidence ({type(error).__name__})\n")


if __name__ == "__main__":
    raise SystemExit(main())
