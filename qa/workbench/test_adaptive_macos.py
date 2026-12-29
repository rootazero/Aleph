import base64
import contextlib
import io
import json
import os
import subprocess
import sys
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

import adaptive
from test_adaptive import temporary


class MacNativePixels(unittest.TestCase):
    def panel(self, scale):
        panel = object.__new__(adaptive.MacPanel)
        panel.check = Mock()
        panel.run = {'conditions': {'host': 'macos', 'mac_window': {
            'size': [7, 5], 'pixel_scale': scale, 'pixel_size': [7 * scale, 5 * scale], 'resampling': 'BOX'}}}
        panel.observer = Mock()
        return panel

    @staticmethod
    def encoded(image):
        data = io.BytesIO()
        image.save(data, format='PNG')
        return {'png': base64.b64encode(data.getvalue()).decode()}

    def test_screen_and_edge_strip_match_box_at_native_resolution(self):
        from PIL import Image
        for scale in (1, 2):
            with self.subTest(scale=scale):
                panel = self.panel(scale)
                raw = Image.frombytes('RGB', (7 * scale, 5 * scale),
                                      bytes(i * 73 % 256 for i in range(105 * scale * scale)))
                expected = raw.resize((7, 5), Image.Resampling.BOX)
                panel.observer.return_value = self.encoded(raw)
                self.assertEqual(panel.screen(), expected)
                panel.observer.return_value = self.encoded(raw.crop((3 * scale, scale, raw.width, raw.height)))
                self.assertEqual(panel.strip(3, 1, 4, 4), expected.crop((3, 1, 7, 5)))
                panel.observer.assert_called_with('screen', region=[3, 1, 4, 4])
                self.assertEqual(panel.check.call_count, 2)

    def test_reject_invalid_strip_before_capture(self):
        panel = self.panel(2)
        for rect in ((-1, 0, 1, 1), (0, -1, 1, 1), (0, 0, 0, 2), (1, 1, 1, -1), (6, 0, 2, 1), (0, 4, 1, 2)):
            with self.assertRaises(ValueError):
                panel.strip(*rect)
        panel.observer.assert_not_called()

    def test_reject_rescaled_or_uncropped_png(self):
        from PIL import Image
        panel = self.panel(2)
        for size, capture in [((7, 5), panel.screen), ((14, 10), lambda: panel.strip(0, 0, 2, 2))]:
            image = Image.new('RGB', size)
            image.putpixel((0, 0), (255, 255, 255))
            panel.observer.return_value = self.encoded(image)
            with self.assertRaises(ValueError):
                capture()

    def test_native_observation_requires_consistent_pixel_conditions(self):
        for change in ({'pixel_scale': 1}, {'pixel_size': [7, 5]}, {'resampling': 'BILINEAR'}):
            panel = self.panel(2)
            panel.run['conditions']['mac_window'].update(change)
            with self.assertRaises(ValueError):
                panel.screen()
            panel.observer.assert_not_called()

    @unittest.skipUnless(sys.platform == 'darwin', 'macOS Swift probe')
    def test_native_attach_waits_for_six_consecutive_frame_matches(self):
        # Run the actual attach loop with recorded dimensions and a synthetic clock.
        source = Path(__file__).with_name('adaptive_macos.swift').read_text()
        checks = source[source.index('\n', source.index('func fail(')):source.index('// Do not block')]
        checks = checks.replace('CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], 0)',
                                'quartzSnapshot()')
        attach = source[source.index('var candidate = try await ownedWindow()'):source.index('let size = [Int(frame.width)')]
        harness = """
import Cocoa
struct SCWindow {
    let frame: CGRect
    let windowID: CGWindowID
    let scale: Float
}
struct SCContentFilter {
    let desktopIndependentWindow: SCWindow
    var pointPixelScale: Float { desktopIndependentWindow.scale }
}
@MainActor func run() async throws {
    let pid: pid_t = 42
    let native = CommandLine.arguments[1] == "native"
    var nativeScale: Int?
    var window: SCWindow?
    var down = false
    let readyWindowID: CGWindowID = 1
    var count = 0, elapsed = 0
    var fault = ""
    var focus: (lost: Bool, pid: pid_t) { (fault == "lost", pid) }
    var frontPID: pid_t { fault == "background" ? 43 : pid }
    func pauseMs(_ ms: Int) async { precondition(ms == 50); elapsed += ms }
    func fail(_ reason: String) -> Never { print(count, elapsed, reason); exit(0) }
    func ownedWindow() async throws -> SCWindow {
        count += 1
        let fields = CommandLine.arguments[count + 1].split(separator: ",")
        fault = fields.count == 5 ? String(fields[4]) : ""
        return SCWindow(frame: CGRect(x: Int(fields[0])!, y: 0, width: Int(fields[1])!, height: 800),
                        windowID: CGWindowID(fields[3])!, scale: Float(fields[2])!)
    }
    func quartzSnapshot() -> Any? {
        let fields = CommandLine.arguments[count + 1].split(separator: ",")
        let width = fault == "skew" || (fault == "after" && window != nil) ? 1180 : Int(fields[1])!
        let rect = CGRect(x: Int(fields[0])!, y: 0, width: width, height: 800)
        return [[kCGWindowLayer as String: 0, kCGWindowNumber as String: CGWindowID(fault == "replaced" ? 2 : 1),
                 kCGWindowOwnerPID as String: fault == "pid" ? 43 : pid,
                 kCGWindowBounds as String: fault == "unreadable" ? [:] as NSDictionary : rect.dictionaryRepresentation as NSDictionary] as [String: Any]]
    }
""" + checks + attach + """
    precondition(!down && (nativeScale != nil) == native)
    print(count, elapsed, Int(frame.width))
}
try await run()
"""
        self.assertNotIn('CGWindowListCopyWindowInfo', harness)
        harness = harness.replace('NSWorkspace.shared.frontmostApplication?.processIdentifier', 'frontPID')
        with temporary() as folder:
            script = Path(folder) / 'attach.swift'
            binary = Path(folder) / 'attach'
            script.write_text(harness)
            subprocess.run(['swiftc', script, '-o', binary], check=True)
            normal, border, moved = '0,1180,2,1', '0,1182,2,1', '1,1180,2,1'
            skew = border + ',skew'
            for samples, expected in [
                ([normal] * 7, '7 300 1180'),
                ([normal, border] * 9 + [normal] * 7, '25 1200 1180'),
                ([border] * 7, '7 300 1182'),
                ([border] * 6 + [normal] * 7, '13 600 1180'),
                ([normal] * 3 + [moved] * 7, '10 450 1180'),
                ([skew] + [normal] * 7, '8 350 1180'),
                ([skew] + [border] * 7, '8 350 1182'),
                ([border] * 6 + [skew] + [border] * 7, '14 650 1182'),
                ([skew] * 25, '25 1200 unstable frame or unsupported pixel scale'),
                ([skew, '0,1182,1,1,skew'], '2 50 window pixel scale changed'),
                ([normal, '0,1180,1,1'] + [normal] * 7, '2 50 window pixel scale changed'),
                ([normal, '0,1180,2,2'] + [normal] * 7, '2 50 test window changed during attach'),
                (['0,1180,2,2'] + [normal] * 7, '1 0 test window changed during attach'),
                ([border, normal] * 13, '25 1200 unstable frame or unsupported pixel scale'),
                ([border] * 6 + [border + ',after'], '7 300 test window lost focus or moved'),
            ]:
                with self.subTest(expected=expected, first=samples[0]):
                    output = subprocess.check_output([binary, 'native', *samples], text=True)
                    self.assertEqual(output.strip(), expected)
            for fault in ('lost', 'background', 'replaced', 'pid', 'unreadable'):
                for prefix in ([], [normal]):
                    with self.subTest(fault=fault, prefix=prefix):
                        output = subprocess.check_output([binary, 'native', *prefix, normal + ',' + fault,
                                                          *([normal] * 7)], text=True)
                        self.assertEqual(output.strip(), f'{len(prefix) + 1} {50 * len(prefix)} test window lost focus or moved')
            output = subprocess.check_output([binary, 'web', skew], text=True)
            self.assertEqual(output.strip(), '1 0 test window lost focus or moved')

    def test_native_attach_checks_same_window_and_latched_focus_until_stable(self):
        source = Path(__file__).with_name('adaptive_macos.swift').read_text()
        settle = source.split('var candidate = try await ownedWindow()')[1].split('window = candidate')[0]
        for check in ('candidate.windowID == readyWindowID', 'next.windowID == candidate.windowID',
                      'focusedFrame(candidate)', 'focusedFrame(next)',
                      'candidate.frame == next.frame', 'guard stable'):
            self.assertIn(check, settle)
        self.assertNotIn('focus.lost = false', settle)

    def test_swift_crops_native_pixels_before_encoding(self):
        source = Path(__file__).with_name('adaptive_macos.swift').read_text()
        screen = source.split('case "screen":')[1].split('case "tree":')[0]
        self.assertIn('pointPixelScale', source)
        self.assertNotIn('sourceRect', screen)
        steps = ['captureImage(', '_ = focused()', '.cropping(to:', 'NSBitmapImageRep(']
        self.assertEqual([screen.index(step) for step in steps], sorted(screen.index(step) for step in steps))


