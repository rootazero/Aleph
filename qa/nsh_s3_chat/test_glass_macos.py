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

    def test_scene_scale_is_not_a_native_size_name(self):
        from desktop_light_macos import appearance_record
        scene = glass_macos.SCENE
        prefs = appearance_record(scene, 'light', 'solid')
        self.assertEqual(prefs['size'], dict(kind='scale', value='default'))
        self.assertEqual(prefs['translucency'], 'solid')
        self.assertEqual(appearance_record(dict(scene, text_size='large'), 'dark', None)['size']['value'], 'large')

    def test_stress_scene_expands_only_the_isolated_fixture(self):
        from desktop_light_fixture import seed_scene
        from pathlib import Path
        from tempfile import TemporaryDirectory
        import json
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            seed_scene(root, dict(glass_macos.SCENE, extra_sessions=1000))
            files = list((root / 'data/sessions').glob('*/metadata.json'))
            self.assertEqual(len(files), 1022)
            self.assertEqual(sum(json.loads(p.read_text()).get('topic') == glass_macos.SCENE['title']
                                 for p in files), 1)

    def test_glass_text_contrast_rejects_missing_toolbar_text(self):
        from glass_scenes import text_contrasts
        from pathlib import Path
        from tempfile import TemporaryDirectory
        from PIL import Image, ImageDraw
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / 'rest.png'
            img = Image.new('RGB', (1200, 815), 'white')
            ImageDraw.Draw(img).rectangle((380, 760, 392, 765), fill='black')
            img.save(path)
            ratios = text_contrasts(path)
            self.assertGreater(ratios['placeholder'], 4.5)
            self.assertLess(ratios['directory'], 4.5)

    def test_scenes_reject_matching_heap_with_missing_controls(self):
        from glass_scenes import verify_stage
        wide = glass_macos.WIDE_CHAT
        verify_stage('rest', 'v2', wide, 11)
        verify_stage('jump', 'v2', dict(wide, pinned=False, bottom=True), 11)
        verify_stage('moved', 'v2', dict(wide, bottom=True), 12)
        verify_stage('moved', 'v1', dict(wide, bottom=True), 9)
        with self.assertRaises(ValueError):
            verify_stage('moved', 'v2', dict(wide, bottom=True), 11)
        verify_stage('collapsed', 'v2', dict(wide, sidebar=False), 10)
        verify_stage('mode', 'v2', wide, 12)
        verify_stage('mode', 'v1', wide, 9)
        verify_stage('level', 'v2', dict(wide, tools=0, composer=False, right=False, pinned=False), 2)
        with self.assertRaises(ValueError):
            verify_stage('rest', 'v2', dict(wide, composer=False), 11)
        with self.assertRaises(ValueError):
            verify_stage('narrow', 'v2', dict(wide, tools=5, solid=True), 0)
        with self.assertRaises(ValueError):
            verify_stage('expanded', 'v2', wide, 12)

    def test_solid_toolbar_uses_six_distinct_accessible_names(self):
        rows = [dict(role='AXButton', labels=[name]) for name in
                ('添加附件', '选择工作目录', '选择对话模型', '模式 · 自动', '执行权限 · 默认', '会话操作')]
        self.assertEqual(glass_macos.chat_scene(dict(rows=rows), True)['tools'], 6)
        rows[-1] = rows[0]
        self.assertLess(glass_macos.chat_scene(dict(rows=rows), True)['tools'], 6)

    def test_empty_desktop_uses_the_voice_slot_for_composer_geometry(self):
        from desktop_light_macos import observed_layout
        for name in ('语音对话', '发送'):
            button = dict(labels=[name], bounds=[1058, 745, 36, 36])
            self.assertEqual(observed_layout([button], glass_macos.SCENE)['send'], button['bounds'])

    def test_composer_slot_rejects_duplicate_and_shifted_actions(self):
        from glass_scenes import action_slot
        voice = dict(role='AXButton', labels=['语音对话'], bounds=[1058, 745, 36, 36])
        send = dict(voice, labels=['发送'])
        slot = action_slot([voice], '语音对话')
        self.assertEqual(slot, action_slot([send], '发送'))
        for invalid in ([voice, send], [dict(send, bounds=[1058, 745, 28, 28])], [voice]):
            with self.assertRaises(ValueError):
                action_slot(invalid, '发送')

    def test_action_art_rejects_small_orb_and_thin_arrow(self):
        from glass_scenes import action_coverage
        from PIL import Image, ImageDraw
        for send in (False, True):
            image = Image.new('RGB', (36, 36), 'blue' if send else 'white')
            draw = ImageDraw.Draw(image)
            draw.ellipse((9, 9, 27, 27), fill='blue')
            draw.line((18, 13, 18, 23), fill='white')
            with self.assertRaises(ValueError):
                action_coverage(image, send)
            if send:
                draw.rectangle((16, 9, 20, 27), fill='white')
                with self.assertRaises(ValueError):
                    action_coverage(image, True)
                draw.rectangle((0, 0, 35, 35), fill='#242529')
                draw.polygon([(18, 8), (27, 27), (18, 23), (9, 27)], fill='white')
            else:
                draw.ellipse((1, 1, 35, 35), fill='blue')
            self.assertGreater(action_coverage(image, send), 0)

    def test_scene_counts(self):
        scene = dict(solid=False, tools=6, composer=True, left=True, right=True,
                     sidebar=True, pinned=True, popup=False, bottom=False)
        count = glass_macos.expected_views
        self.assertEqual(count('v3', **glass_macos.WIDE_CHAT), 10)
        self.assertEqual(count('v3', **dict(glass_macos.WIDE_CHAT, popup=True)), 11)
        self.assertEqual(count('v3', **dict(glass_macos.WIDE_CHAT, sidebar=False)), 10)
        self.assertEqual(count('v3', **dict(glass_macos.WIDE_CHAT, solid=True)), 0)
        self.assertEqual([count(v, **scene) for v in ('legacy', 'v1', 'v2')], [0, 9, 11])
        self.assertEqual(count('v2', **dict(scene, popup=True)), 12)
        self.assertEqual(count('v2', **dict(scene, solid=True, popup=True)), 0)
        self.assertEqual(count('v2', **dict(scene, tools=0, composer=False, left=False,
                                          right=False, pinned=False, popup=True)), 2)
        report = dict(self.report, version='v2', views=[11, 12], scenes=[scene, dict(scene, bottom=True)])
        self.assertFalse(verified(dict(report, views=[11, 11])))
        self.assertTrue(verified(dict(report, version='v1', views=[9, 9])))
        self.assertTrue(verified(report))
        current = dict(report, version='v3', views=[10, 11])
        self.assertFalse(verified(current))
        self.assertFalse(verified(dict(current, visual_effect_views=[1, 0])))
        self.assertTrue(verified(dict(current, visual_effect_views=[1, 1])))
        self.assertFalse(verified(dict(report, scenes=[dict(scene, pinned=False), scene])))
        self.assertFalse(verified(dict(report, under_glass=0)))

    def test_narrow_toolbar_does_not_depend_on_absolute_height(self):
        rows = [dict(role='AXButton', labels=['chat-glass-' + name], bounds=[330, 501, 32, 32])
                for name in ('attach', 'projects', 'capabilities', 'galaxy', 'check', 'more', 'left')]
        self.assertEqual(glass_macos.chat_scene(dict(rows=rows))['tools'], 6)

    def test_stress_rejects_wrong_popup_even_with_matching_native_counts(self):
        from glass_scenes import stress_popup
        # Existing 2x captures with the directory window replaced by the model popup.
        with patch("glass_scenes.title_ink", return_value=[28, 1921, 0]):
            with self.assertRaises(ValueError):
                stress_popup("directory", None, "v2", False, [11, 12, 11], 4500, 20)
        with patch("glass_scenes.title_ink", return_value=[2369, 2046, 1192]):
            stress_popup("directory", None, "v2", False, [11, 12, 11], 4500, 20)
            with self.assertRaises(ValueError):
                stress_popup("directory", None, "v2", False, [11, 12, 11], 4500, 4500)

    def test_popup_requires_visible_options(self):
        from glass_scenes import option_visible
        self.assertTrue(option_visible([120, 100, 112]))
        self.assertFalse(option_visible([120, 0, 112]))
        self.assertFalse(option_visible([]))

    def test_stale_frame_is_not_a_response(self):
        from glass_scenes import response_ms
        frames = [dict(frame=i, display_ms=t) for i, t in enumerate([98, 100, 115])]
        self.assertEqual(response_ms(frames, [False, True, True], 100, 130), 15)
        for invalid in (frames, [frames[0], frames[0], frames[2]]):
            with self.assertRaises(ValueError):
                response_ms(invalid, [False, True, invalid != frames], 100, 130)
        with self.assertRaises(ValueError):
            response_ms(frames, [False, False, True], 100, 110)

    def test_missing_popup_and_leaked_view(self):
        scene = dict(solid=False, tools=6, composer=True, left=True, right=True,
                     sidebar=True, pinned=True, popup=False, bottom=False)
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

    @patch('desktop_light_macos.time.sleep')
    @patch('desktop_light_macos.subprocess.check_output')
    def test_capture_retries_exact_window_only(self, check, sleep):
        from desktop_light_macos import read_snapshot
        command = ['desktop_light_capture', '2', '7']
        error = subprocess.CalledProcessError(1, command, stderr='Cannot match visible Aleph window to pid, executable and AX frame')
        check.side_effect = [error, '{}']
        self.assertEqual(read_snapshot(command), '{}')
        self.assertEqual([call.args[0] for call in check.call_args_list], [command, command])
        check.side_effect = [error] * 6 + ['unexpected retry']
        with self.assertRaises(subprocess.CalledProcessError):
            read_snapshot(command)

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

    def test_sidebar_and_body_are_distinct(self):
        import numpy as np
        image = np.full((815, 1200, 3), 255, dtype=np.uint8)
        with self.assertRaises(ValueError):
            glass_macos.sidebar_pixels(image, 'light')
        image[:, :240] = 230
        self.assertEqual(glass_macos.sidebar_pixels(image, 'light')['sidebar'], [230]*3)
        with self.assertRaises(ValueError):
            glass_macos.sidebar_pixels(image, 'dark')
        self.assertEqual(native_views([
            '  1 640 640.0 NshMaterialBackdrop ObjC aleph-nsh-shell',
            '  8 5120 640.0 NshGlassBackdrop ObjC aleph-nsh-shell',
            '  2 1280 640.0 NSVisualEffectView ObjC AppKit',
        ], 'NshMaterialBackdrop'), 1)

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
