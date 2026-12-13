"""Capture a controlled Shell baseline through a local Gateway and bundled Sandbox provider."""

import argparse
import asyncio
from contextlib import AsyncExitStack, asynccontextmanager
from dataclasses import dataclass
import json
import os
from pathlib import Path
import platform
import tempfile
import time

from gateway_execution import bash_tool_use
from gateway_startup import Gateway, HOST, Model, configure as configure_gateway, connect, socket_port
from release_lifecycle import installed_provider, sha256
from shell_security_native import percentile


JOB_TIMEOUT_S = 20
TURN_TIMEOUT_S = 35
RETRY_INTERVAL_S = 0.025
READ_ATTEMPTS = 40
LOADS = {"short": 1, "staged": 32}
METRICS = {
    "launch_ack_ms": "launch tool sent to receipt of the reserved job ID",
    "first_output_ms": "launch tool sent to receipt of the first output in a live cursor read",
    "incremental_read_ms": "cursor read tool sent to receipt of its second output after job exit",
}
MEASUREMENTS = (*METRICS, "first_read_attempts")


class MeasurementError(RuntimeError):
    pass


@dataclass(frozen=True)
class Workload:
    name: str
    token: str
    shell: str
    whole_output: bool = False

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
                or (stream["pending"] and not (allow_pending and name == "stdout"))
                or not isinstance(stream.get("text"), str)):
            raise MeasurementError(f"{stage}_stream")
    if result["stderr"]["text"]:
        raise MeasurementError(f"{stage}_stderr")
    return result.get("status"), cursor, result["stdout"]["text"].replace("\r\n", "\n"), result["stdout"]["pending"]


def measure_job(workload):
    start, release = workload.commands()
    launch = yield {"cmd": start, "background": True, "timeout": JOB_TIMEOUT_S}, False
    reservation = tool_object(launch, "launch_ack")
    process_id = reservation.get("process_id")
    if type(process_id) is not int or process_id <= 0 or reservation.get("status") != "starting":
        raise MeasurementError("launch_ack_process")

    read = {"process_action": "read", "process_id": process_id}
    for attempt in range(1, READ_ATTEMPTS + 1):
        first = yield read.copy(), attempt > 1
        status, cursor, output, pending = read_result(first, "first_read", process_id, allow_pending=workload.whole_output)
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
        "incremental_read_ms": continuation.elapsed_ms,
        "first_read_attempts": attempt,
    }


class BaselineModel(Model):
    def arm(self, workload):
        self.workload = workload
        self.job = measure_job(workload)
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
            await asyncio.sleep(RETRY_INTERVAL_S)
        self.pending = tool_id, time.monotonic_ns(), arguments
        return bash_tool_use(request, tool_id, arguments)


def distribution(values):
    return {"count": len(values), "p50": percentile(values, 0.50) if values else None,
            "p95": percentile(values, 0.95) if values else None}


def configure(root, port, model_port):
    config, env = configure_gateway(root, port, model_port)
    # Runtime discovery must not start a toolchain download in a disposable HOME.
    env["RUSTUP_AUTO_INSTALL"] = "0"
    if os.name != "nt":
        env["PATH"] = "/bin:/usr/bin:/usr/sbin:/sbin"
    return config, env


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
                yield rpc, model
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


def paired_order(count, warmups, streaming=False):
    shell = "powershell" if os.name == "nt" else "posix"
    order = []
    for index in range(warmups + count):
        sides = pair_sides(index, warmups)
        for name in LOADS:
            work = Workload(name, f"shell-qa-{index:04d}-{name}", shell, whole_output=not streaming)
            order.extend((side, work) for side in sides)
    return order


async def measure_turn(rpc, model, workload, warmups, evidence):
    index = len(evidence["samples"])
    done = model.arm(workload)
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
                                "warmup": index < warmups * len(LOADS),
                                "first_job_after_gateway_start": index == 0, **sample})


async def capture(server, root, workloads, warmups, evidence):
    async with running_gateway(server, root, not workloads[0].whole_output, evidence) as gateway:
        for workload in workloads:
            await measure_turn(*gateway, workload, warmups, evidence)


async def measure_inputs(gateways, count, warmups, evidence):
    kinds = ('commit', 'tree', 'blob', 'tag', 'missing')
    for index in range(warmups + count):
        name = kinds[index % len(kinds)]
        for side in pair_sides(index, warmups):
            evidence['order'].append([side, index])
            elapsed = await gateways[side](name)
            evidence[side]['samples'].append({'trial': index, 'warmup': index < warmups,
                                              'object_type': name, 'input_ms': elapsed / 1_000_000})
    for side in gateways:
        item = evidence[side]
        item['input_ms'] = distribution([s['input_ms'] for s in item['samples'] if not s['warmup']])