class MacNativeInput(unittest.TestCase):
    def test_native_activation_requires_verified_live_child_and_is_opt_in(self):
        panel = Mock(pid=42)
        panel.child.pid = 42
        panel.child.poll.return_value = None
        panel.run = {'conditions': {}}
        observer = Mock(return_value={'size': [1180, 800]})
        with patch.object(adaptive.mac, 'probe', return_value=observer), patch.object(adaptive.mac, 'process') as process:
            process.return_value.create_time.return_value = 100
            adaptive.mac.attach(panel, 'chrome')
            self.assertFalse(observer.call_args.kwargs.get('native', False))
            panel.run = {'conditions': {}}
            observer.return_value = {'size': [1180, 800], 'pixel_scale': 2, 'pixel_size': [2360, 1600]}
            adaptive.mac.attach(panel, 'host', native=True)
            self.assertEqual(panel.run['conditions']['mac_window']['resampling'], 'BOX')
            self.assertTrue(observer.call_args.kwargs['native'])
            panel.child.poll.return_value = 1
            with self.assertRaises(RuntimeError):
                adaptive.mac.attach(panel, 'host', native=True)
            panel.child.poll.return_value = None
            process.side_effect = RuntimeError('identity')
            with self.assertRaises(RuntimeError):
                adaptive.mac.attach(panel, 'host', native=True)
            self.assertEqual(observer.call_count, 2)

    def test_only_first_native_attach_can_activate_after_window_is_ready(self):
        source = Path(__file__).with_name('adaptive_macos.swift').read_text()
        attach = source.split('if action == "attach" {')[1].split('let content =')[0]
        self.assertEqual(source.count('fixture.activate('), 1)
        self.assertEqual(source.count('"AXFrontmost"'), 1)
        checks = ['target != pid', 'for _ in 0..<100', 'guard !focus.lost',
                  'as? pid_t == pid', 'ready?.count == 1', 'if native, !attempted',
                  'attempted = true', 'fixture.activate(', '"AXFrontmost"']
        positions = [attach.index(check) for check in checks]
        self.assertEqual(positions, sorted(positions))

    def test_mouse_hit_uses_primary_screen_and_exact_window_instead_of_overlay_bounds(self):
        source = Path(__file__).with_name('adaptive_macos.swift').read_text()
        focused = source.split('func focusedFrame(')[1].split('return w')[0]
        hit = ' '.join(focused.split('if let point {')[1].split())
        self.assertNotIn('list.first', hit)
        self.assertIn('guard let primary = NSScreen.screens.first', hit)
        self.assertIn('NSPoint(x: point.x, y: primary.frame.maxY - point.y)', hit)
        self.assertIn('NSWindow.windowNumber(at: location, belowWindowWithWindowNumber: 0) '
                      '== Int(w.windowID) else { fail("input window covered") }', hit)
        for check in ('!focus.lost', 'frontmostApplication?.processIdentifier == pid',
                      'first[kCGWindowNumber as String] as? CGWindowID == w.windowID',
                      'first[kCGWindowOwnerPID as String] as? pid_t == pid',
                      'let frame = CGRect(dictionaryRepresentation: bounds)', 'focusedFrame(w) == w.frame'):
            self.assertIn(check, focused)

    def test_mouse_checks_window_and_ax_before_hid_keys_remain_pid_directed(self):
        source = Path(__file__).with_name('adaptive_macos.swift').read_text()
        mouse, keys = source.split('case "mouse":')[1].split('case "key":')
        self.assertIn('event.post(tap: .cghidEventTap)', mouse)
        before_ax, after_ax = mouse.split('AXUIElementCopyElementAtPosition(AXUIElementCreateSystemWide(), '
                                          'Float(point.x), Float(point.y), &node)')
        self.assertIn('focused(at: point)', before_ax)
        self.assertNotIn('event.post(', before_ax)
        checks = ['AXUIElementGetPid(node, &owner) == .success, owner == pid', 'matchesButton(node',
                  'focused(at: point)', 'event.post(']
        positions = [after_ax.index(check) for check in checks]
        self.assertEqual(positions, sorted(positions))
        self.assertIn('attribute(current, "AXParent")', source)
        self.assertIn('event.postToPid(pid)', keys)
        self.assertNotIn('event.post(tap:', keys)

    def test_divider_drag_does_not_require_an_ax_button(self):
        panel = adaptive.MacPanel.__new__(adaptive.MacPanel)
        panel.size = [1180, 800]
        panel.check = Mock()
        panel.observer = Mock()
        for kind, x, held in [(0x200, 700, False), (0x201, 700, True),
                              (0x200, 750, True), (0x202, 750, False)]:
            panel.mouse(kind, x, 400, held)
            panel.observer.assert_called_with('mouse', kind=kind, x=x, y=400)

    def test_native_drag_matches_only_macos_title_and_keeps_full_strip(self):
        from PIL import Image

        def capture(screen, press, release, source, target):
            return dict(start=1, frames=[[2, screen()]])

        for host, changed_y, accepted in ((adaptive.MacPanel, 113, True), (adaptive.MacPanel, 58, True),
                                          (adaptive.MacPanel, 57, False), (adaptive.Panel, 113, False)):
            with self.subTest(host=host, changed_y=changed_y), temporary() as tmp, \
                    patch('screen_probe.capture_drag', capture), patch.object(adaptive.time, 'sleep'), \
                    patch.object(adaptive, 'workspace_state', return_value=('files', '会话文件')):
                panel = object.__new__(host)
                panel.folder = Path(tmp)
                panel.run = dict(run='test', revision='old', conditions=dict(device='desktop'), rows=[], errors=[])
                panel.pid = panel.created_filetime = 1
                panel.title = [40, 0, 220, 145]
                original = Image.new('RGB', (268, 145))
                original.putpixel((61, 20), (255, 255, 255))
                moved = Image.new('RGB', original.size)
                moved.paste(original, (-48, 0))
                moved.putpixel((219, changed_y), (1, 0, 0))
                panel.screen = Mock(return_value=original)
                panel.strip = Mock(return_value=moved)
                panel.mouse, panel.hit = Mock(), Mock()
                panel.locate = Mock(return_value=[98, 0, 4, 200])
                panel.tree = Mock(return_value=[dict(name='Resize workspace', bounds=[50, 0, 4, 200])])
                panel.drag(1, 100, 52, 100, 100)
                panel.strip.assert_called_once_with(0, 0, 268, 145)
                if accepted:
                    row, = panel.run['rows']
                    self.assertEqual(row['capture_bounds'], [0, 0, 268, 145])
                    self.assertEqual(row['bounds'], [0, 0, 220, 58])
                    with Image.open(panel.folder / 'drag-1.png') as shot:
                        self.assertEqual(shot.tobytes(), moved.tobytes())
                else:
                    self.assertEqual(panel.run['errors'], ['drag 1: missing_frame'])

    def collapse_panel(self, sample):
        panel = object.__new__(adaptive.MacPanel)
        panel.size = [1180, 800]
        panel.check = Mock()
        events = []
        reads = []
        button = dict(name='关闭会话文件', role='Button', bounds=[879, 40, 50, 28], id='close')

        def observe(operation, **args):
            if operation == 'mouse':
                events.append(args)
                return
            if events and events[-1]['kind'] == 0x202:
                return {'rows': [dict(button, name='打开会话文件')]}
            reads.append(len(events))
            return {'rows': sample(button, len(reads), bool(events))}

        panel.observer = observe
        return panel, events, reads

    def test_collapse_waits_for_exact_stable_bounds_before_move(self):
        frames = [[879, 40, 50, 28], [878, 40, 50, 28], [878, 40, 51, 28]]
        panel, events, reads = self.collapse_panel(
            lambda button, n, moved: [dict(button, bounds=frames[n - 1])] if n <= 3
            else [dict(button, bounds=frames[1])])
        with patch.object(adaptive.time, 'sleep'):
            panel.collapse()
        self.assertEqual(reads.count(0), 6)
        self.assertEqual(reads[-1], 1)
        self.assertEqual([e['kind'] for e in events], [0x200, 0x201, 0x202])
        self.assertEqual(events[0], dict(kind=0x200, x=903, y=54))
        self.assertEqual(events[1]['button']['bounds'], frames[1])

    def test_collapse_continuous_motion_exhausts_one_budget(self):
        panel, events, reads = self.collapse_panel(
            lambda button, n, moved: [dict(button, bounds=[878 + n % 2, 40, 50, 28])])
        with patch.object(adaptive, 'now', side_effect=range(0, 5000, 50)), \
                patch.object(adaptive.time, 'sleep'), self.assertRaisesRegex(RuntimeError, '稳定'):
            panel.collapse()
        self.assertEqual(events, [])
        self.assertEqual(len(reads), 10)

    def test_collapse_rejects_third_stable_read_finishing_at_or_after_deadline(self):
        for finish in (1000, 1001):
            panel, events, reads = self.collapse_panel(lambda button, n, moved: [button])
            with self.subTest(finish=finish), patch.object(adaptive, 'now', side_effect=[0, 0, 10, 60, 70, 120, finish]), \
                    patch.object(adaptive.time, 'sleep'), self.assertRaisesRegex(RuntimeError, '稳定'):
                panel.collapse()
            self.assertEqual(len(reads), 3)
            self.assertEqual(events, [])

    def test_collapse_aborts_on_focus_loss_or_replacement_before_move(self):
        for change in (None, 'missing', 'duplicate', {'name': '关闭工作区'}, {'role': 'Edit'},
                       {'id': 'other'}, {'bounds': [-1, 40, 50, 28]}):
            def sample(button, n, moved):
                if n == 1 or change is None:
                    return [button]
                if change == 'missing':
                    return []
                if change == 'duplicate':
                    return [button, dict(button, bounds=[878, 40, 50, 28])]
                return [dict(button, **change)]

            panel, events, reads = self.collapse_panel(sample)
            if change is None:
                panel.check.side_effect = [None, RuntimeError('lost focus or moved')]
            with self.subTest(change=change), patch.object(adaptive.time, 'sleep'):
                with self.assertRaises(RuntimeError):
                    panel.collapse()
                self.assertEqual(events, [])
                self.assertLessEqual(len(reads), 2)

    def test_collapse_motion_after_move_blocks_press(self):
        panel, events, _ = self.collapse_panel(
            lambda button, n, moved: [dict(button, bounds=[878, 40, 50, 28]) if moved else button])
        with patch.object(adaptive.time, 'sleep'), self.assertRaises(RuntimeError):
            panel.collapse()
        self.assertEqual(events, [dict(kind=0x200, x=904, y=54)])

    def test_picker_relocates_once_and_aborts_on_missing_or_changed_target(self):
        panel = adaptive.MacPanel.__new__(adaptive.MacPanel)
        panel.size = [1180, 800]
        old, new = [900, 116, 273, 28], [788, 116, 384, 28]
        def picker(rect):
            return [dict(name=name, role='Edit' if name == adaptive.SEARCH[0] else 'Button',
                         id='workspace-title' if name == '打开' else '', bounds=rect)
                    for name in [adaptive.CLOSE_WORKSPACE[0], '打开', adaptive.SEARCH[0], '文件', '表格']]
        with patch.object(adaptive.time, 'sleep') as sleep:
            panel.check = Mock()
            panel.observer = Mock()
            for change in ({'bounds': old}, {'name': 'Files'}, {'role': 'Edit'}, None):
                def tree():
                    rows = picker(new)
                    if panel.observer.called:
                        if change is None:
                            return []
                        rows[-2].update(change)
                    return rows
                panel.observer.reset_mock()
                panel.tree = tree
                with self.assertRaises(RuntimeError):
                    panel.activate(old, adaptive.FILES)
                panel.observer.assert_called_once_with('mouse', kind=0x200, x=980, y=130)
            panel.observer.reset_mock()
            panel.tree = Mock(side_effect=[picker(old), picker(new), picker(new), picker(new)])
            with patch.object(adaptive, 'now', return_value=123):
                self.assertEqual(panel.activate(old, adaptive.FILES), 123)
            events = [call.kwargs for call in panel.observer.call_args_list]
            self.assertEqual([e['kind'] for e in events], [0x200, 0x201, 0x202])
            self.assertEqual(events[1], dict(kind=0x201, x=980, y=130,
                                             button=dict(name='文件', role='Button', bounds=new)))
            panel.observer.reset_mock()
            for rows in ([], picker(old)[:-2], picker(old) + picker(old)):
                panel.tree = Mock(return_value=rows)
                sleep.reset_mock()
                with self.assertRaises(RuntimeError):
                    panel.activate(old, adaptive.FILES)
                sleep.assert_not_called()
            panel.tree = Mock(side_effect=[picker(old), picker(new), picker(old)])
            with self.assertRaises(RuntimeError):
                panel.activate(old, adaptive.FILES)
            panel.observer.assert_not_called()


