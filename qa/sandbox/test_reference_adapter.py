"""Run after cargo build --locked -p aleph-slot-api --example sandbox_reference."""

from concurrent.futures import Future
import json
import os
from pathlib import Path
import subprocess
import sys
import threading
import unittest
from unittest.mock import patch


def reference_binary(platform):
    name = 'sandbox_reference.exe' if platform == 'win32' else 'sandbox_reference'
    return Path(__file__).resolve().parents[2] / 'target/debug/examples' / name


FIXTURES = Path(__file__).with_name("reference-adapter")
BINARY = reference_binary(sys.platform)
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
        self.abandoned_stdout = False
        self.addCleanup(self.stop)

    def stop(self):
        if self.child.poll() is None:
            self.child.kill()
        if self.abandoned_stdout:
            self.child.stdin.close()
            self.child.stderr.close()
            self.child.wait(timeout=5)
            return
        self.child.communicate(timeout=5)

    def exchange(self, frame, expected, timeout=5):
        self.child.stdin.write(line(frame))
        # Windows select() only supports sockets. Bound the whole frame read.
        pending = Future()
        stream = self.child.stdout

        def read_frame():
            try:
                pending.set_result(stream.readline())
            except Exception as error:
                pending.set_exception(error)

        # A descendant can retain the writer after the adapter exits. Never join it.
        threading.Thread(target=read_frame, daemon=True).start()
        try:
            frame = pending.result(timeout=timeout)
        except BaseException:
            # The reader owns stdout until it returns, even if the child is gone.
            self.abandoned_stdout = True
            pending.add_done_callback(lambda _: stream.close())
            self.child.kill()
            raise
        self.assertTrue(frame.endswith(b"\n"), frame)
        self.assertEqual(json.loads(frame), expected)

    def ready(self):
        manifest = json.loads((FIXTURES / "manifest.json").read_text())
        self.assertEqual(manifest.pop("entry"), BINARY.stem)
        self.exchange(HELLO, {"type": "ready", **manifest})

    def finish(self, data=b"", expected=(), success=False):
        stdout, stderr = self.child.communicate(data, timeout=5)
        self.assertEqual(self.child.returncode == 0, success, stderr)
        self.assertEqual([json.loads(row) for row in stdout.splitlines()], list(expected))
        if stdout:
            self.assertTrue(stdout.endswith(b"\n"))
        self.assertEqual(stderr, b"")

    def test_handshake_with_socket_only_select(self):
        with patch('select.select', side_effect=OSError('only sockets are supported')):
            self.ready()
        self.finish()

    def test_blocked_reader_has_bounded_wait_and_cannot_keep_process_alive(self):
        reader = Future()
        read_fd, write_fd = os.pipe()
        stream = os.fdopen(read_fd, 'rb', buffering=0)
        readline = stream.readline

        def blocked_read():
            reader.set_result(threading.current_thread())
            return readline()

        # Keep a real writer open across the adapter's registered cleanup.
        with self.child.stdout, os.fdopen(write_fd, 'wb', buffering=0):
            self.child.stdout = stream
            with patch.object(stream, 'readline', side_effect=blocked_read) as read, \
                    patch.object(self.child, 'kill', wraps=self.child.kill) as kill, \
                    patch.object(self.child, 'communicate', wraps=self.child.communicate) as drain:
                with self.assertRaises(TimeoutError):
                    self.exchange(HELLO, {}, timeout=0.1)
                kill.assert_called_once_with()
                worker = reader.result(timeout=5)
                self.assertTrue(worker.daemon)
                self.assertTrue(self.doCleanups())
                self.assertIsNotNone(self.child.returncode)
                self.assertTrue(self.child.stdin.closed)
                self.assertTrue(self.child.stderr.closed)
                self.assertTrue(worker.is_alive())
                read.assert_called_once_with()
                drain.assert_not_called()
        worker.join(timeout=5)
        self.assertFalse(worker.is_alive())
        self.assertTrue(stream.closed)

    def test_windows_exe_path_and_portable_manifest_entry_stem(self):
        windows = reference_binary('win32')
        self.assertEqual(windows.name, 'sandbox_reference.exe')
        self.assertEqual(reference_binary('darwin').name, 'sandbox_reference')
        with patch(f'{__name__}.BINARY', windows):
            self.ready()
        self.finish()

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
