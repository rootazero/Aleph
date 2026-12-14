import asyncio
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))

from shell_interaction import (
    BaselineModel, MeasurementError, ToolReceipt, Workload, distribution, measure_job, write_evidence,
)


def tool_output(stdout="", *, success=True):
    return {"success": success, "exit_code": 0 if success else 1, "stdout": stdout, "stderr": ""}


def read_output(cursor, stdout="", *, status="running", lost=None, withheld=None):
    stream = {"text": "", "lost": None, "withheld": [], "pending": False}
    return tool_output(json.dumps({
        "process_id": 7, "status": status, "next_cursor": cursor,
        "stdout": stream | {"text": stdout, "lost": lost, "withheld": withheld or []}, "stderr": stream,
    }))


class ShellMeasurementTests(unittest.TestCase):
    def setUp(self):
        self.workload = Workload("staged", "qa-unit", "posix")

    def test_input_samples_alternate_pairs_and_keep_partial_failure(self):
        from shell_interaction import measure_inputs
        seen = []
        def trial(side):
            async def run(name):
                seen.append((side, name))
                if len(seen) == 6:
                    raise MeasurementError('stopped')
                return len(seen) * 1_000_000
            return run
        evidence = {side: {'samples': []} for side in ('base', 'candidate')}
        evidence['order'] = []
        with self.assertRaises(MeasurementError):
            asyncio.run(measure_inputs({s: trial(s) for s in ('base', 'candidate')}, 2, 1, evidence))
        self.assertEqual(seen, [('candidate', 'commit'), ('base', 'commit'), ('base', 'tree'),
                                ('candidate', 'tree'), ('candidate', 'blob'), ('base', 'blob')])
        self.assertEqual(len(evidence['order']), 6)
        self.assertEqual(len(evidence['base']['samples']), 2)
        self.assertEqual([s['warmup'] for s in evidence['candidate']['samples']], [True, False, False])
        self.assertEqual(evidence['candidate']['samples'][-1]['input_ms'], 5)

    def test_probe_cannot_download_a_toolchain_into_the_measured_home(self):
        from shell_interaction import configure
        from gateway_shell_interaction import configure as configure_git
        self.assertIs(configure_git, configure)
        with tempfile.TemporaryDirectory() as root:
            _, env = configure(Path(root), 45321, 45322)
            self.assertEqual(env.get("RUSTUP_AUTO_INSTALL"), "0")
            if os.name != "nt":
                self.assertEqual(env["PATH"].split(os.pathsep), ["/bin", "/usr/bin", "/usr/sbin", "/sbin"])

    def test_times_launch_first_output_and_nonempty_continuation(self):
        job = measure_job(self.workload)
        launch = next(job)
        self.assertTrue(launch[0]["background"])
        self.assertIn(self.workload.first.strip(), launch[0]["cmd"])
        reservation = tool_output(json.dumps({"process_id": 7, "status": "starting", "background": True}))
        read = job.send(ToolReceipt(reservation, 10_000_000, 13_000_000))
        self.assertEqual(read, ({"process_action": "read", "process_id": 7}, False))
        retry = job.send(ToolReceipt(read_output("cursor-empty"), 15_000_000, 17_000_000))
        self.assertEqual(retry, ({"process_action": "read", "process_id": 7, "cursor": "cursor-empty"}, True))
        release = job.send(ToolReceipt(read_output("cursor-first", self.workload.first), 20_000_000, 26_000_000))
        self.assertIn(self.workload.release_file, release[0]["cmd"])
        wait = job.send(ToolReceipt(tool_output(), 27_000_000, 29_000_000))
        self.assertEqual(wait[0]["process_action"], "wait")
        after_wait = job.send(ToolReceipt(tool_output(self.workload.first + self.workload.second), 30_000_000, 38_000_000))
        self.assertEqual(after_wait, ({"process_action": "read", "process_id": 7, "cursor": "cursor-first"}, False))
        with self.assertRaises(StopIteration) as done:
            job.send(ToolReceipt(read_output("cursor-last", self.workload.second, status="done"), 41_000_000, 46_000_000))
        self.assertEqual(done.exception.value, {
            "launch_ack_ms": 3.0, "first_output_ms": 16.0, "incremental_read_ms": 5.0, "first_read_attempts": 2,
        })

    def test_private_output_stays_pending_until_terminal_read(self):
        workload = Workload("short", "qa-private", "posix", whole_output=True)
        job = measure_job(workload)
        next(job)
        job.send(ToolReceipt(tool_output(json.dumps({"process_id": 7, "status": "starting"})), 0, 1))
        first = read_output("before")
        streams = json.loads(first["stdout"])
        streams["stdout"]["pending"] = True
        release, _ = job.send(ToolReceipt(tool_output(json.dumps(streams)), 2, 3))
        self.assertIn(workload.release_file, release["cmd"])
        job.send(ToolReceipt(tool_output(), 4, 5))
        complete = workload.first + workload.second
        final, _ = job.send(ToolReceipt(tool_output(complete), 6, 7))
        self.assertEqual(final["cursor"], "before")
        with self.assertRaises(StopIteration) as done:
            job.send(ToolReceipt(read_output("after", complete, status="done"), 8, 9))
        self.assertEqual(done.exception.value["first_output_ms"], 7 / 1_000_000)

    def test_private_output_cannot_appear_before_exit(self):
        job = measure_job(Workload("short", "qa-private", "posix", whole_output=True))
        next(job)
        job.send(ToolReceipt(tool_output(json.dumps({"process_id": 7, "status": "starting"})), 0, 1))
        with self.assertRaisesRegex(MeasurementError, "premature_output"):
            job.send(ToolReceipt(read_output("first", self.workload.first), 2, 3))

    def test_does_not_accept_lost_or_withheld_stream(self):
        reservation = tool_output(json.dumps({"process_id": 7, "status": "starting", "background": True}))
        for damaged in ({"lost": [0, 1]}, {"withheld": [[0, 1]]}):
            with self.subTest(damaged=damaged):
                job = measure_job(self.workload)
                next(job)
                job.send(ToolReceipt(reservation, 0, 1))
                with self.assertRaisesRegex(MeasurementError, "first_read_stream"):
                    job.send(ToolReceipt(read_output("next", self.workload.first, **damaged), 2, 3))

    def test_missing_first_output_and_failed_tool_are_rejected(self):
        job = measure_job(self.workload)
        next(job)
        with self.assertRaisesRegex(MeasurementError, "launch_ack_tool"):
            job.send(ToolReceipt(tool_output(success=False), 0, 1))
        job = measure_job(self.workload)
        next(job)
        job.send(ToolReceipt(tool_output(json.dumps({"process_id": 7, "status": "starting", "background": True})), 0, 1))
        with self.assertRaisesRegex(MeasurementError, "first_output_missing"):
            job.send(ToolReceipt(read_output("terminal", status="done"), 2, 3))

    def test_paired_order_balances_first_runner_per_workload(self):
        from shell_interaction import paired_order, LOADS
        order = paired_order(2, 3)
        self.assertEqual(len(order), 10 * len(LOADS))
        for index in range(0, len(order), 2):
            left, right = order[index:index + 2]
            self.assertEqual(left[1], right[1])
            self.assertEqual({left[0], right[0]}, {"base", "candidate"})
        for name in LOADS:
            first = [side for side, work in order[::2] if work.name == name]
            self.assertEqual(first[3:], ["base", "candidate"])

    def test_distribution_uses_nearest_rank_and_preserves_fractional_values(self):
        self.assertEqual(distribution([5.5, 2.0, 4.0, 1.5, 3.5]), {"count": 5, "p50": 3.5, "p95": 5.5})
        self.assertEqual(distribution([]), {"count": 0, "p50": None, "p95": None})

    def test_evidence_does_not_overwrite_another_run(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "baseline.json"
            write_evidence(path, {"status": "complete"})
            with self.assertRaises(FileExistsError):
                write_evidence(path, {"status": "failed"})
            self.assertEqual(json.loads(path.read_text()), {"status": "complete"})


def tool_arguments(frames):
    events = [json.loads(line[6:]) for line in frames.decode().splitlines() if line.startswith("data: ")]
    tool = next(event["content_block"]["id"] for event in events if event["type"] == "content_block_start")
    delta = next(event["delta"]["partial_json"] for event in events if event["type"] == "content_block_delta")
    return tool, json.loads(delta)


class ModelFixtureTests(unittest.IsolatedAsyncioTestCase):
    @unittest.skipUnless(os.name == "posix" and shutil.which("sh"), "requires a POSIX fixture shell")
    async def test_loopback_model_drives_a_two_stage_synthetic_command(self):
        model = BaselineModel()
        workload = Workload("staged", "qa-http", "posix")
        done = model.arm(workload)
        messages = [{"role": "user", "content": workload.prompt}]

        async def exchange(port, result=None):
            if result is not None:
                messages.append({"role": "user", "content": [result]})
            request = json.dumps({"model": "qa-model", "tools": [{"name": "bash"}], "messages": messages}).encode()
            reader, writer = await asyncio.open_connection("127.0.0.1", port)
            writer.write(f"POST /v1/messages HTTP/1.1\r\nContent-Length: {len(request)}\r\n\r\n".encode() + request)
            await writer.drain()
            response = await asyncio.wait_for(reader.read(), 2)
            writer.close()
            await writer.wait_closed()
            self.assertTrue(response.startswith(b"HTTP/1.1 200 OK"))
            return response.split(b"\r\n\r\n", 1)[1]

        def result(tool_id, output):
            return {"type": "tool_result", "tool_use_id": tool_id, "content": json.dumps(output)}

        async with await asyncio.start_server(model.handle, "127.0.0.1", 0) as server:
            port = server.sockets[0].getsockname()[1]
            launch_id, launch = tool_arguments(await exchange(port))
            self.assertTrue(launch["background"])
            with tempfile.TemporaryDirectory() as tmp:
                process = await asyncio.create_subprocess_exec(
                    "sh", "-c", launch["cmd"], cwd=tmp, stdout=asyncio.subprocess.PIPE,
                )
                try:
                    first = (await asyncio.wait_for(process.stdout.readline(), 2)).decode()
                    self.assertFalse((Path(tmp) / workload.release_file).exists())
                    reservation = tool_output(json.dumps({"process_id": 7, "status": "starting"}))
                    read_id, read = tool_arguments(await exchange(port, result(launch_id, reservation)))
                    self.assertEqual(read, {"process_id": 7, "process_action": "read"})
                    release_id, release = tool_arguments(await exchange(port, result(read_id, read_output("first", first))))
                    subprocess.run(["sh", "-c", release["cmd"]], cwd=tmp, check=True, timeout=2)
                    wait_id, wait = tool_arguments(await exchange(port, result(release_id, tool_output())))
                    self.assertEqual(wait["process_action"], "wait")
                    remainder = (await asyncio.wait_for(process.stdout.read(), 2)).decode()
                    self.assertEqual(await process.wait(), 0)
                    finish_id, finish = tool_arguments(await exchange(port, result(wait_id, tool_output(first + remainder))))
                    self.assertEqual(finish["cursor"], "first")
                    await exchange(port, result(finish_id, read_output("end", remainder, status="done")))
                    self.assertEqual((await asyncio.wait_for(done, 1))["first_read_attempts"], 1)
                finally:
                    if process.returncode is None:
                        process.kill()
                        await process.wait()

    async def test_deferred_read_reuses_cursor_but_issues_fresh_tool_id(self):
        model = BaselineModel()
        workload = Workload("short", "qa-defer", "posix")
        done = model.arm(workload)
        request = {"model": "qa", "tools": [{"name": "bash"}], "messages": [
            {"role": "user", "content": workload.prompt},
        ]}

        async def result(tool_id, value):
            request["messages"].append({"role": "user", "content": [{"type": "tool_result",
                "tool_use_id": tool_id, "content": json.dumps(value)}]})
            return await model.reply(request, "fixture")

        launch, _ = tool_arguments(await model.reply(request, "fixture"))
        reservation = tool_output(json.dumps({"process_id": 7, "status": "starting"}))
        read, args = tool_arguments(await result(launch, reservation))
        deferred = {"deferred": True, "tool": "bash", "reason": "fixture"}
        retry, same = tool_arguments(await result(read, deferred))
        self.assertNotEqual(read, retry)
        self.assertEqual(same, args)
        self.assertEqual(model.deferrals, 1)
        release, _ = tool_arguments(await result(retry, read_output("c1", workload.first)))
        wait, _ = tool_arguments(await result(release, tool_output()))
        retry_wait, again = tool_arguments(await result(wait, deferred))
        self.assertEqual(again["process_action"], "wait")
        self.assertNotEqual(wait, retry_wait)
        done.cancel()

    async def test_ignores_unrelated_prompts_and_correlates_tool_receipts(self):
        model = BaselineModel()
        workload = Workload("short", "qa-unit", "posix")
        done = model.arm(workload)
        request = {"model": "qa-model", "tools": [{"name": "bash"}], "messages": [
            {"role": "user", "content": "Unrelated fixture turn"},
        ]}
        self.assertNotIn(b'"type": "tool_use"', await model.reply(request, "fixture"))
        request["messages"][0]["content"] = [{"type": "text", "text": workload.prompt}]
        tool_id, _ = tool_arguments(await model.reply(request, "fixture"))
        request["messages"].append({"role": "user", "content": [{"type": "tool_result",
            "tool_use_id": "unrelated", "content": "private sentinel"}]})
        self.assertNotIn(b'"type": "tool_use"', await model.reply(request, "fixture"))
        self.assertFalse(done.done())
        request["messages"][-1]["content"].append({"type": "tool_result", "tool_use_id": tool_id,
            "is_error": True, "content": "private sentinel"})
        await model.reply(request, "fixture")
        with self.assertRaisesRegex(MeasurementError, "^launch_ack_tool$"):
            await asyncio.wait_for(done, 1)


if __name__ == "__main__":
    unittest.main()
