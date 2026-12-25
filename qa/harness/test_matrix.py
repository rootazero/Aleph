"""Tests for the harness matrix controller.

The controller is exercised with a scripted runner and a host double, so the
schedule, the seeded rotation, the host lifecycle, the separated warmup file
and the failure capture are verified without a Core binary, without cargo and
without a real IPC socket.
"""
import contextlib
import io
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest

QA = Path(__file__).resolve().parents[1]
HARNESS = Path(__file__).parent
if str(HARNESS) not in sys.path:
    sys.path.insert(0, str(HARNESS))

import e2e
import matrix
import replay


class FakeHost:
    """A host double that only records its lifecycle."""

    def __init__(self, server, output, version="current", exec_ask=False):
        self.server = Path(server)
        self.output = Path(output)
        self.version = version
        self.exec_ask = exec_ask
        self.started = 0
        self.stopped = 0

    def start(self):
        self.started += 1
        return self

    def stop(self):
        self.stopped += 1


class FakeRunner:
    """A runner double that records every attempt and never overlaps."""

    def __init__(self, status=replay.STATUS_SUCCEEDED, raises_for=()):
        self.status = status
        self.raises_for = set(raises_for)
        self.calls = []
        self.ipc_dirs = []
        self.active = 0
        self.overlapped = False

    def __call__(self, server, case, output, *, version, mode, cache, pair_id, host=None):
        self.active += 1
        if self.active > 1:
            self.overlapped = True
        try:
            self.calls.append({"server": Path(server), "case": case,
                               "output": Path(output), "version": version,
                               "mode": mode, "cache": cache, "pair_id": pair_id,
                               "host": host})
            self.ipc_dirs.append(os.environ.get("ALEPH_QA_IPC_DIR"))
            if version in self.raises_for:
                raise RuntimeError(f"runner exploded for {version}")
            return e2e.new_row(version, case, mode, cache, pair_id, self.status, 1.0)
        finally:
            self.active -= 1


class FakeHostFactory:
    """Creates host doubles and remembers them."""

    def __init__(self, fail_for=()):
        self.fail_for = set(fail_for)
        self.hosts = []

    def __call__(self, server, output, version="current", exec_ask=False):
        host = FakeHost(server, output, version=version, exec_ask=exec_ask)
        if version in self.fail_for:
            def broken_start():
                host.started += 1
                raise RuntimeError(f"cannot boot {version}")
            host.start = broken_start
        self.hosts.append(host)
        return host


class ParseServersTest(unittest.TestCase):
    def test_parses_role_and_path(self):
        servers = matrix.parse_servers(["baseline=/tmp/a", "candidate=/tmp/b"])
        self.assertEqual(list(servers), ["baseline", "candidate"])
        self.assertEqual(servers["baseline"], Path("/tmp/a"))

    def test_rejects_malformed_value(self):
        with self.assertRaises(ValueError):
            matrix.parse_servers(["baseline"])

    def test_rejects_duplicate_role(self):
        with self.assertRaises(ValueError):
            matrix.parse_servers(["baseline=/tmp/a", "baseline=/tmp/b"])

    def test_requires_a_server(self):
        with self.assertRaises(ValueError):
            matrix.parse_servers([])


class RotationTest(unittest.TestCase):
    def test_two_roles_alternate_the_order(self):
        roles = ["baseline", "candidate"]
        first = matrix.rotation(roles, 0)
        second = matrix.rotation(roles, 1)
        self.assertNotEqual(first, second)
        self.assertEqual(sorted(first), sorted(roles))

    def test_three_roles_cover_every_order(self):
        roles = ["historical", "baseline", "candidate"]
        orders = [tuple(matrix.rotation(roles, index)) for index in range(3)]
        self.assertEqual(len(set(orders)), 3)

    def test_same_seed_gives_the_same_order(self):
        roles = ["baseline", "candidate"]
        self.assertEqual(matrix.rotation(roles, 2, seed=7),
                         matrix.rotation(roles, 2, seed=7))

    def test_a_different_seed_changes_the_base_order(self):
        roles = ["a", "b", "c"]
        orders = {tuple(matrix.rotation(roles, 0, seed=seed)) for seed in range(5)}
        self.assertGreater(len(orders), 1)


