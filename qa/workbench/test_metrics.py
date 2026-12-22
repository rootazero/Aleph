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
        idle = dict(host=42, rss=130, topics=['chat'], requests=0, children={42:[130,'host']})
        active = dict(idle, rss=180, topics=['chat', 'workbench.changed'], requests=1)
        data = dict(idle=[idle, dict(idle, rss=150)], opened=active, disabled=dict(idle, requests=1),
                    settled=dict(idle, requests=1), reopened=active, other=True, hidden=True, hidden_sample=active, shown=True,
                    subscription_recovered=True, after_reconnect=True, transport_closed=True,
                    stale_instance_rejected=True, recovered_document=True, displayed_document=True)
        self.assertIsNone(lifecycle_passes(data))
        data.update(expected_cell='12345678', observed_cells=['12345678', '120'],
                    authorization=dict(old='old', current='new', request_id='request',
                                       error="workbench.apply failed: {'code': -32602}"))
        self.assertTrue(lifecycle_passes(data))
        for bad in [dict(idle, host=None), dict(idle, topics=['workbench.changed']), dict(idle, rss=151)]:
            self.assertFalse(lifecycle_passes(dict(data, settled=bad)))

        self.assertIsNone(lifecycle_passes(data, 'chromium'))
        data.update(old_frame_rejected=True, engine_value='12345678', screen_values=['12345678'])
        for variant in ('chromium', 'obscura'):
            self.assertTrue(lifecycle_passes(data, variant))
            for key in ('expected_cell', 'observed_cells', 'engine_value', 'screen_values', 'authorization'):
                with self.subTest(variant=variant, key=key):
                    self.assertIsNone(lifecycle_passes({k:v for k,v in data.items() if k != key}, variant))
                    for bad in ('', [], {}, 12345678, [None]):
                        self.assertIsNone(lifecycle_passes(dict(data, **{key: bad}), variant))
            self.assertFalse(lifecycle_passes(dict(data, screen_values=['ALE'], engine_value=None), variant))
            self.assertFalse(lifecycle_passes(dict(data, engine_value='ALE', authorization=None), variant))
        for variant in ('native', 'html', 'origin'):
            self.assertFalse(lifecycle_passes(dict(data, observed_cells=['ALE', '120']), variant))
            self.assertIsNone(lifecycle_passes(dict(data, observed_cells='12345678'), variant))
        auth = data['authorization']
        for key in auth:
            missing = {k: v for k, v in auth.items() if k != key}
            self.assertIsNone(lifecycle_passes(dict(data, authorization=missing)))
            for bad in (None, '', '  ', 123):
                self.assertIsNone(lifecycle_passes(dict(data, authorization=dict(auth, **{key:bad}))))
        for patch in (dict(current='old'), dict(error='closed IPC'),
                      dict(error="workbench.apply failed: {'code': -32009, 'message': '-32602'}")):
            self.assertFalse(lifecycle_passes(dict(data, authorization=dict(auth, **patch), observed_cells=None)))
        for key in ('stale_instance_rejected', 'transport_closed', 'displayed_document', 'reopened'):
            missing = {k: v for k, v in data.items() if k != key}
            self.assertIsNone(lifecycle_passes(missing))
            self.assertFalse(lifecycle_passes(dict(missing, other=False)))
        for stage in ('disabled', 'settled'):
            self.assertFalse(lifecycle_passes(dict(data, **{stage: dict(data[stage], children={42:[], 77:[]})})))
            self.assertIsNone(lifecycle_passes(dict(data, **{stage: dict(data[stage], children=None)})))

    def test_e3_requires_every_target_and_real_interface(self):
        from metrics import platform_status
        desktop = dict(release=True, screenshot=True, keyboard=True, focus=True, accessibility=True, edit=True)
        evidence = {name: dict(desktop) for name in ('macOS.Local', 'macOS.Remote', 'macOS.Web',
                    'Debian.Local', 'Debian.Remote', 'Debian.Web', 'Windows.Remote', 'Windows.Web')}
        self.assertIsNone(platform_status(True, evidence)['E3'])
        evidence['iOS'] = dict(release=True, device=True, screenshot=True, open=True, scroll=True, zoom=True, view=True)
        self.assertTrue(platform_status(True, evidence)['E3'])
        del evidence['macOS.Remote']['focus']
        self.assertIsNone(platform_status(True, evidence)['E3'])
        evidence['Windows.Web']['edit'] = False
        self.assertFalse(platform_status(True, evidence)['E3'])

class ReplayEvidence(unittest.TestCase):
    def test_e6_needs_real_tool_and_matching_build(self):
        from metrics import e6_passes
        runs = [dict(order=[a, b], restart_pid=2, winner_channel=a, tool_result='returned',
                     assertions=['revoked_and_restart_replay_no_fill_or_clock'])
                for a, b in [('desktop_ipc', 'gateway:network'), ('gateway:network', 'desktop_ipc')]]
        receipt = dict(passed=True, commit='candidate', runs=runs)
        self.assertTrue(e6_passes(receipt, receipt, 'candidate'))
        self.assertFalse(e6_passes(receipt, receipt, 'other'))
        runs[0]['tool_result'] = None
        self.assertFalse(e6_passes(receipt, receipt, 'candidate'))


class SourceTests(unittest.TestCase):
    def test_environment_names_commit_fixture_and_runtime(self):
        from pathlib import Path
        import runpy
        source = runpy.run_path(str(Path(__file__).with_name('run.py')))['experiment_sources']()
        self.assertRegex(source['commit'], '^[0-9a-f]{40}$')
        self.assertIn('fixture.tsx', source['fixtures'])
        self.assertIn('fixture.html', source['fixtures'])
        self.assertTrue(source['python'])
