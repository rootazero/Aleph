import json
import os
from pathlib import Path
import shutil
import tempfile
import unittest

from PIL import Image

from desktop_light import SCENE, check_trace
from desktop_light_windows import capture, replay, seed_scene
from run import s2


class WindowsLightTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.out = Path(folder.name)
        self.scene = {**SCENE, 'window': [1200, 720]}
        self.save('scene.json', self.scene)
        self.shell = r'C:\release\aleph-nsh-shell.exe'
        self.server = r'C:\release\aleph-server.exe'
        self.snapshot = dict(pid=12, hwnd=44, executable=self.shell, dpi=144,
                             outer=[10, 20, 1824, 1104], client=[22, 32, 1800, 1080],
                             caption=[1605, 32, 217, 48],
                             rows=[dict(role='Edit', name='消息', bounds=[622, 992, 720, 36]),
                                   dict(role='Button', name='发送', bounds=[1342, 992, 36, 36])])
        self.save('before.json', dict(self.snapshot, monotonic_ms=935))
        self.save('after.json', dict(self.snapshot, monotonic_ms=1260))
        self.save('appearance.json', dict(scheme='light', size=dict(kind='scale', value='default')))
        self.save('build.json', {self.shell: 'a' * 64, self.server: 'b' * 64})
        self.save('events.jsonl', dict(event='ready', shell_pid=12, core_pid=7, hwnd=44, monotonic_ms=940,
                                      executable=self.shell, server=self.server))
        self.frames = []
        for index, ms in enumerate([0, 210]):
            file = f'frame-{index}.png'
            shot = Image.new('RGB', (1800, 1080), 'white')
            if index == 0:
                shot.paste('black', (600, 960, 602, 996))
            shot.save(self.out / file)
            outer = Image.new('RGB', (1824, 1104), 'red')
            outer.paste(shot, (12, 12))
            outer.save(self.out / f'outer-{index}.png')
            self.frames.append(dict(frame=index, file=file, start_ms=1000 + ms, end_ms=1040 + ms,
                                    video_ms=ms, sha256=s2.sha256(self.out / file),
                                    outer_sha256=s2.sha256(self.out / f'outer-{index}.png')))
        self.save_frames()

    def save(self, file, data):
        (self.out / file).write_text(json.dumps(data) + '\n', encoding='utf-8')

    def save_frames(self):
        (self.out / 'frames.jsonl').write_text(''.join(json.dumps(f) + '\n' for f in self.frames), encoding='utf-8')

    @unittest.skipUnless(shutil.which('ffmpeg') and shutil.which('ffprobe'), 'requires ffmpeg and ffprobe')
    def test_replay_keeps_actual_client_dpi_and_missing_controls(self):
        geometry = replay(self.out, self.scene, 'light')
        trace = geometry['trace']
        self.assertEqual(geometry['scale'], 1.5)
        self.assertEqual(geometry['layout']['field'], [400, 640, 480, 24])
        self.assertNotIn('rail', geometry['layout'])
        self.assertFalse(geometry['scene_checks']['transcript'])
        self.assertEqual(trace['window']['height'], 720)
        self.assertEqual(trace['window']['right_inset'], 217 / 1.5)
        self.assertEqual(trace['frame'], 1)
        self.assertTrue(geometry['scene_checks']['caret_hidden'])
        self.assertEqual(trace['sha256'], self.frames[1]['sha256'])
        self.assertEqual(trace['timestamps_ms'], [0, 210])
        with self.assertRaises(ValueError):
            check_trace(trace, trace['sha256'])  # A smaller work area cannot certify the default scene.

    def test_replay_rejects_substituted_window_or_executable_and_scale_change(self):
        for key, value in [('pid', 11), ('hwnd', 45), ('executable', r'C:\other\aleph-nsh-shell.exe'), ('dpi', 96)]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                self.save('after.json', {**self.snapshot, key: value, 'monotonic_ms': 1260})
                replay(self.out, self.scene, 'light')

    def test_replay_rejects_missing_pixels_bad_digest_and_invented_interval(self):
        for change in [dict(sha256='0' * 64), dict(video_ms=209)]:
            with self.subTest(change=change), self.assertRaises(ValueError):
                self.frames[1].update(change)
                self.save_frames()
                replay(self.out, self.scene, 'light')
            self.frames[1].update(video_ms=210, sha256=s2.sha256(self.out / 'frame-1.png'))
        Image.new('RGB', (1799, 1080)).save(self.out / 'frame-1.png')
        self.frames[1]['sha256'] = s2.sha256(self.out / 'frame-1.png')
        self.save_frames()
        with self.assertRaises(ValueError):
            replay(self.out, self.scene, 'light')

    def test_windows_history_preserves_both_turns(self):
        first = [{'role': 'user', 'text': '第一问'}, {'role': 'assistant', 'text': '第一答'}]
        scene = {**self.scene, 'messages': first + self.scene['messages'][-2:]}
        seed_scene(self.out, scene)
        session = self.out / 'data/sessions' / ('agent_main_main_s120' if os.name == 'nt' else 'agent:main:main:s120')
        meta = json.loads((session / 'metadata.json').read_text(encoding='utf-8'))
        self.assertEqual(meta['topic'], self.scene['title'])
        rows = [json.loads(line) for line in (session / 'transcript.jsonl').read_text(encoding='utf-8').splitlines()]
        self.assertIn('断桥 → 平湖秋月 → 孤山 → 曲院风荷', rows[-1]['content'])
        self.assertEqual(meta['message_count'], 4)
        self.assertEqual([row['content'] for row in rows[:-1]], ['第一问', '第一答', scene['messages'][-2]['text']])

    @unittest.skipUnless(shutil.which('ffmpeg') and shutil.which('ffprobe'), 'requires ffmpeg and ffprobe')
    def test_replay_checks_last_turn_when_first_scrolled_away(self):
        user, reply = self.scene['messages'][-2:]
        labels = [self.scene['title'], user['text'], reply['text'].replace('**', ''),
                  ' → '.join(reply['map']['stops']), reply['after_map'].split('\n')[-1]]
        self.snapshot['rows'] += [dict(role='Text', name=text, bounds=[400, 100, 720, 30]) for text in labels]
        self.snapshot['caption'] = None
        self.save('before.json', dict(self.snapshot, monotonic_ms=935))
        self.save('after.json', dict(self.snapshot, monotonic_ms=1260))
        turns = [{'role': 'user', 'text': '第一问'}, {'role': 'assistant', 'text': '第一答'}, user, reply]
        for messages in (turns, turns[-2:]):
            with self.subTest(count=len(messages)):
                scene = {**self.scene, 'messages': messages}
                self.save('scene.json', scene)
                geometry = replay(self.out, scene, 'light')
                self.assertTrue(geometry['scene_checks']['transcript'])
                self.assertNotIn('right_inset', geometry['trace']['window'])

    def test_replay_rejects_a_different_scene_with_the_same_last_turn(self):
        first = [{'role': 'user', 'text': '第一问'}, {'role': 'assistant', 'text': '第一答'}]
        turns = first + self.scene['messages'][-2:]
        captured = {**self.scene, 'messages': turns}
        self.save('scene.json', captured)
        for change in [dict(messages=turns[-2:]),
                       dict(messages=[dict(role='user', text='另一个问题'), *turns[1:]]),
                       dict(title='另一个会话'), dict(window=[980, 720])]:
            with self.subTest(change=change), self.assertRaises(ValueError):
                replay(self.out, {**captured, **change}, 'light')

    def test_replay_rejects_frames_outside_the_snapshot_interval(self):
        self.save('after.json', dict(self.snapshot, monotonic_ms=1200))
        with self.assertRaises(ValueError):
            replay(self.out, self.scene, 'light')

    def test_replay_rejects_client_substitution_even_with_a_matching_digest(self):
        file = self.out / 'frame-0.png'
        Image.new('RGB', (1800, 1080), 'white').save(file)
        self.frames[0]['sha256'] = s2.sha256(file)
        self.save_frames()
        with self.assertRaises(ValueError):
            replay(self.out, self.scene, 'light')

    def test_capture_refuses_non_windows_binaries(self):
        with self.assertRaises(ValueError):
            capture(Path('aleph-server'), Path('aleph-nsh-shell'), self.out, self.scene, 'light')
