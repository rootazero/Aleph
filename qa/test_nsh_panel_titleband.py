import json
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import zlib

from nsh_panel_titleband import MACOS_WINDOW, TitleBandCapture, matrix_verdict, sample_status


class TitleBandWindowTests(unittest.TestCase):
    def mount(self, capture, windows):
        result = subprocess.CompletedProcess([], 0, stdout=json.dumps(windows))
        with patch("nsh_panel_titleband.subprocess.run", return_value=result):
            capture.event(42, {"kind": "title-band-mounted", "payload": {}})

    def test_mount_selects_the_largest_visible_window(self):
        windows = [
            {"id": 11, "width": 1180, "height": 832, "onscreen": False},
            {"id": 12, "width": 500, "height": 500, "onscreen": True},
            {"id": 13, "width": 1180, "height": 832, "onscreen": True},
        ]
        capture = TitleBandCapture(None, "helper", None, None)
        self.mount(capture, windows)
        self.assertEqual(capture.window, windows[2])
        self.assertTrue(capture.paired)

    def test_mount_fails_if_the_shell_has_no_visible_window(self):
        capture = TitleBandCapture(None, "helper", None, None)
        with self.assertRaisesRegex(ValueError, "No on-screen Shell window"):
            self.mount(capture, [{"id": 11, "width": 1180, "height": 832, "onscreen": False}])
        self.assertFalse(capture.paired)


