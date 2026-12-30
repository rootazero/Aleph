import base64
import io
import subprocess
import unittest
from unittest.mock import Mock, patch

from PIL import Image, ImageDraw

import chat_answer as qa


class NativeChartTest(unittest.TestCase):
    def setUp(self):
        self.panel = Mock(pid=42, size=[340, 220])
        self.panel.run = dict(conditions=dict(host='macos', mac_window=dict(
            size=self.panel.size, pixel_size=[680, 440], pixel_scale=2, resampling='BOX')))
        self.bounds = [20, 11, 300, 144]
        self.bottom = dict(id='chat-bottom', role='Button', bounds=[280, 161, 20, 20])
        self.attach = dict(id='chat-glass-attach', role='Button', bounds=[20, 190, 20, 20])

    def test_reveal_only_obscured_chart_with_unique_bottom(self):
        rows = [self.attach, self.bottom]
        self.assertFalse(qa.needs_bottom(rows, self.bounds, self.panel.size))
        covered = [20, 50, 300, 144]
        self.assertTrue(qa.needs_bottom(rows, covered, self.panel.size))
        for buttons in ([], [self.bottom] * 2, [self.bottom | dict(id='chat-bottom-arrow')],
                        [self.bottom | dict(role='AXGroup')], [self.bottom | dict(bounds=[330, 161, 20, 20])]):
            with self.assertRaises(ValueError):
                qa.needs_bottom([self.attach] + buttons, covered, self.panel.size)
        for bounds in ([-1, 11, 300, 144], [20, 11, 0, 144], [20, 99, 300, 144]):
            with self.assertRaises(ValueError):
                qa.needs_bottom(rows, bounds, self.panel.size)

    def test_refused_press_or_lost_identity_stops_without_fallback(self):
        with patch.object(qa.subprocess, 'run') as run:
            self.panel.check.side_effect = RuntimeError('wrong window')
            with self.assertRaises(RuntimeError):
                qa.native_chart_action(self.panel, 'helper', 'host', '3', 'bottom')
            run.assert_not_called()
            self.panel.check.side_effect = None
            run.side_effect = subprocess.CalledProcessError(2, 'helper')
            with self.assertRaises(subprocess.CalledProcessError):
                qa.native_chart_action(self.panel, 'helper', 'host', '3', 'bottom')
            self.assertEqual(run.call_args.args[0], ['helper', '42', 'host', 'Quantity', '3', 'bottom'])
            self.assertTrue(run.call_args.kwargs['check'])
            run.side_effect = None
            self.panel.check.side_effect = [None, RuntimeError('lost focus')]
            with self.assertRaises(RuntimeError):
                qa.native_chart_action(self.panel, 'helper', 'host', '3', 'bottom')
            self.panel.click.assert_not_called()

    def screenshot(self, shade=22):
        frame = Image.new('RGB', (300, 144), 'white')
        points = [(50, 130), (150, 14), (250, 72)]
        draw = ImageDraw.Draw(frame)
        ink = (shade, 24, 29)
        draw.line(points, fill=ink, width=2)
        for x, y in points:
            draw.rectangle((x-2, y-2, x+1, y+1), fill=ink)
        raw = Image.new('RGB', (680, 440), 'white')
        raw.paste(frame.resize((600, 288), Image.Resampling.NEAREST), (40, 21))
        data = io.BytesIO()
        raw.save(data, 'PNG')
        return dict(png=base64.b64encode(data.getvalue())), frame.tobytes()

    @patch('chat_answer.time.sleep')
    @patch('chat_answer.subprocess.run')
    def test_precise_physical_crop_requires_two_identical_frames(self, run, sleep):
        screen, pixels = self.screenshot()
        changed = self.screenshot(23)[0]
        self.panel.observer.side_effect = [changed, screen, screen]
        self.panel.observer.return_value = screen
        run.return_value.stdout = '20 10.5 300 144'
        def capture():
            return qa.native_chart_pixels(self.panel, 'helper', 'host', self.bounds, '3')
        self.assertEqual(capture(), pixels)
        self.assertEqual(self.panel.observer.call_count, 3)
        self.panel.observer.side_effect = [screen, screen, changed]
        with self.assertRaisesRegex(ValueError, '连续'):
            capture()
        self.panel.observer.side_effect = None
        for offset in ('20 11.5 300 144', '20 10.75 300 144', '20 10.5 301 144', 'nan 10.5 300 144'):
            run.return_value.stdout = offset
            with self.assertRaises(ValueError):
                capture()
        run.side_effect = [Mock(stdout='20 10.5 300 144'), Mock(stdout='20 11 300 144')]
        with self.assertRaises(ValueError):
            capture()
