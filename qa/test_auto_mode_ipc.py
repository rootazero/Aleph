"""Transport checks for the Auto mode replay."""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import socket
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch
import uuid

from gateway_network_access import desktop_rpc, fixture_env, native_endpoint
from gateway_network_live import stop_core


def frame(data):
    payload = json.dumps(data).encode()
    return len(payload).to_bytes(4, 'big') + payload


class DesktopTests(unittest.TestCase):
    def test_route_timings_require_unique_matches_after_log_scrubbing(self):
        from auto_mode_gateway import attach_route_timings
        with tempfile.TemporaryDirectory() as folder:
            home = Path(folder)
            (home / 'logs').mkdir()
            log = home / 'logs/aleph-server.log.2026-12-15'
            log.write_text('mode route run_id=[CREDIT_CARD]-92e1-b4c8419115d9, elapsed_ms=7\n'
                           'mode route run_id=147eeceb-2875-412c-[CREDIT_CARD], elapsed_ms=8\n')
            rows = [dict(run_id='47986626-6319-4709-92e1-b4c8419115d9', eligible=True),
                    dict(run_id='147eeceb-2875-412c-9695-045522098253', eligible=True)]
            attach_route_timings(home, rows)
            self.assertEqual([row['routing_ms'] for row in rows], [7, 8])
            for key in ['147eeceb-2875-412c-9695-045522098254', '147eeceb-2875-412c-9695-04552209825a']:
                with self.assertRaises(ValueError):
                    attach_route_timings(home, rows + [dict(run_id=key, eligible=True)])

    def test_profile_isolated(self):
        with tempfile.TemporaryDirectory() as folder, patch.dict(os.environ, {
            'ALEPH_HOME': 'outside', 'ALEPH_API_KEY': 'secret', 'RUST_LOG': 'off',
            'RUSTUP_AUTO_INSTALL': '1',
        }):
            home = Path(folder)
            env = fixture_env(home)
            self.assertEqual(env['ALEPH_HOME'], str(home))
            self.assertFalse('ALEPH_API_KEY' in env)
            self.assertEqual(env['RUSTUP_AUTO_INSTALL'], '0')
            self.assertEqual(os.environ['RUSTUP_AUTO_INSTALL'], '1')
            self.assertNotEqual(env.get('RUST_LOG'), 'off')
            self.assertEqual(os.environ['ALEPH_HOME'], 'outside')
            if sys.platform == 'win32':
                for key in ('USERPROFILE', 'APPDATA', 'LOCALAPPDATA', 'TEMP', 'TMP'):
                    self.assertTrue(Path(env[key]).is_relative_to(home), key)
                    self.assertTrue(Path(env[key]).is_dir(), key)

    def test_endpoint_requires_verified_owner_and_path(self):
        path = r'\\.\pipe\aleph-test' if sys.platform == 'win32' else '/tmp/test.sock'
        record = {'pid': 33, 'endpoint_verified': True, 'desktop_ipc': {'path': path}}
        records = [dict(record, endpoint_verified=False), dict(record, pid=30),
                   dict(record, desktop_ipc=None), record]
        process = Mock(pid=33)
        process.poll.return_value = None
        with patch('gateway_network_access.status', side_effect=records):
            self.assertEqual(str(native_endpoint(None, None, process)), path)

    def test_shutdown(self):
        process = Mock()
        process.wait.return_value = 0
        stop_core(process)
        process.stdin.write.assert_called_once_with(b'\n')
        process.stdin.flush.assert_called_once()
        process.wait.assert_called_once_with(timeout=10)
        process.wait.return_value = 1
        with self.assertRaises(AssertionError):
            stop_core(process)

    def test_framed_rpc(self):
        windows = sys.platform == 'win32'
        if windows:
            import _winapi
            import msvcrt
            endpoint = rf'\\.\pipe\aleph-{uuid.uuid4().hex}'
            handle = _winapi.CreateNamedPipe(endpoint, _winapi.PIPE_ACCESS_DUPLEX,
                                              _winapi.PIPE_WAIT, 1, 4096, 4096, 0, 0)
            stream = os.fdopen(msvcrt.open_osfhandle(handle, os.O_BINARY), 'r+b', buffering=0)
            self.addCleanup(stream.close)
        else:
            folder = tempfile.TemporaryDirectory(dir='/tmp')
            self.addCleanup(folder.cleanup)
            endpoint = str(Path(folder.name) / 'test.sock')
            listener = socket.socket(socket.AF_UNIX)
            self.addCleanup(listener.close)
            listener.bind(endpoint)
            listener.listen()
            listener.settimeout(3)

        def peer():
            if windows:
                try:
                    _winapi.ConnectNamedPipe(handle)
                except OSError as error:
                    if error.winerror != _winapi.ERROR_PIPE_CONNECTED:
                        raise
                client = stream
                self.assertEqual(client.read(1), b'\0')
                client.write(b'\0')
            else:
                connection, _ = listener.accept()
                self.addCleanup(connection.close)
                client = connection.makefile('rwb')
                self.addCleanup(client.close)
            for method in ('system.hello', 'health'):
                size = int.from_bytes(client.read(4), 'big')
                request = json.loads(client.read(size))
                self.assertEqual(request['method'], method)
                if method == 'system.hello':
                    self.assertEqual(request['params']['client']['name'], 'qa-test')
                    if windows:
                        self.assertEqual(request['params']['client']['platform'], 'windows')
                else:
                    client.write(frame({'method': 'event', 'params': {'delta': 'x'}}))
                client.write(frame({'id': request['id'], 'result': {'text': 'a' * 70000}}))
                client.flush()
            client.write(frame({'method': 'done'}))
            client.flush()

        events = []
        with ThreadPoolExecutor(1) as executor:
            future = executor.submit(peer)
            with desktop_rpc(Path(endpoint), name='qa-test', observe_event=events.append) as rpc:
                self.assertEqual(len(rpc('health', {})['text']), 70000)
                self.assertEqual(rpc.read_frame('done'), {'method': 'done'})
            future.result(timeout=4)
        self.assertEqual([event['method'] for event in events], ['event', 'done'])
