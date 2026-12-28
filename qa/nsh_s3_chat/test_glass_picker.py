import unittest

from glass_picker import frame_bounds, stable_target


class Picker(unittest.TestCase):
    def test_position_drift(self):
        box = [1, 2, 30, 20]
        self.assertEqual(stable_target(box, box.copy()), box)
        for moved in ([2, 2, 30, 20], [1, 2, 30, 19], [True, 2, 30, 20]):
            with self.subTest(moved=moved), self.assertRaises(ValueError):
                stable_target(box, moved)
        for bad in ([], None, [1, 2, 0, 20], [-1, 2, 30, 20]):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                stable_target(bad, bad)

    def test_faint_frame(self):
        frames = [(0, 4, 0, False), (8, 12, 2, False), (16, 20, 250, False), (24, 28, 500, True)]
        self.assertEqual(frame_bounds(frames), {'pixel': [0, 12], 'threshold': [8, 20], 'readable': [16, 28]})
        self.assertEqual(frame_bounds(frames[:-1])['readable'], None)
        self.assertEqual(frame_bounds([(5, 9, 249, False)]),
                         {'pixel': [0, 9], 'threshold': None, 'readable': None})

    def test_out_of_order(self):
        first = (1, 4, 251, True)
        for bad in (first, (0, 1, 1, False), (3, 8, 1, True), (8, 7, 1, False),
                    (5, float('nan'), 2, True), (6, 7, -1, False), (6, 7, 2, 'false')):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                frame_bounds([first, bad])
        with self.assertRaises(ValueError):
            frame_bounds([])
