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

    def test_threshold_before_readability(self):
        frames = [[0, 1, 0, False], [2, 3, 249, False],
                  [4, 5, 250, False], [6, 7, 250, True]]
        self.assertEqual(frame_bounds(frames), {
            'pixel': [0, 3], 'threshold': [2, 5], 'readable': [4, 7],
        })
        self.assertEqual(frame_bounds(frames[:1]), {
            'pixel': None, 'threshold': None, 'readable': None,
        })

    def test_faint_frame(self):
        frames = [(0, 4, 0, False), (8, 12, 2, False), (16, 20, 250, False), (24, 28, 500, True)]
        self.assertEqual(frame_bounds(frames), {'pixel': [0, 12], 'threshold': [8, 20], 'readable': [16, 28]})
        self.assertEqual(frame_bounds(frames[:-1])['readable'], None)
        self.assertEqual(frame_bounds([(5, 9, 249, False)]),
                         {'pixel': [0, 9], 'threshold': None, 'readable': None})

    def test_raw_pixel_precedes_contrast_threshold(self):
        from glass_picker import frame_bounds
        frames = [(0, 3, 0, False), (6, 9, 0, False), (12, 15, 250, True)]
        self.assertEqual(frame_bounds(frames, changes=[False, True, True]),
                         {'pixel': [0, 9], 'threshold': [6, 15], 'readable': [6, 15]})
        for bad in ([], [False, True, False], [False, 1, True]):
            with self.subTest(changes=bad), self.assertRaises(ValueError):
                frame_bounds(frames, changes=bad)

    def test_incomplete_trace(self):
        from glass_picker import validate_trace
        start = dict(open=1, request=0, stage='open', ms=None)
        request = dict(start, request=1, stage='request')
        for seq in ([start, request], [start, request, dict(request, stage='pick')],
                    [start, dict(start, stage='pick')], [start, dict(start, stage='layout', ms=1)],
                    [{k:v for k,v in start.items() if k!='ms'}], [None]):
            with self.subTest(seq=seq), self.assertRaises(ValueError):
                validate_trace(seq, 1)

    def test_pick_without_expected_model_is_not_a_hit(self):
        from glass_picker import validate_selection
        validate_selection(True, False, 1)
        validate_selection(False, True, 0)
        for outcome in [(False, False, 1), (False, False, 0), (True, True, 1),
                        (True, False, 0), (False, True, 1), (True, False, 2), (1, False, 1)]:
            with self.subTest(outcome=outcome), self.assertRaises(ValueError):
                validate_selection(*outcome)

    def test_late_reply(self):
        from glass_picker import validate_trace
        seq = [dict(open=o, request=r, stage=s, ms=None) for o, r, s in
               [(1, 0, 'open'), (1, 1, 'request'), (1, 0, 'close'), (2, 0, 'open'), (1, 1, 'discard')]]
        validate_trace(seq, 2)
        for last in (dict(seq[-1], stage='success'), seq[3], dict(seq[-1], open=2),
                     dict(seq[-1], request=3), dict(seq[-1], ms=float('inf'))):
            with self.subTest(last=last), self.assertRaises(ValueError):
                validate_trace(seq[:-1] + [last], 2)
        with self.assertRaises(ValueError):
            validate_trace(seq, 3)

    def test_retry_supersedes_the_first_request(self):
        from glass_picker import validate_trace
        seq = [dict(open=1, request=r, stage=s, ms=i) for i, (r, s) in enumerate([
            (0, 'open'), (1, 'request'), (2, 'request'), (1, 'discard'), (2, 'success'),
            (2, 'layout'), (0, 'pick'), (0, 'close')])]
        validate_trace(seq, 1)
        for bad in (dict(seq[3], stage='success'), dict(seq[3], stage='failure'),
                    dict(seq[3], ms=0), seq[2], dict(seq[3], stage='unknown')):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                validate_trace(seq[:3] + [bad] + seq[4:], 1)

    def test_out_of_order(self):
        first = (1, 4, 251, True)
        for bad in (first, (0, 1, 1, False), (3, 8, 1, True), (8, 7, 1, False),
                    (5, float('nan'), 2, True), (6, 7, -1, False), (6, 7, 2, 'false')):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                frame_bounds([first, bad])
        with self.assertRaises(ValueError):
            frame_bounds([])
