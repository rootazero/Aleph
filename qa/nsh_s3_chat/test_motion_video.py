import unittest

import numpy as np

from motion_video import track, capture_gaps


class VideoTest(unittest.TestCase):
    def test_encoder_gap(self):
        log = [{'frame': 0, 'video_ms': 0}, {'dropped': 'encoder_busy'}, {'frame': 1, 'video_ms': 40}]
        self.assertEqual(capture_gaps(log, [0, 40]), {1})
        with self.assertRaises(ValueError):
            capture_gaps(log, [0, 44])

    def test_displacement(self):
        rows = np.random.default_rng(0).normal(100, 10, 500)
        for shift in (-45, 0, 12, 78):
            self.assertEqual(track(rows, np.roll(rows, -shift)), shift)
        self.assertIsNone(track(rows, np.roll(rows, -100)))

    def test_repeating_rows_are_ambiguous(self):
        rows = np.tile(np.arange(23, dtype=float), 20)
        self.assertIsNone(track(rows, np.roll(rows, 4)))

    def test_digits_with_the_same_row_mean(self):
        rows = np.zeros((400, 12))
        for i in range(20):
            rows[20*i:20*i+10, i % 11] = 100
        self.assertEqual(track(rows, np.roll(rows, -3, axis=0)), 3)

    def test_no_texture(self):
        self.assertIsNone(track(np.zeros(400), np.zeros(400)))
