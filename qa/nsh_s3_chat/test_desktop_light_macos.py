from contextlib import nullcontext
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from PIL import Image

from desktop_light import SCENE

ASSETS = Path(__file__).resolve().parents[2] / 'docs/superpowers/runs/assets'
MAC = ASSETS / '2026-12-24-desktop-mac/mac'
P16 = ASSETS / '2026-12-23-desktop-p16/mac'


def validate_p16(out, states, cycles):
    from p16_mac import validate
    validate(out, states, cycles, close_label='Close alerts', historical_left_end=8)


class MacWindowReplay(unittest.TestCase):
    def test_round_trip_away_from_tail_preserves_reading_position(self):
        from p16_mac import check_cycles, validate
        for theme in ('light', 'dark'):
            out = MAC / theme / 'ax'
            states = json.loads((out / 'states.json').read_text(encoding='utf-8'))
            cycles = check_cycles(states)
            validate(out, states, cycles)
            with patch.dict(states, {'away-closed': states['up-reflow']}):
                with self.assertRaisesRegex(RuntimeError, 'reading position'):
                    validate(out, states, cycles)
            states['away-reopen']['second'][1] += 14
            with self.assertRaisesRegex(RuntimeError, 'reading position'):
                validate(out, states, cycles)

    def test_owned_frames_match_saved_rows_and_have_opaque_interiors(self):
        from p16_mac import title_rows
        for theme in ('light', 'dark'):
            out = MAC / theme / 'ax'
            states = json.loads((out / 'states.json').read_text(encoding='utf-8'))
            for name in ('regular', 'short'):
                saved = json.loads((out / f'{name}-rows.json').read_text())
                button = saved['button']
                scale = saved['scale']
                images = []
                for key in (name, name + '-scroll'):
                    self.assertEqual(states[key]['prompt_bounds'], [button])
                    self.assertEqual(states[key]['pinned'], states[name]['pinned'])
                    with Image.open(out / f'{key}.png') as shot:
                        self.assertEqual(shot.size, tuple(v * scale for v in states[key]['size']))
                        alpha = shot.getchannel('A')
                        self.assertEqual(alpha.crop((32, 32, shot.width - 32, shot.height - 32)).getextrema(), (255, 255))
                        images.append(shot.convert('RGB'))
                self.assertNotEqual(states[name]['second'][1], states[name + '-scroll']['second'][1])
                for group, right in [('rows', 1060), ('through_button', button[0] + button[2])]:
                    rows = title_rows(*images, button, scale, right=right)
                    self.assertEqual(rows, saved[group])
                    for row in rows.values():
                        self.assertEqual((row['changed'], row['outside']), (0, 0))

    def test_scrolled_view_exposes_localized_jump_action(self):
        from p16_mac import inspect
        button = dict(labels=['跳到底部 Ctrl+End'], role='AXButton', bounds=[400, 450, 100, 28])
        self.assertTrue(inspect(dict(rows=[button], width=980, height=815))['jump'])

    def test_title_rows_detect_leaks_even_inside_button_at_double_scale(self):
        from p16_mac import title_rows
        image = Image.new('RGB', (2400, 1120), 'white')
        button = [650, 4, 340, 32]
        image.putpixel((1400, 68), (0, 0, 0))
        for x, y in [(1450, 69), (1000, 70), (1980, 71)]:
            other = image.copy()
            other.putpixel((x, y), (254, 255, 255))
            row = title_rows(image, other, button, 2)[str(y // 2)]
            self.assertEqual(row['changed'], 1)
            self.assertEqual(row['outside'], int(x != 1450))
        stable = title_rows(image, image, button, 2)['34']
        self.assertFalse(stable['pure'])
        self.assertEqual((stable['changed'], stable['outside']), (0, 0))

    def test_closed_workspace_requires_its_toggle(self):
        from p16_mac import check_cycles
        out = P16 / 'light'
        states = json.loads((out / 'states.json').read_text(encoding='utf-8'))
        for toggle in (None, [1140, 3, 28, 28]):
            with patch.dict(states['right-reversed'], {'expand': toggle}):
                with self.assertRaisesRegex(RuntimeError, 'right'):
                    validate_p16(out, states, check_cycles(states))

    def test_stable_state_after_reverse(self):
        from p16_mac import check_cycles
        for theme in ('light', 'dark'):
            out = P16 / theme
            states = json.loads((out / 'states.json').read_text(encoding='utf-8'))
            cycles = check_cycles(states)
            self.assertEqual(cycles, json.loads((out / 'cycles.json').read_text()))
            validate_p16(out, states, cycles)
            for side in ('left', 'right'):
                events = json.loads((out / f'{side}-events.json').read_text())
                states['left-closed'] = {'show': [85, 3, 28, 28]}
                endpoint = 85 if side == 'left' else states['wide-open']['right'][0]
                events['xs'][-1] = endpoint
                with tempfile.TemporaryDirectory() as tmp:
                    for file in out.glob('*.json'):
                        shutil.copyfile(file, Path(tmp) / file.name)
                    (Path(tmp) / f'{side}-events.json').write_text(json.dumps(events))
                    with self.assertRaisesRegex(RuntimeError, side):
                        validate_p16(Path(tmp), states, cycles)
                key = f'{side}-reversed'
                with self.subTest(theme=theme, side=side), patch.dict(states[key], {side: [0, 0, 28, 28] if side == 'right' else None}):
                    with self.assertRaisesRegex(RuntimeError, side):
                        validate_p16(out, states, cycles)
                with patch.dict(states, {f'{side}-recovered': states['restored']}):
                    with self.assertRaisesRegex(RuntimeError, side):
                        validate_p16(out, states, cycles)


HERE = Path(__file__).resolve().parent


def headless_capture(root, cancel_at):
    from desktop_light_macos import capture, s2

    server, shell = root / 'aleph-server', root / 'aleph-nsh-shell'
    server.write_text('#!/bin/sh\ncase " $* " in\n'
                      '  *" --desktop-shutdown-stdin "*) read -r line && : > gateway.stopped ;;\n'
                      '  *) exec /bin/sleep 30 ;;\nesac\n')
    shell.write_text('#!/bin/sh\nexec /bin/sleep 30\n')
    for binary in (server, shell):
        binary.chmod(0o700)

    popen, stop, gateway_stop = subprocess.Popen, s2.stop, s2.Gateway.stop

    def cancel(point):
        if cancel_at == point:
            os.kill(os.getpid(), signal.SIGTERM)

    def child_name(child):
        return 'gateway' if child.args[0] == str(server) else 'desktop'

    def launch(argv, **kwargs):
        child = popen(argv, **kwargs)
        name = child_name(child)
        (root / f'{name}.pid').write_text(str(child.pid))
        cancel(f'{name}-launch')
        return child

    def stop_child(child):
        cancel(f'{child_name(child)}-stop')
        return stop(child)

    def stop_gateway(gateway):
        cancel('gateway-stop')
        return gateway_stop(gateway)

    def ready(gateway, certificate):
        if cancel_at == 'gateway-launch':
            return False
        gateway.endpoint.touch()
        return True

    def interrupt(desktop, pid):
        if cancel_at == 'desktop-launch':
            return None
        if cancel_at == 'window-success':
            cancel('window-success')
            return dict(id=1, layer=0, name='Aleph', onscreen=True, width=1280, height=800)
        cancel('window')
        raise ValueError('window lookup failed')

    previous = signal.getsignal(signal.SIGTERM)
    with (patch.object(sys, 'platform', 'darwin'), patch('shutil.which', return_value='stub'),
          patch('subprocess.run'), patch('tempfile.TemporaryDirectory', return_value=nullcontext(root)),
          patch('desktop_light_macos.seed_scene'), patch.object(s2.Gateway, 'https_ready', ready),
          patch('subprocess.Popen', launch), patch.object(s2, 'stop', stop_child),
          patch.object(s2.Gateway, 'stop', stop_gateway),
          patch.object(s2.Desktop, 'main_window', interrupt),
          patch.object(s2.Desktop, 'bring_to_front') as bring_to_front):
        try:
            capture(server, shell, root, SCENE, 'light')
        except ValueError as error:
            if cancel_at or str(error) != 'window lookup failed':
                raise
        finally:
            if signal.getsignal(signal.SIGTERM) != previous:
                raise AssertionError('SIGTERM handler was not restored')
            bring_to_front.assert_not_called()


class DesktopCaptureTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)

    @unittest.skipUnless(os.name == 'posix', 'requires POSIX process sessions')
    def test_capture_reaps_both_sessions_and_restores_sigterm(self):
        for cancel_at in ('desktop-stop', 'gateway-stop', 'gateway-launch', 'desktop-launch',
                          'window', 'window-success', None):
            with self.subTest(cancel_at=cancel_at):
                root = self.root / str(cancel_at)
                root.mkdir()
                command = ('from test_desktop_light_macos import headless_capture, Path, sys\n'
                           f'headless_capture(Path(sys.argv[1]), {cancel_at!r})')
                survivors = []
                try:
                    result = subprocess.run([sys.executable, '-c', command, root], cwd=HERE,
                                            capture_output=True, text=True, timeout=15)
                finally:
                    for path in root.glob('*.pid'):
                        pid = int(path.read_text())
                        try:
                            os.kill(pid, 0)
                        except ProcessLookupError:
                            continue
                        survivors.append(path.stem)
                        os.kill(pid, signal.SIGKILL)
                self.assertEqual(survivors, [], result.stderr)
                self.assertTrue((root / 'gateway.pid').exists(), result.stderr)
                self.assertTrue((root / 'gateway.stopped').exists(), result.stderr)
                self.assertEqual((root / 'desktop.pid').exists(), cancel_at != 'gateway-launch', result.stderr)
                self.assertEqual(result.returncode, 128 + signal.SIGTERM if cancel_at else 0, result.stderr)

    def test_non_shell_is_rejected_before_launch(self):
        from desktop_light_macos import capture
        with self.assertRaisesRegex(ValueError, 'aleph-nsh-shell'):
            capture(self.root / 'aleph-server', self.root / 'Safari', self.root, SCENE, 'light')

    def test_capture_cannot_overwrite_previous_evidence(self):
        report = self.root / 'report.json'
        report.write_text('previous run')
        result = subprocess.run([sys.executable, HERE / 'desktop_light.py', '--platform', 'macos',
                                 '--shell', self.root / 'Safari', '--server', self.root / 'aleph-server',
                                 '--out', self.root], capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('empty', result.stderr)
        self.assertEqual(report.read_text(), 'previous run')

    def test_reject_foreign_window_and_executable(self):
        from desktop_light_macos import verify_owner
        owner = dict(pid=107, window_id=99, executable='/qa/aleph-nsh-shell', bounds=[5, 15, 1200, 815])
        window = dict(id=99, width=1200, height=815, layer=0, name='Aleph', onscreen=True)
        verify_owner(owner, 107, Path('/qa/aleph-nsh-shell'), window)
        for key, value in [('pid', 101), ('window_id', 43), ('executable', '/other/aleph-nsh-shell'),
                           ('bounds', [5, 15, 1180, 800])]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                verify_owner({**owner, key: value}, 107, Path('/qa/aleph-nsh-shell'), window)

    @unittest.skipUnless(shutil.which('ffmpeg') and shutil.which('ffprobe'), 'requires ffmpeg and ffprobe')
    def test_recording_uses_all_original_frames_and_measured_intervals(self):
        from desktop_light_macos import record_video
        rows = []
        for index, ms in enumerate([0, 142, 386]):
            path = self.root / f'frame-{index}.png'
            Image.new('RGB', (20, 12), (index * 100, 40, 150)).save(path)
            rows.append(dict(frame=index, video_ms=ms, file=path.name))
        times = record_video(self.root, rows)
        self.assertEqual(len(times), 3)
        self.assertAlmostEqual(times[1], 142, delta=1)
        self.assertAlmostEqual(times[2], 386, delta=1)
        pixels = subprocess.check_output(['ffmpeg', '-loglevel', 'error', '-i', self.root / 'window.mov',
                                          '-fps_mode', 'passthrough', '-pix_fmt', 'rgb24', '-f', 'rawvideo', '-'])
        self.assertEqual(pixels[::20 * 12 * 3], bytes([0, 100, 200]))

    def test_layout_uses_observed_bounds_and_leaves_missing_rows_unknown(self):
        from desktop_light_macos import observed_layout
        rows = [dict(role='AXGroup', labels=['desktop-chat-sidebar'], bounds=[0, 0, 230, 815]),
                dict(role='AXButton', labels=['复制消息'], bounds=[703, 12, 28, 28]),
                dict(role='AXButton', labels=['复制消息'], bounds=[320, 514, 28, 28]),
                dict(role='AXButton', labels=['重试上一条提示'], bounds=[350, 514, 28, 28]),
                dict(role='AXButton', labels=['添加附件'], bounds=[320, 668, 32, 32]),
                dict(role='AXButton', labels=['会话操作'], bounds=[730, 670, 28, 28])]
        layout = observed_layout(rows, SCENE)
        self.assertEqual(layout['rail'], [0, 0, 230, 815])
        self.assertEqual(layout['last_action'], [320, 514, 58, 28])
        self.assertEqual(layout['tools'], [320, 668, 438, 32])
        self.assertNotIn('body', layout)
        self.assertNotIn('viewport', layout)
        self.assertNotIn('last_action', observed_layout(rows[:3], SCENE))

    def test_composer_is_measured_from_pixels_not_expected_geometry(self):
        from desktop_light import measured_composer
        image = Image.new('RGB', (1200, 815), '#fafafa')
        self.assertIsNone(measured_composer(image, 1, [355, 721, 583, 24], [1008, 715, 36, 36]))
        image.paste('black', (332, 699, 1057, 767))
        image.paste('white', (333, 700, 1056, 766))
        self.assertEqual(measured_composer(image, 1, [355, 721, 583, 24], [1008, 715, 36, 36]),
                         [332, 699, 725, 68])

    def test_choose_hidden_caret_only_in_stable_frames_with_observed_blink(self):
        from desktop_light_macos import choose_frame
        rows = []
        for index, color in enumerate(['black', 'white', 'gray', 'black']):
            image = Image.new('RGB', (200, 80), 'white')
            image.paste(color, (36, 22, 38, 58))
            path = self.root / f'{index}.png'
            image.save(path)
            rows.append(dict(frame=index, file=path.name))
        field = [18, 10, 60, 20]
        choice = choose_frame(self.root, rows, 2, field)
        self.assertEqual(choice['frame'], 1)
        self.assertTrue(choice['hidden'])
        self.assertFalse(choose_frame(self.root, rows[:1], 2, field)['hidden'])
        self.assertFalse(choose_frame(self.root, rows[1:2], 2, field)['hidden'])
        self.assertFalse(choose_frame(self.root, rows, 2, None)['hidden'])

    def test_scene_visible_requires_each_last_turn_label_without_the_first_turn(self):
        from desktop_light_macos import scene_visible
        rows = [dict(role='AXHeading', labels=['西湖清晨散步路线']),
                dict(role='AXStaticText', labels=['沿湖吧。想拍几张清晨的西湖，也想找个安静的地方喝茶。']),
                dict(role='AXStaticText', labels=['建议从断桥出发，沿白堤向西走到曲院风荷。这条路线一路贴着湖岸，早上顺光，拍照和休息都不用赶时间。']),
                dict(role='AXStaticText', labels=['断桥 → 平湖秋月 → 孤山 → 曲院风荷']),
                dict(role='AXStaticText', labels=['如果周末下小雨，可以多留一会儿在孤山，顺路看看西泠印社。'])]
        self.assertTrue(scene_visible(rows, SCENE))
        for index, row in enumerate(rows):
            with self.subTest(missing=row['labels']):
                self.assertFalse(scene_visible(rows[:index] + rows[index + 1:], SCENE))

    def test_scene_seed_is_local_chat_content(self):
        from desktop_light_macos import seed_scene
        seed_scene(self.root, SCENE)
        sessions = list((self.root / 'data/sessions').glob('*/transcript.jsonl'))
        self.assertEqual(len(sessions), 1)
        meta = json.loads(sessions[0].with_name('metadata.json').read_text(encoding='utf-8'))
        self.assertEqual(meta['topic'], '西湖清晨散步路线')
        messages = [json.loads(line) for line in sessions[0].read_text(encoding='utf-8').splitlines()]
        self.assertEqual(meta['message_count'], 4)
        self.assertEqual([row['role'] for row in messages], ['user', 'assistant', 'user', 'assistant'])
        self.assertEqual([row['content'] for row in messages[:3]], [
            '这周末想在杭州走走，最好早上出发，午饭前结束。',
            '你想沿湖散步，还是去茶园爬一段山路？',
            '沿湖吧。想拍几张清晨的西湖，也想找个安静的地方喝茶。',
        ])
        reply = SCENE['messages'][-1]
        self.assertEqual(messages[-1]['content'], '\n\n'.join([
            reply['text'], '**西湖北线 · 步行**　约 4 公里　·　2 小时',
            '断桥 → 平湖秋月 → 孤山 → 曲院风荷', reply['after_map'],
        ]))
        self.assertNotIn('http', messages[-1]['content'])
