import unittest

import numpy as np

from motion_latency import display_times, first_ink, key_ink, paste_time


class LatencyTests(unittest.TestCase):
    def test_keystrokes_require_distinct_visible_advances(self):
        times = np.arange(0, 350, 10)
        images = np.full((len(times), 10, 20), 255, dtype=np.uint8)
        images[5:, :, :7] = 0
        images[20:, :, 10:] = 0
        self.assertEqual([x['ms'] for x in key_ink(times, images, [14, 161])], [36, 39])
        for index in (2, 20):
            bad = images.copy()
            bad[index:, :, 10:] = 0 if index == 2 else 255
            with self.assertRaises(ValueError):
                key_ink(times, bad, [14, 161])

    def test_match_only_one_paste_from_this_turn(self):
        events = [{'event': 'input_start', 'ms': 500}, {'event': 'sent', 'ms': 1700}]
        log = 'paste_ms=20\npaste_ms=1000.125\n'
        self.assertEqual(paste_time(events, log), 1000.125)
        for invalid in ('paste_ms=20', log + 'paste_ms=1300'):
            with self.assertRaises(ValueError):
                paste_time(events, invalid)

    def test_gap_without_video_timestamp_invalidates_capture(self):
        frames = [{'video_ms': 0, 'display_ms': 100}, {'dropped': 'encoder_busy'},
                  {'video_ms': 20, 'display_ms': 120}]
        with self.assertRaisesRegex(ValueError, 'gap'):
            display_times(frames)

    def test_ignore_idle_callback_and_later_gap(self):
        frames = [{'video_ms': 0, 'display_ms': 100}, {'status': 1},
                  {'video_ms': 20, 'display_ms': 120}, {'video_ms': 3010}, {'dropped': 'incomplete'}]
        times = display_times(frames)
        self.assertEqual(first_ink(times, np.array([0, 12]), 105), {'ms': 15, 'interval_ms': 20})
        with self.assertRaises(ValueError):
            first_ink(times, np.array([12, 13]), 105)

    def test_reject_nonmonotonic_display_times(self):
        with self.assertRaises(ValueError):
            display_times([{'video_ms': 0, 'display_ms': 100}, {'video_ms': 12, 'display_ms': 99}])
