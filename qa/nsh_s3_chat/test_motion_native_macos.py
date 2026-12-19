import argparse
import http.client
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import Mock, patch

import fixture_provider
import motion_native_macos as motion
import run


class RestartTests(unittest.TestCase):
    def test_rate_limit_respects_server_delay_and_other_errors_escape(self):
        replay = Mock()
        replay.poll_history.side_effect = [run.s2.RateLimited('sessions.list', {'data': {'retry_after_ms': 3500}}),
                                           RuntimeError('invalid history')]
        with patch.object(motion.time, 'sleep') as sleep, self.assertRaisesRegex(RuntimeError, 'invalid history'):
            motion.Replay.history(replay, Mock(), motion.now() + 10000)
        sleep.assert_called_once_with(3.5)

    def test_restart_removes_only_the_stopped_fixture_socket(self):
        import socket
        with tempfile.TemporaryDirectory(dir='/tmp') as directory:
            gateway = Mock(root=Path(directory), endpoint=Path(directory) / 'gw-1.sock')
            gateway.child.poll.return_value = 0
            with socket.socket(socket.AF_UNIX) as server:
                server.bind(str(gateway.endpoint))
            motion.restart_gateway(gateway)
            self.assertFalse(gateway.endpoint.exists())
            gateway.start.assert_called_once_with('gw-1.sock')
            gateway.endpoint.touch()
            with self.assertRaises(RuntimeError):
                motion.restart_gateway(gateway)
            self.assertTrue(gateway.endpoint.is_file())


def replay_args(*args):
    parser = argparse.ArgumentParser()
    motion.add_options(parser)
    return parser.parse_args(['--motion', *args])


class MotionReplayTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.out = Path(directory.name)

    def test_speed_is_applied_to_the_isolated_desktop_and_report(self):
        desktop = Mock(storage_dir=self.out)
        path = self.out / 'storage.json'
        path.write_text(json.dumps({'existing': 'keep'}))
        replay = motion.Replay(replay_args('zh100000', '--speed', '400'), self.out)
        replay.configure_speed(desktop)
        store = json.loads(path.read_text())
        self.assertEqual(store['existing'], 'keep')
        self.assertEqual(json.loads(store['aleph.panel.prefs.v1']), {'version': 1, 'typingSpeed': 400})
        self.assertEqual(replay.details['speed'], 400)
        self.assertEqual(len(replay.expected.split('\n')[0]), 100000)

    def test_rows_through_loopback_provider(self):
        replay = motion.Replay(replay_args('rows'), self.out)
        aleph = self.out / 'aleph'
        aleph.mkdir()
        run.s2.write_config(aleph, 12345, None)
        server = fixture_provider.install(aleph, self.out / 'ready', self.out / 'release', self.out / 'web',
                                          self.out / 'provider.log', motion=replay)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        client = http.client.HTTPConnection('127.0.0.1', server.server_port, timeout=5)
        self.addCleanup(client.close)
        client.request('POST', '/v1/messages', json.dumps({'stream': True, 'messages': [
            {'role': 'user', 'content': fixture_provider.MOTION_PROMPT}]}))
        client.getresponse().read()
        self.assertFalse(replay.started.is_set())
        client.request('POST', '/v1/messages', json.dumps({'stream': True, 'tools': [{'name': 'file_write'}],
            'messages': [{'role': 'user', 'content': fixture_provider.MOTION_PROMPT}]}))
        response = client.getresponse()
        self.assertEqual(response.status, 200)
        events = [json.loads(line[6:]) for line in response.read().decode().splitlines() if line.startswith('data: ')]
        self.assertEqual(events[-1]['type'], 'message_stop')
        parts = [e['delta']['text'] for e in events if e['type'] == 'content_block_delta']
        self.assertEqual(len(parts), 6)
        self.assertEqual(''.join(parts), '\n\n'.join(fixture_provider.MOTION_BURSTS))
        self.assertIn('Motion row 48', parts[-1])

    def test_incomplete(self):
        user = {'role': 'user', 'content': fixture_provider.MOTION_PROMPT}
        answer = {'role': 'assistant', 'content': 'abc\n\nMotion complete'}
        self.assertEqual(motion.verify_history([user, answer], answer['content']), motion.digest(answer['content']))
        for messages in ([user], [user, user, answer], [answer, user], [user, dict(answer, content='abc')],
                         [user, dict(answer, content='ac\n\nMotion complete')]):
            with self.assertRaises(ValueError):
                motion.verify_history(messages, answer['content'])
        with self.assertRaises(ValueError):
            motion.verify_history([user, answer], 'abc', cancelled=True)

    def test_native_marker_excludes_composer_and_needs_no_screenshot(self):
        replay = motion.Replay(replay_args('rows', '--no-record'), self.out)
        sampler = Mock()
        sampler.poll.return_value = None
        composer = {'role': 'AXTextArea', 'labels': ['Motion row 48']}
        transcript = {'role': 'AXStaticText', 'labels': ['Motion row 48 — 中文与 👩🏽‍💻']}
        with patch('subprocess.check_output', return_value=json.dumps([composer])):
            with self.assertRaises(TimeoutError):
                replay.wait_marker(Mock(), 7, motion.now() + 100, sampler)
        with patch('subprocess.check_output', return_value=json.dumps([transcript])):
            replay.wait_marker(Mock(), 7, motion.now() + 1000, sampler)
        self.assertEqual(json.loads((self.out / 'events.jsonl').read_text())['source'], 'accessibility')

    def test_existing_output_is_not_reused(self):
        args = replay_args('rows')
        args.out = self.out
        with self.assertRaises(FileExistsError):
            run.receipt(args)
        self.assertEqual(list(self.out.iterdir()), [])

    def test_exact_workload(self):
        scripts = motion.cases()
        self.assertEqual(scripts, motion.cases())
        for name, size in [('zh1000', 1000), ('zh10000', 10000), ('zh100000', 100000),
                           ('burst100', 100), ('burst1000', 1000), ('burst5000', 5000)]:
            parts = [payload for _, kind, payload in scripts[name] if kind == 'text']
            self.assertEqual(len(''.join(parts[:-1])), size)
            if name.startswith('burst'):
                self.assertEqual(len(parts), 2)
        self.assertEqual([t for t, _, _ in scripts['rows']], [200, 400, 600, 800, 1000, 1200])

    def test_tool_calls_do_not_repeat(self):
        replay = motion.Replay(replay_args('tools'), self.out)
        history = []
        for _ in range(10):
            _, steps, _ = replay.response(history, {'file_write'})
            history.extend({'id': call_id} for call_id, _, _ in steps)
        self.assertEqual(len({row['id'] for row in history}), 50)
        _, steps, _ = replay.response(history, {'file_write'})
        self.assertFalse(steps)

    def test_history_seed_keeps_user_turn(self):
        (self.out / 'data').mkdir()
        with sqlite3.connect(self.out / 'data/sessions.db') as db:
            db.execute('CREATE TABLE messages (id INTEGER PRIMARY KEY, session_key, role, content, timestamp)')
            db.execute("INSERT INTO messages VALUES (0, 'main', 'user', 'seed', 1)")
            db.commit()
            run.seed_history(self.out, session_key='main', total=1000)
            self.assertEqual(db.execute('SELECT COUNT(*) FROM messages').fetchone(), (1000,))
            self.assertEqual(db.execute('SELECT content FROM messages WHERE id = 0').fetchone(), ('seed',))

    @unittest.skipUnless(sys.platform == 'darwin', 'requires macOS libproc')
    def test_no_record(self):
        replay = motion.Replay(replay_args('--no-record'), self.out)
        replay.capture_binary = self.out / 'motion-capture'
        subprocess.run(['swiftc', '-O', '-module-cache-path', str(self.out / 'cache'),
                        str(motion.HERE / 'motion_capture.swift'), '-o', str(replay.capture_binary)],
                       check=True, timeout=120, capture_output=True)
        with replay.sampling(os.getpid(), os.getppid(), {'id': 0}):
            time.sleep(0.15)
            start = time.process_time_ns()
            while time.process_time_ns() - start < 150_000_000:
                pass
            cpu_ns = time.process_time_ns() - start
            time.sleep(0.15)
        samples = list(map(json.loads, (self.out / 'resources.jsonl').read_text().splitlines()))
        own = [row['cpu_ns'] for row in samples if row['pid'] == os.getpid()]
        self.assertAlmostEqual(own[-1] - own[0], cpu_ns, delta=20_000_000)
        self.assertEqual({row['role'] for row in samples}, {'shell', 'core'})
        self.assertTrue(all(row['cpu_ns'] >= 0 and row['rss_bytes'] > 0 for row in samples))
        self.assertFalse((self.out / 'frames.jsonl').exists())
        self.assertFalse((self.out / 'window.mov').exists())
        self.assertFalse(list(self.out.glob('*.png')))