class MacChromeViewport(unittest.TestCase):
    def panel(self, width=1320, scale=2):
        panel = object.__new__(adaptive.WebPanel)
        panel.check, panel.page, panel.capture_session = Mock(), Mock(), Mock()
        panel.run = {'conditions': {'window': {'width': width, 'height': 844}}}
        panel.capture_session.send.return_value = {
            'visualViewport': {'clientWidth': width * scale, 'clientHeight': 844 * scale},
            'cssVisualViewport': {'clientWidth': width, 'clientHeight': 844}}
        panel.screen = Mock(return_value=Mock(size=(width * scale, 844 * scale)))
        return panel

    def test_align_chrome_viewport_uses_physical_pixels_on_both_axes(self):
        for width in (390, 1320):
            for scale in (1, 2):
                with self.subTest(width=width, scale=scale):
                    panel = self.panel(width, scale)
                    panel.align_chrome_viewport()
                    panel.capture_session.send.assert_any_call('Emulation.setDeviceMetricsOverride', {
                        'width': width, 'height': 844, 'screenWidth': width, 'screenHeight': 844,
                        'mobile': False, 'deviceScaleFactor': scale})
                    panel.screen.assert_called_once_with()
                    self.assertEqual(panel.run['conditions']['chrome_device_scale_factor'], scale)

    def test_align_chrome_viewport_rejects_inconsistent_metrics_and_scale_changes(self):
        for viewport, height in [('visualViewport', 844), ('cssVisualViewport', 717)]:
            panel = self.panel()
            panel.capture_session.send.return_value[viewport]['clientHeight'] = height
            with self.assertRaises(RuntimeError):
                panel.align_chrome_viewport()
            panel.capture_session.send.assert_called_once_with('Page.getLayoutMetrics')
        panel = self.panel()
        panel.run['conditions']['chrome_device_scale_factor'] = 1
        with self.assertRaises(RuntimeError):
            panel.align_chrome_viewport()

    def test_align_chrome_viewport_rejects_clipping_and_resolution_loss(self):
        for size in [(2644, 1434), (1320, 844)]:
            panel = self.panel()
            panel.screen.return_value.size = size
            with self.assertRaises(RuntimeError):
                panel.align_chrome_viewport()


