import subprocess
import unittest
from unittest.mock import patch
import glass_macos

from glass_macos import verified, native_views, key_delays


class GlassEvidence(unittest.TestCase):
    def setUp(self):
        self.report = dict(views=[9, 9], tools=6, placeholder_contrast=4.5, changed_pixels=500, under_glass=48,
                           frames=[dict(frame=i, pts_ms=i * 16.67) for i in range(50)],
                           keys=list(range(20)), key_ms=[37.4] * 20, typed=True, resize=True)

    def test_scene_counts(self):
        scene = dict(solid=False, tools=6, composer=True, left=True, right=True,
                     sidebar=True, pinned=True, popup=False)
        count = glass_macos.expected_views
        self.assertEqual([count(v, **scene) for v in ('legacy', 'v1', 'v2')], [0, 9, 11])
        self.assertEqual(count('v2', **dict(scene, popup=True)), 12)
        self.assertEqual(count('v2', **dict(scene, solid=True, popup=True)), 0)
        self.assertEqual(count('v2', **dict(scene, tools=0, composer=False, left=False,
                                          right=False, pinned=False, popup=True)), 2)
        report = dict(self.report, version='v2', views=[11, 11], scenes=[scene, scene])
        self.assertTrue(verified(report))
        self.assertFalse(verified(dict(report, scenes=[dict(scene, pinned=False), scene])))
        self.assertFalse(verified(dict(report, under_glass=0)))

    def test_missing_popup_and_leaked_view(self):
        scene = dict(solid=False, tools=6, composer=True, left=True, right=True,
                     sidebar=True, pinned=True, popup=False)
        check = glass_macos.popup_verified
        self.assertTrue(check('v2', scene, [11, 12, 11], True, 500, 0))
        for counts, visible, changed, residual in (
            ([11, 12, 11], False, 500, 0), ([11, 12, 12], True, 500, 0),
            ([11, 11, 11], True, 500, 0), ([11, 12, 11], True, 0, 0),
            ([11, 12, 11], True, 500, 500)):
            self.assertFalse(check('v2', scene, counts, visible, changed, residual))

    def test_pinned_requires_same_prompt_over_moving_content(self):
        row = dict(bounds=[810, 4, 295, 32], labels=['Jump to original', 'chat-pinned-prompt'])
        check = glass_macos.pinned_verified
        self.assertTrue(check(row, row, 500, 30))
        self.assertFalse(check(row, row, 500, 0))
        self.assertFalse(check(row, row, 0, 30))
        self.assertFalse(check(row, dict(row, bounds=[809, 4, 295, 32]), 500, 30))
        self.assertFalse(check(row, dict(row, labels=['Different', 'chat-pinned-prompt']), 500, 30))

    def test_missing_native_evidence(self):
        self.assertFalse(verified({}))
        self.assertTrue(verified(self.report))
        for views in ([0, 0], [9, 18], [9], [1, 1]):
            self.assertFalse(verified(dict(self.report, views=views)))

    @patch('glass_macos.time.sleep')
    @patch('glass_macos.subprocess.check_output')
    def test_resize_retries_only_transient_snapshot_mismatch(self, check, sleep):
        mismatch = subprocess.CalledProcessError(1, 'snapshot', stderr='No visible Aleph window: AX and CG differ')
        check.side_effect = [mismatch, '{"width":880}']
        self.assertEqual(glass_macos.run('p16_mac', 'snapshot'), '{"width":880}')
        self.assertEqual(check.call_count, 2)
        for command, error in [('size', mismatch), ('snapshot', subprocess.CalledProcessError(
                1, 'snapshot', stderr='Missing owned process, console or AX permission'))]:
            check.side_effect = [error, 'unexpected retry']
            with self.assertRaises(subprocess.CalledProcessError):
                glass_macos.run('p16_mac', command)

    def test_faint_placeholder_is_not_accepted(self):
        for contrast in (3.41, 3.82, 4.49):
            self.assertFalse(verified(dict(self.report, placeholder_contrast=contrast)))
        self.report.pop('placeholder_contrast')
        self.assertFalse(verified(self.report))

    def test_resize_requires_draft_unique_input_and_visible_title_actions(self):
        def valid(rows, height=620):
            return glass_macos.resized(dict(width=880, height=height, rows=rows), (880, 620))

        field = dict(role='AXTextArea', labels=['消息', '1' * 20], bounds=[300, 550, 300, 22])
        buttons = [dict(role='AXButton', labels=[label], bounds=[x, 3, 28, 28])
                   for label, x in [('隐藏侧栏', 210), ('通知', 816), ('panel-workspace-toggle', 844)]]
        rows = [field, *buttons]
        self.assertTrue(valid(rows))
        self.assertFalse(valid(rows, 815))
        for bad in (buttons, rows + [field], rows[:-1], [dict(field, labels=['消息']), *buttons],
                    [dict(field, bounds=[300, 625, 300, 22]), *buttons]):
            self.assertFalse(valid(bad))

    def test_count_only_appkit_views(self):
        self.assertEqual(native_views([
            '  9 8064 896.0 NSKVONotifying_NSGlassEffectView ObjC AppKit',
            '  2 1792 896.0 NSGlassEffectView ObjC AppKit',
            '  9 9216 1024.0 _NSCoreHostingView<NSGlassEffectView.RootView> Swift AppKit',
            '  9 5760 640.0 NSGlassEffectView.ContentHolderView Swift AppKit',
        ]), 11)

    def test_slow_first_key_is_not_dropped_or_reused(self):
        self.assertEqual(key_delays([0, 217, 371], [148, 244, 405], 520), [148, 27, 34])
        self.assertEqual(key_delays([0, 217, 371], [244, 405], 520), [27, 34])

    def test_static_or_missing(self):
        for key in ('under_glass', 'changed_pixels', 'tools', 'resize'):
            self.assertFalse(verified(dict(self.report, **{key: 0})))
        self.assertFalse(verified(dict(self.report, key_ms=[])))
        self.assertFalse(verified(dict(self.report, frames=[])))
        self.assertFalse(verified(dict(self.report, typed=False)))
        self.assertFalse(verified(dict(self.report, key_ms=[35] * 19)))
        self.assertFalse(verified(dict(self.report, views=[8, 8])))
        self.assertFalse(verified(dict(self.report, frames=[{}] * 30)))
        self.assertFalse(verified(dict(self.report, dropped=1)))

    def test_repeated_or_skipped_frame(self):
        frames = self.report['frames']
        self.assertFalse(verified(dict(self.report, frames=frames[:5] + frames[6:])))
        self.assertFalse(verified(dict(self.report, frames=frames[:5] + frames[4:])))
        frames[5]['pts_ms'] = frames[4]['pts_ms']
        self.assertFalse(verified(self.report))
