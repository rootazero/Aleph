import unittest

import numpy as np


class Refraction(unittest.TestCase):
    def setUp(self):
        self.raw = np.random.default_rng(8).integers(0, 255, (5, 96, 3)).astype(float)
        self.tint = self.raw * 0.32 + 155
        self.shifted = self.tint.copy()
        self.shifted[:, :10] = self.tint[:, 7:17]
        self.shifted[:, -10:] = self.tint[:, -17:-7]

    def check_profile(self, frames):
        import glass_platform
        return glass_platform.compare(self.raw, frames, 1)["refracted"]

    def test_static_or_tint_only_is_not_glass(self):
        self.assertFalse(self.check_profile(self.tint))
        self.assertFalse(self.check_profile(np.repeat(self.shifted[:1], 5, axis=0)))
        self.assertFalse(self.check_profile(self.tint[::-1]))
        self.assertFalse(self.check_profile(np.roll(self.tint, 6, axis=1)))

    def test_symmetric_blur_is_not_refraction(self):
        padded = np.pad(self.tint, ((0, 0), (4, 4), (0, 0)), mode="edge")
        blur = np.lib.stride_tricks.sliding_window_view(padded, 9, axis=1).mean(axis=-1)
        self.assertFalse(self.check_profile(blur))

    def test_edges_move_inward_but_center_tracks_the_background(self):
        self.assertTrue(self.check_profile(self.shifted))