@unittest.skipUnless(sys.platform == "darwin", "uses the macOS capture helper")
class TitleBandPixelTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        directory = tempfile.TemporaryDirectory()
        cls.addClassCleanup(directory.cleanup)
        root = Path(directory.name)
        source = root / "window.swift"
        source.write_text(MACOS_WINDOW)
        cls.helper = root / "macos-window"
        subprocess.run(["/usr/bin/swiftc", source, "-o", cls.helper], check=True)

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.output = Path(directory.name)
        self.capture = TitleBandCapture(self.output, self.helper, None, None)
        self.capture.window = {"id": 42, "height": 88}
        self.capture.paired = True

    def frame(self, native, band, body):
        # A 2x window: 32pt native bar, 40pt WebView band, 16pt page content.
        rows = [native * 96] * 64 + [band * 96] * 80 + list(body)
        rows[-1] = bytes(4) * 12 + rows[-1][48:-48] + bytes(4) * 12
        return rows

    def painted_body(self, background, detail):
        detail_row = background * 18 + detail * 32 + background * 46
        return [background * 96] * 8 + [detail_row] * 16 + [background * 96] * 8

    def screenshot(self, name, rows, compression=6):
        def chunk(name, data):
            return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data))

        path = self.output / name
        header = struct.pack(">IIBBBBB", len(rows[0]) // 4, len(rows), 8, 6, 0, 0, 0)
        pixels = zlib.compress(b"".join(b"\0" + row for row in rows), level=compression)
        path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", pixels) + chunk(b"IEND", b""))
        return path

    def sample(self, scheme, image, expanded=True, position="rest", band_height=40):
        run = subprocess.run

        def capture(command, **kwargs):
            if command[0] == "/usr/sbin/screencapture":
                shutil.copyfile(image, command[-1])
                return subprocess.CompletedProcess(command, 0, stderr="")
            return run(command, **kwargs)

        payload = {"tab": "chat", "hash": "#/chat", "renderedTab": "chat", "scheme": scheme,
                   "expanded": expanded, "position": position, "scrollTop": 0, "scrollMax": 0,
                   "viewportHeight": 56,
                   "band": {"rect": {"y": 0, "height": band_height}, "sidebarExpanded": expanded, "overlap": []}}
        with patch("nsh_panel_titleband.subprocess.run", side_effect=capture):
            self.capture.event(42, {"kind": "title-band-sample", "payload": payload})

    def test_rejects_painted_native_bar_and_band_over_blank_content(self):
        native = bytes((0, 0, 0, 255))
        band = bytes((100, 110, 120, 255))
        for expanded, flat in ((True, bytes((255, 255, 255, 255))), (False, bytes((31, 32, 33, 255)))):
            with self.subTest(flat=flat):
                pixels = self.frame(native, band, [flat * 96] * 32)
                self.sample("light", self.screenshot("flat.png", pixels), expanded=expanded, position="middle")
                self.assertEqual(self.capture.samples[-1]["status"], "fail")
                self.assertIn("insufficient content pixel variation below the title band", self.capture.failures[-1])
                self.assertEqual(matrix_verdict(self.capture.samples, self.capture.failures)[0], 1)

    def test_rejects_near_uniform_content_with_one_outlier_or_low_contrast(self):
        background = bytes((255, 255, 255, 255))
        black = bytes((0, 0, 0, 255))
        outlier = [background * 96] * 32
        outlier[14] = background * 30 + black + background * 65
        low_contrast = self.painted_body(background, bytes((254, 254, 254, 255)))
        for expanded, body in ((True, outlier), (False, low_contrast)):
            with self.subTest(expanded=expanded):
                pixels = self.frame(background, background, body)
                self.sample("light", self.screenshot("near-uniform.png", pixels), expanded=expanded)
                self.assertEqual(self.capture.samples[-1]["status"], "fail")
                self.assertIn("insufficient content pixel variation below the title band", self.capture.failures[-1])

    def test_rejects_light_and_dark_samples_with_different_crops_in_either_order(self):
        black, white = bytes((0, 0, 0, 255)), bytes((255, 255, 255, 255))
        image = self.screenshot("same-content.png", self.frame(white, white, self.painted_body(white, black)))
        heights = {"light": 40, "dark": 40.25}
        expected_crops = {"light": [8, 152, 80, 16], "dark": [8, 153, 80, 15]}
        for expanded, order in ((True, ("light", "dark")), (False, ("dark", "light"))):
            with self.subTest(order=order):
                for scheme in order:
                    self.sample(scheme, image, expanded=expanded, band_height=heights[scheme])
                pair = self.capture.samples[-2:]
                self.assertEqual([sample["contentPixels"]["crop"] for sample in pair],
                                 [expected_crops[scheme] for scheme in order])
                self.assertEqual([sample["status"] for sample in pair], ["pass", "fail"])
                self.assertIn("mismatched light and dark content crops", self.capture.failures[-1])
                self.assertEqual(matrix_verdict(self.capture.samples, self.capture.failures)[0], 1)

    def test_rejects_identical_content_pixels_with_equal_crops(self):
        black, white = bytes((0, 0, 0, 255)), bytes((255, 255, 255, 255))
        for expanded, dark_native in ((True, black), (False, white)):
            with self.subTest(expanded=expanded):
                body = self.painted_body(white, black)
                light = self.screenshot("light.png", self.frame(white, white, body), compression=0)
                dark = self.screenshot("dark.png", self.frame(dark_native, white, body), compression=9)
                self.assertNotEqual(light.read_bytes(), dark.read_bytes())
                self.sample("light", light, expanded=expanded)
                self.sample("dark", dark, expanded=expanded)
                pair = self.capture.samples[-2:]
                self.assertEqual([sample["contentPixels"]["crop"] for sample in pair], [[8, 152, 80, 16]] * 2)
                self.assertEqual([sample["status"] for sample in pair], ["pass", "fail"])
                self.assertIn("identical light and dark content pixels", self.capture.failures[-1])
                self.assertEqual(matrix_verdict(self.capture.samples, self.capture.failures)[0], 1)

    def test_accepts_painted_content_and_compares_only_matching_states(self):
        black, white = bytes((0, 0, 0, 255)), bytes((255, 255, 255, 255))
        light = self.screenshot("light.png", self.frame(white, white, self.painted_body(white, black)))
        dark = self.screenshot("dark.png", self.frame(white, white, self.painted_body(black, white)))
        self.sample("light", light)
        self.sample("dark", light, expanded=False)
        self.sample("dark", dark)
        self.assertEqual([sample["status"] for sample in self.capture.samples], ["pass", "pass", "pass"])
        pixels = self.capture.samples[0]["contentPixels"]
        self.assertEqual((pixels["scale"], pixels["bandBottomPx"], pixels["crop"]), (2, 144, [8, 152, 80, 16]))
        self.assertEqual(pixels["crop"], self.capture.samples[-1]["contentPixels"]["crop"])
        self.assertEqual(self.capture.failures, [])


class TitleBandSampleTests(unittest.TestCase):
    def sample(self, **fields):
        return {"tab": "agents", "hash": "#/agents", "renderedTab": "agents",
                "scheme": "light", "expanded": False, "position": "middle", "scrollTop": 20,
                "scrollMax": 40, "band": {"sidebarExpanded": False, "overlap": []}} | fields

    def test_matching_hash_needs_rendered_target_page(self):
        for marker in (None, "overview"):
            with self.subTest(marker=marker), self.assertRaisesRegex(ValueError, "target page render marker"):
                sample_status(self.sample(renderedTab=marker))
        sample = self.sample()
        del sample["renderedTab"]
        with self.assertRaisesRegex(ValueError, "target page render marker"):
            sample_status(sample)

    def test_rest_requires_a_zero_scroll_offset(self):
        for top in (8, -1, False, None, "0"):
            with self.subTest(top=top), self.assertRaisesRegex(ValueError, "did not return to rest"):
                sample_status(self.sample(position="rest", scrollTop=top))
        self.assertEqual(sample_status(self.sample(position="rest", scrollTop=0)), "pass")

    def test_middle_requires_scroll_strictly_between_endpoints(self):
        for top in (0, 40):
            with self.subTest(top=top), self.assertRaisesRegex(ValueError, "did not scroll to the middle"):
                sample_status(self.sample(scrollTop=top))
        self.assertEqual(sample_status(self.sample()), "pass")

    def test_expected_short_middle_requires_scroll_between_endpoints_when_scrollable(self):
        terminal = self.sample(tab="terminal", hash="#/terminal", renderedTab="terminal")
        for top in (0, 40):
            with self.subTest(top=top), self.assertRaisesRegex(ValueError, "did not scroll to the middle"):
                sample_status(terminal | {"scrollTop": top})
        self.assertEqual(sample_status(terminal), "pass")

    def test_expected_short_middle_is_not_applicable_and_rest_still_passes(self):
        empty_terminal = self.sample(tab="terminal", hash="#/terminal", renderedTab="terminal",
                                     scrollTop=0, scrollMax=0)
        self.assertEqual(sample_status(empty_terminal), "N/A")
        self.assertEqual(sample_status(empty_terminal | {"position": "rest"}), "pass")

    def test_expected_scrollable_middle_with_no_scroll_is_incomplete(self):
        self.assertEqual(sample_status(self.sample(scrollTop=0, scrollMax=0)), "incomplete")

    def test_not_applicable_samples_do_not_count_as_passes_or_block_the_matrix(self):
        code, verdict = matrix_verdict([{"status": "pass"}, {"status": "N/A"}], [])
        self.assertEqual(code, 0)
        self.assertIn("PASS 1 applicable captures (1 N/A)", verdict)

    def test_missing_required_scroll_makes_the_matrix_incomplete(self):
        code, verdict = matrix_verdict([{"status": "incomplete"}, {"status": "N/A"}], [])
        self.assertEqual(code, 1)
        self.assertIn("INCOMPLETE 1 required middle captures", verdict)

    def test_page_readiness_timeout_is_an_incomplete_verdict(self):
        capture = TitleBandCapture(None, None, None, None)
        reason = "agents/dark/sidebar-open/middle: timed out waiting for page content and scrollMax"
        capture.event(1, {"kind": "title-band-incomplete", "payload": {"message": reason}})
        self.assertEqual(matrix_verdict(capture.samples, capture.failures, capture.readiness_incomplete),
                         (1, f"INCOMPLETE {reason}"))

    def test_invalid_scroll_measurements_fail(self):
        for top, maximum in ((None, 0), (0, None), (True, 40), (-1, 40), (0, -1), (1, 0),
                             (41, 40), (float("nan"), 40), (20, float("inf"))):
            with self.subTest(top=top, maximum=maximum), self.assertRaisesRegex(ValueError, "Invalid scroll measurements"):
                sample_status(self.sample(scrollTop=top, scrollMax=maximum))

    def test_route_sidebar_and_stationary_overlap_gates_still_apply(self):
        for fields in ({"hash": "#/dashboard/overview"}, {"expanded": True}):
            with self.subTest(fields=fields), self.assertRaisesRegex(ValueError, "Route or sidebar mismatch"):
                sample_status(self.sample(**fields))
        band = {"sidebarExpanded": False, "overlap": [{"label": "Foreign button"}]}
        with self.assertRaisesRegex(ValueError, "controls above y=40"):
            sample_status(self.sample(position="rest", scrollTop=0, band=band))
