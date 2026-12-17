import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from mode_round2 import core_shards as shards


class Shards(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        for i in range(2):
            part = self.root / str(i)
            part.mkdir()
            shards.executable(part).write_bytes(b"test")
            (part / "sha256").write_text(hashlib.sha256(b"test").hexdigest())
            (part / "all").write_text(f"shared: test\ncase{i}: test\n")
            (part / "ignored").write_text("shared: test\n")

    def exercise(self, second="test case1 ... ok\n"):
        def fake(cmd, env, stdout, stderr):
            self.assertEqual(
                Path(env["HOME"]), self.root / "tmp" / ("h" + cmd[0].parent.name)
            )
            self.assertNotEqual(env["HOME"], env["TMPDIR"])
            if cmd[0].parent.name == "0":
                stdout.write(b"test shared ... ignored\ntest case0 ... ok\n")
            else:
                self.assertEqual(cmd[-2:], ["--skip", "shared"])
                stdout.write(second.encode())
            return 0

        with (
            patch.dict(shards.os.environ, ALEPH_QA_TMP_ROOT=str(self.root / "tmp")),
            patch.object(shards.sp, "call", fake),
            patch.object(shards.sp, "check_output", return_value="bin/cargo"),
        ):
            return shards.run(self.root, None, 2)

    @unittest.skipUnless(shards.os.name == "nt", "Windows ACLs")
    def test_windows_provider_temp_inherits_private_parent(self):
        with patch.dict(shards.os.environ, ALEPH_QA_TMP_ROOT=str(self.root / "private")):
            root = shards.create_temp_root(self.root)
        env = shards.test_environment(self.root / "0", root, 3)
        for path in (root, env["TEMP"]):
            acl = shards.sp.check_output(["icacls.exe", path])
            self.assertIn(b"(I)", acl)

    def test_windows_temp_aliases(self):
        env = shards.test_environment(self.root / "0", self.root, 3, windows=True)
        for key in ("TMP", "TEMP"):
            self.assertEqual(env[key], env["TMPDIR"])
        self.assertEqual(Path(env["TEMP"]), self.root / "3")
        self.assertEqual(env["GIT_CONFIG_COUNT"], "1")
        self.assertEqual(env["GIT_CONFIG_KEY_0"], "core.longpaths")
        self.assertEqual(env["GIT_CONFIG_VALUE_0"], "true")

    def test_focus_requires_exact_names(self):
        from mode_round2.windows_focus import checked_results

        for text in (
            "",
            "test other ... ok",
            "test a ... ignored",
            "test a ... ok\ntest a ... ok",
        ):
            with self.assertRaises(ValueError):
                checked_results(text, {"a"}, 0)
        self.assertEqual(checked_results("test a ... ok", {"a"}, 0), {"a": "ok"})

    def test_child_failure_output_does_not_duplicate_outer_test(self):
        self.assertTrue(
            self.exercise(
                "test case1 ... FAILED\n\nfailures:\n\ntest case1 ... FAILED\n"
            )
        )
        result = json.loads((self.root / "1/summary.json").read_text())
        self.assertEqual(result["failed"], ["case1"])
        self.assertEqual(result["duplicates"], 0)

    def test_counts_overlapping_ignored_test_once(self):
        self.assertFalse(self.exercise())
        self.assertEqual(shards.inventory(self.root / "core.ignored"), {"shared"})
        self.assertEqual(len(shards.inventory(self.root / "core.all")), 3)

    def test_exit_zero_does_not_hide_missing_and_duplicate_tests(self):
        self.assertTrue(self.exercise("test other ... ok\ntest other ... ok\n"))
        result = json.loads((self.root / "1/summary.json").read_text())
        self.assertEqual(result["missing"], ["case1"])
        self.assertEqual(result["duplicates"], 1)
        self.assertEqual(result["unexpected"], ["other"])

    def test_conflicting_ignored_status_is_rejected(self):
        (self.root / "1/ignored").write_text("")
        with self.assertRaisesRegex(ValueError, "inconsistent ignored"):
            self.exercise()

    def test_rejects_truncated_or_contaminated_inventory(self):
        path = self.root / "0/all"
        for tail in ("3 tests, 0 benchmarks", "unexpected", "2 tests, 1 benchmark"):
            with self.subTest(tail=tail), self.assertRaises(ValueError):
                path.write_text(f"a: test\nb: test\n\n{tail}\n")
                shards.inventory(path)
        path.write_text("a: test\n\n1 test, 0 benchmarks\n")
        self.assertEqual(shards.inventory(path), {"a"})

    def test_snapshot_inventory_matches_target_os(self):
        for platform in ("linux", "darwin", "freebsd14", "win32"):
            with self.subTest(platform=platform):
                names = shards.expected_additions(platform)
                for name in (
                    "shell_publisher_barrier_catches_late_notices",
                    "retired_input_rejects_first_late_descriptor",
                    "cancel_fences_before_close",
                ):
                    self.assertEqual(name in names, platform == "linux", name)
                self.assertEqual("windows_dual_requires_tcp_but_desktop_only_authenticates_without_it" in names, platform == "win32")
                self.assertEqual(
                    sum(name.startswith("equal_stat_") for name in names),
                    2 if platform in ("linux", "darwin") else 0,
                )
                self.assertEqual(
                    "replaced_fifo_is_rejected_without_waiting_for_a_writer" in names,
                    platform != "win32",
                )

    def test_wrong_binary_is_rejected(self):
        shards.executable(self.root / "0").write_bytes(b"other")
        with self.assertRaisesRegex(ValueError, "wrong binary"):
            self.exercise()
