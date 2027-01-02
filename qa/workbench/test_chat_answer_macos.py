import base64
import io
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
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
        self.panel.observer.return_value = dict(window=42, origin=[0, 0])
        request = qa.native_chart_request(self.panel, [self.attach, self.bottom], [20, 50, 300, 144])
        self.assertEqual(request, dict(window=42, origin=[0, 0], scale=2, size=[340, 220], chart=[20, 50, 300, 144],
                                       dock=self.attach['bounds'], button=self.bottom['bounds']))
        with patch.object(qa.subprocess, 'run') as run:
            self.panel.check.side_effect = RuntimeError('wrong window')
            with self.assertRaises(RuntimeError):
                qa.native_chart_action(self.panel, 'helper', 'host', '3', 'bottom', request)
            run.assert_not_called()
            self.panel.check.side_effect = None
            run.side_effect = subprocess.CalledProcessError(2, 'helper')
            with self.assertRaises(subprocess.CalledProcessError):
                qa.native_chart_action(self.panel, 'helper', 'host', '3', 'bottom', request)
            self.assertEqual(run.call_args.args[0], ['helper', '42', 'host', 'Quantity', '3', 'bottom', json.dumps(request)])
            self.assertTrue(run.call_args.kwargs['check'])
            run.side_effect = None
            self.panel.check.side_effect = [None, RuntimeError('lost focus')]
            with self.assertRaises(RuntimeError):
                qa.native_chart_action(self.panel, 'helper', 'host', '3', 'bottom', request)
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
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        folder = Path(directory.name)
        self.panel.observer.return_value = dict(window=42, origin=[0, 0])
        request = qa.native_chart_request(self.panel, [self.attach, self.bottom], self.bounds)
        self.panel.observer.reset_mock()
        self.panel.observer.side_effect = [changed, screen, screen]
        self.panel.observer.return_value = screen
        run.return_value.stdout = '20 10.5 300 144'
        def capture():
            return qa.native_chart_pixels(self.panel, 'helper', 'host', request, '3', folder, 'final')
        self.assertEqual(capture(), pixels)
        self.assertEqual(self.panel.observer.call_count, 3)
        record = json.loads((folder / 'final-chart.json').read_text())
        self.assertEqual(record['crop'], [40, 21, 640, 309])
        self.assertEqual(record['scale'], 2)
        self.assertEqual(record['value'], '3')
        self.assertEqual(len(record['frames']), 3)
        for name, original in zip(record['frames'], [changed, screen, screen]):
            self.assertEqual((folder / name).read_bytes(), base64.b64decode(original['png']))
        self.panel.observer.side_effect = [dict(png='invalid'), screen, screen]
        with self.assertRaises(ValueError):
            capture()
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


@unittest.skipUnless(sys.platform == 'darwin', 'macOS Swift helper')
class NativePressTest(unittest.TestCase):
    def test_swift_press_gate(self):
        with tempfile.TemporaryDirectory() as directory:
            folder = Path(directory)
            source = folder / 'PressTest.swift'
            source.write_text('''
import Cocoa
@main struct PressTest {
    static func main() {
        let expected = ChartRequest(window: 42, origin: [0, 0], scale: 2, size: [340, 220], chart: [20, 50, 300, 144],
                                    dock: [20, 190, 20, 20], button: [280, 161, 20, 20])
        let valid = ChartObservation(front: 42, focused: 42, scale: 2, viewport: CGRect(x: 0, y: 0, width: 340, height: 220),
            chart: CGRect(x: 19.5, y: 50, width: 300, height: 144), dock: CGRect(x: 20, y: 190, width: 20, height: 20),
            button: CGRect(x: 280, y: 161, width: 20, height: 20), unobscured: true, enabled: true, hit: true)
        var presses = 0
        func check(_ observation: ChartObservation, _ allowed: Bool) {
            let previous = presses
            let result = expected.perform(observation, bottom: true) { presses += 1; return true }
            precondition(result == allowed && presses == previous + (allowed ? 1 : 0))
        }
        check(valid, true)
        for change: (inout ChartObservation) -> Void in [
            { $0.front = 43 }, { $0.focused = 43 }, { $0.scale = 1 }, { $0.unobscured = false },
            { $0.enabled = false }, { $0.hit = false }, { $0.button = nil }, { $0.button?.origin.x += 1 },
            { $0.dock.origin.y -= 1 }, { $0.chart.origin.x = 20.25 }, { $0.chart.origin.x = 21 },
            { $0.chart.origin.y = 77 }, { $0.chart.size.width = 299.5 }, { $0.viewport.size.width += 1 },
            { $0.viewport.origin.x += 1; $0.chart.origin.x += 1; $0.dock.origin.x += 1; $0.button?.origin.x += 1 }
        ] {
            var bad = valid
            change(&bad)
            check(bad, false)
        }
    }
}
''')
            binary = folder / 'press-test'
            qa.a.mac.compile_helper(folder, ['-D', 'CHART_TEST', qa.a.HERE / 'macos.swift',
                                             qa.a.HERE / 'chat_answer.swift', source], binary)
            subprocess.run([binary], check=True)
