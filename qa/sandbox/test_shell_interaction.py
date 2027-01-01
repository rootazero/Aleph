import asyncio
from contextlib import contextmanager
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import shell_interaction as probe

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
    def test_fixture_preserves_measurement_failure_and_reports_cleanup(self):
        with patch.object(tempfile, 'TemporaryDirectory') as factory:
            factory.return_value.cleanup.side_effect = PermissionError('busy')
            with self.assertRaisesRegex(MeasurementError, 'first_read_tool') as caught:
                with probe.fixture_directory(prefix='test-'):
                    raise MeasurementError('first_read_tool')
            self.assertIn('PermissionError', caught.exception.__notes__[0])
            with self.assertRaises(PermissionError):
                with probe.fixture_directory(prefix='test-'):
                    pass

    def setUp(self):
        self.workload = Workload("staged", "qa-unit", "posix")

    def test_cancel_only_schedule_has_five_warmups_and_thirty_alternating_pairs(self):
        order = probe.paired_order(30, 5, streaming=True, loads=('cancel',))
        self.assertEqual(len(order), 70)
        self.assertEqual({work.name for _, work in order}, {'cancel'})
        for index in range(35):
            pair = order[2 * index:2 * index + 2]
            self.assertEqual(pair[0][1], pair[1][1])
            self.assertEqual(pair[0][0], 'base' if index % 2 else 'candidate')
            self.assertNotEqual(pair[0][0], pair[1][0])

    def test_windows_fixed_schedule_retains_failures_and_correct_warmup_boundary(self):
        import windows_shell_wait as diagnostic
        from unittest.mock import AsyncMock
        work = Workload('cancel', 'shell-qa-0005-cancel', 'powershell')
        item = {'samples': [{} for _ in range(5)]}
        with patch.object(probe, 'measure_turn', AsyncMock(side_effect=MeasurementError('read_tool'))) as run:
            with self.assertRaisesRegex(MeasurementError, '^read_tool$'):
                asyncio.run(diagnostic.stream_turn((None, None), work, item, ('cancel',), 3500, False))
            asyncio.run(diagnostic.stream_turn((None, None), work, item, ('cancel',), 3500, True))
            self.assertEqual(run.await_args.kwargs['job'].keywords, {'read_ms': 3500})
        self.assertEqual(len(item['samples']), 6)
        self.assertEqual(item['samples'][-1], {'workload': 'cancel', 'trial': work.token,
                                               'failure': 'read_tool', 'warmup': False})

    def test_windows_diagnostic_preserves_strict_checks_and_counts_warnings(self):
        from windows_shell_wait import wait_job
        work = Workload('short', 'qa-unit', 'powershell', True)
        for change in ({}, {'exit_code': 1}, {'stdout': 'missing'}, {'stderr_truncated_bytes': 1},
                       {'truncated': True}, {'success': False}):
            job = wait_job(work)
            next(job)
            ack = tool_output(json.dumps({'status': 'starting', 'process_id': 7}))
            self.assertEqual(job.send(ToolReceipt(ack, 0, 1))[0]['process_id'], 7)
            output = tool_output(work.first + work.second) | {'stderr': 'warning'} | change
            receipt = ToolReceipt(output, 2, 3_000_000)
            with self.assertRaises(MeasurementError):
                probe.tool_stdout(receipt, 'strict')
            if change:
                with self.assertRaises(MeasurementError):
                    job.send(receipt)
            else:
                with self.assertRaises(StopIteration) as done:
                    job.send(receipt)
                self.assertEqual(done.exception.value, {'completion_ms': 3, 'stderr_present': True})

    def test_windows_stream_counts_only_exact_drive_error_and_checks_both_cursors(self):
        from windows_shell_wait import stream_job, DRIVE_ERRORS
        work = Workload('short', 'qa-unit', 'powershell')
        warning = DRIVE_ERRORS[0]
        for extra in ('', 'other error\n'):
            job = stream_job(work)
            next(job)
            job.send(ToolReceipt(tool_output(json.dumps({'process_id': 7, 'status': 'starting'})), 0, 1))
            output = read_output('a', work.first)
            row = json.loads(output['stdout'])
            row['stderr']['text'] = warning + extra
            receipt = ToolReceipt(tool_output(json.dumps(row)), 2, 3)
            with self.assertRaises(MeasurementError):
                probe.read_result(receipt, 'strict', 7)
            if extra:
                with self.assertRaises(MeasurementError):
                    job.send(receipt)
                continue
            job.send(receipt)
            job.send(ToolReceipt(tool_output() | {'stderr': warning}, 4, 5))
            args, _ = job.send(ToolReceipt(tool_output(work.first + work.second) | {'stderr': warning}, 6, 7))
            self.assertEqual(args['cursor'], 'a')
            with self.assertRaises(StopIteration) as done:
                job.send(ToolReceipt(read_output('b', work.second, status='done'), 8, 9))
            self.assertEqual(done.exception.value['drive_diagnostics'], ['read', 'release', 'wait'])

    def test_first_read_retries_empty_fragments_and_checks_the_completed_line(self):
        work = Workload('short', 'qa-unit', 'powershell')
        for name in ('stdout', 'stderr'):
            job = probe.measure_job(work, read_ms=3500)
            next(job)
            job.send(ToolReceipt(tool_output(json.dumps({'process_id': 7, 'status': 'starting'})), 0, 1))
            row = json.loads(read_output('a')['stdout'])
            row[name]['pending'] = True
            retry, deferred = job.send(ToolReceipt(tool_output(json.dumps(row)), 2, 3))
            self.assertTrue(deferred)
            self.assertEqual(retry['cursor'], 'a')
            if name == 'stdout':
                release, _ = job.send(ToolReceipt(read_output('b', work.first), 4, 5))
                self.assertIn('cmd', release)
            else:
                row[name].update(text='warning', pending=False)
                with self.assertRaisesRegex(MeasurementError, 'first_read_stderr'):
                    job.send(ToolReceipt(tool_output(json.dumps(row)), 4, 5))
            with self.assertRaisesRegex(MeasurementError, 'incremental_read_stream'):
                row[name].update(text='', pending=True)
                probe.read_result(ToolReceipt(tool_output(json.dumps(row)), 6, 7), 'incremental_read', 7)

    def test_strict_bounded_read_rejects_startup_stderr(self):
        work = Workload('short', 'qa-unit', 'powershell')
        job = probe.measure_job(work, read_ms=3500)
        next(job)
        ack = tool_output(json.dumps({'process_id': 7, 'status': 'starting'}))
        first, _ = job.send(ToolReceipt(ack, 0, 1))
        self.assertEqual(first['yield_ms'], 3500)
        view = read_output('a', work.first)
        row = json.loads(view['stdout'])
        row['stderr']['text'] = 'unexpected startup message'
        with self.assertRaisesRegex(MeasurementError, 'first_read_stderr'):
            job.send(ToolReceipt(tool_output(json.dumps(row)), 2, 3))

    def test_single_streaming_run_captures_bounded_read_and_cancel(self):
        from argparse import Namespace
        with tempfile.TemporaryDirectory() as tmp:
            args = Namespace(binary=Path(__file__), out=Path(tmp), count=1, warmups=0,
                             streaming=True, read_ms=3500)
            build = dict(server_sha256='s', provider_sha256='p', provider_manifest_sha256='m')
            with patch.object(probe, 'build_evidence', return_value=build), patch.object(probe, 'capture') as run:
                self.assertEqual(probe.baseline(args), 0)
            result = json.loads((args.out / 'baseline.json').read_text())
            self.assertEqual([w.name for w in run.await_args.args[2]], ['short', 'staged', 'cancel'])
            self.assertEqual(run.await_args.kwargs['read_ms'], 3500)
            self.assertEqual(result['invocation'][-2:], ['--read-ms', '3500'])

    def test_windows_wait_comparison_uses_bounded_reads_only_before_release(self):
        from windows_shell_wait import stream_job
        work = Workload('short', 'qa-unit', 'powershell')
        for window in (None, 3500):
            job = stream_job(work, read_ms=window)
            start, _ = next(job)
            self.assertNotIn('yield_ms', start)
            ack = tool_output(json.dumps({'process_id': 7, 'status': 'starting'}))
            first, _ = job.send(ToolReceipt(ack, 0, 1))
            self.assertEqual(first.get('yield_ms'), window)
            second, retry = job.send(ToolReceipt(read_output('a'), 2, 3))
            self.assertEqual(second.get('yield_ms'), window)
            self.assertTrue(retry)
            self.assertEqual(second['cursor'], 'a')
            release, _ = job.send(ToolReceipt(read_output('b', work.first), 4, 5))
            self.assertNotIn('yield_ms', release)
            job.send(ToolReceipt(tool_output(), 6, 7))
            final, _ = job.send(ToolReceipt(tool_output(work.first + work.second), 8, 9))
            self.assertNotIn('yield_ms', final)
            self.assertEqual(final['cursor'], 'b')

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
            if os.name == "nt":
                for name in ("APPDATA", "LOCALAPPDATA"):
                    directory = Path(env[name])
                    self.assertTrue(directory.is_dir() and directory.is_relative_to(env["USERPROFILE"]))
                self.assertNotEqual(env["APPDATA"], env["LOCALAPPDATA"])
            else:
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
            "completion_ms": 28.0,
        })

    def test_cancellation_requires_confirmed_cleanup_of_the_same_job(self):
        for final in ({"process_id": 7, "status": "stopping"}, {"process_id": 8, "status": "killed"},
                      {"process_id": 7, "status": "killed"}):
            job = measure_job(Workload("cancel", "qa-cancel", "posix"))
            next(job)
            def receipt(status, sent=0, received=1):
                return ToolReceipt(tool_output(json.dumps(status)), sent, received)
            job.send(receipt({"process_id": 7, "status": "starting"}))
            kill, _ = job.send(ToolReceipt(read_output("ready", self.workload.first), 2, 3))
            self.assertEqual(kill, {"process_id": 7, "process_action": "kill"})
            wait, _ = job.send(receipt({"process_id": 7, "status": "stopping"}, 4, 5))
            self.assertEqual(wait["process_action"], "wait")
            if final == {"process_id": 7, "status": "killed"}:
                reread, _ = job.send(receipt(final, 6, 8_000_004))
                self.assertEqual(reread, {"process_action": "read", "process_id": 7})
                with self.assertRaises(StopIteration) as done:
                    job.send(ToolReceipt(read_output("last", self.workload.first, status="killed"), 9_000_000, 11_000_000))
                self.assertEqual(done.exception.value, {"cancel_to_cleanup_ms": 8.0})
            else:
                with self.assertRaisesRegex(MeasurementError, "cleanup"):
                    job.send(receipt(final))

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


