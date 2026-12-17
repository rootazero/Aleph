import hashlib
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from mode_round2 import evidence


ROOT = Path(__file__).resolve().parents[1]
HISTORY = ROOT / "docs/superpowers/runs/2026-12-13-mode-performance-and-size/rust-results.json"
SERVER = hashlib.sha256(b"server").hexdigest()


def trial(run):
    events = [
        ("None", f"run_id {run}"),
        (1, "received"),
        (1, "dispatch route"),
        (1, "first_text route"),
        (1, "network route flash stop 12 1 2.0 3.0 4"),
        (1, "label_checked"),
        (1, "raw_mode work"),
        (1, "flushed"),
        (2, "received"),
        (2, "flushed"),
        (3, "received"),
        (3, "dispatch execution"),
        (3, "first_text execution"),
        ("None", f"client_content {run}"),
        (3, "network execution flash stop 10 2 1.0 2.0 7"),
        (3, "flushed"),
        ("None", "first_ms 30.1 work model answer_ok True []"),
        ("None", "route_ms 10 exit 0"),
    ]
    return "".join(
        f"{event} request {req} ns {i}\n" for i, (req, event) in enumerate(events, 1)
    ) + ("client_exit 0\nclient_exit 0\n")


def shard(name, outcome="ok"):
    return (
        f"running 1 test\ntest {name} ... {outcome}\n\n"
        f"test result: ok. {int(outcome == 'ok')} passed; 0 failed; "
        f"{int(outcome == 'ignored')} ignored; 0 measured; 1 filtered out; finished in 0.00s\n"
    )


class EvidenceTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(dir=ROOT)
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.suite = {"list": ["all", 0], "ignored": ["ignored", 0], "shards": [["a", 0], ["b", 0]]}
        self.manifest = {
            "sha256": {},
            "suites": {"core": self.suite},
            "server": "server",
            "model": "flash",
            "live": ["live", 0],
            "plugin": ["plugin", 0],
        }
        self.plugin = {
            "old": "A",
            "new": "B",
            "old_name": [],
            "captured_lease": [],
            "in_flight": ["A"],
            "pending_approval": [],
            "fresh": ["B"],
        }
        self.live = f"sha256 {SERVER}\n" + "".join(trial(run) for run in "xyz")
        self.put("server", "server")
        self.put("all", "mod::a: test\nmod::b: test\n\n2 tests, 0 benchmarks\n")
        self.put("ignored", "mod::b: test\n\n1 test, 0 benchmarks\n")
        self.put("a", shard("mod::a"))
        self.put("b", shard("mod::b", "ignored"))
        self.put("live", self.live)
        self.put("plugin", json.dumps(self.plugin))

    def put(self, path, text):
        data = text.encode()
        (self.root / path).write_bytes(data)
        self.manifest["sha256"][path] = hashlib.sha256(data).hexdigest()

    def check(self):
        (self.root / "evidence.json").write_text(json.dumps(self.manifest), encoding="utf8")
        return evidence.verify(self.root)

    def test_complete(self):
        self.assertEqual(self.check(), {"core": {"passed": 1, "ignored": 1}})

    def test_cli(self):
        self.check()
        command = [sys.executable, "-B", evidence.__file__, str(self.root)]
        result = subprocess.run(command, capture_output=True, text=True, check=True)
        self.assertEqual(json.loads(result.stdout)["core"], {"passed": 1, "ignored": 1})
        (self.root / "b").write_bytes(b"")
        self.assertEqual(subprocess.run(command, capture_output=True).returncode, 1)

    def test_capture_reuse(self):
        self.manifest["suites"]["helpers"] = self.suite
        self.assertRaises(ValueError, self.check)

    def test_empty_ignored_list(self):
        self.put("ignored", "0 tests, 0 benchmarks\n")
        self.put("b", shard("mod::b"))
        self.assertEqual(self.check(), {"core": {"passed": 2, "ignored": 0}})

    def test_missing_shard(self):
        self.suite["shards"].pop()
        self.assertRaises(ValueError, self.check)

    def test_invalid_results(self):
        for result in [
            shard("mod::a"),
            shard("mod::z"),
            shard("mod::b"),
            shard("mod::b", "FAILED"),
            shard("mod::b", "ignored").split("test result")[0],
            shard("mod::b", "ignored").replace("1 ignored", "0 ignored"),
            shard("mod::b", "ignored").replace("1 filtered", "2 filtered"),
        ]:
            with self.subTest(result=result):
                self.put("b", result)
                self.assertRaises(ValueError, self.check)

    def test_invalid_inventory(self):
        for text in [
            "",
            "a: test\na: test\n2 tests, 0 benchmarks",
            "mod::a: test\n2 tests, 0 benchmarks",
            "mod::a: test\nmod::b: test",
        ]:
            with self.subTest(text=text):
                self.put("all", text)
                self.assertRaises(ValueError, self.check)

    def test_nonzero_or_missing_exit(self):
        for status in [101, None, False, "0"]:
            self.suite["list"][1] = status
            self.assertRaises(ValueError, self.check)

    def test_wrong_digest(self):
        (self.root / "server").write_bytes(b"other")
        self.assertRaises(ValueError, self.check)
        self.put("server", "other")
        self.assertRaises(ValueError, self.check)

    def test_unpinned_log(self):
        del self.manifest["sha256"]["b"]
        self.assertRaises(ValueError, self.check)

    def test_replaced_plugin(self):
        for key, value in [
            ("new", "A"),
            ("old_name", ["B"]),
            ("captured_lease", ["A"]),
            ("in_flight", ["A", "B"]),
            ("pending_approval", ["B"]),
            ("fresh", []),
        ]:
            with self.subTest(key=key):
                self.put("plugin", json.dumps({**self.plugin, key: value}))
                self.assertRaises(ValueError, self.check)

    def test_trace_exit_rows_require_success_and_no_request(self):
        for row in ("client_exit 0 request None ns 42", "client_exit 1 request None ns 42",
                    "client_exit 0 request 2 ns 42", "client_exit 0 request None ns NaN"):
            with self.subTest(row=row):
                text = self.live.replace("client_exit 0", row)
                if row == "client_exit 0 request None ns 42":
                    evidence.verify_live(text, SERVER, self.manifest["model"])
                else:
                    with self.assertRaises(ValueError):
                        evidence.verify_live(text, SERVER, self.manifest["model"])

    def test_live_correlation(self):
        for before, after in [
            ("client_content x", "client_content y"),
            ("ns 3\n", "ns 1\n"),
            ("label_checked request 1 ns 6\n", ""),
            ("raw_mode work", "raw_mode chat"),
            ("flushed request 2", "flushed request 3"),
            ("flash stop", "other stop"),
            ("3.0 4 request", "3.0 3 request"),
            (
                "first_text execution request 3 ns 13\nclient_content x request None ns 14",
                "client_content x request None ns 13\nfirst_text execution request 3 ns 14",
            ),
            ("route_ms 10", "route_ms None"),
            ("client_exit 0", "client_exit 1"),
            ("flushed", "failed"),
            (trial("y"), trial("x")),
            (trial("z"), ""),
        ]:
            with self.subTest(before=before):
                self.put("live", self.live.replace(before, after, 1))
                self.assertRaises(ValueError, self.check)

    def test_history_is_failure_inventory_only(self):
        data = json.loads(HISTORY.read_bytes())
        failures = evidence.windows_failures(data)
        self.assertEqual(len(failures), 31)
        self.assertEqual(sum("local_ipc" in name for name in failures), 20)
        data["windows"]["runpart2"]["failures"][0] = data["windows"]["runpart0"]["failures"][0]
        self.assertRaises(ValueError, evidence.windows_failures, data)
