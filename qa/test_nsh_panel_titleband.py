import json
import subprocess
import unittest
from unittest.mock import patch

from nsh_panel_titleband import TitleBandCapture, matrix_verdict, sample_status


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
            sample_status(self.sample(position="rest", band=band))
