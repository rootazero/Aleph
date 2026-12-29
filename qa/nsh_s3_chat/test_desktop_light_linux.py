import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

from PIL import Image, ImageDraw

from desktop_light import SCENE, check_trace
from desktop_light_linux import capture, capture_native, observations, replay
from desktop_light_macos import s2, save


def snapshot():
    user, reply = SCENE['messages'][-2:]
    rows = []

    def add(parent, role, name, bounds):
        rows.append(dict(parent=parent, role=role, name=name, extents=bounds))
        return len(rows) - 1

    frame = add(None, 'frame', 'Aleph', [-1, -1, 1200, 815])
    panel = add(frame, 'panel', '', [-1, -1, 1198, 813])
    rail = add(panel, 'filler', '', [-1, -1, 230, 813])
    add(rail, 'button', '打开聊天 ' + SCENE['title'], [7, 241, 215, 38])
    main = add(panel, 'filler', '', [229, -1, 968, 813])
    add(main, 'heading', SCENE['title'], [229, -1, 1, 1])
    viewport = add(main, 'panel', '', [229, 19, 968, 793])
    for i, text in enumerate([user['text'], reply['text'].replace('**', ''),
                              ' → '.join(reply['map']['stops']), reply['after_map'].split('\n')[-1]]):
        add(viewport, 'label', text, [333, 130 + i * 52, 754, 25])
    add(viewport, 'button', '复制消息', [333, 501, 28, 28])
    add(viewport, 'button', '重试上一条提示', [363, 501, 28, 28])
    add(main, 'text', '消息', [350, 747, 616, 22])
    rows[-1]['focused'] = True
    for name, x in [('Minimize', 1077), ('Maximize', 1117), ('Close', 1157)]:
        add(frame, 'button', name, [x, 1, 34, 30])
    return dict(pid=198, executable='/opt/aleph-nsh-shell', rows=rows,
                window=dict(id=22, x=40, y=40, width=2400, height=1630))


