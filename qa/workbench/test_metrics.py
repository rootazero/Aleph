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

    def test_pre_injection_frame_never_completes(self):
        event = dict(start=20, source=60, target=150, frames=[[19, 150], [20, 150], [21, 60]])
        self.assertFalse(summarize([event], 1)['pass'])

    def test_ime_needs_receipts_and_reconnect(self):
        from metrics import ime_passes
        rows = {name: dict(before='1', typed='1', after='1', writes=[], composing=True,
                           typed_writes=0, previous='ALE', value='ALE') for name in ('cancel', 'blur', 'confirm')}
        rows['confirm'].update(after='2', value='ALE中国', writes=[dict(revision='2', verified=True)])
        self.assertFalse(ime_passes(rows))
        rows['reconnect'] = dict(new_connection=True, same_document=True, same_receipt=True, writes=0)
        self.assertTrue(ime_passes(rows))
        rows['confirm']['previous'] = 'ALE中国'
        self.assertFalse(ime_passes(rows))
        rows['confirm']['previous'] = 'ALE'
        rows['cancel']['typed_writes'] = 1
        self.assertFalse(ime_passes(rows))
        rows['cancel']['typed_writes'] = 0
        rows['confirm']['writes'] *= 2
        self.assertFalse(ime_passes(rows))

    def test_lifecycle_requires_live_host_and_unchanged_subscription_set(self):
        from metrics import lifecycle_passes
        idle = dict(host=42, rss=130, topics=['chat'], requests=0)
        active = dict(host=42, rss=180, topics=['chat', 'workbench.changed'], requests=1)
        data = dict(idle=[idle, dict(idle, rss=150)], opened=active, disabled=dict(idle, requests=1),
                    settled=dict(idle, requests=1), reopened=active, other=True, hidden=True, old_rejected=True)
        self.assertTrue(lifecycle_passes(data))
        for bad in [dict(idle, host=None), dict(idle, topics=['workbench.changed']), dict(idle, rss=151)]:
            self.assertFalse(lifecycle_passes(dict(data, settled=bad)))
