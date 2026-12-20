import unittest

from metrics import Content, measure, p95, passes, schedule, summarize


class Metrics(unittest.TestCase):
    def test_nearest_rank(self):
        self.assertEqual(p95(range(1, 101)), 95)
        self.assertEqual(p95([4, 2]), 4)
        self.assertFalse(passes(100))

    def test_no_paint_is_incomplete(self):
        event = dict(start=100, target=120, received=110, frames=[])
        self.assertIsNone(measure(event)['ms'])
        self.assertFalse(summarize([event], 1)['pass'])

    def test_detached_frame_is_ignored(self):
        content = Content()
        old = content.attach()
        current = content.attach()
        saved_from_old_instance = int(content.accept(old, b'old'))
        self.assertEqual(saved_from_old_instance, 0)
        self.assertTrue(content.accept(current, b'new'))
        self.assertEqual(content.frame, b'new')
        content.detach()
        self.assertFalse(content.accept(current, b'late'))

    def test_wrong_or_dropped_or_missing_fails(self):
        event = dict(start=100, target=120, frames=[[90, 120], [1000100, 60], [2000100, 120]])
        self.assertEqual(measure(event)['ms'], 2)
        self.assertFalse(summarize([event], 1)['pass'])
        event['frames'].pop(1)
        self.assertTrue(summarize([event], 1)['pass'])
        self.assertFalse(summarize([event], 2)['pass'])
        self.assertFalse(summarize([dict(event, dropped=1)], 1)['pass'])

    def test_rotation(self):
        rows = list(schedule(list('abcde'), 5))
        self.assertEqual(len(rows), 25)
        self.assertEqual([v for r, v in rows[::5]], list('abcde'))

    def test_late_wrong_and_missing_marker_are_distinct(self):
        event = dict(start=1, source=60, target=150, frames=[[2, 150], [3, -1], [4, 99]])
        result = summarize([event], 1)
        self.assertFalse(result['pass'])
        self.assertEqual(result['wrong'], 1)
        self.assertEqual(result['dropped'], 1)

    def test_no_motion_cannot_confirm_a_drag(self):
        event = dict(start=1, source=149, target=150, frames=[[2, 150]])
        self.assertFalse(summarize([event], 1)['pass'])