class LinuxCaptureTests(unittest.TestCase):
    def test_connected_accessible_label(self):
        with patch.dict(sys.modules, {'gi': Mock(), 'gi.repository': Mock(), 'pyatspi': Mock()}), \
                patch.object(sys, 'path', sys.path.copy()):
            from run_linux import is_connected
        for label in ('Connected', 'Connection: Connected', 'Connected · 0 active sessions',
                      'Connected · 1 active session', 'Connected · 1024 active sessions'):
            self.assertTrue(is_connected(SimpleNamespace(name=label)), label)
        for label in (None, '', 'Disconnected · 2 active sessions', 'Connected · -1 active sessions',
                      'Connected · 1 active session (stale)'):
            self.assertFalse(is_connected(SimpleNamespace(name=label)), label)

    def test_pinned_copy_does_not_make_the_transcript_ambiguous(self):
        data = snapshot()
        rows = data['rows']
        message = SCENE['messages'][-2]['text']
        rows.append(dict(parent=4, role='button', name='跳到原消息 · ' + message, extents=[580, 4, 300, 32]))
        rows.append(dict(parent=len(rows) - 1, role='label', name=message, extents=[590, 8, 270, 24]))
        self.assertEqual(observations(data, SCENE)['sources']['viewport'], 6)
        rows[-2]['name'] = '跳到原消息 · 其他消息'
        self.assertNotIn('viewport', observations(data, SCENE)['sources'])

    def test_window_coordinates_keep_real_frame_inset_and_shift(self):
        data = observations(snapshot(), SCENE)
        self.assertEqual(data['scale'], 2)
        self.assertEqual(data['window']['width'], 1200)
        self.assertEqual(data['window']['right_inset'], 121)
        self.assertEqual(data['layout']['rail'], [1, 1, 230, 813])
        self.assertEqual(data['layout']['main'], [231, 1, 968, 813])
        self.assertEqual(data['layout']['viewport'], [231, 21, 968, 793])
        self.assertEqual(data['layout']['last_action'], [335, 503, 58, 28])
        self.assertTrue(data['transcript'])
        self.assertEqual(data['sources']['viewport'], 6)
        self.assertNotIn('tools', data['layout'])

    def test_only_last_turn_needs_to_be_visible(self):
        last = SCENE['messages'][-2:]
        earlier = [dict(role='user', text='Earlier question'), dict(role='assistant', text='Earlier answer')]
        for messages in (last, earlier + last):
            with self.subTest(count=len(messages)):
                scene = dict(SCENE, messages=messages)
                data = observations(snapshot(), scene)
                self.assertTrue(data['transcript'])
                self.assertEqual(data['sources']['viewport'], 6)
                wrong_turn = snapshot()
                wrong_turn['rows'][7]['name'] = earlier[0]['text']
                self.assertFalse(observations(wrong_turn, scene)['transcript'])

    def test_zero_positions_and_unidentified_viewport_do_not_become_layout(self):
        data = snapshot()
        for row in data['rows']:
            row['extents'][:2] = [0, 0]
        result = observations(data, SCENE)
        self.assertFalse(result['layout'])
        self.assertNotIn('right_inset', result['window'])
        self.assertTrue(result['missing'])
        data = snapshot()
        data['rows'][7]['name'] = 'different user message'
        result = observations(data, SCENE)
        self.assertFalse(result['transcript'])
        self.assertNotIn('viewport', result['layout'])

    def test_approval_failure_is_preserved_as_a_scene_error(self):
        data = snapshot()
        data['rows'].append(dict(parent=4, role='label', name='Could not confirm execution approvals.'))
        self.assertEqual(observations(data, SCENE)['errors'], ['Could not confirm execution approvals.'])

    def test_mismatched_x11_and_atspi_scale_is_rejected(self):
        data = snapshot()
        data['window']['height'] -= 1
        with self.assertRaises(ValueError):
            observations(data, SCENE)

    def test_capture_rejects_invalid_executables_before_opening_windows(self):
        with tempfile.TemporaryDirectory() as tmp, self.assertRaises(ValueError):
            capture(Path('/invalid'), Path('/invalid'), Path(tmp), SCENE, 'light')

    @patch('sys.platform', 'linux')
    @patch.dict(os.environ, LIGHT_XVFB='1', DISPLAY=':99', DBUS_SESSION_BUS_ADDRESS='unix:path=/test')
    def test_native_capture_preserves_existing_evidence(self):
        qa = Mock()
        qa.s2.sha256 = s2.sha256
        qa.s2.fixture_port.side_effect = AssertionError('unexpected Gateway setup')
        with tempfile.TemporaryDirectory() as tmp, patch.dict('sys.modules', run_linux=qa):
            root = Path(tmp)
            server, shell = root / 'aleph-server', root / 'aleph-nsh-shell'
            for path in (server, shell):
                path.touch(mode=0o700)
            out = root / 'out'
            out.mkdir()
            (out / 'build.json').write_bytes(b'original')
            with self.assertRaises(ValueError):
                capture_native(server, shell, out, SCENE, 'light')
            self.assertEqual((out / 'build.json').read_bytes(), b'original')
            self.assertEqual(list(out.iterdir()), [out / 'build.json'])

    @patch('sys.platform', 'linux')
    @patch.dict(os.environ, LIGHT_XVFB='1', DISPLAY=':99', DBUS_SESSION_BUS_ADDRESS='unix:path=/test')
    def test_gateway_stops_even_if_window_manager_cleanup_fails(self):
        qa = Mock()
        qa.s2.sha256 = s2.sha256
        qa.s2.write_config = s2.write_config
        qa.s2.fixture_port.return_value = 12345
        qa.s2.stop.side_effect = RuntimeError('manager cleanup failed')
        gateway = qa.s2.Gateway.return_value
        gateway.stop.return_value = 0
        with tempfile.TemporaryDirectory() as tmp, patch.dict('sys.modules', run_linux=qa), \
                patch('desktop_light_fixture.seed_scene'), patch('subprocess.Popen'), \
                patch('subprocess.run', side_effect=TimeoutError):
            root = Path(tmp)
            server, shell = root / 'aleph-server', root / 'aleph-nsh-shell'
            for path in (server, shell):
                path.touch(mode=0o700)
            out = root / 'out'
            out.mkdir()
            with self.assertRaisesRegex(RuntimeError, 'manager cleanup failed'):
                capture(server, shell, out, SCENE, 'light')
            self.assertEqual(json.loads((out / 'scene.json').read_text(encoding='utf-8')), SCENE)
            gateway.start.assert_called_once()
            gateway.stop.assert_called_once()
            self.assertFalse(qa.s2.Gateway.call_args.args[1].exists())


class LinuxReplayTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.out = Path(tmp.name)
        self.data = snapshot()
        self.data['window'].update(width=1200, height=815)
        for name in ('before', 'after'):
            self.data['monotonic_ns'] = (100 if name == 'before' else 800) * 1_000_000
            save(self.out / f'{name}.json', self.data)
        save(self.out / 'scene.json', SCENE)
        save(self.out / 'appearance.json', dict(scheme='light', size=dict(kind='scale', value='default')))
        self.event = dict(shell_pid=198, executable='/opt/aleph-nsh-shell', window_id=22, core_pid=None, monotonic_ms=150)
        (self.out / 'events.jsonl').write_text(json.dumps(self.event) + '\n')
        with (self.out / 'frames.jsonl').open('w') as log:
            for index in range(2):
                path = self.out / f'frame-{index}.png'
                image = Image.new('RGB', (1200, 815), 'white')
                if index:
                    ImageDraw.Draw(image).line((352, 749, 352, 770), fill='black')
                image.save(path)
                print(json.dumps(dict(frame=index, file=path.name, sha256=s2.sha256(path),
                                      start_ms=200 + 500 * index, end_ms=230 + 500 * index,
                                      video_ms=500 * index)), file=log)

    @unittest.skipUnless(shutil.which('ffmpeg') and shutil.which('ffprobe'), 'needs ffmpeg and ffprobe')
    def test_fixture_replay_is_layout_only_even_when_caret_blinks(self):
        geometry = replay(self.out, SCENE, 'light')
        trace = geometry['trace']
        self.assertTrue(check_trace(trace, s2.sha256(self.out / 'frame-0.png'))['passed'])
        self.assertEqual(trace['platform'], 'linux')
        self.assertEqual(trace['intervals_ms'], [500])
        self.assertTrue(geometry['scene_checks']['caret_hidden'])
        self.assertFalse(geometry['scene_checks']['local_gateway'])
        self.assertIn('tools', geometry['missing'])

    def assert_replay_rejected_before_video(self, scene):
        with patch('desktop_light_macos.record_video', side_effect=AssertionError('unexpected video encoding')):
            with self.assertRaises(ValueError):
                replay(self.out, scene, 'light')

    def test_replay_rejects_missing_scene(self):
        (self.out / 'scene.json').unlink()
        self.assert_replay_rejected_before_video(SCENE)

    def test_replay_rejects_different_scene_with_identical_last_turn(self):
        last = SCENE['messages'][-2:]
        earlier = [dict(role='user', text='Earlier question'), dict(role='assistant', text='Earlier answer')]
        requested = dict(SCENE, messages=earlier + last)
        for recorded in (last, [dict(earlier[0], text='Different question'), earlier[1]] + last):
            with self.subTest(count=len(recorded)):
                save(self.out / 'scene.json', dict(SCENE, messages=recorded))
                self.assert_replay_rejected_before_video(requested)

    def test_frame_outside_snapshot_interval_is_rejected(self):
        self.data['monotonic_ns'] = 720_000_000
        save(self.out / 'after.json', self.data)
        with self.assertRaises(ValueError):
            replay(self.out, SCENE, 'light')

    def test_switched_window_and_modified_frame_are_rejected(self):
        self.data['window']['id'] = 23
        save(self.out / 'after.json', self.data)
        with self.assertRaises(ValueError):
            replay(self.out, SCENE, 'light')
        self.data['window']['id'] = 22
        save(self.out / 'after.json', self.data)
        (self.out / 'frame-1.png').write_bytes((self.out / 'frame-0.png').read_bytes())
        with self.assertRaises(ValueError):
            replay(self.out, SCENE, 'light')