async def capture_pair(args, evidence):
    async with AsyncExitStack() as stack:
        gateways = {}
        for side in ("base", "candidate"):
            server = getattr(args, side).resolve(strict=True)
            provider = installed_provider(server)
            item = evidence[side] = {"samples": [], "server_sha256": sha256(server),
                                     "provider_sha256": sha256(provider)}
            root = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix=f"aleph-shell-{side}-"))).resolve()
            if getattr(args, 'measure_input', False):
                from gateway_shell_interaction import input_gateway
                if item['provider_sha256'] != evidence['base']['provider_sha256']:
                    raise MeasurementError('provider_mismatch')
                gateway = input_gateway(server, root)
            else:
                gateway = running_gateway(server, root, args.streaming, item)
            gateways[side] = await stack.enter_async_context(gateway)
        if getattr(args, 'measure_input', False):
            return await measure_inputs(gateways, args.count, args.warmups, evidence)
        for side, workload in paired_order(args.count, args.warmups, args.streaming):
            await measure_turn(*gateways[side], workload, args.warmups, evidence[side])
            evidence["order"].append([side, workload.token])
        for side in gateways:
            item = evidence[side]
            item["distributions"] = distributions(item["samples"])
            if any(dist["count"] != args.count for group in item["distributions"].values() for dist in group.values()):
                raise MeasurementError("incomplete_pair")


def compare(args):
    receipt = args.out / "compare.json"
    args.out.mkdir(parents=True, exist_ok=True)
    if receipt.exists():
        raise FileExistsError(receipt)
    result = {"status": "failed", "order": [], "streaming": args.streaming, "host": platform.platform(),
              "count": args.count, "warmups": args.warmups, "runner_sha256": sha256(Path(__file__))}
    try:
        asyncio.run(capture_pair(args, result))
        result["status"] = "complete"
    except MeasurementError as error:
        result["failure"] = str(error)
    except Exception as error:
        result["failure"] = type(error).__name__
    write_evidence(receipt, result)
    print(receipt)
    return 0 if result["status"] == "complete" else 1


def distributions(samples):
    return {
        name: {metric: distribution([row[metric] for row in samples
                                    if row["workload"] == name and not row["warmup"]])
               for metric in MEASUREMENTS} for name in LOADS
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
    workloads = [Workload(name, f"shell-qa-{index:04d}-{name}", shell, whole_output=not args.streaming)
                 for index in range(args.warmups + args.count) for name in LOADS]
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
    for name in LOADS:
        template = Workload(name, "TRIAL", shell)
        launch, release = template.commands()
        evidence["workloads"][name] = {"launch_command": launch, "release_command": release,
                                       "first_output": template.first, "second_output": template.second}
    try:
        phase = "build_artifacts"
        server = args.binary.resolve(strict=True)
        provider = installed_provider(server)
        evidence["build"] = {"server_sha256": sha256(server), "sandbox_provider_sha256": sha256(provider),
                             "sandbox_manifest_sha256": sha256(provider.parent / "manifest.json"),
                             "runner_sha256": sha256(Path(__file__))}
        phase = "gateway_run"
        with tempfile.TemporaryDirectory(prefix="aleph-shell-baseline-") as directory:
            asyncio.run(capture(server, Path(directory).resolve(), workloads, args.warmups, evidence))
        evidence["status"] = "complete"
    except MeasurementError as error:
        evidence["failure"] = str(error)
    except Exception as error:
        evidence["failure"] = f"{phase}:{type(error).__name__}"
    evidence["distributions"] = distributions(evidence["samples"])
    write_evidence(receipt, evidence)
    print(receipt)
    return 0 if evidence["status"] == "complete" else 1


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
        provider = installed_provider(server)
        evidence["build"] = {"server_sha256": sha256(server), "sandbox_provider_sha256": sha256(provider),
                             "sandbox_manifest_sha256": sha256(provider.parent / "manifest.json")}
        phase = "gateway_run"
        if args.measure_input:
            evidence["measure_input"] = True
            evidence["invocation"].append("--measure-input")
        with tempfile.TemporaryDirectory(prefix="aleph-shell-gateway-") as directory:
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
    paired = modes.add_parser("compare", help="alternate isolated Gateway jobs in matched pairs")
    paired.add_argument('--measure-input', action='store_true',
                        help='alternate verified Git input round trips on macOS or Linux')
    paired.add_argument("--base", type=Path, required=True)
    paired.add_argument("--candidate", type=Path, required=True)
    for mode in (command, paired):
        mode.add_argument("--out", type=Path, required=True, help="new evidence directory")
        mode.add_argument("--count", type=int, default=30, help="measured trials per workload")
        mode.add_argument("--warmups", type=int, default=5, help="discarded warmup trials per workload")
        mode.add_argument("--streaming", action="store_true",
                         help="measure live output with PII filtering off only in this isolated synthetic fixture")
    gateway_command = modes.add_parser("gateway", help="check the fixed Git interaction through live chat")
    gateway_command.add_argument("--binary", type=Path, required=True,
                                 help="aleph-server with installed Sandbox provider")
    gateway_command.add_argument("--measure-input", action="store_true",
                                 help="time 30 validated input round trips after the first five")
    gateway_command.add_argument("--out", type=Path, required=True, help="directory for gateway.json")
    args = parser.parse_args()
    if args.mode == 'compare' and args.measure_input and (os.name != 'posix' or args.streaming):
        parser.error('input comparison requires Unix and cannot use --streaming')
    if args.mode != "gateway" and (args.count < 1 or args.warmups < 0):
        command.error("--count must be positive and --warmups must be nonnegative")
    try:
        return {"gateway": gateway, "baseline": baseline, "compare": compare}[args.mode](args)
    except OSError as error:
        parser.exit(1, f"Could not write {args.mode} evidence ({type(error).__name__})\n")


if __name__ == "__main__":
    raise SystemExit(main())