class PlanTest(unittest.TestCase):
    def test_slot_counts_per_batch_and_scenario(self):
        roles = ["baseline", "candidate"]
        groups = matrix.build_groups(roles, ["direct_answer"], batches=2, cold=5,
                                     warmup=3, hot=30)
        self.assertEqual(len(groups), 2)
        for group in groups:
            slots = group["slots"]
            self.assertEqual(len(slots), (5 + 3 + 30) * 2)
            self.assertEqual(len([s for s in slots if s["phase"] == "cold"]), 10)
            self.assertEqual(len([s for s in slots if s["phase"] == "warmup"]), 6)
            self.assertEqual(len([s for s in slots if s["phase"] == "hot"]), 60)

    def test_pair_slots_are_unique(self):
        roles = ["baseline", "candidate"]
        groups = matrix.build_groups(roles, ["direct_answer"], batches=2, cold=2,
                                     warmup=1, hot=2)
        seen = set()
        for group in groups:
            for slot in group["slots"]:
                key = (slot["version"], slot["phase"], slot["scenario"], slot["pair_id"])
                self.assertNotIn(key, seen)
                seen.add(key)

    def test_warmup_uses_its_own_pair_ids(self):
        groups = matrix.build_groups(["baseline"], ["direct_answer"], batches=1,
                                     cold=1, warmup=1, hot=1)
        pairs = {slot["phase"]: slot["pair_id"] for slot in groups[0]["slots"]}
        self.assertNotEqual(pairs["warmup"], pairs["cold"])


class RunMatrixTest(unittest.TestCase):
    def setUp(self):
        self.folder = tempfile.TemporaryDirectory()
        self.out = Path(self.folder.name) / "out"
        self.server = Path(self.folder.name) / "aleph-server"
        self.server.write_bytes(b"fake-core")
        self.addCleanup(self.folder.cleanup)

    def run_controller(self, runner=None, hosts=None, **kwargs):
        runner = runner or FakeRunner()
        hosts = hosts or FakeHostFactory()
        options = dict(batches=1, cold=2, warmup=1, hot=2, seed=20251225,
                       cases=["direct_answer"])
        options.update(kwargs)
        summary = matrix.run_matrix({"baseline": self.server,
                                     "candidate": self.server},
                                    options.pop("cases"), self.out,
                                    runner=runner, host_factory=hosts, **options)
        return summary, runner, hosts

    def test_measured_rows_land_in_rows_jsonl(self):
        summary, runner, _ = self.run_controller()
        rows = [json.loads(line) for line
                in (self.out / matrix.ROWS_FILE).read_text().splitlines() if line.strip()]
        self.assertEqual(len(rows), 2 * (2 + 2))
        self.assertEqual(summary["attempted"], len(rows))
        self.assertEqual(summary["failed"], 0)

    def test_warmup_rows_are_kept_separate(self):
        summary, runner, _ = self.run_controller()
        warmup = [json.loads(line) for line
                  in (self.out / matrix.WARMUP_FILE).read_text().splitlines() if line.strip()]
        self.assertEqual(len(warmup), 2 * 1)
        self.assertEqual(summary["warmup"], len(warmup))
        measured = (self.out / matrix.ROWS_FILE).read_text()
        self.assertNotIn("warmup", measured)

    def test_one_hot_host_per_version_and_scenario_and_batch(self):
        _, runner, hosts = self.run_controller()
        self.assertEqual(len(hosts.hosts), 2)
        self.assertEqual(len({host.output for host in hosts.hosts}), 2)
        for host in hosts.hosts:
            self.assertEqual(host.started, 1)
            self.assertEqual(host.stopped, 1)
        hot_calls = [call for call in runner.calls
                     if call["mode"] == "hot" and "w" not in call["pair_id"]]
        self.assertEqual(len(hot_calls), 4)
        self.assertEqual(len({id(call["host"]) for call in hot_calls}), 2)

    def test_cold_attempts_never_share_a_host(self):
        _, runner, hosts = self.run_controller()
        cold_calls = [call for call in runner.calls if call["mode"] == "cold"]
        self.assertEqual(len(cold_calls), 4)
        self.assertTrue(all(call["host"] is None for call in cold_calls))
        self.assertEqual(len([host for host in hosts.hosts if host.started]), 2)

    def test_the_approval_cases_get_the_ask_policy(self):
        _, _, hosts = self.run_controller(cases=["cancel", "direct_answer"])
        self.assertEqual(len(hosts.hosts), 4)
        self.assertEqual(len([host for host in hosts.hosts if host.exec_ask]), 2)
        self.assertEqual(len([host for host in hosts.hosts if not host.exec_ask]), 2)

    def test_the_versions_rotate_inside_a_pair(self):
        _, runner, _ = self.run_controller(cold=2, warmup=0, hot=2)
        orders = []
        for call in runner.calls:
            if call["mode"] != "hot":
                continue
            orders.append((call["pair_id"], call["version"]))
        by_pair = {}
        for pair_id, version in orders:
            by_pair.setdefault(pair_id, []).append(version)
        first = by_pair["b1p1"]
        second = by_pair["b1p2"]
        self.assertNotEqual(first, second)
        self.assertEqual(sorted(first), ["baseline", "candidate"])

    def test_only_one_attempt_runs_at_a_time(self):
        _, runner, _ = self.run_controller()
        self.assertFalse(runner.overlapped)

    def test_every_attempt_gets_an_isolated_ipc_dir(self):
        _, runner, _ = self.run_controller()
        self.assertTrue(all(runner.ipc_dirs))
        self.assertTrue(all(len(path) < 60 for path in runner.ipc_dirs))
        hot = [path for path, call in zip(runner.ipc_dirs, runner.calls)
               if call["mode"] == "hot"]
        self.assertEqual(len(set(hot)), 2)

    def test_a_host_that_cannot_boot_is_recorded_not_raised(self):
        runner = FakeRunner()
        hosts = FakeHostFactory(fail_for=["candidate"])
        summary, _, _ = self.run_controller(runner=runner, hosts=hosts)
        self.assertEqual(summary["failed"], 2)
        rows = [json.loads(line) for line
                in (self.out / matrix.ROWS_FILE).read_text().splitlines() if line.strip()]
        failed = [row for row in rows if row["status"] == replay.STATUS_FAILED]
        self.assertEqual(len(failed), 2)
        self.assertTrue(all("cannot boot" in row["reason"] for row in failed))

    def test_a_runner_failure_is_captured(self):
        runner = FakeRunner(raises_for=["candidate"])
        summary, _, _ = self.run_controller(runner=runner)
        self.assertEqual(summary["failed"], 4)
        rows = [json.loads(line) for line
                in (self.out / matrix.ROWS_FILE).read_text().splitlines() if line.strip()]
        failed = [row for row in rows if row["status"] == replay.STATUS_FAILED]
        self.assertTrue(all("runner exploded" in row["reason"] for row in failed))

    def test_the_summary_lists_the_failures(self):
        runner = FakeRunner(raises_for=["candidate"])
        summary, _, _ = self.run_controller(runner=runner)
        self.assertTrue(summary["failures"])
        self.assertTrue(all("reason" in failure for failure in summary["failures"]))


