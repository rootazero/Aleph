import json
import tempfile
import unittest
from http.client import HTTPConnection
from pathlib import Path

from auto_mode_gateway import install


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