class ShellPolicyEvidenceTests(unittest.TestCase):
    def test_shell_policy_evidence(self):
        result = {"warmups": 5, "count": 30, "order": [], "measure_input": False,
                  "base": {"samples": []}, "candidate": {"samples": []}}
        for side, work in probe.paired_order(30, 5):
            result["order"].append([side, work.token])
            result[side]["samples"].append({"trial": work.token, "workload": work.name,
                "warmup": len(result[side]["samples"]) < 5 * len(probe.LOADS),
                **dict.fromkeys(probe.metrics_for(work.name), 2 if side == "base" else 1)})
        result["pairs"] = probe.matched_pairs(result)
        self.assertEqual(result["warmups"], 5)
        for name in probe.LOADS:
            for side in ("base", "candidate"):
                samples = [s for s in result[side]["samples"] if s["workload"] == name and not s["warmup"]]
                self.assertGreaterEqual(len(samples), 30)
        self.assertEqual(result["pairs"]["short"]["completion_ms"]["p95_base_over_candidate"], 2)
        self.assertIsNone(result["pairs"]["git_input"])
        result["pairs"]["git_input"] = {"speedup": 100}
        with self.assertRaisesRegex(MeasurementError, "unsupported|mismatch"):
            probe.matched_pairs(result)
        del result["pairs"]
        result["candidate"]["samples"].pop()
        with self.assertRaisesRegex(MeasurementError, "incomplete_pair"):
            probe.matched_pairs(result)

    def test_fixed_git_pairs_exclude_unmeasured_workloads_and_validate_trials(self):
        async def reply(_):
            return 1_000_000
        evidence = {"warmups": 5, "count": 30, "order": [], "measure_input": True,
                    "base": {"samples": []}, "candidate": {"samples": []}}
        asyncio.run(probe.measure_inputs({"base": reply, "candidate": reply}, 30, 5, evidence))
        pairs = probe.matched_pairs(evidence)
        self.assertEqual(pairs["git_input"]["input_ms"]["p50_base_over_candidate"], 1)
        self.assertIsNone(pairs["cancel"])
        self.assertIsNone(pairs["interactive_terminal"])
        smoke = {"warmups": 0, "count": 1, "order": [], "measure_input": True,
                 "base": {"samples": []}, "candidate": {"samples": []}}
        asyncio.run(probe.measure_inputs({"base": reply, "candidate": reply}, 1, 0, smoke))
        self.assertIsNone(probe.matched_pairs(smoke))
        smoke["pairs"] = pairs
        with self.assertRaisesRegex(MeasurementError, "unsupported_sample_count"):
            probe.matched_pairs(smoke)
        evidence["base"]["samples"][11]["object_type"] = "wrong"
        with self.assertRaisesRegex(MeasurementError, "incomplete_pair_sample"):
            probe.matched_pairs(evidence)

    def test_shell_policy_config_preserves_the_other_layers(self):
        import tomllib
        from nsh_panel_gateway import shell_policy_config
        with tempfile.TemporaryDirectory() as tmp:
            config, _ = probe.configure(Path(tmp), 43123, 43124)
            for deny in ("global", "agent", "desktop_ipc", "gateway_panel"):
                data = tomllib.loads(config.read_text(encoding="utf-8") + shell_policy_config(deny))
                policies = data["policies"]
                layers = {"global": policies["tool_permissions"],
                          "agent": data["agents"]["list"][0]["tool_permissions"], **policies["panel_ingress"]}
                self.assertEqual({name for name, rule in layers.items() if rule["overrides"]["bash"] == "deny"}, {deny})

    def test_installation_checks_each_manifest_and_records_failed_attempt(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for side in ("base", "candidate"):
                server = root / side / "aleph-server"
                directory = server.parent / "aleph-providers/sandbox/bundled"
                directory.mkdir(parents=True)
                server.write_bytes(b"server")
                (directory.parent / "default-revision").write_text("bundled")
                provider = directory / "aleph-sandbox-provider"
                provider.write_bytes(side.encode())
                (directory / "manifest.json").write_text(json.dumps({"sha256": probe.sha256(provider)}))
                build = probe.build_evidence(server)
                self.assertEqual(build["provider_sha256"], probe.sha256(provider))
            provider.write_bytes(b"changed")
            with self.assertRaisesRegex(MeasurementError, "provider_mismatch"):
                probe.build_evidence(server)
            args = probe.argparse.Namespace(base=server, candidate=server, out=root / "failed", count=30,
                                            warmups=5, streaming=False, measure_input=False)
            self.assertEqual(probe.compare(args), 1)
            receipt = json.loads((args.out / "compare.json").read_text())
            self.assertEqual(receipt["failure_count"], 1)
            self.assertEqual(receipt["failure"], "provider_mismatch")
            self.assertNotIn("pairs", receipt)

    def test_dual_transport_requires_observed_counts_and_both_origins(self):
        from nsh_panel_gateway import check_shell_policy
        rows = [{"origin": origin, "tier": tier, "denied_by": denied_by,
                 "prompts": int(tier == "ask" and not denied_by),
                 "effects": int(not denied_by and tier in ("auto", "full"))}
                for origin in ("desktop_ipc", "gateway_panel")
                for denied_by in (None, "global", "agent", "ingress")
                for tier in (("plan", "ask", "auto", "full") if not denied_by else ("full",))]
        result = check_shell_policy(rows, [0] * 8)
        self.assertEqual(result["desktop_network_listeners"], 0)
        self.assertEqual(result["denied_effects"], 0)
        self.assertEqual(result["prompts"], 2)
        web = [row for row in rows if row["origin"] == "gateway_panel"]
        separate = check_shell_policy(web, [], gateway_only=True)
        self.assertNotIn("desktop_network_listeners", separate)
        self.assertEqual(separate["prompts"], 1)
        for samples, listeners in ((web[:-1], []), (rows, []), (web, [0])):
            with self.assertRaises(RuntimeError):
                check_shell_policy(samples, listeners, gateway_only=True)
        with self.assertRaises(RuntimeError):
            check_shell_policy(web, [])
        for samples, listeners in ((rows, []), (rows, [0, 0]), (rows, [0] * 7 + [1]), (rows[1:], [0] * 8),
                (rows[:-1] + [rows[-1] | {"effects": 1}], [0] * 8),
                (rows[:-1] + [rows[-1] | {"prompts": 1}], [0] * 8)):
            with self.assertRaises(RuntimeError):
                check_shell_policy(samples, listeners)

    def test_unpublished_interaction_requires_a_specific_refusal(self):
        from types import SimpleNamespace
        import gateway_shell_interaction as gateway
        model = SimpleNamespace(schema={}, bash_description="bash", tool_results=[])
        for block in (None, {"is_error": True, "content": "unrelated error"},
                      {"is_error": False, "content": "invalid protected Bash request"}):
            with patch.object(gateway, "turn", return_value=("session", block)), \
                    patch.object(gateway, "check_hidden_actions"):
                with self.assertRaisesRegex(gateway.GatewayProbeError, "unpublished_terminal_not_refused"):
                    asyncio.run(gateway.check_unbound_shell(None, model))

    def test_windows_dual_transport_probes_the_actual_binary(self):
        evidence = {"turns": [], "desktop_tcp_samples": [], "build": {"server_sha256": "a" * 64}}
        with patch.object(probe.sys, "platform", "win32"), patch(
            "nsh_desktop_ipc_smoke.shell_policy_desktop", side_effect=RuntimeError("desktop_startup_failed")
        ) as start:
            with self.assertRaisesRegex(RuntimeError, "desktop_startup_failed"):
                asyncio.run(probe.capture_policy(Path("server.exe"), evidence))
            start.assert_called_once()
        self.assertEqual(evidence["turns"], [])

    def test_desktop_refusal_differs_from_an_unrelated_startup_error(self):
        from nsh_desktop_ipc_smoke import shell_policy_desktop
        for diagnostic, reason in ((b'Error: "Desktop IPC is unavailable on this platform"',
                                    'desktop_ipc_unavailable'), (b'other error', 'desktop_startup_failed')):
            with patch('nsh_desktop_ipc_smoke.subprocess.Popen') as launch:
                def exit_early(*args, **kwargs):
                    kwargs['stderr'].write(diagnostic)
                    return launch.return_value
                launch.side_effect = exit_early
                launch.return_value.__enter__.return_value.poll.return_value = 1
                with self.assertRaisesRegex(RuntimeError, reason):
                    with shell_policy_desktop(Path('test'), Path('.'), Path('config'), {}, expected='x'):
                        self.fail('unavailable binary must not yield a client')

    def test_listener_count_uses_the_owned_child(self):
        from nsh_desktop_ipc_smoke import desktop_network_listeners
        from unittest.mock import Mock
        windows = Mock()
        windows.tcp_listener_count.return_value = 2
        with patch.dict(sys.modules, nsh_desktop_ipc_windows=windows), patch.object(sys, 'platform', 'win32'):
            self.assertEqual(desktop_network_listeners(1234), 2)
        windows.tcp_listener_count.assert_called_once_with(1234)


def tool_arguments(frames):
    events = [json.loads(line[6:]) for line in frames.decode().splitlines() if line.startswith("data: ")]
    tool = next(event["content_block"]["id"] for event in events if event["type"] == "content_block_start")
    delta = next(event["delta"]["partial_json"] for event in events if event["type"] == "content_block_delta")
    return tool, json.loads(delta)


@unittest.skipUnless(sys.platform == 'win32', 'Windows TCP owner tables')
class WindowsListenerTests(unittest.TestCase):
    def test_counts_only_listeners_owned_by_desktop_pid(self):
        import socket
        from nsh_desktop_ipc_smoke import desktop_network_listeners

        pid = os.getpid()
        with patch('subprocess.Popen', side_effect=AssertionError('external process')):
            initial = desktop_network_listeners(pid)
            with socket.socket(socket.AF_INET) as v4, socket.socket(socket.AF_INET6) as v6:
                v4.bind(('127.0.0.1', 0))
                v6.bind(('::1', 0))
                self.assertEqual(desktop_network_listeners(pid), initial)
                v4.listen(1)
                self.assertEqual(desktop_network_listeners(pid), initial + 1)
                v6.listen(1)
                self.assertEqual(desktop_network_listeners(pid), initial + 2)
                self.assertEqual(desktop_network_listeners(0xffffffff), 0)
            self.assertEqual(desktop_network_listeners(pid), initial)


class ModelFixtureTests(unittest.IsolatedAsyncioTestCase):
    async def test_live_ingress_requires_readback_and_observed_effects(self):
        from nsh_panel_gateway import check_live_ingress

        for defect in (None, 'stale', 'other_changed', 'still_exposed', 'extra_write'):
            state = {'desktop_ipc': 'allow', 'gateway_panel': 'deny'}
            changes = []

            async def call(method, params):
                if method == 'config.update_tool_permissions':
                    rule = params['panel_ingress']['desktop_ipc']
                    state['desktop_ipc'] = rule['overrides']['bash']
                    changes.append(state['desktop_ipc'])
                elif method == 'config.get_tool_permissions':
                    if defect == 'stale':
                        state['desktop_ipc'] = 'allow'
                    if defect == 'other_changed':
                        state['gateway_panel'] = 'allow'
                else:
                    self.fail(method)
                return {'panel_ingress': {origin: {kind: {'overrides': {'bash': action}}
                                                   for kind in ('configured', 'effective')}
                                          for origin, action in state.items()}}

            async def turn(*args):
                allowed = state['desktop_ipc'] == 'allow'
                return {'tool_sent': allowed or defect == 'still_exposed', 'prompts': 0,
                        'effects': int(allowed) + int(defect == 'extra_write')}

            with self.subTest(defect=defect), patch('nsh_panel_gateway.shell_policy_turn', new=turn):
                check = check_live_ingress(call, None, None, 'desktop_ipc')
                if defect:
                    with self.assertRaisesRegex(RuntimeError, 'shell_policy_live'):
                        await check
                else:
                    self.assertEqual([r['effects'] for r in await check], [0, 1])
                    self.assertEqual(changes, ['deny', 'allow'])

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

    @unittest.skipUnless(os.name == 'nt', 'Windows PowerShell approval fixture')
    async def test_windows_policy_approval_command_budget(self):
        from gateway_shell_interaction import GitDialogueModel
        from nsh_panel_gateway import shell_policy_turn
        from policy_evidence import _exception_code

        class Approved(Exception):
            pass

        model = GitDialogueModel()
        commands = []

        async def call(method, params):
            if method == 'chat.send':
                commands.append(model.arguments['cmd'])
                return {'session_key': 's', 'run_id': 'r'}
            if method == 'exec.approvals.pending':
                display = 'bash: ' + commands[-1]
                if defect == 'truncated':
                    display = display[:-1] + '…'
                if defect == 'different':
                    display = display.replace('observed', 'modified')
                decisions = ['allow-once', 'deny']
                if defect == 'extra':
                    decisions.append('allow-always')
                return {'pending': [{'record': dict(command=display, session_key='s', id='a',
                                                    allowed_decisions=decisions)}]}
            self.assertEqual(method, 'exec.approval.resolve')
            self.assertEqual(params, {'id': 'a', 'decision': 'allow-once'})
            raise Approved

        async def turn(root):
            await shell_policy_turn(call, model, root, 'desktop_ipc', 'ask', None, approve_fixture=True)

        defect = None
        # The matrix replaces a 61-character suffix with 10, reducing 270 to 219.
        for old_length in (208, 219, 235):
            root = Path('D:/') / ('x' * (old_length - 126))
            workspace = root / 'home/.aleph/workspaces/main'
            old_path = workspace / ('shell-qa-' + 'a' * 32 + '.txt')
            self.assertEqual(len(f"bash: Add-Content -Value observed -LiteralPath '{old_path}'"), old_length)
            with self.assertRaises(Approved):
                await turn(root)
            self.assertLessEqual(len(commands[-1]), 200)
            marker = Path(commands[-1].split("'")[1])
            self.assertEqual(marker.parent, workspace)
            self.assertEqual(commands[-1], f"Add-Content -Value observed -LiteralPath '{marker}'")
        self.assertEqual(len(commands[-1]), 200)
        for defect in ('truncated', 'different', 'extra'):
            with self.assertRaisesRegex(RuntimeError, 'shell_policy_unexpected_approval'):
                await turn(root)
        self.assertEqual(len(set(commands)), len(commands))
        with self.assertRaisesRegex(RuntimeError, 'shell_policy_command_too_long') as failure:
            await turn(root.with_name(root.name + 'x'))
        self.assertEqual(_exception_code(failure.exception), 'shell_policy_command_too_long')
        self.assertEqual(len(commands), 6)

    async def test_pending_approval_must_not_survive_restoration(self):
        from gateway_shell_interaction import GitDialogueModel
        from nsh_panel_gateway import shell_policy_turn
        model = GitDialogueModel()
        state = {'desktop_ipc': 'allow', 'gateway_panel': 'deny'}
        events = []
        command_prefix = 'bash: '
        refusal = 'permission denied for tool bash: Shell authority is unavailable or changed (policy).'

        async def call(method, params):
            if method == 'chat.send':
                model.sent = True
                return {'session_key': 's', 'run_id': 'r'}
            if method == 'exec.approvals.pending':
                return {'pending': [{'record': {
                    'command': command_prefix + model.arguments['cmd'], 'session_key': 's', 'id': 'a',
                    'allowed_decisions': ['allow-once', 'deny'],
                }}]}
            if method == 'exec.approval.resolve':
                events.append(params['decision'])
                model.future.set_result({'is_error': True, 'content': refusal})
                return {'ok': True}
            if method == 'chat.history':
                return {'active_run': False, 'messages': [{'role': 'assistant', 'run_id': 'r'}]}
            if method == 'config.update_tool_permissions':
                rule = params['panel_ingress']['desktop_ipc']['overrides']['bash']
                events.append(rule)
                state['desktop_ipc'] = rule
            else:
                self.assertEqual(method, 'config.get_tool_permissions')
            return {'panel_ingress': {name: {kind: {'overrides': {'bash': rule}}
                                             for kind in ('configured', 'effective')}
                                      for name, rule in state.items()}}

        with tempfile.TemporaryDirectory() as tmp:
            row = await shell_policy_turn(call, model, Path(tmp), 'desktop_ipc', 'ask', 'restored',
                                          approve_fixture=True)
            self.assertEqual(events, ['deny', 'allow', 'allow-once'])
            self.assertEqual((row['prompts'], row['effects']), (1, 0))
            refusal = 'not authorized: nobody was asked (Unavailable). Do not retry: refused.'
            with self.assertRaisesRegex(RuntimeError, 'stale_approval_reason'):
                await shell_policy_turn(call, model, Path(tmp), 'desktop_ipc', 'ask', 'restored',
                                        approve_fixture=True)
            command_prefix = 'different: '
            events.clear()
            with self.assertRaisesRegex(RuntimeError, 'unexpected_approval'):
                await shell_policy_turn(call, model, Path(tmp), 'desktop_ipc', 'ask', 'restored',
                                        approve_fixture=True)
            self.assertEqual(events, [])

    async def test_relative_policy_write_uses_main_workspace(self):
        from types import SimpleNamespace
        from gateway_shell_interaction import GitDialogueModel
        from nsh_panel_gateway import shell_policy_turn
        model = GitDialogueModel()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            workspace = root / 'home/.aleph/workspaces/main'
            workspace.mkdir(parents=True)

            async def call(method, params):
                if method == 'chat.send':
                    command = model.arguments['cmd']
                    self.assertTrue(command.startswith('echo observed >> shell-qa-'))
                    (folder / command.split()[-1]).write_text('observed\n')
                    model.sent = True
                    model.future.set_result({'content': '{"success":true}'})
                    return dict(session_key='session', run_id='run')
                return dict(active_run=False, messages=[dict(role='assistant', run_id='run')])

            with patch('nsh_panel_gateway.os', SimpleNamespace(name='posix')):
                folder = workspace
                await shell_policy_turn(call, model, root, 'gateway_panel', 'auto', None)
                folder = root
                with self.assertRaisesRegex(RuntimeError, 'unexpected_prompt_or_effect'):
                    await shell_policy_turn(call, model, root, 'gateway_panel', 'auto', None)

    async def test_policy_turn_counts_a_declined_prompt_and_independent_effects(self):
        from gateway_shell_interaction import GitDialogueModel
        from nsh_panel_gateway import shell_policy_turn
        model = GitDialogueModel()
        decisions = []
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            async def call(method, params):
                if method == "chat.send":
                    self.assertEqual(params["channel"], "gui:chat")
                    model.sent = True
                    if params["exec_tier"] == "auto":
                        command = model.arguments["cmd"]
                        if os.name == "nt":
                            self.assertIn("Add-Content -Value observed -LiteralPath", command)
                            marker = Path(command.split("'", 2)[1])
                            self.assertEqual(marker.parent, root / "home/.aleph/workspaces/main")
                            marker.parent.mkdir(parents=True, exist_ok=True)
                        else:
                            marker = root / "home/.aleph/workspaces/main" / command.split()[-1]
                            marker.parent.mkdir(parents=True, exist_ok=True)
                        marker.write_text("observed\n")
                        model.future.set_result({"content": json.dumps(tool_output())})
                    return {"session_key": "session", "run_id": "run"}
                if method == "exec.approvals.pending":
                    self.assertFalse(model.future.done(), "completed calls must not poll pending approvals")
                    return {"pending": [
                        {"record": {"session_key": "session", "id": "approval"}}]}
                if method == "exec.approval.resolve":
                    decisions.append(params)
                    model.future.set_result({"is_error": True, "content": "denied"})
                    return {"ok": True}
                self.assertEqual(method, "chat.history")
                return {"active_run": False, "messages": [{"role": "assistant", "run_id": "run"}]}

            ask = await shell_policy_turn(call, model, root, "desktop_ipc", "ask", None)
            auto = await shell_policy_turn(call, model, root, "gateway_panel", "auto", None)
            self.assertEqual(decisions, [{"id": "approval", "decision": "deny"}])
            self.assertEqual((ask["effects"], ask["prompts"], auto["effects"], auto["prompts"]), (0, 1, 1, 0))

    async def test_shortcut_attempt_rejects_an_unrelated_execution_error(self):
        from gateway_shell_interaction import GitDialogueModel
        from nsh_panel_gateway import shell_policy_turn
        model = GitDialogueModel()
        async def call(method, params):
            if method == "chat.send":
                self.assertTrue(params["message"].startswith("/bash --cmd "))
                model.sent = True
                model.future.set_result({"is_error": True, "content": "provider failed to start"})
                return {"session_key": "session", "run_id": "run"}
            if method == "exec.approvals.pending":
                return {"pending": []}
            return {"active_run": False, "messages": [{"role": "assistant", "run_id": "run"}]}
        with tempfile.TemporaryDirectory() as tmp, self.assertRaisesRegex(RuntimeError, "missing_refusal"):
            await shell_policy_turn(call, model, Path(tmp), "gateway_panel", "full", "ingress")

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


class PolicyDiagnosticsTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        from policy_evidence import DIGESTS, PolicyJournal
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.build = dict.fromkeys(DIGESTS, 'a' * 64)
        self.journal = PolicyJournal(self.root)
        self.evidence = {'status': 'failed'}
        self.addCleanup(lambda: self.journal.finish(self.evidence) if 'run' not in self.evidence else None)
        self.journal.emit('prepare', 'start', first_install=None)
        self.journal.emit('prepare', 'complete', build=self.build)

    def events(self):
        return [json.loads(line) for line in (self.root / 'policy.events.jsonl').read_bytes().splitlines()]

    async def test_startup_failure_never_claims_readiness(self):
        from types import SimpleNamespace
        import gateway_shell_interaction as gateway
        from nsh_desktop_ipc_smoke import shell_policy_desktop
        with patch('nsh_desktop_ipc_smoke.subprocess.Popen') as launch:
            launch.return_value.__enter__.return_value.poll.return_value = 2
            with self.assertRaisesRegex(RuntimeError, 'desktop_startup_failed'):
                with shell_policy_desktop(Path('server'), self.root, Path('config'), {}, expected='x',
                                          journal=self.journal.endpoint(1, 'desktop_ipc', 1)):
                    self.fail('an exited process has no connection')
        with patch.object(asyncio, 'create_subprocess_exec', return_value=SimpleNamespace(returncode=2)), \
                patch.object(gateway, 'connect', side_effect=RuntimeError('private')):
            with self.assertRaises(RuntimeError):
                async with gateway.start_gateway('server', self.root, 'config', 1, {},
                                                 journal=self.journal.endpoint(1, 'gateway_panel', 2)):
                    self.fail('an exited process has no listener')
        events = self.events()
        self.assertEqual({row['origin'] for row in events if row.get('code') == 'process_exit'},
                         {'desktop_ipc', 'gateway_panel'})
        self.assertFalse(any(row['state'] == 'complete' and row['stage'] in ('pipe', 'listen', 'handshake')
                             for row in events))

    async def test_tool_received_during_approval_query_timeout(self):
        from gateway_shell_interaction import GitDialogueModel
        from nsh_panel_gateway import shell_policy_turn
        model = GitDialogueModel()
        timeout = TimeoutError('private')

        async def call(method, params):
            if method == 'chat.send':
                model.sent = True
                return dict(session_key='private', run_id='private')
            self.assertEqual(method, 'exec.approvals.pending')
            model.future.set_result({'content': '{"success":true}'})
            raise timeout

        with self.assertRaises(TimeoutError) as raised:
            await shell_policy_turn(call, model, self.root, 'gateway_panel', 'auto', None,
                                    journal=self.journal.endpoint(1, 'gateway_panel', 1))
        self.assertIs(raised.exception, timeout)
        events = self.events()
        primary = next(row for row in events if row['state'] == 'failed')
        self.assertEqual((primary['stage'], primary['code']), ('approval_query', 'timeout'))
        self.assertEqual([row['tool'] for row in events if row['stage'] == 'tool_received'], ['success'])
        self.assertNotIn('private', str(events))

    async def test_history_timeout_after_tool(self):
        from gateway_shell_interaction import GitDialogueModel
        from nsh_panel_gateway import shell_policy_turn
        model = GitDialogueModel()

        async def call(method, params):
            if method == 'chat.send':
                model.sent = True
                model.future.set_result({'content': '{"success":true}'})
                return dict(session_key='private', run_id='private')
            self.assertEqual(method, 'chat.history')
            raise TimeoutError('private')

        with self.assertRaises(TimeoutError):
            await shell_policy_turn(call, model, self.root, 'desktop_ipc', 'auto', None,
                                    journal=self.journal.endpoint(1, 'desktop_ipc', 1))
        events = self.events()
        stages = [event['stage'] for event in events]
        self.assertIn('tool_received', stages)
        primary = next(event for event in events if event['state'] == 'failed')
        self.assertEqual(primary['stage'], 'history')
        self.assertNotIn('private', str(events))

    async def test_policy_tool_classes_are_persisted_before_validation(self):
        from gateway_shell_interaction import GitDialogueModel
        from nsh_panel_gateway import shell_policy_turn
        endpoint = self.journal.endpoint(1, 'gateway_panel', 1)
        model = GitDialogueModel()

        async def call(method, params):
            if method == 'chat.send':
                model.sent = True
                model.future.set_result(block)
                return dict(session_key='private', run_id='private')
            return dict(active_run=False, messages=[dict(role='assistant', run_id='private')])

        reasons = []
        for block in (None, {'is_error': True}, {'content': '{}'}, {'content': '{"success":false}'},
                      {'content': 'private'}):
            with self.assertRaises((RuntimeError, ValueError)):
                await shell_policy_turn(call, model, self.root, 'gateway_panel', 'auto', None, journal=endpoint)
            reasons.append([row['tool'] for row in self.events() if 'tool' in row][-1])
        self.assertEqual(len(set(reasons)), 5)
        self.assertNotIn('private', str(self.events()))

    async def test_wrong_location_and_empty_denied_file(self):
        from gateway_shell_interaction import GitDialogueModel
        from nsh_panel_gateway import shell_policy_turn
        endpoint = self.journal.endpoint(1, 'desktop_ipc', 1)
        model = GitDialogueModel()

        async def call(method, params):
            if method == 'chat.send':
                model.sent = True
                command = model.arguments['cmd']
                name = Path(command.split("'", 2)[1]).name if os.name == 'nt' else command.split()[-1]
                wrong = self.root / location / name
                wrong.parent.mkdir(exist_ok=True)
                wrong.write_text('' if denial else 'observed\n')
                model.future.set_result(dict(is_error=True, content='denied') if denial else {'content': '{"success":true}'})
                return dict(session_key='private', run_id='private')
            return dict(active_run=False, messages=[dict(role='assistant', run_id='private')])

        for location, denial in (('wrong', None), ('wrong', 'agent'), ('', None)):
            with self.assertRaisesRegex(RuntimeError, 'unexpected_prompt_or_effect'):
                await shell_policy_turn(call, model, self.root, 'desktop_ipc', 'full', denial, journal=endpoint)
        self.assertEqual(sum(r['stage'] == 'file_check' and r['state'] == 'failed' for r in self.events()), 3)

    async def test_parallel_errors_and_cleanup(self):
        async def worker(origin, error):
            endpoint = self.journal.endpoint(1, origin, 1)
            with endpoint.attempt('policy', tier='auto') as attempt:
                with attempt.phase('request'):
                    raise error

        with self.assertRaises(ExceptionGroup):
            async with asyncio.TaskGroup() as tasks:
                tasks.create_task(worker('gateway_panel', ConnectionError('private')))
                tasks.create_task(worker('desktop_ipc', TimeoutError('private')))
        with self.assertRaises(asyncio.CancelledError):
            with self.journal.phase('verify'):
                raise asyncio.CancelledError('private')
        with self.assertRaises(OSError):
            with self.journal.phase('cleanup'):
                raise OSError('private')
        evidence = self.evidence
        self.journal.finish(evidence)
        secondary = evidence['accompanying']
        self.assertEqual(len(secondary), 1)
        self.assertEqual(evidence['first_failure']['code'], 'disconnected')
        self.assertEqual(secondary[0]['code'], 'timeout')
        self.assertTrue(evidence['cancellations'])
        self.assertEqual(evidence['cleanup'][0]['state'], 'failed')
        self.assertNotIn('private', str(evidence))


@contextmanager
def policy_peers(*, fault=None, content=None):
    """Drive the real policy capture with local, deterministic transport peers."""
    from contextlib import asynccontextmanager, nullcontext
    from types import SimpleNamespace
    import gateway_shell_interaction as gateway
    from nsh_panel_gateway import SHELL_ORIGINS
    model_class = gateway.GitDialogueModel
    models = []

    def model():
        models.append(model_class())
        return models[-1]

    peers = {}

    class Peer:
        def __init__(self, root, endpoint):
            self.root = root
            self.model = models[-1]
            self.origin = endpoint.context['origin']
            self.denied = (*SHELL_ORIGINS, 'global', 'agent')[endpoint.context['group'] - 1]
            self.action = 'allow'
            self.revoked = False

        def resolve(self, value):
            future = self.model.future
            future.get_loop().call_soon_threadsafe(future.set_result, value)

        def write(self):
            command = self.model.arguments['cmd']
            marker = Path(command.split("'", 2)[1]) if os.name == 'nt' else self.root / 'home/.aleph/workspaces/main' / command.split()[-1]
            marker.parent.mkdir(parents=True, exist_ok=True)
            marker.write_text('observed\n')
            self.resolve({'content': content or '{"success":true}'})

        def rpc(self, method, params):
            model = self.model
            if method == 'chat.send':
                self.pending = False
                model.schema, model.bash_description = {}, 'bash'
                if model.arguments is None:
                    self.resolve(None)
                elif 'cmd' not in model.arguments:
                    model.sent = True
                    reason = ('Protected Shell action refused (UnverifiedPolicy)' if 'native_action' in model.arguments
                              else 'invalid protected Bash request')
                    self.resolve(dict(is_error=True, content=reason))
                elif self.action == 'deny' or self.denied in (self.origin, 'global', 'agent'):
                    self.resolve(None)
                else:
                    model.sent = True
                    self.revoked = False
                    if params['exec_tier'] == 'plan':
                        self.resolve(dict(is_error=True, content='planning'))
                    elif params['exec_tier'] == 'ask':
                        self.pending = True
                    else:
                        self.write()
                return dict(session_key='private', run_id='private')
            if method == 'chat.history':
                model.roundtrip_ns = 5000000 if model.sent else None
                if fault == 'timeout' and model.arguments is None:
                    raise TimeoutError('private')
                return dict(active_run=False, messages=[dict(role='assistant', run_id='private')])
            if method == 'exec.approvals.pending':
                if not self.pending:
                    return dict(pending=[])
                return dict(pending=[dict(record=dict(session_key='private', id='private',
                            command='bash: ' + model.arguments['cmd'], allowed_decisions=['allow-once', 'deny']))])
            if method == 'exec.approval.resolve':
                self.pending = False
                if self.revoked and fault == 'stale':
                    self.resolve(dict(is_error=True, content='private denied'))
                elif params['decision'] == 'deny' or self.revoked:
                    self.resolve(dict(is_error=True, content='Shell authority is unavailable or changed (policy)'))
                else:
                    self.write()
                return dict(ok=True)
            if method == 'config.update_tool_permissions':
                self.action = params['panel_ingress'][self.origin]['overrides']['bash']
                self.revoked |= self.action == 'deny'
            elif method != 'config.get_tool_permissions':
                raise AssertionError(method)
            return {'panel_ingress': {name: {k: {'overrides': {'bash': self.action if name == self.origin else 'deny'}}
                    for k in ('effective', 'configured')} for name in SHELL_ORIGINS}}

        async def result(self, method, params=None):
            if method == 'gateway.ticket.create':
                return {'ticket': 'private'}
            value = self.rpc(method, params)
            await asyncio.sleep(0)
            return value

        async def call(self, method, params):
            return {'result': {'authorized': True}}

    @contextmanager
    def desktop(server, root, config, env, *, journal, **kwargs):
        for stage in ('host', 'pipe' if os.name == 'nt' else 'connect', 'handshake'):
            with journal.phase(stage):
                pass
        yield Peer(root, journal).rpc, SimpleNamespace(pid=123, poll=lambda: None)

    @asynccontextmanager
    async def start(server, root, config, port, env, *, journal):
        for stage in ('host', 'listen', 'handshake'):
            with journal.phase(stage):
                pass
        peers[port] = Peer(root, journal)
        yield peers[port], 123

    async def connect(port):
        return nullcontext(peers[port])

    with patch.object(gateway, 'GitDialogueModel', model), patch.object(gateway, 'start_gateway', start), \
            patch.object(gateway, 'connect_socket', connect), patch.object(probe, 'Gateway', lambda peer: peer), \
            patch('nsh_desktop_ipc_smoke.shell_policy_desktop', desktop):
        yield


class PolicyRunTests(unittest.TestCase):
    def run_policy(self, capture, *, gateway_only=False):
        from types import SimpleNamespace
        from policy_evidence import DIGESTS
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        args = SimpleNamespace(out=root, binary=Path(__file__), gateway_only=gateway_only)
        with patch.object(probe, 'build_evidence', return_value=dict.fromkeys(DIGESTS, 'b' * 64)), \
                patch.object(probe, 'capture_policy', new=capture):
            status = probe.policy(args)
        self.assertNotIn(b'private', b''.join(file.read_bytes() for file in root.iterdir()))
        return status, json.loads((root / 'policy.json').read_bytes()), root

    def test_policy_history_timeout_preserves_legacy_failure(self):
        from gateway_shell_interaction import GitDialogueModel
        from nsh_panel_gateway import shell_policy_turn

        for polls, code in ((0, 'timeout'), (1, 'history_unsettled')):
            with self.subTest(polls=polls):
                model = GitDialogueModel()
                remaining = polls

                async def call(method, params):
                    nonlocal remaining
                    if method == 'chat.send':
                        model.sent = True
                        model.future.set_result({'content': '{"success":true}'})
                        return dict(session_key='private', run_id='private')
                    self.assertEqual(method, 'chat.history')
                    if remaining:
                        remaining -= 1
                        return dict(active_run=True)
                    raise TimeoutError('private')

                async def capture(*args, journal, **kwargs):
                    with tempfile.TemporaryDirectory() as root:
                        scope = journal.endpoint(1, 'gateway_panel', 1)
                        async with asyncio.TaskGroup() as tasks:
                            tasks.create_task(shell_policy_turn(call, model, Path(root), 'gateway_panel',
                                                                'auto', None, journal=scope))

                status, receipt, _ = self.run_policy(capture, gateway_only=True)
                self.assertEqual(status, 1)
                primary = receipt['first_failure']
                self.assertEqual((primary['stage'], primary['code']), ('history', code))
                self.assertEqual(receipt['failure'], 'TimeoutError')

    def test_policy_group_failure_retains_second_cause(self):
        async def capture(*args, **kwargs):
            raise ExceptionGroup('private', [ConnectionError('private'), TimeoutError('private')])
        status, receipt, _ = self.run_policy(capture)
        self.assertEqual(status, 1)
        self.assertEqual(receipt['first_failure']['errors'], ['disconnected', 'timeout'])

    def test_no_fake_success(self):
        async def capture(*args, **kwargs):
            pass
        status, receipt, _ = self.run_policy(capture)
        self.assertEqual(status, 1)
        self.assertEqual(receipt['status'], 'failed')

    def test_recording_failure_stops_requests_and_releases_resources(self):
        actions = []

        async def capture(*args, journal, **kwargs):
            journal._file.close()
            try:
                with journal.phase('fixture'):
                    actions.append('fixture')
            finally:
                with journal.phase('cleanup'):
                    actions.append('cleanup')

        status, receipt, _ = self.run_policy(capture)
        self.assertEqual((status, actions), (1, ['cleanup']))
        self.assertEqual(receipt['failure'], 'recording_failed')

    def test_single_peer_disconnect_cancels_sibling(self):
        async def capture(*args, journal, **kwargs):
            async def worker(origin):
                with journal.endpoint(1, origin, 1).attempt('policy', tier='ask') as turn:
                    with turn.phase('request'):
                        if origin == 'gateway_panel':
                            raise RuntimeError('Gateway disconnected while handling chat.send')
                        await asyncio.sleep(10)
            try:
                async with asyncio.TaskGroup() as tasks:
                    for origin in ('desktop_ipc', 'gateway_panel'):
                        tasks.create_task(worker(origin))
            finally:
                with journal.phase('cleanup'):
                    raise OSError('private')

        status, receipt, root = self.run_policy(capture)
        self.assertEqual(status, 1)
        self.assertEqual(receipt['first_failure']['code'], 'disconnected')
        self.assertEqual(receipt['first_failure']['origin'], 'gateway_panel')
        self.assertEqual(receipt['accompanying'], [])
        self.assertEqual(receipt['cancellations'][0]['origin'], 'desktop_ipc')
        self.assertEqual(receipt['cleanup'][0]['state'], 'failed')
        from policy_evidence import inspect_policy
        self.assertNotEqual(inspect_policy(root), 0)

    def test_cleanup_only_and_interruption(self):
        for error in (OSError('private'), KeyboardInterrupt('private'), asyncio.CancelledError('private')):
            async def capture(*args, journal, **kwargs):
                with journal.phase('cleanup' if isinstance(error, OSError) else 'verify'):
                    raise error
            status, receipt, _ = self.run_policy(capture)
            self.assertEqual(status, 1)
            if isinstance(error, OSError):
                self.assertIsNone(receipt['first_failure'])
                self.assertEqual(receipt['cleanup'][0]['code'], 'cleanup_failed')
            elif isinstance(error, asyncio.CancelledError):
                self.assertTrue(receipt['cancellations'])
            else:
                self.assertEqual(receipt['first_failure']['stage'], 'verify')

    def test_transport_disconnects(self):
        import io
        from unittest.mock import AsyncMock
        from nsh_s2_shell.desktop_ipc import read_packet
        from websockets.exceptions import ConnectionClosedError
        from websockets.frames import Close

        for data in (b'', b'xx', b'\x00\x00\x00\x03x', 'send', 'receive'):
            async def capture(*args, journal, **kwargs):
                with journal.phase('connect'):
                    if isinstance(data, bytes):
                        read_packet(io.BytesIO(data).read, 'private')
                    else:
                        socket = AsyncMock()
                        operation = socket.send if data == 'send' else socket.__aiter__
                        operation.side_effect = ConnectionClosedError(Close(1011, 'private'), None)
                        await probe.Gateway(socket).call('private')

            with self.subTest(data=data):
                status, receipt, _ = self.run_policy(capture)
                self.assertEqual(status, 1)
                self.assertEqual(receipt['first_failure']['code'], 'disconnected')

    def test_matrix_and_read_only_replay(self):
        from nsh_panel_gateway import SHELL_ORIGINS
        from policy_evidence import inspect_policy
        malformed = ('{"success":false,"success":true}', '{"success":true,"x":NaN}',
                     '{"success":true,"x":Infinity}')
        large = json.dumps(dict(success=True, stdout='x' * 65536))
        actual = probe.capture_policy
        web = ('gateway_panel',)
        for order, fault in ((None, None), (SHELL_ORIGINS[::-1], None), (web, None), (web, 'stale'), (web, 'timeout'),
                             *((web, value) for value in (*malformed, large))):
            single = order == ('gateway_panel',)

            async def capture(*args, **kwargs):
                kwargs['startup_order'] = order
                await actual(*args, **kwargs)

            content = fault if fault in (*malformed, large) else None
            with policy_peers(fault=fault, content=content), \
                    patch('nsh_desktop_ipc_smoke.desktop_network_listeners', return_value=0):
                status, receipt, root = self.run_policy(capture, gateway_only=single)
            if fault in malformed:
                self.assertEqual(status, 1)
                self.assertIn(b'"tool":"invalid_json"', (root / 'policy.events.jsonl').read_bytes())
                self.assertNotEqual(inspect_policy(root), 0)
                continue
            if fault == large:
                self.assertIn(b'"tool":"oversized_content"', (root / 'policy.events.jsonl').read_bytes())
            elif fault:
                self.assertEqual(status, 1)
                expected = 'shell_policy_stale_approval_reason' if fault == 'stale' else 'gateway_panel_turn_history_timeout'
                self.assertEqual(receipt['failure'], expected)
                self.assertEqual(receipt['accompanying'], [])
                self.assertNotEqual(inspect_policy(root), 0)
                continue
            self.assertEqual(status, 0, receipt['first_failure'])
            self.assertEqual(len(receipt['turns']), 7 if single else 14)
            self.assertEqual(receipt['desktop_tcp_samples'], [] if single else [0] * 8)
            self.assertEqual(len(receipt['attempts']), 16 if single else 32)
            self.assertEqual(receipt['denied_effects'], 0)
            events = [json.loads(row) for row in (root / 'policy.events.jsonl').read_bytes().splitlines()]
            starts = [r['origin'] for r in events if r['stage'] == 'fixture' and r['state'] == 'start']
            self.assertEqual(starts, list(order or SHELL_ORIGINS) * 4)
            before = {p: p.read_bytes() for p in root.iterdir()}
            self.assertEqual(inspect_policy(root), 0)
            self.assertEqual(before, {p: p.read_bytes() for p in root.iterdir()})


if __name__ == '__main__':
    unittest.main()
