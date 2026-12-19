import unittest

import numpy as np

from motion_video import track


class VideoTest(unittest.TestCase):
    def test_displacement(self):
        rows = np.random.default_rng(0).normal(100, 10, 500)
        for shift in (-45, 0, 12, 78):
            self.assertEqual(track(rows, np.roll(rows, -shift)), shift)
        self.assertIsNone(track(rows, np.roll(rows, -100)))

    def test_repeating_rows_are_ambiguous(self):
        rows = np.tile(np.arange(23, dtype=float), 20)
        self.assertIsNone(track(rows, np.roll(rows, 4)))

    def test_no_texture(self):
        self.assertIsNone(track(np.zeros(400), np.zeros(400)))
