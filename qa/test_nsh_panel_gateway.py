"""HTTP artifact provenance tests use a real local server, not Gateway mocks."""
from contextlib import contextmanager
from functools import partial
import hashlib
import json
from http.server import BaseHTTPRequestHandler, SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import base64
import secrets
import tempfile
import threading
import tomllib
import unittest

import nsh_panel_gateway as gateway
from test_nsh_panel_gateway_exit import write_server


class ServedArtifactTests(unittest.TestCase):
    def test_isolated_gateway_configures_only_the_requested_panel_directory(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            binary = root / "http-gateway"
            write_server(binary)
            panel_dir = root / '分支 "Panel"'
            for configured in (None, panel_dir):
                with self.subTest(configured=configured):
                    options = {} if configured is None else {"panel_web_dir": configured}
                    fixture = {}
                    with gateway.isolated_gateway(binary, root / "out", fixture=fixture, **options):
                        config = (fixture["root"] / "aleph" / "config.toml").read_text(encoding="utf-8")
                        gateway_config = tomllib.loads(config)["gateway"]
                        if configured is None:
                            self.assertNotIn("panel_web_dir", gateway_config)
                        else:
                            self.assertEqual(gateway_config["panel_web_dir"], str(configured))

    def test_panel_directory_round_trips_toml_control_characters(self):
        panel_dir = Path('/tmp/分支 "Panel" \\ \t\r\n\x1f\x7f 🚀')
        config = gateway.panel_fixture_config(12345, 12346, panel_web_dir=panel_dir)
        self.assertEqual(tomllib.loads(config)["gateway"]["panel_web_dir"], str(panel_dir))

    def test_isolated_gateway_exposes_pairing_environment_only_to_caller(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            binary = root / "http-gateway"
            write_server(binary)
            fixture = {}
            outputs = (root / "default", root / "with-fixture")
            reports = []
            for output, options in zip(outputs, ({}, {"fixture": fixture})):
                with gateway.isolated_gateway(binary, output, **options) as receipt:
                    reports.append(json.loads(receipt.read_text()))
                    if options:
                        fixture_root = fixture["root"]
                        self.assertTrue(fixture_root.is_dir())
                        self.assertEqual(fixture["env"]["TMPDIR"], str(fixture_root))
                        self.assertEqual(fixture["env"]["HOME"], str(fixture_root / "home"))
                        self.assertEqual(fixture["env"]["ALEPH_HOME"], str(fixture_root / "aleph"))
                        self.assertNotIn(str(fixture_root), receipt.read_text())
            self.assertFalse(fixture["root"].exists())
            for report in reports:
                report.pop("url")
                report.pop("pid")
                for asset in report["panel_assets"].values():
                    asset.pop("capture")
            self.assertEqual(reports[0], reports[1])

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
                    for policy in entry.get("additional_csp", []):
                        self.send_header("Content-Security-Policy", policy.replace("NONCE", nonce))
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

    def test_response_nonce_requires_the_effective_script_directive(self):
        with self.nonce_fixture() as (url, entry):
            cases = [
                ("script-src 'self'; img-src 'nonce-NONCE'", False),
                ("default-src 'nonce-NONCE'; script-src", False),
                ("script-src 'self'; script-src 'nonce-NONCE'", False),
                ("default-src 'nonce-NONCE'; img-src 'self'", True),
                ("default-src 'self'; SCRIPT-SRC 'nonce-NONCE'", True),
            ]
            for csp, allowed in cases:
                with self.subTest(csp=csp):
                    entry["csp"] = csp
                    if allowed:
                        self.assertIsNotNone(gateway.capture_panel_assets(url)["index.html"]["nonce"])
                    else:
                        with self.assertRaisesRegex(ValueError, "panel_asset_entry_nonce_csp_mismatch"):
                            gateway.capture_panel_assets(url)

    def test_every_script_restricting_header_must_bind_the_nonce(self):
        with self.nonce_fixture() as (url, entry):
            entry["additional_csp"] = ["default-src 'self'"]
            with self.assertRaisesRegex(ValueError, "panel_asset_entry_nonce_csp_mismatch"):
                gateway.capture_panel_assets(url)

    def test_additional_image_only_header_is_retained_and_does_not_restrict_scripts(self):
        with self.nonce_fixture() as (url, entry):
            entry["additional_csp"] = ["img-src 'self'"]
            captured = gateway.capture_panel_assets(url)["index.html"]
            self.assertEqual(captured["csp"], [f"script-src 'self' 'nonce-{captured['nonce']}'", "img-src 'self'"])

    def test_comma_joined_policies_still_need_at_least_one_script_policy(self):
        with self.nonce_fixture() as (url, entry):
            entry["csp"] = "img-src 'self', script-src 'nonce-NONCE'"
            self.assertIsNotNone(gateway.capture_panel_assets(url)["index.html"]["nonce"])
            entry["csp"] = "img-src 'nonce-NONCE', style-src 'self'"
            with self.assertRaisesRegex(ValueError, "panel_asset_entry_nonce_csp_mismatch"):
                gateway.capture_panel_assets(url)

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