class EnvironmentTest(unittest.TestCase):
    def test_the_environment_file_records_the_binary_hashes(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            binary = root / "aleph-server"
            binary.write_bytes(b"aleph-server-binary")
            servers = {"baseline": binary}
            matrix.write_environment(root / "environment.json", servers,
                                     {"seed": 1}, root=root)
            data = json.loads((root / "environment.json").read_text())
            self.assertEqual(data["servers"]["baseline"]["sha256"],
                             matrix.file_sha256(binary))
            self.assertEqual(data["run"]["seed"], 1)

    def test_a_missing_binary_is_recorded_without_a_hash(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            matrix.write_environment(root / "environment.json",
                                     {"baseline": root / "missing"}, {}, root=root)
            data = json.loads((root / "environment.json").read_text())
            self.assertIsNone(data["servers"]["baseline"]["sha256"])

    def test_the_ipc_dir_is_short_and_unique(self):
        first = matrix.make_ipc_dir()
        second = matrix.make_ipc_dir()
        try:
            self.assertNotEqual(first, second)
            self.assertTrue(first.is_dir())
            self.assertLess(len(str(first)), 60)
        finally:
            matrix.remove_ipc_dir(first)
            matrix.remove_ipc_dir(second)


class CommandLineTest(unittest.TestCase):
    def setUp(self):
        self.folder = tempfile.TemporaryDirectory()
        self.addCleanup(self.folder.cleanup)

    def run_main(self, argv):
        """Run the command line without its report on the test output."""
        captured = io.StringIO()
        with contextlib.redirect_stdout(captured), contextlib.redirect_stderr(captured):
            code = matrix.main(argv)
        return code, captured.getvalue()

    def test_an_existing_out_directory_is_refused(self):
        out = Path(self.folder.name) / "out"
        out.mkdir()
        with self.assertRaises(SystemExit) as raised:
            self.run_main(["--server", "baseline=/bin/true", "--out", str(out),
                           "--cases", "direct_answer", "--batches", "1",
                           "--cold", "1", "--warmup", "0", "--hot", "1"])
        self.assertEqual(raised.exception.code, 2)

    def test_a_missing_binary_is_reported_as_missing(self):
        out = Path(self.folder.name) / "out"
        code, _ = self.run_main(["--server", "baseline=/nonexistent/aleph-server",
                                 "--server", "candidate=/nonexistent/aleph-server",
                                 "--out", str(out), "--cases", "direct_answer",
                                 "--batches", "1", "--cold", "1", "--warmup", "0",
                                 "--hot", "1"])
        self.assertEqual(code, 1)
        rows = [json.loads(line) for line
                in (out / matrix.ROWS_FILE).read_text().splitlines() if line.strip()]
        self.assertEqual(len(rows), 4)
        self.assertTrue(all(row["status"] == replay.STATUS_MISSING_SERVER
                            for row in rows))
        self.assertTrue((out / matrix.ENVIRONMENT_FILE).is_file())
        self.assertTrue((out / matrix.SUMMARY_FILE).is_file())

    def test_an_unknown_case_is_refused(self):
        out = Path(self.folder.name) / "out"
        with self.assertRaises(SystemExit) as raised:
            self.run_main(["--server", "baseline=/bin/true", "--out", str(out),
                           "--cases", "not_a_case"])
        self.assertEqual(raised.exception.code, 2)


if __name__ == "__main__":
    unittest.main()
