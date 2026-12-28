"""Run after cargo build --locked -p aleph-slot-api --example sandbox_reference."""

import json
from pathlib import Path
import select
import subprocess
import unittest


FIXTURES = Path(__file__).with_name("reference-adapter")
BINARY = Path(__file__).resolve().parents[2] / "target/debug/examples/sandbox_reference"
HELLO = {"type": "hello", "protocol": "aleph.sandbox.v1", "id": "reference"}
STARTED = {"type": "started", "execution_id": "case-1"}
FINISHED = {
    "type": "finished", "execution_id": "case-1", "cleanup": "confirmed",
    "stdout_truncated_bytes": 0, "stderr_truncated_bytes": 0, "drain_incomplete": False,
}
LIMIT = 1024 * 1024


def line(frame):
    return json.dumps(frame).encode() + b"\n"


class ReferenceAdapter(unittest.TestCase):
    def setUp(self):
        self.request = json.loads((FIXTURES / "execute.json").read_text())
        self.child = subprocess.Popen(
            [BINARY], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            bufsize=0, env={},
        )
        self.addCleanup(self.stop)

    def stop(self):
        if self.child.poll() is None:
            self.child.kill()
        self.child.communicate(timeout=5)

    def exchange(self, frame, expected):
        self.child.stdin.write(line(frame))
        self.assertTrue(select.select([self.child.stdout], [], [], 5)[0])
        self.assertEqual(json.loads(self.child.stdout.readline()), expected)

    def ready(self):
        manifest = json.loads((FIXTURES / "manifest.json").read_text())
        self.assertEqual(manifest.pop("entry"), BINARY.name)
        self.exchange(HELLO, {"type": "ready", **manifest})

    def finish(self, data=b"", expected=(), success=False):
        stdout, stderr = self.child.communicate(data, timeout=5)
        self.assertEqual(self.child.returncode == 0, success, stderr)
        self.assertEqual([json.loads(row) for row in stdout.splitlines()], list(expected))
        if stdout:
            self.assertTrue(stdout.endswith(b"\n"))
        self.assertEqual(stderr, b"")

    def test_success_with_exact_frame_limit(self):
        self.ready()
        encoded = line(self.request)[:-1].ljust(LIMIT, b" ")
        self.finish(encoded + b"\n", [
            STARTED,
            {"type": "output", "execution_id": "case-1", "stream": "stdout", "bytes_base64": "AP8="},
            {"type": "output", "execution_id": "case-1", "stream": "stderr", "bytes_base64": "AQ=="},
            {**FINISHED, "status": {"type": "exited", "exit_code": 0}},
        ], True)

    def test_other_program_rejected_before_start(self):
        self.ready()
        self.request["program"] = "not-the-fixture"
        self.finish(line(self.request), [{"type": "rejected", "execution_id": "case-1",
                                          "reason": "unsupported_policy", "cleanup": "not_started"}], True)

    def test_policy_change_rejected(self):
        self.ready()
        self.request["network"] = {"type": "allow_all"}
        self.finish(line(self.request), [{"type": "rejected", "execution_id": "case-1",
                                          "reason": "unsupported_policy", "cleanup": "not_started"}], True)

    def waiting(self):
        self.ready()
        self.request["args"] = ["wait"]
        self.exchange(self.request, STARTED)

    def test_cancel(self):
        self.waiting()
        self.finish(line({"type": "cancel", "execution_id": "case-1"}),
                    [{**FINISHED, "status": {"type": "cancelled"}}], True)

    def test_cancel_wrong_id(self):
        self.waiting()
        self.finish(line({"type": "cancel", "execution_id": "other"}))

    def test_eof_after_started(self):
        self.waiting()
        self.finish()

    def test_eof_mid_frame(self):
        self.ready()
        self.finish(line(self.request)[:-1])

    def test_wrong_adapter_identity(self):
        self.finish(line({**HELLO, "id": "other"}))

    def test_wrong_protocol(self):
        self.finish(line({**HELLO, "protocol": "aleph.sandbox.v2"}))

    def test_out_of_order(self):
        self.finish(line(self.request))

    def test_oversize_without_newline_fails_while_pipe_open(self):
        self.ready()
        try:
            remaining = memoryview(line(self.request)[:-1].ljust(LIMIT + 1, b" "))
            while remaining:
                remaining = remaining[self.child.stdin.write(remaining):]
        except BrokenPipeError:
            pass
        self.child.wait(timeout=5)
        self.finish()


if __name__ == "__main__":
    unittest.main()
