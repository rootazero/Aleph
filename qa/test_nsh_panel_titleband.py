import unittest

from nsh_panel_titleband import sample_status


class TitleBandSampleTests(unittest.TestCase):
    def sample(self, **fields):
        return {"tab": "sessions", "hash": "#/dashboard/sessions", "renderedTab": "sessions",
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

    def test_empty_middle_is_not_scrollable_and_rest_still_passes(self):
        self.assertEqual(sample_status(self.sample(scrollTop=0, scrollMax=0)), "not-scrollable")
        self.assertEqual(sample_status(self.sample(position="rest", scrollTop=0, scrollMax=0)), "pass")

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
