"""HTTP artifact provenance tests use a real local server, not Gateway mocks."""
from contextlib import contextmanager
from functools import partial
import hashlib
from http.server import BaseHTTPRequestHandler, SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import base64
import secrets
import tempfile
import threading
import unittest

import nsh_panel_gateway as gateway


class ServedArtifactTests(unittest.TestCase):
    @contextmanager
    def nonce_fixture(self):
        entry = {"markup": '<script type="module" nonce="NONCE" data-aleph-nsh-boot src="nsh-start.js"></script>',
                 "nonce": lambda: base64.b64encode(secrets.token_bytes(24)).decode(), "csp": "script-src 'self' 'nonce-NONCE'"}

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(200)
                if self.path.endswith("/index.html"):
                    nonce = entry["nonce"]()
                    self.send_header("Content-Security-Policy", entry["csp"].replace("NONCE", nonce))
                    data = ('<script type="application/json" id="nsh-app">'
                            '{"id":"com.aleph.panel","wasm":"nsh.abcdef.wasm","code":"app.abcd12.js"}'
                            '</script>' + entry["markup"].replace("NONCE", nonce)).encode()
                else:
                    data = self.path.encode()
                self.end_headers()
                self.wfile.write(data)

        with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
            worker = threading.Thread(target=server.serve_forever)
            worker.start()
            try:
                yield f"http://127.0.0.1:{server.server_port}/", entry
            finally:
                server.shutdown()
                worker.join()

    def test_changed_response_nonce_keeps_canonical_bytes_and_raw_receipt(self):
        with self.nonce_fixture() as (url, entry), tempfile.TemporaryDirectory() as directory:
            before = gateway.capture_panel_assets(url, Path(directory))
            after = gateway.capture_panel_assets(url)
            raw = Path(before["index.html"]["capture"]).read_bytes()
            self.assertNotEqual(before["index.html"]["nonce"], after["index.html"]["nonce"])
            self.assertEqual(before["index.html"]["raw_sha256"], hashlib.sha256(raw).hexdigest())
            self.assertIn(before["index.html"]["nonce"].encode(), raw)
            self.assertTrue(gateway.panel_assets_unchanged(url, before))
            entry["markup"] += "changed outside nonce"
            self.assertFalse(gateway.panel_assets_unchanged(url, before))

    def test_malformed_or_unbound_response_nonces_fail_closed(self):
        with self.nonce_fixture() as (url, entry):
            original = entry.copy()
            cases = [
                ({"csp": "script-src 'self'"}, "panel_asset_entry_nonce_csp_mismatch"),
                ({"nonce": lambda: "YWJj"}, "panel_asset_entry_nonce_invalid"),
                ({"markup": original["markup"].replace('nonce="NONCE"', 'nonce="NONCE" nonce="NONCE"')},
                 "panel_asset_entry_nonce_invalid"),
                ({"markup": original["markup"].replace("data-aleph-nsh-boot", "data-other-script")},
                 "panel_asset_entry_nonce_invalid"),
            ]
            for fields, error in cases:
                with self.subTest(fields=fields), self.assertRaisesRegex(ValueError, error):
                    entry.update(original | fields)
                    gateway.capture_panel_assets(url)

    def test_http_bytes_are_retained_and_a_later_mutation_is_visible(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            public = root / "v1" / "panel"
            public.mkdir(parents=True)
            names = {"index.html", "nsh.abcdef.wasm", "app.abcd12.js"}
            (public / "index.html").write_text(
                '<script type="application/json" id="nsh-app">'
                '{"id":"com.aleph.panel","wasm":"nsh.abcdef.wasm","code":"app.abcd12.js"}'
                '</script>'
            )
            for name in names - {"index.html"}:
                (public / name).write_bytes(("actual-" + name).encode())
            server = ThreadingHTTPServer(("127.0.0.1", 0), partial(SimpleHTTPRequestHandler, directory=str(root)))
            worker = threading.Thread(target=server.serve_forever)
            worker.start()
            try:
                url = f"http://127.0.0.1:{server.server_port}/"
                before = gateway.capture_panel_assets(url, root / "capture")
                self.assertEqual(set(before), names)
                for name, item in before.items():
                    self.assertEqual(Path(item["capture"]).read_bytes(), (public / name).read_bytes())
                    self.assertEqual(item["sha256"], hashlib.sha256((public / name).read_bytes()).hexdigest())
                self.assertTrue(gateway.panel_assets_unchanged(url, before))
                (public / "app.abcd12.js").write_text("changed")
                self.assertFalse(gateway.panel_assets_unchanged(url, before))
            finally:
                server.shutdown()
                worker.join()
                server.server_close()


if __name__ == "__main__":
    unittest.main()