class MacCapture(unittest.TestCase):
    def test_darwin_routes_both_hosts_to_pinned_release(self):
        for host in ('macos', 'web'):
            with self.subTest(host=host), temporary() as tmp, patch.object(adaptive.sys, 'platform', 'darwin'), \
                    patch.object(adaptive, 'archive', side_effect=ValueError('archive mismatch')) as archive, \
                    contextlib.redirect_stdout(io.StringIO()):
                out = Path(tmp).resolve()
                self.assertEqual(adaptive.capture('HEAD', host, 1, out), 1)
                archive.assert_called_once()
                run = adaptive.read(out / 'run.json')
                self.assertEqual(run['errors'], ['ValueError archive mismatch'])
                self.assertFalse(run['notification_load_verified'])
                if host == 'macos':
                    self.assertEqual(run['summary']['burst']['measurement'], 'driver_event_to_data')

    def test_macos_drag_uses_native_frame_clock(self):
        row = dict(scenario='drag', frames=[[1000000, 0], [6000000, 1]], start_ms=2, visible_ms=4, release=5000000)
        self.assertEqual(list(adaptive.operation_times(row, 'macos')), [1, 2, 4, 5, 6])

    def test_macos_rejects_reusing_output(self):
        with temporary() as tmp, patch.object(adaptive.sys, 'platform', 'darwin'), self.assertRaises(ValueError):
            out = Path(tmp)
            original = out / 'run.json'
            original.write_text('{}')
            try:
                adaptive.capture('HEAD', 'macos', 1, out)
            finally:
                self.assertEqual(json.loads(original.read_text()), {})

    def test_profile_seeds_native_session_paths_without_personal_settings(self):
        import sys
        with temporary() as tmp, patch.object(sys, 'path', [str(adaptive.HERE.parent), *sys.path]), \
                patch.object(sys, 'platform', 'darwin'), patch.dict(os.environ, {'ALEPH_TOKEN': 'unused', 'API_KEY': 'unused'}):
            root = Path(tmp).resolve()
            env = adaptive.profile_for_capture(root, 40000, None)
            self.assertEqual(env['ALEPH_HOME'], str(root / 'profile'))
            self.assertNotIn('ALEPH_TOKEN', env)
            self.assertNotIn('API_KEY', env)
            key = adaptive.SHEET['session']
            session = root / 'profile/data/sessions' / (key.replace(':', '_') if os.name == 'nt' else key)
            self.assertEqual(adaptive.read(session / 'metadata.json')['topic'], '工作空间样本')
            self.assertEqual(adaptive.read(session / 'transcript.jsonl')['content'], '固定工作空间内容')

    def test_gpu_requires_hardware_compositing(self):
        for renderer, status in [('ANGLE (SwiftShader)', 'enabled'), ('Metal', 'disabled_software'), ('', 'enabled')]:
            with self.subTest(renderer=renderer), self.assertRaises(ValueError):
                adaptive.mac.gpu_identity({'featureStatus': {'gpu_compositing': status},
                                           'auxAttributes': {'glRenderer': renderer}})
        self.assertEqual(adaptive.mac.gpu_identity({'featureStatus': {'gpu_compositing': 'enabled'},
                                                   'auxAttributes': {'glRenderer': 'ANGLE Metal'}})['renderer'], 'ANGLE Metal')

    def test_web_staged_files_and_archive_must_agree(self):
        with temporary() as tmp:
            source = Path(tmp)
            for name in (adaptive.WEB_DIR, 'target/nsh-web-panel'):
                package = source / name
                package.mkdir(parents=True)
                (package / 'index.html').write_text('release')
            files = adaptive.mac_web_files(source)
            manifest = dict(files=files, revision='revision', command=adaptive.WEB_COMMAND + ['--stage-core'])
            adaptive.validate_web_build(manifest, files, 'revision', staged=True)
            with self.assertRaises(ValueError):
                adaptive.validate_web_build(manifest, files, 'revision')
            (package / 'index.html').write_text('changed')
            with self.assertRaises(ValueError):
                adaptive.mac_web_files(source)

    def test_lost_focus_aborts_before_any_input(self):
        panel = adaptive.MacPanel.__new__(adaptive.MacPanel)
        panel.size = [640, 480]
        panel.gateway, panel.client = Mock(), Mock()
        panel.gateway.poll.return_value = None
        panel.observer = Mock(side_effect=RuntimeError('lost focus'))
        with self.assertRaisesRegex(RuntimeError, 'lost focus'):
            panel.click([0, 0, 40, 20])
        panel.observer.assert_called_once_with('check')

    def test_cold_launch_is_in_first_persisted_sample(self):
        from PIL import Image
        with temporary() as tmp, patch.object(adaptive, 'workspace_state', return_value=('files', 'Conversationfiles')), \
                patch.object(adaptive, 'recognize_crop', return_value='Conversationfiles'):
            for client in (adaptive.WebPanel, adaptive.MacPanel):
                panel = client.__new__(client)
                panel.folder = Path(tmp) / client.__name__
                panel.folder.mkdir()
                panel.run = dict(run='r', revision='rev', conditions={'device': 'mac'}, rows=[])
                panel.pid, panel.created_filetime = 11, 22
                panel.tree = Mock(return_value=[])
                panel.locate = panel.open_bounds = Mock(return_value=[0, 0, 20, 20])
                panel.activate = Mock(return_value=10)
                panel.screen = Mock(return_value=Image.new('RGB', (20, 20)))
                panel.expand('cold', 1, launch_ms=5)
                self.assertEqual(panel.run['rows'][0]['launch_ms'], 5)
                self.assertEqual(adaptive.read(panel.folder / 'samples.jsonl'), panel.run['rows'][0])

    def test_interrupted_replay_never_publishes_success(self):
        def completed(source, out, run):
            (out / run['run']).mkdir()
            run['workbench_get'] = {'passed': True}
        with temporary() as tmp, patch.object(adaptive.sys, 'platform', 'darwin'), \
                patch.object(adaptive, 'archive', return_value=adaptive.ROOT), patch.object(adaptive, 'count_scope', return_value={}), \
                patch.object(adaptive, 'macos', side_effect=completed), patch.object(adaptive, 'validated', side_effect=KeyboardInterrupt), \
                patch.object(adaptive, 'summaries', return_value={'cold': dict(wrong=0, missing=0, passed=True)}), \
                patch.object(adaptive, 'drag_resolution', return_value={'product_threshold': 'passed'}):
            out = Path(tmp)
            with self.assertRaises(KeyboardInterrupt):
                adaptive.capture('HEAD', 'web', 1, out)
            pending = adaptive.read(out / 'run.json')
            self.assertFalse(pending['passed'] or pending['complete'] or pending['notification_load_verified'])
            self.assertEqual(pending, adaptive.read(out / pending['run'] / 'run.json'))
            self.assertTrue(pending['review_pending'])

    def test_web_profile_disables_translation_only_in_new_mac_directory(self):
        with temporary() as tmp, patch.object(adaptive.uuid, 'uuid4') as token:
            token.return_value.hex = 'fresh'
            root = Path(tmp)
            with patch.object(adaptive.sys, 'platform', 'win32'):
                self.assertEqual(adaptive.web_profile(root), root / 'chrome-fresh')
                self.assertFalse((root / 'chrome-fresh').exists())
            with patch.object(adaptive.sys, 'platform', 'darwin'):
                preferences = adaptive.web_profile(root) / 'Default/Preferences'
                self.assertEqual(json.loads(preferences.read_text()), {'translate': {'enabled': False}})
                preferences.write_text('existing')
                with self.assertRaises(FileExistsError):
                    adaptive.web_profile(root)
                self.assertEqual(preferences.read_text(), 'existing')

    def web_panel(self):
        panel = adaptive.WebPanel.__new__(adaptive.WebPanel)
        panel.gateway, panel.page, panel.observer, panel.client = Mock(), Mock(), Mock(), Mock()
        panel.gateway.poll.return_value = None
        panel.page.is_closed.return_value = False
        panel.page.context.pages = [panel.page]
        panel.page.evaluate.return_value = True
        return panel

    def test_focus_loss_during_actionability_wait_blocks_click_even_after_return(self):
        panel = self.web_panel()
        row = panel.page.get_by_role.return_value.first
        row.bounding_box.return_value = dict(x=2, y=4, width=10, height=12)
        def wait(**kwargs):
            self.assertTrue(kwargs['trial'])
            panel.page.evaluate.return_value = False
        row.click.side_effect = wait
        with self.assertRaises(RuntimeError):
            panel.open_sessions()
        panel.page.mouse.down.assert_not_called()
        panel.page.mouse.click.assert_not_called()

    def test_navigated_web_page_blocks_input(self):
        panel = self.web_panel()
        panel.panel_origin = 'https://127.0.0.1:4545/'
        panel.page.url = 'about:blank'
        with self.assertRaises(RuntimeError):
            panel.enter_value()
        panel.page.keyboard.type.assert_not_called()

    def test_web_blur_is_latched_after_refocus(self):
        import subprocess
        script = """
            const window = new EventTarget(), document = new EventTarget();
            document.hasFocus = () => true;
        """ + adaptive.FOCUS_WATCH + """;
            if (!window.__alephQaFocused()) process.exit(1);
            window.dispatchEvent(new Event('blur'));
            window.dispatchEvent(new Event('focus'));
            if (window.__alephQaFocused()) process.exit(2);
        """
        subprocess.run(['node', '-e', script], check=True)

    def test_narrow_chrome_attach_is_opt_in(self):
        for narrow, minimum in [(False, 640), (True, 390)]:
            browser, page = Mock(), Mock()
            browser.new_browser_cdp_session.return_value.send.return_value = {
                'processInfo': [{'type': 'browser', 'id': 31}], 'gpu': {}}
            with patch.object(adaptive.sys, 'platform', 'darwin'), patch.object(adaptive.mac, 'attach') as attach, \
                    patch.object(adaptive.mac, 'gpu_identity', return_value={}):
                panel = adaptive.WebPanel(Mock(), browser, page, None, {'build': {'chrome': 'own'}, 'conditions': {}},
                                          narrow_composition=narrow)
                attach.assert_called_once_with(panel, 'own', min_width=minimum)

    def test_old_sheet_requires_full_revision_and_exact_selection(self):
        old = adaptive.resolve(adaptive.OLD)
        for revision, key, allowed in ((old, adaptive.SHEET, True), (adaptive.OLD, adaptive.SHEET, False),
                                       ('unknown', adaptive.SHEET, False), (adaptive.resolve('HEAD'), adaptive.SHEET, False),
                                       (old, dict(adaptive.SHEET, id='other'), False),
                                       (old, dict(adaptive.SHEET, session='other'), False)):
            panel = self.web_panel()
            panel.run = {'revision': revision}
            panel.tree = Mock(return_value=[{'role': 'Button', 'name': adaptive.CLOSE_FILES[0]}])
            panel.locate = Mock(return_value=[0, 0, 10, 10])
            panel.click = Mock()
            panel.click_cell(panel.open_sheet(key))
            self.assertIs(panel.page.evaluate_handle.call_args.args[1][-1], allowed)
            self.assertEqual(panel.run['sheet_actions'], ['sheets', key['id']])

    def test_old_sheet_rejects_generic_a1_after_showing_picker(self):
        panel = self.web_panel()
        panel.run = {'revision': adaptive.resolve(adaptive.OLD)}
        panel.tree = Mock(return_value=[
            {'role': 'Button', 'id': '', 'name': adaptive.CLOSE_WORKSPACE[0]},
            {'role': 'Button', 'id': 'workspace-title', 'name': '会话文件'},
        ])
        panel.show_picker = Mock()
        panel.choose = Mock()
        panel.locate = Mock(return_value=[0, 0, 10, 10])
        panel.activate = Mock()
        panel.click_cell(panel.open_sheet(adaptive.SHEET))
        panel.show_picker.assert_called_once_with()
        self.assertEqual(panel.run['sheet_actions'], ['picker', 'sheets', 'sample-sheet'])
        self.assertIs(panel.page.evaluate_handle.call_args.args[1][-1], False)

    def test_native_separate_preserves_old_revision_without_inheriting_selection(self):
        run = {'revision': adaptive.resolve(adaptive.OLD), 'run': 'old', 'conditions': {},
               'sheet_actions': ['sheets', 'sample-sheet']}

        def session(server, host, identity, web, folder, batch, counting=False):
            if counting:
                self.assertEqual(batch['revision'], run['revision'])
                self.assertNotIn('sheet_actions', batch)
                panel = object.__new__(adaptive.MacPanel)
                panel.run, panel.observer, panel.hit = batch, Mock(), Mock()
                panel.tree = Mock(return_value=[{'role': 'Button', 'name': adaptive.CLOSE_FILES[0]}])
                panel.locate = Mock(return_value=[0, 0, 10, 10])
                panel.open_sheet(adaptive.SHEET)
                panel.click_cell([0, 0, 10, 10])
                self.assertIs(panel.observer.call_args_list[-2].kwargs['legacySheet'], True)
                batch['workbench_get'] = {'count': 1}

        with temporary() as folder, patch.object(adaptive, 'session', session):
            adaptive.run_sessions(None, None, None, None, Path(folder), run)
            self.assertEqual(run['workbench_get'], {'count': 1})

    def test_web_cell_guard_rejects_focus_transfer_replacement_and_hidden_input(self):
        script = '''
            const bind = ''' + adaptive.BIND_CELL + ''';
            let label = 'sample-sheet', pane = {getAttribute: () => label};
            const cell = Object.assign(new EventTarget(), {
              tagName:'INPUT', isConnected:true, getAttribute: () => 'A 1',
              closest: sel => sel === '[data-testid="panel-workspace-pane"]' ? pane : null,
              checkVisibility: () => true, getClientRects: () => [{}]
            });
            const document = {elementFromPoint: () => cell, activeElement:cell};
            for (label of ['表格','Sheets','other']) {
              let rejected = false;
              try { bind([0,0,10,10,false]); } catch { rejected = true; }
              if (!rejected) throw Error('accepted old or unrelated label');
              if (label === 'other') {
                try { bind([0,0,10,10,true]); } catch { continue; }
                throw Error('accepted wrong old sheet');
              }
              const legacy = bind([0,0,10,10,true]);
              if (!legacy()) throw Error('legacy');
              const original = pane; pane = {...pane};
              if (legacy()) throw Error('pane replaced');
              pane = original; label = label === 'Sheets' ? '表格' : 'Sheets';
              if (legacy()) throw Error('label changed');
            }
            label = 'sample-sheet';
            const check = bind([0,0,10,10]);
            if (!check()) throw Error('original');
            for (const other of [{tagName:'TEXTAREA'}, {tagName:'INPUT'}, {...cell}]) {
              document.activeElement = other;
              if (check()) throw Error('focus transfer');
            }
            document.activeElement = cell;
            for (const change of [{isConnected:false}, {getAttribute:()=> 'B 1'},
                 {closest:()=>({...pane})}, {checkVisibility:()=>false}, {getClientRects:()=>[]}]) {
              const saved = {...cell}; Object.assign(cell,change);
              if (check()) throw Error('changed cell');
              Object.assign(cell,saved);
            }
            cell.dispatchEvent(new Event('blur'));
            if (check()) throw Error('refocus');
        '''
        subprocess.run(['node','-e',script], check=True)

    def test_web_cell_loss_stops_before_every_digit_and_enter(self):
        for sent in range(5):
            panel = self.web_panel()
            panel.click_cell([0, 0, 10, 10])
            panel.page.evaluate_handle.return_value.evaluate.side_effect = [True]*sent + [False]
            with self.assertRaises(RuntimeError):
                panel.enter_value()
            self.assertEqual(panel.page.keyboard.type.call_count, sent)
            panel.page.keyboard.press.assert_not_called()

    def test_native_cell_bound_at_mouse_down_and_checked_before_key_down(self):
        panel = object.__new__(adaptive.MacPanel)
        panel.observer, panel.hit = Mock(), Mock()
        panel.click_cell([10, 20, 10, 10])
        self.assertTrue(panel.observer.call_args_list[1].kwargs['cell'])
        self.assertIs(panel.observer.call_args_list[1].kwargs['legacySheet'], False)
        source = Path(__file__).with_name('adaptive_macos.swift').read_text()
        mouse, key = source.split('case "mouse":')[1].split('case "key":')
        self.assertLess(mouse.index('bindCell(node)'), mouse.index('event.post('))
        self.assertLess(key.index('checkCell()'), key.index('event.postToPid'))

    @unittest.skipUnless(sys.platform == 'darwin', 'Swift AX guard')
    def test_native_cell_rejects_wrong_target_and_replacement(self):
        source = Path(__file__).with_name('adaptive_macos.swift').read_text()
        guard = source[source.index('func cellWindow'):source.index('switch action {')]
        script = '''
            import Foundation
            final class AXUIElement: NSObject {
                var values: [String:Any] = [:]
                var owner: pid_t = 42
            }
            enum Result { case success }
            func AXUIElementGetPid(_ node: AXUIElement, _ owner: inout pid_t) -> Result {
                owner = node.owner; return .success
            }
            func attribute(_ node: AXUIElement, _ key: String) -> AnyObject? { node.values[key] as AnyObject? }
            func fail(_ reason: String) -> Never { exit(2) }
            let pid: pid_t = 42
            ''' + next(line for line in source.splitlines() if 'var cell:' in line) + '''
            let app = AXUIElement(), win = AXUIElement(), pane = AXUIElement(), field = AXUIElement()
            let scenario = CommandLine.arguments[1]
            let cmd = ["legacySheet":scenario.hasPrefix("old")] as [String:Any]
            win.values = ["AXRole":"AXWindow"]
            pane.values = ["AXIdentifier":"panel-workspace-pane", "AXDescription":"sample-sheet", "AXParent":win]
            field.values = ["AXRole":"AXTextField", "AXDescription":"A 1", "AXParent":pane]
            app.values = ["AXFocusedWindow":win, "AXFocusedUIElement":field]
        ''' + guard + '''
            if scenario == "wrongClick" { field.values["AXDescription"] = "B 1" }
            if scenario.hasPrefix("old") || scenario == "modern" { pane.values["AXDescription"] = "Sheets" }
            if scenario == "oldCN" { pane.values["AXDescription"] = "表格" }
            bindCell(field)
            checkCell()
            let other = AXUIElement()
            switch scenario {
            case "oldPane": other.values = pane.values; field.values["AXParent"] = other
            case "oldLabel": pane.values["AXDescription"] = "表格"
            case "oldWrong": pane.values["AXDescription"] = "other"
            case "chat": field.values["AXRole"] = "AXTextArea"
            case "search": field.values["AXDescription"] = "Search"
            case "replaced": other.values = field.values; app.values["AXFocusedUIElement"] = other
            case "pane": pane.values["AXDescription"] = "other"
            case "window": other.values = win.values; pane.values["AXParent"] = other; app.values["AXFocusedWindow"] = other
            case "process": field.owner += 1
            case "blur": app.values.removeValue(forKey:"AXFocusedUIElement")
            default: break
            }
            checkCell()
        '''
        with temporary() as folder:
            path = Path(folder) / 'cell.swift'
            path.write_text(script)
            binary = path.with_suffix('')
            subprocess.run(['swiftc', path, '-o', binary], check=True)
            for case in ('same', 'old', 'oldCN'):
                subprocess.run([binary, case], check=True)
            for case in ('modern', 'oldPane', 'oldLabel', 'oldWrong', 'wrongClick', 'chat', 'search', 'replaced', 'pane', 'window', 'process', 'blur'):
                self.assertEqual(subprocess.run([binary, case]).returncode, 2, case)

    def test_native_cell_loss_aborts_remaining_keys(self):
        codes = [20, 19, 29, 18, 36]
        for sent in range(len(codes)):
            panel = object.__new__(adaptive.MacPanel)
            panel.check = Mock()
            panel.observer = Mock(side_effect=[{}] * sent + [RuntimeError('cell editor lost focus')])
            with patch.object(adaptive.time, 'sleep'), self.assertRaisesRegex(RuntimeError, 'lost focus'):
                panel.enter_value()
            self.assertEqual([call.kwargs['code'] for call in panel.observer.call_args_list], codes[:sent+1])

    def test_native_drag_completion_cannot_prove_product_lower_bound(self):
        row = dict(scenario='drag', start_ms=0, visible_ms=135, source=10,
                   frames=[[105000000,10],[135000000,90]])
        result = adaptive.drag_resolution([row], 'macos')
        self.assertEqual(result, dict(lower_p95_ms=None, upper_p95_ms=135, product_threshold='indeterminate'))
        self.assertEqual(adaptive.drag_resolution([row], 'windows')['product_threshold'], 'failed')
        self.assertEqual(adaptive.drag_resolution([{**row, 'clock_pairs':[]}], 'web')['lower_p95_ms'], 103)
        for upper, verdict in [(100, 'indeterminate'), (99, 'passed')]:
            row.update(visible_ms=upper, frames=[[upper*1000000,90]])
            self.assertEqual(adaptive.drag_resolution([row], 'macos')['product_threshold'], verdict)

    def test_sheet_pixels_require_both_value_and_exact_revision(self):
        from PIL import Image
        image = Image.new('RGB', (30,20), 'white')
        image.putpixel((16,4), (0,0,0))
        row = dict(bounds=[0,0,15,20], revision_bounds=[15,0,15,20], expected='3203',
                   resource_revision=202, observed='3203')
        for value, version in [('3203','Savedv199'), ('3203',''), ('3203','Savedv2020'), ('3202','Savedv202')]:
            with patch.object(adaptive, 'recognize_crop', side_effect=[value,version,version]), self.assertRaises(ValueError):
                adaptive.validate_sheet_frame(row, image, {})
        for reads in [['3203','已保存V202'], ['3203','noise','Savedv202']]:
            with patch.object(adaptive, 'recognize_crop', side_effect=reads):
                adaptive.validate_sheet_frame(row, image, {})
        with patch.object(adaptive, 'recognize_crop', return_value='3203'), self.assertRaises(ValueError):
            adaptive.validate_sheet_frame(row, Image.new('RGB', image.size, 'white'), {})

    def test_visible_retries_same_value_until_revision_is_visible(self):
        from PIL import Image
        for panel in (object.__new__(adaptive.MacPanel), self.web_panel()):
            images = [Image.new('RGB', (30,20), 'white') for _ in range(2)]
            for image in images:
                image.putpixel((16,4), (0,0,0))
            panel.screen, panel.record = Mock(side_effect=images), Mock()
            panel.analysis_frame = lambda image: image
            with patch.object(adaptive, 'recognize_crop', side_effect=['3203','Savedv199','3203','Savedv202']):
                panel.visible('burst', 1, 1, [0,0,15,20], '3203', revision_bounds=[15,0,15,20], resource_revision=202)
            self.assertIs(panel.record.call_args.args[5], images[1])

    def test_focus_loss_between_digits_stops_typing(self):
        panel = self.web_panel()
        panel.click_cell([0, 0, 10, 10])
        def lose_focus(text):
            panel.page.evaluate.return_value = False
        panel.page.keyboard.type.side_effect = lose_focus
        with self.assertRaises(RuntimeError):
            panel.enter_value()
        panel.page.keyboard.type.assert_called_once_with('3')
        panel.page.keyboard.press.assert_not_called()

    def test_chrome_position_targets_only_cdp_window(self):
        cdp = Mock()
        cdp.send.return_value = {'windowId': 71}
        adaptive.position_chrome(cdp)
        cdp.send.assert_called_with('Browser.setWindowBounds', {'windowId': 71, 'bounds': {'left': 40, 'top': 38}})

    def test_retina_capture_and_screencast_use_same_css_pixels_and_keep_originals(self):
        from PIL import Image
        viewport = {'width': 1320, 'height': 844}
        css = Image.new('RGB', (1320, 844))
        css.paste('red', (800, 520, 960, 578))
        original = css.resize((2640, 1688), Image.Resampling.NEAREST)
        for frame in (original, css):
            crop = adaptive.css_frame(frame, viewport).crop((800, 520, 960, 578))
            self.assertEqual(crop.getcolors(), [(160*58, (255, 0, 0))])
        self.assertEqual(original.size, (2640, 1688))
        with self.assertRaises(ValueError):
            adaptive.css_frame(original.crop((0, 0, 2640, 1600)), viewport)

    def test_drag_matches_retina_screenshot_to_screencast_at_both_scales(self):
        import base64
        from PIL import Image
        for scale in (1, 2):
            with temporary() as tmp, patch.object(adaptive, 'workspace_state', return_value=('files', 'Conversationfiles')), \
                    patch.object(adaptive, 'compositor_order', return_value=[(10, 0)]):
                panel = self.web_panel()
                panel.folder = Path(tmp)
                panel.run = {'conditions': {'window': {'width': 500, 'height': 150}}}
                panel.record, panel.tree = Mock(), Mock()
                panel.locate = Mock(side_effect=[[200, 10, 2, 20], [220, 50, 160, 58], [152, 10, 2, 20]])
                screen = Image.new('RGB', (1000, 300))
                screen.paste('white', (440, 100, 480, 130))
                panel.screen = Mock(return_value=screen)
                frame = Image.new('RGB', (500*scale, 150*scale))
                frame.paste('white', (172*scale, 50*scale, 192*scale, 65*scale))
                data = io.BytesIO()
                frame.save(data, 'PNG')
                panel.capture_session = Mock()
                panel.capture_session.on.side_effect = lambda _, collect: collect({
                    'data': base64.b64encode(data.getvalue()), 'metadata': {'timestamp': 1}, 'sessionId': 1})
                panel.drag_frame(1)
                self.assertEqual(panel.record.call_args.args[4], [172, 50, 160, 58])
                self.assertEqual(panel.record.call_args.args[5].size, frame.size)

    def prepare_release(self, source, revision):
        import baseline
        source.mkdir()
        (source.parent / 'archive.commit').write_text(revision + '\n')
        (source / 'VERSION').write_text('1')
        binary = source / 'target/release'
        binary.mkdir(parents=True)
        for name in ('aleph-server', 'aleph-nsh-shell'):
            path = binary / name
            path.write_text('unverified')
            path.chmod(0o700)
        bundle = source / 'interfaces/panel/out-bundle'
        bundle.mkdir(parents=True)

        def build(command, **kwargs):
            if command[:2] == ['bash', 'scripts/nsh_web_package.sh']:
                for name in (adaptive.WEB_DIR, 'target/nsh-web-panel'):
                    package = source / name
                    package.mkdir(parents=True)
                    (package / 'index.html').write_text('release')
            elif command[:2] == ['bash', '-ec']:
                self.assertFalse((binary / 'aleph-server').exists())
                (binary / 'aleph-server').write_text('server')
                (binary / 'aleph-server').chmod(0o700)
            elif command[0] == 'just':
                for name in ('bundle.js', 'capabilities.json'):
                    (bundle / name).write_text('bundle')
            elif command[0] == 'cargo':
                self.assertFalse((binary / 'aleph-nsh-shell').exists())
                (binary / 'aleph-nsh-shell').write_text('binary bundle')
                (binary / 'aleph-nsh-shell').chmod(0o700)

        with patch.object(baseline.subprocess, 'run', side_effect=build) as commands, \
                patch.object(adaptive, 'archive', return_value=source):
            adaptive.prepare_mac_release(source, revision)
            commands.reset_mock()
            adaptive.prepare_mac_release(source, revision)
            commands.assert_not_called()

    def test_prepare_mac_release_isolates_cargo_binary_caches_without_collisions(self):
        import baseline
        with temporary() as tmp, patch.object(baseline, 'release', side_effect=RuntimeError('build')):
            source = Path(tmp).resolve() / 'source'
            binary = source / 'target/release'
            stale, unrelated = [], []
            for package, name in [('alephcore', 'aleph_server'), ('aleph-nsh-shell', 'aleph_nsh_shell')]:
                stale.extend([binary / 'deps' / f'{name}-4025c7a8ed7a8333',
                              binary / 'build' / package / '4025c7a8ed7a8333/out' / name,
                              binary / 'build' / package / 'abcdabcdabcdabcd/out' / name])
                unrelated.extend([binary / 'deps' / f'{name}-4025c7a8ed7a8333.d',
                                  binary / 'build/third-party/4025c7a8ed7a8333/out' / name])
            for path in stale + unrelated:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(str(path))
                path.chmod(0o700)
            stale[-1].chmod(0o600)
            with self.assertRaisesRegex(RuntimeError, 'build'):
                adaptive.prepare_mac_release(source, 'revision')
            previous, = source.parent.glob('unverified-*')
            for path in stale:
                with self.subTest(path=path):
                    self.assertFalse(path.exists())
                    self.assertEqual((previous / path.relative_to(binary)).read_text(), str(path))
            for path in unrelated:
                self.assertEqual(path.read_text(), str(path))

    @unittest.skipUnless(os.name == 'posix', 'requires POSIX executable modes')
    def test_mac_build_rejects_non_executable_even_with_matching_digest(self):
        with temporary() as tmp:
            source = Path(tmp).resolve() / 'source'
            revision = adaptive.resolve('HEAD')
            self.prepare_release(source, revision)
            for name in ('aleph-server', 'aleph-nsh-shell'):
                path = source / 'target/release' / name
                path.chmod(0o600)
                with self.assertRaisesRegex(ValueError, 'release 产物'):
                    adaptive.mac_build(source, revision, False)
                path.chmod(0o700)

    def test_capture_paths_preserves_windows_named_pipes(self):
        with temporary() as tmp, patch.object(adaptive.sys, 'platform', 'win32'):
            for purpose in ('workspace', 'composition'):
                with adaptive.capture_paths(Path(tmp), purpose) as (root, pipe):
                    self.assertEqual(root.parent, Path(tmp))
                    self.assertTrue(pipe.startswith(rf'\\.\pipe\aleph-{purpose}-'))
                self.assertFalse(root.exists())

    @unittest.skipUnless(os.name == 'posix', 'requires POSIX temporary directories')
    def test_macos_session_and_paired_panel_use_private_short_lived_socket_directory(self):
        import workspace_composition as composition
        with temporary() as tmp, patch.object(adaptive.sys, 'platform', 'darwin'), \
                patch.object(adaptive, 'resolve', return_value='revision'), patch.object(adaptive, 'archive'), \
                patch.object(adaptive, 'mac_build'), patch.object(adaptive.mac, 'probe', return_value=lambda _: {}), \
                patch.object(composition.shell, 'fixture_port', return_value=12345):
            folder = Path(tmp).resolve()
            (folder / 'source').mkdir()
            (folder / 'archive.commit').write_text('revision')
            sockets = []

            def inspect(command, cwd, **kwargs):
                pipe = Path(command[command.index('--desktop-ipc') + 1])
                sockets.append(pipe)
                self.assertEqual(cwd.parent, adaptive.ROOT / 'target/qa')
                self.assertTrue((cwd / 'profile/config.toml').is_file())
                self.assertEqual(pipe.parent.parent, Path('/tmp'))
                self.assertEqual(pipe.parent.stat().st_mode & 0o777, 0o700)
                self.assertEqual(pipe.name, 'g.sock')
                raise RuntimeError('before launch')

            for paired in (False, True):
                with self.subTest(paired=paired), patch.object(adaptive.sp, 'Popen', side_effect=inspect):
                    with self.assertRaisesRegex(RuntimeError, 'before launch'):
                        if paired:
                            with composition.paired_panel(folder, None, folder, run={'conditions': {}},
                                                          args=Mock(locale='en'), sends=Mock()):
                                self.fail('unexpected launch')
                        else:
                            adaptive.session('server', None, {}, None, folder, {})
                    self.assertFalse(sockets[-1].parent.exists())

    def test_release_rejects_environment_overrides_before_moving_binaries(self):
        import baseline
        for key, value in (
            ('CARGO_PROFILE_RELEASE_OPT_LEVEL', '0'), ('CARGO_PROFILE_RELEASE_BUILD_OVERRIDE_DEBUG', 'true'),
            ('CARGO_BUILD_RUSTFLAGS', '-Copt-level=0'), ('CARGO_BUILD_TARGET', 'x86_64-apple-darwin'),
            ('CARGO_BUILD_TARGET_DIR', 'other'), ('CARGO_TARGET_AARCH64_APPLE_DARWIN_RUSTFLAGS', '-g'),
            ('CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_LINKER', 'other'), ('CARGO_INCREMENTAL', '1'),
            ('RUSTC', 'other'), ('RUSTC_WRAPPER', 'other'), ('RUSTFLAGS', ''),
        ):
            with self.subTest(key=key), temporary() as tmp, patch.object(baseline, 'release') as release, \
                    patch.dict(adaptive.os.environ, {key: value}, clear=True):
                source = Path(tmp).resolve() / 'source'
                server = source / 'target/release/aleph-server'
                server.parent.mkdir(parents=True)
                server.write_text('original')
                with self.assertRaisesRegex(ValueError, '构建环境'):
                    adaptive.prepare_mac_release(source, 'revision')
                release.assert_not_called()
                self.assertEqual(server.read_text(), 'original')
                self.assertFalse((source.parent / 'mac-release.json').exists())

    def test_release_allows_build_jobs_wasm_archiver_and_disabled_wrapper_but_rejects_old_receipt(self):
        env = {'CARGO_BUILD_JOBS': '4', 'AR_wasm32_unknown_unknown': 'llvm-ar', 'RUSTC_WRAPPER': ''}
        with temporary() as tmp, patch.dict(adaptive.os.environ, env):
            source = Path(tmp).resolve() / 'source'
            revision = adaptive.resolve('HEAD')
            self.prepare_release(source, revision)
            adaptive.mac_build(source, revision, False)
            receipt = source.parent / 'mac-release.json'
            contents = adaptive.read(receipt)
            adaptive.save(receipt, contents | {'policy': 'cargo-env-v2'})
            with self.assertRaisesRegex(ValueError, '生产构建收据不符'):
                adaptive.mac_build(source, revision, False)
            adaptive.save(receipt, {key: contents[key] for key in ('commands', 'artifacts', 'builder')})
            with self.assertRaisesRegex(ValueError, '生产构建收据不符'):
                adaptive.mac_build(source, revision, False)

    def test_release_rejects_swapped_server_or_paired_shell_before_first_capture(self):
        for target in ('server', 'shell', 'command'):
            with self.subTest(target=target), temporary() as tmp:
                source = Path(tmp).resolve() / 'source'
                revision = adaptive.resolve('HEAD')
                self.prepare_release(source, revision)
                binary = source / 'target/release'
                if target == 'server':
                    (binary / 'aleph-server').write_text('other server')
                elif target == 'shell':
                    (binary / 'aleph-nsh-shell').write_text('other panel')
                    for name in ('bundle.js', 'capabilities.json'):
                        (source / 'interfaces/panel/out-bundle' / name).write_text('other panel')
                else:
                    receipt = source.parent / 'mac-release.json'
                    contents = adaptive.read(receipt)
                    contents['commands'][-1].append('--tests')
                    adaptive.save(receipt, contents)
                with self.assertRaisesRegex(ValueError, '构建'):
                    adaptive.mac_build(source, revision, False)

    def test_macos_native_recheck_rejects_stale_binaries_and_mixed_samples(self):
        import platform
        import baseline
        from test_adaptive import complete_evidence
        with temporary() as tmp, patch.dict(adaptive.LOAD, cold=2, warm=1, drag=1, update=1), \
                patch.object(adaptive.sys, 'platform', 'darwin'), patch.object(adaptive, 'count_scope', return_value={}), \
                patch.object(adaptive, 'recognize_crop', side_effect=['Conversationfiles', '3202', 'Savedv3', '3203', 'Savedv103']):
            folder = Path(tmp).resolve()
            revision = adaptive.resolve('HEAD')
            source = folder / 'source'
            self.prepare_release(source, revision)
            path = source / 'target/release/aleph-nsh-shell'
            device = platform.node()
            conditions = dict(host='macos', build='release', connection='desktop-ipc-only', stage=1, device=device,
                              platform=platform.platform(), load=adaptive.LOAD, mac_observer=adaptive.mac_observer(),
                              core_options=baseline.MAC_OPTIONS, metal='Metal', mac_window=dict(
                                  size=[180, 50], pixel_scale=2, pixel_size=[360, 100], resampling='BOX'))
            run = dict(run='a'*32, revision=revision, conditions=conditions, scope={}, rows=[], workbench_get=dict(reads=0, passed=True))
            for name, n in adaptive.LOAD.items():
                for seq in range(1, n+1):
                    row = dict(scenario=name, seq=seq, run=run['run'], revision=revision, device=device, start_ms=10,
                               visible_ms=40, correct=True)
                    if name == 'drag':
                        row.update(position=30, target=30, source=15)
                    run['rows'].append(row)
            complete_evidence(folder, run)
            conditions.update(drag_capture='macos-window-title-strip')
            drag = next(r for r in run['rows'] if r['scenario'] == 'drag')
            drag['pressed_ns'] = drag.pop('captured_ns')
            run['build'] = adaptive.mac_build(source, revision, False)
            adaptive.save(folder / 'build.json', run['build'])
            evidence = folder / run['run']
            run['windows'] = {}
            for row in run['rows'] + run['preparation']:
                if row['scenario'] in ('cold', 'prepare'):
                    window = evidence / f"window-{row['pid']}.png"
                    window.write_bytes((folder / row['shot']).read_bytes())
                    run['windows'][window.name] = adaptive.digest(window)
            counts = evidence / 'counts'
            adaptive.save(counts / 'run.json', {'workbench_get': run['workbench_get']})
            metrics = counts / 'metrics.log'
            metrics.write_text(''.join(f'middleware::metrics rpc request method=workbench.{name} status=ok\n'
                                       for name in ['list', 'get', 'get'] + ['apply']*100))
            run['metrics_sha256'] = adaptive.digest(metrics)
            samples = evidence / 'samples.jsonl'
            samples.write_text(''.join(json.dumps(r)+'\n' for r in run['rows']))
            adaptive.save(evidence / 'run.json', run)
            adaptive.save(folder / 'run.json', run)
            with patch.object(adaptive, 'archive', return_value=source):
                checked = adaptive.validated(folder)
                self.assertIsNone(adaptive.burst_counts(checked)['notifications'])
                self.assertEqual(adaptive.burst_counts(checked)['driver_notifications'], 100)
                samples.write_text('')
                with self.assertRaisesRegex(ValueError, '原始采样'):
                    adaptive.validated(folder)
                path.write_text('changed bundle')
                with self.assertRaisesRegex(ValueError, '构建'):
                    adaptive.validated(folder)
