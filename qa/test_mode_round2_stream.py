import json
import tempfile
from unittest.mock import Mock, patch
import unittest
from http.client import HTTPConnection
from pathlib import Path

from auto_mode_gateway import install
from mode_round2 import live
from test_mode_round2_identity import client, events


@patch.object(live, "MODEL", "provider/test")
class RouteIntegrity(unittest.TestCase):
    def client(self, parts, final, model="test", stop="stop"):
        return client(lambda command: events(command, parts, final, model, stop))

    def test_route_final_agrees(self):
        for final in ("chat", "work extra", "", "work"):
            parts = ["wo", "rk"] if final != "work" else ["work", " extra"]
            with self.subTest(final=final), self.assertRaises(ValueError):
                list(self.client(parts, final).stream("fixture", "route"))
        for kwargs in ({"model": "other"}, {"stop": "length"}):
            with self.subTest(kwargs=kwargs), self.assertRaises(ValueError):
                list(self.client(["work"], "work", **kwargs).stream("fixture", "route"))

    def test_only_complete_bare_labels(self):
        for label in ("chat", "work", "code", "design"):
            job = self.client([label[:2], label[2:] + "\n"], label + "\n")
            self.assertEqual(job.route("fixture"), label)
            job.send.assert_called_once_with({"type": "prompt", "message": "fixture", "id": unittest.mock.ANY})
        for parts, final in (([], "work"), (["Work"], "Work"), (["work."], "work.")):
            with self.subTest(final=final), self.assertRaises(ValueError):
                self.client(parts, final).route("fixture")

    def test_rpc_events_only_after_finish(self):
        job = self.client(["wo", "rk"], "work")
        records = []
        job.trace = live.Trace(records.append)
        with job.trace.request(9), patch("builtins.print", side_effect=AssertionError):
            self.assertEqual(job.route("fixture"), "work")
        self.assertEqual(records, [])
        job.trace.finish()
        self.assertEqual([row[2] for row in records], [
            "received", "dispatch", "first_text", "network", "label_checked"
        ])
        self.assertTrue(all(row[0] == 9 for row in records))

    def test_execution_does_not_wait_for_end(self):
        job = self.client(["one", "two"], "onetwo")
        stream = job.stream("fixture", "execution")
        self.assertEqual(next(stream), "one")
        self.assertEqual(job.q.qsize(), 5)
        self.assertEqual(list(stream), ["two"])


class Delivery(unittest.TestCase):
    def test_native_tls_requires_a_readable_certificate(self):
        from auto_mode_gateway import Gateway

        with tempfile.TemporaryDirectory() as directory, patch("socket.create_connection"):
            root = Path(directory)
            gateway = Gateway(None, root, {}, 1234, None)
            self.assertTrue(gateway.https_ready())
            cert = root / "cert.pem"
            self.assertFalse(gateway.https_ready(cert))
            cert.write_bytes(b"partial")
            self.assertFalse(gateway.https_ready(cert))
            with patch("ssl.create_default_context") as context:
                self.assertTrue(gateway.https_ready(cert))
                context.assert_called_once_with(cafile=str(cert))

    def test_blocked_sink(self):
        from mode_round2.trace import Trace

        records = []
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            (home / "config.toml").touch()
            trace = Trace(records.append)
            server = install(home, None, None, None, home / "requests",
                             reply_for=lambda _: "work", trace=trace)
            conn = HTTPConnection("127.0.0.1", server.server_port, timeout=4)
            try:
                for stream in (True, False):
                    conn.request("POST", "/v1/messages", json.dumps({
                        "stream": stream, "model": "test", "messages": [],
                    }))
                    body = conn.getresponse().read()
                    self.assertIn(b"message_stop" if stream else b"work", body)
                    self.assertEqual(records, [])
                self.assertFalse((home / "requests").exists())
            finally:
                conn.close()
                server.shutdown()
                server.server_close()
            trace.finish()
        for request in (1, 2):
            self.assertEqual([r[2] for r in records if r[0] == request],
                             ["received", "flushed"])
        self.assertNotIn("work", str(records))

    def test_overflow(self):
        from mode_round2.trace import Trace

        rows = []
        trace = Trace(rows.append, limit=1)
        trace.record("first")
        trace.record("second")
        with self.assertRaisesRegex(RuntimeError, "dropped 1"):
            trace.finish()
        self.assertEqual(len(rows), 1)

    def test_failed_sink(self):
        from mode_round2.trace import Trace

        trace = Trace(Mock(side_effect=OSError("sink")))
        trace.record("first")
        with self.assertRaisesRegex(OSError, "sink"):
            trace.finish()

    def test_disconnect_recorded(self):
        from mode_round2.trace import Trace

        rows = []
        trace = Trace(rows.append)
        with self.assertRaises(BrokenPipeError), trace.request(4):
            raise BrokenPipeError()
        trace.finish()
        self.assertEqual(rows[-1][2:], ("failed", "BrokenPipeError"))


class StreamingContract(unittest.TestCase):
    def test_forwards_deltas_in_order(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            (home / "config.toml").touch()
            server = install(
                home,
                None,
                None,
                None,
                home / "requests",
                reply_for=lambda _: iter(["first", "second"]),
            )
            conn = HTTPConnection("127.0.0.1", server.server_port, timeout=4)
            try:
                conn.request(
                    "POST", "/v1/messages", json.dumps({"stream": True, "messages": []})
                )
                lines = conn.getresponse().read().decode().splitlines()
                deltas = [
                    json.loads(line[6:])["delta"]["text"]
                    for line in lines
                    if line.startswith("data: ") and "text_delta" in line
                ]
                self.assertEqual(deltas, ["first", "second"])
            finally:
                conn.close()
                server.shutdown()
                server.server_close()
