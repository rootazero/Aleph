from contextlib import ExitStack
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from PIL import Image, ImageChops

from desktop_light import SCENE, compare_scene, main


HERE = Path(__file__).resolve().parent
ASSETS = HERE.parents[1] / 'docs/superpowers/specs/assets'
LIGHT = ASSETS / '2026-12-20-desktop-chat-a-light.png'
DARK = ASSETS / '2026-12-20-desktop-chat-a-dark.png'


class DesktopLightTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.out = Path(folder.name)
        self.actual = self.out / 'window.png'
        with Image.open(LIGHT) as image:
            image.resize((1200, 815), Image.Resampling.BOX).save(self.actual)
        self.layout = {
            'rail': [0, 0, 252, 815], 'main': [252, 0, 948, 815],
            'viewport': [252, 0, 948, 815], 'body': [346.805, 119, 758.39, 493],
            'composer': [346.805, 735, 758.39, 56], 'tools': [349, 695, 560, 31],
            'last_action': [347, 621.83, 56, 25],
            'notification': [1116, 10, 30, 30], 'toggle': [1153, 10, 30, 30],
        }
        self.trace = {
            'source': 'nsh', 'platform': 'macos', 'shell_pid': 123,
            'executable': '/qa/aleph-nsh-shell', 'window': {'id': 42, 'width': 1200, 'height': 815},
            'frames': [{'frame': 0, 'video_ms': 0}, {'frame': 1, 'video_ms': 16}],
            'timestamps_ms': [0, 16], 'frame': 1,
        }
        self.geometry = {'out': str(self.out), 'theme': 'light', 'scale': 1,
                         'crop': [0, 0, 1200, 815], 'layout': self.layout, 'trace': self.trace}
        self.bind_image()

    def bind_image(self):
        self.trace['sha256'] = hashlib.sha256(self.actual.read_bytes()).hexdigest()

    def compare(self):
        return compare_scene(LIGHT, self.actual, self.geometry)

    def test_geometry_rejects_shift(self):
        self.layout['composer'][0] += 2
        self.assertTrue(self.compare()['passed'])
        self.layout['composer'][0] += 1
        shifted = self.compare()
        self.assertFalse(shifted['passed'])
        self.assertAlmostEqual(shifted['checks']['composer.center']['delta'], 3)

    def test_geometry_checks_ends_and_scroll_origin(self):
        for box, index in [('rail', 2), ('main', 0), ('main', 3),
                           ('body', 0), ('composer', 2), ('composer', 3), ('composer', 1)]:
            with self.subTest(box=box, index=index):
                self.layout[box][index] -= 3
                self.assertFalse(self.compare()['passed'])
                self.layout[box][index] += 3
        self.layout['viewport'] = [252, 3, 948, 812]
        self.assertFalse(self.compare()['passed'])

    def test_trace_requires_native_window(self):
        for key, value in [('source', ''), ('source', 'browser'), ('shell_pid', 0),
                           ('window', {}), ('window', {'id': 42, 'width': 1199, 'height': 815}),
                           ('executable', '/qa/chrome'), ('platform', 'web'), ('sha256', '0' * 64)]:
            with self.subTest(key=key, value=value):
                original = self.trace[key]
                self.trace[key] = value
                self.assertFalse(self.compare()['passed'])
                self.trace[key] = original

    def test_selected_frame_matches_screenshot_and_caret(self):
        self.trace['frames'][0]['sha256'] = '0' * 64
        selected = self.trace['frames'][1]
        selected['sha256'] = self.trace['sha256']
        self.trace['caret'] = {'frame': 1, 'hidden': True}
        self.geometry['scene_checks'] = {'caret_hidden': True}
        self.assertTrue(self.compare()['passed'])
        for record, key, value in [(self.trace, 'frame', 0), (selected, 'sha256', '0' * 64),
                                   (self.trace['caret'], 'frame', 0), (self.trace['caret'], 'frame', True),
                                   (self.trace['caret'], 'hidden', False)]:
            with self.subTest(key=key, value=value):
                original = record[key]
                record[key] = value
                result = self.compare()
                record[key] = original
                self.assertFalse(result['passed'])
                self.assertIn('error', result)
        del selected['sha256']
        self.assertFalse(self.compare()['passed'])

    def capture_cli(self, platform, host, out):
        def capture(server, shell, folder, scene, theme):
            (folder / 'frame-1.png').write_bytes(self.actual.read_bytes())
            self.trace['frames'][1]['file'] = 'frame-1.png'
            return dict(theme=theme, scale=1, trace=self.trace, layout=self.layout,
                        scene_checks=self.geometry.get('scene_checks', {}))

        args = ['desktop_light.py', '--platform', platform, '--server', 'server', '--shell', 'shell',
                '--out', str(out)]
        with ExitStack() as stack:
            adapters = {name: stack.enter_context(patch(f'desktop_light_{name}.capture'))
                        for name in ('macos', 'linux', 'windows')}
            adapters[platform].side_effect = capture
            with patch.object(sys, 'platform', host), patch.object(sys, 'argv', args), patch('builtins.print'):
                status = main()
            for name, adapter in adapters.items():
                if name != platform:
                    adapter.assert_not_called()
        return status, json.loads((out / 'report.json').read_text(encoding='utf-8')), adapters[platform]

    def test_cli_dispatches_native_capture(self):
        for platform, host in [('macos', 'darwin'), ('linux', 'linux'), ('windows', 'win32')]:
            with self.subTest(platform=platform):
                out = self.out / platform
                self.trace['platform'] = platform
                self.trace['window']['right_inset'] = 0
                self.trace['executable'] = (r'C:\qa\aleph-nsh-shell.exe' if platform == 'windows'
                                            else '/qa/aleph-nsh-shell')
                status, report, capture = self.capture_cli(platform, host, out)
                self.assertEqual(status, 0, report.get('error'))
                capture.assert_called_once_with(Path('server').resolve(), Path('shell').resolve(),
                                                out.resolve(), SCENE, 'light')
                self.assertEqual(report['mode'], 'capture')
                self.assertTrue(report['native_passed'])
                saved = json.loads((out / 'geometry.json').read_text(encoding='utf-8'))
                self.assertEqual(saved['trace']['platform'], platform)
                self.assertEqual(saved['crop'], [0, 0, 1200, 815])

    def test_cli_rejects_wrong_host_before_capture(self):
        for platform, host in [('macos', 'linux'), ('macos', 'win32'), ('linux', 'win32'),
                               ('linux', 'darwin'), ('windows', 'darwin'), ('windows', 'linux')]:
            with self.subTest(platform=platform, host=host):
                status, report, capture = self.capture_cli(platform, host, self.out / f'{platform}-{host}')
                capture.assert_not_called()
                self.assertEqual(status, 1)
                self.assertFalse(report['passed'] or report['native_passed'])
                self.assertIn('error', report)

    def test_cli_rejects_capture_from_another_platform(self):
        status, report, capture = self.capture_cli('linux', 'linux', self.out / 'linux')
        capture.assert_called_once()
        self.assertEqual(status, 1)
        self.assertFalse(report['passed'] or report['native_passed'])
        self.assertIn('error', report)

    def test_cli_forwarded_gateway_does_not_pass_capture(self):
        self.trace['platform'] = 'linux'
        self.trace['window']['right_inset'] = 0
        self.geometry['scene_checks'] = {'local_gateway': False}
        status, report, _ = self.capture_cli('linux', 'linux', self.out / 'linux')
        self.assertEqual(status, 1)
        self.assertFalse(report['passed'] or report['native_passed'])
        self.assertIn('checks', report)
        self.assertFalse(report['checks']['scene.local_gateway']['passed'])

    def test_cli_malformed_scene_checks_writes_failure_report(self):
        geometry = self.out / 'geometry.json'
        for index, value in enumerate((None, [])):
            with self.subTest(value=value):
                out = self.out / str(index)
                geometry.write_text(json.dumps({**self.geometry, 'scene_checks': value}))
                result = subprocess.run([sys.executable, HERE / 'desktop_light.py', '--compare-only',
                                         '--actual', self.actual, '--geometry', geometry, '--out', out],
                                        capture_output=True, text=True)
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertTrue((out / 'report.json').exists(), result.stderr)
                report = json.loads((out / 'report.json').read_text())
                self.assertFalse(report['passed'] or report['native_passed'])
                self.assertIn('scene_checks', report['error'])

    def test_missing_or_dropped_frames(self):
        for key, value in [('frames', []), ('frames', self.trace['frames'][:1]),
                           ('frames', [*self.trace['frames'], {'dropped': 'encoder_busy'}]),
                           ('timestamps_ms', [0, 20]), ('timestamps_ms', [0, 0]), ('frame', 2)]:
            with self.subTest(key=key, value=value):
                original = self.trace[key]
                self.trace[key] = value
                self.assertFalse(self.compare()['passed'])
                self.trace[key] = original

    def test_no_clipped_last_action(self):
        good = self.compare()
        self.assertTrue(good['passed'])
        self.assertAlmostEqual(good['checks']['last_visible_gap']['actual'], 48.17)
        self.layout['last_action'][1] = 670
        self.assertFalse(self.compare()['passed'])
        self.layout['last_action'][1] += 1
        self.assertFalse(self.compare()['passed'])
        self.layout['tools'][1] = 744.17
        result = self.compare()
        self.assertTrue(result['checks']['last_visible_gap']['passed'])
        self.assertFalse(result['checks']['unclipped']['passed'])
        self.assertFalse(result['passed'])

    def test_button_order_and_window_controls(self):
        self.layout['toggle'], self.layout['notification'] = self.layout['notification'], self.layout['toggle']
        self.assertFalse(self.compare()['passed'])
        self.layout['toggle'], self.layout['notification'] = self.layout['notification'], self.layout['toggle']
        self.trace.update(platform='windows', executable=r'C:\qa\aleph-nsh-shell.exe')
        self.trace['window']['right_inset'] = 140
        self.assertFalse(self.compare()['passed'])
        for button in ('toggle', 'notification'):
            self.layout[button][0] -= 140
        self.assertTrue(self.compare()['passed'])

    def test_missing_or_invalid_evidence(self):
        for key in ('layout', 'trace', 'scale', 'crop', 'theme'):
            with self.subTest(key=key):
                original = self.geometry.pop(key)
                self.assertFalse(self.compare()['passed'])
                self.geometry[key] = original
        for value in (None, [0, 0, 0, 0], [347, float('nan'), 50, 25], [347, 622, 50]):
            self.layout['last_action'] = value
            self.assertFalse(self.compare()['passed'])
        del self.layout['last_action']
        self.assertFalse(self.compare()['passed'])

    def test_rejects_wrong_scale_or_crop(self):
        for scale, crop in [(2, [0, 0, 1200, 815]), (1, [0, 1, 1200, 815]), (1, [0, 0, 1200, 814])]:
            self.geometry.update(scale=scale, crop=crop)
            self.assertFalse(self.compare()['passed'])
        self.geometry.update(scale=1, crop=[0, 0, 1200, 815])
        self.assertFalse(compare_scene(DARK, self.actual, self.geometry)['passed'])

    def test_measures_pixels_even_without_layout(self):
        del self.geometry['layout']
        del self.geometry['trace']
        with Image.open(self.actual) as image:
            ImageChops.offset(image, -22, 0).save(self.actual)
        result = self.compare()
        divider = result['checks']['image.divider']
        self.assertEqual(divider['actual'], 230)
        self.assertEqual(divider['delta'], -22)
        self.assertFalse(divider['passed'])
        self.assertFalse(result['passed'])

    def test_image_disagrees_with_layout(self):
        with Image.open(self.actual) as image:
            ImageChops.offset(image, 3, 0).save(self.actual)
        self.bind_image()
        self.assertFalse(self.compare()['passed'])
        Image.new('RGB', (1200, 815), 'white').save(self.actual)
        self.bind_image()
        self.assertFalse(self.compare()['passed'])

    def test_composer_pixels_with_unchanged_layout(self):
        with Image.open(self.actual) as image:
            for dy in (2, 3):
                with self.subTest(dy=dy):
                    shifted = image.copy()
                    shifted.paste(image.crop((320, 729, 1130, 805)), (320, 729 + dy))
                    shifted.save(self.actual)
                    self.bind_image()
                    result = self.compare()
                    self.assertEqual(result['checks']['image.composer.bottom']['delta'], dy)
                    self.assertEqual(result['passed'], dy == 2)

    def compare_image(self, image, reference=LIGHT):
        image.save(self.actual)
        self.bind_image()
        result = compare_scene(reference, self.actual, self.geometry)
        self.assertNotIn('error', result)
        self.assertFalse(result['native_passed'])
        return json.loads(json.dumps(result))

    def test_transcript_text_must_clear_window_controls(self):
        for theme, reference in (('light', LIGHT), ('dark', DARK)):
            with self.subTest(theme=theme), Image.open(reference) as source:
                self.geometry['theme'] = theme
                image = source.resize((1200, 815), Image.Resampling.BOX)
                check = 'image.control_clearance'
                self.assertTrue(self.compare_image(image, reference)['checks'][check]['passed'])
                edge = image.copy()
                edge.paste('white' if theme == 'dark' else 'black', (470, 34, 515, 36))
                self.assertFalse(self.compare_image(edge, reference)['checks'][check]['passed'])
                image.paste(image.crop((400, 119, 920, 145)), (400, 3))
                result = self.compare_image(image, reference)
                self.assertFalse(result['checks'][check]['passed'])
                self.assertFalse(result['passed'])

    def test_action_and_tools_must_be_visible_in_capture(self):
        for reference, theme in [(LIGHT, 'light'), (DARK, 'dark')]:
            self.geometry['theme'] = theme
            with Image.open(reference) as source:
                image = source.resize((1200, 815), Image.Resampling.BOX)
            self.assertTrue(self.compare_image(image, reference)['passed'])
            for name, bounds in [('covered', (330, 615, 1120, 727)),
                                 ('one_action', (375, 620, 405, 650)),
                                 ('lower_half', (347, 634, 403, 647)),
                                 ('tools', (349, 695, 909, 726)),
                                 ('last_tool', (868, 695, 909, 726))]:
                with self.subTest(theme=theme, name=name):
                    covered = image.copy()
                    covered.paste('white' if theme == 'light' else '#191b20', bounds)
                    self.assertFalse(self.compare_image(covered, reference)['passed'])

    def test_composer_sides_and_size_in_capture(self):
        with Image.open(self.actual) as image:
            for name, bounds in [('clipped', (315, 727, 470, 812)),
                                 ('right', (1020, 727, 1130, 812))]:
                with self.subTest(name=name):
                    clipped = image.copy()
                    clipped.paste('white', bounds)
                    self.assertFalse(self.compare_image(clipped)['passed'])
            for dx in (-3, -2, 2, 3):
                with self.subTest(dx=dx):
                    shifted = image.copy()
                    shifted.paste(image.crop((315, 727, 1130, 812)), (315 + dx, 727))
                    self.assertEqual(self.compare_image(shifted)['passed'], abs(dx) == 2)
            for name, parts in [('width', [((315, 727, 610, 812), (317, 727)),
                                           ((820, 727, 1130, 812), (818, 727))]),
                                ('height', [((320, 729, 1130, 755), (320, 727)),
                                            ((320, 765, 1130, 805), (320, 767))])]:
                with self.subTest(name=name):
                    resized = image.copy()
                    for bounds, position in parts:
                        resized.paste(image.crop(bounds), position)
                    result = self.compare_image(resized)
                    self.assertFalse(result['passed'])
                    self.assertEqual(result['checks']['image.composer.' + name]['actual'],
                                     754 if name == 'width' else 60)

    def test_composer_pixels_must_also_agree_with_layout(self):
        self.layout['composer'][0] -= 2
        with Image.open(self.actual) as image:
            shifted = image.copy()
            shifted.paste(image.crop((315, 727, 1130, 812)), (317, 727))
        self.assertFalse(self.compare_image(shifted)['passed'])

    def test_fractional_scale_uses_rounded_tolerance_endpoints(self):
        for scale in (1.25, 1.5):
            size = (round(1200 * scale), round(815 * scale))
            self.geometry.update(scale=scale, crop=[0, 0, *size])
            with Image.open(LIGHT) as source:
                image = source.resize(size, Image.Resampling.BOX)
            bounds = tuple(round(v * scale) for v in (315, 727, 1130, 805))
            for dy in (-3, -2, 2, 3):
                with self.subTest(scale=scale, dy=dy):
                    shifted = image.copy()
                    offset = round((791 + dy) * scale) - round(791 * scale)
                    shifted.paste(image.crop(bounds), (bounds[0], bounds[1] + offset))
                    result = self.compare_image(shifted)
                    self.assertEqual(result['passed'], abs(dy) == 2, result['checks']['image.composer.bottom'])

    def test_fractional_composer_size_from_independently_rounded_edges(self):
        for scale in (1.25, 1.5):
            size = (round(1200 * scale), round(815 * scale))
            self.geometry.update(scale=scale, crop=[0, 0, *size])
            with Image.open(LIGHT) as source:
                image = source.resize(size, Image.Resampling.BOX)
            for axis, name, edges, halves in [
                (0, 'width', (346.805, 1105.195), [(315, 727, 725, 805), (725, 727, 1130, 805)]),
                (1, 'height', (735, 791), [(315, 727, 1130, 763), (315, 763, 1130, 805)]),
            ]:
                for shifts in [(0, -3), (0, -2), (0, 2), (0, 3), (-2, 0), (2, 0),
                               (-1, 1), (1, -1), (-2, 1), (2, -1), (-2, 2), (2, -2)]:
                    with self.subTest(scale=scale, name=name, shifts=shifts):
                        resized = image.copy()
                        for edge, shift, half in zip(edges, shifts, halves):
                            bounds = tuple(round(v * scale) for v in half)
                            position = list(bounds[:2])
                            position[axis] += round((edge + shift) * scale) - round(edge * scale)
                            resized.paste(image.crop(bounds), position)
                        result = self.compare_image(resized)
                        allowed = abs(shifts[1] - shifts[0]) <= 2
                        for prefix in ('image.composer.', 'image.layout.composer.'):
                            check = result['checks'][prefix + name]
                            self.assertEqual(check['passed'], allowed, check)
                        self.assertEqual(result['passed'], allowed)

    def test_fractional_dark_edges_ignore_resampling_ringing(self):
        scale = 1.25
        size = (1500, 1019)
        self.geometry.update(theme='dark', scale=scale, crop=[0, 0, *size])
        with Image.open(DARK) as source:
            image = source.resize(size, Image.Resampling.LANCZOS)
        for dx in (-3, -2, 2, 3):
            with self.subTest(dx=dx):
                shifted = image.copy()
                for x, bounds in [(346.805, (400, 910, 900, 1000)), (1105.195, (900, 910, 1420, 1000))]:
                    offset = round((x + dx) * scale) - round(x * scale)
                    shifted.paste(image.crop(bounds), (bounds[0] + offset, bounds[1]))
                self.assertEqual(self.compare_image(shifted, DARK)['passed'], abs(dx) == 2)

    def test_buttons_stay_grouped_at_top_right_clear_of_actions(self):
        for x, y in [(347, 622), (1116, 260), (650, 10), (350, 695)]:
            with self.subTest(x=x, y=y):
                self.layout['notification'][:2] = [x, y]
                self.layout['toggle'][:2] = [x + 37, y]
                result = self.compare()
                self.assertFalse(result['passed'])
                if y in (622, 695):
                    self.assertFalse(result['checks']['unclipped']['passed'])
        self.layout['notification'][:2] = [400, 10]
        self.layout['toggle'][:2] = [1153, 10]
        self.assertFalse(self.compare()['passed'])

    def test_wrong_theme_and_missing_divider_ends(self):
        self.geometry['theme'] = 'dark'
        self.assertFalse(compare_scene(DARK, self.actual, self.geometry)['passed'])
        self.geometry['theme'] = 'light'
        with Image.open(self.actual) as image:
            image.paste('white', (0, 0, 1200, 8))
            image.save(self.actual)
        self.bind_image()
        result = self.compare()
        self.assertTrue(result['checks']['image.divider']['passed'])
        self.assertFalse(result['checks']['image.top']['passed'])
        self.assertFalse(result['passed'])

    def test_cli_dark_overlay_and_difference_are_offline(self):
        with Image.open(DARK) as image:
            image.putpixel((700, 500), (255, 255, 255))
            image.save(self.actual)
        self.bind_image()
        self.geometry.update(theme='dark', scale=2, crop=[0, 0, 2400, 1630])
        geometry = self.out / 'geometry.json'
        geometry.write_text(json.dumps(self.geometry))
        cmd = [sys.executable, str(HERE / 'desktop_light.py'), '--compare-only',
               '--actual', str(self.actual), '--geometry', str(geometry), '--out', str(self.out)]
        subprocess.run(cmd, check=True, capture_output=True)
        result = json.loads((self.out / 'report.json').read_text())
        self.assertTrue(result['passed'])
        self.assertFalse(result['native_passed'])
        self.assertEqual(result['mode'], 'compare-only')
        self.assertEqual(result['checks']['trace']['window']['id'], 42)
        self.assertEqual(result['checks']['trace']['sha256'], self.trace['sha256'])
        with Image.open(DARK) as image:
            original = image.getpixel((700, 500))
        with Image.open(self.out / 'overlay.png') as overlay, Image.open(self.out / 'diff.png') as diff:
            self.assertEqual(overlay.size, (2400, 1630))
            self.assertEqual(diff.getpixel((700, 500)), tuple(255 - c for c in original))
            self.assertEqual(overlay.getpixel((700, 500)), tuple((255 + c) // 2 for c in original))
        geometry.write_text('{}')
        self.assertNotEqual(subprocess.run(cmd, capture_output=True).returncode, 0)
        self.assertFalse(json.loads((self.out / 'report.json').read_text())['passed'])
