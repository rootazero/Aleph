"""Check the native IPC measurement against actual children, including refusals."""

import ctypes
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from nsh_desktop_ipc_smoke import check_child, check_pipe_child, sha256


class DesktopSessionTests(unittest.TestCase):
    def test_rdp_needs_the_current_interactive_x11_display(self):
        from nsh_desktop_ipc_smoke import require_rdp
        session = dict(Service='xrdp-sesman', Type='x11', Class='user', User='1001',
                       Remote='yes', Active='yes', LockedHint='no', Display=':10')
        require_rdp(session, 1001, ':10.0')
        for name, value in [('Service', 'sshd'), ('Type', 'tty'), ('Class', 'greeter'),
                            ('User', '1002'), ('Active', 'no'), ('LockedHint', 'yes'),
                            ('Remote', 'no'), ('Display', ':11'), ('Display', '')]:
            with self.subTest(name=name), self.assertRaises(RuntimeError):
                require_rdp({**session, name: value}, 1001, ':10')
        for display in ['', 'host:10', ':10.1', 'wrong']:
            with self.subTest(display=display), self.assertRaises(RuntimeError):
                require_rdp(session, 1001, display)


class PipeObservationTests(unittest.TestCase):
    @unittest.skipUnless(sys.platform == 'win32', 'requires native Windows named pipes')
    def test_real_status_pipe_measures_only_its_client(self):
        from nsh_desktop_ipc_windows import observe_status_child
        command = [sys.executable, '-I', '-c',
                   "import sys; f=open(sys.argv[1], 'r+b', buffering=0); f.write(b'x'); "
                   "f.read(1); sys.exit(1)"]
        digest = sha256(Path(sys.executable))
        with tempfile.TemporaryDirectory() as root:
            observe_status_child(command, root, None, digest)
            with self.assertRaisesRegex(RuntimeError, 'digest'):
                observe_status_child(command, root, None, '0' * 64)

    @unittest.skipUnless(sys.platform == 'win32', 'requires native Windows named pipes')
    def test_server_pid_distinguishes_two_instances_of_the_same_image(self):
        from contextlib import ExitStack
        from multiprocessing.connection import Client

        kernel = ctypes.WinDLL('kernel32', use_last_error=True)
        digest = sha256(Path(sys.executable))
        code = (
            "from multiprocessing.connection import Listener; "
            "listener = Listener(family='AF_PIPE'); print(listener.address, flush=True); "
            "peer = listener.accept(); peer.recv_bytes(); peer.close(); listener.close()"
        )
        with ExitStack() as stack:
            servers = []
            for _ in range(2):
                child = stack.enter_context(subprocess.Popen(
                    [sys.executable, '-I', '-c', code], stdout=subprocess.PIPE, text=True))
                stack.callback(lambda proc=child: proc.kill() if proc.poll() is None else None)
                endpoint = child.stdout.readline().strip()
                self.assertTrue(endpoint)
                peer = stack.enter_context(Client(endpoint, family='AF_PIPE'))
                servers.append((child, peer))
            (server, pipe), (other, _) = servers
            check_pipe_child(kernel, pipe.fileno(), server, digest, server=True)
            with self.assertRaisesRegex(RuntimeError, 'unexpected peer PID'):
                check_pipe_child(kernel, pipe.fileno(), other, digest, server=True)
            for child, peer in servers:
                peer.send_bytes(b'done')
                self.assertEqual(child.wait(timeout=10), 0)

    @unittest.skipUnless(sys.platform == 'win32', 'requires native Windows process handles')
    def test_wrong_image_is_refused_before_opening_the_pipe(self):
        from unittest.mock import patch
        from nsh_desktop_ipc_windows import pipe_connection
        child = subprocess.Popen([sys.executable, '-c', 'import sys; sys.stdin.read()'], stdin=subprocess.PIPE)
        try:
            with patch('nsh_desktop_ipc_windows.pipe_opener') as opener:
                opener.return_value.side_effect = AssertionError('connected before image verification')
                with self.assertRaisesRegex(RuntimeError, 'digest'):
                    with pipe_connection(r'\\.\pipe\aleph-never-open', child=child, expected='0' * 64):
                        self.fail('unverified child accepted')
                opener.return_value.assert_not_called()
        finally:
            child.communicate(timeout=10)

    def test_pipe_direction_process_and_image(self):
        from unittest.mock import Mock
        image = Path(sys.executable)
        digest = sha256(image)
        child = Mock(pid=42, _handle=123)
        child.poll.return_value = None
        kernel = Mock()

        def identify(handle, pid):
            self.assertEqual(handle, 11)
            ctypes.cast(pid, ctypes.POINTER(ctypes.c_ulong))[0] = 42
            return True

        def locate(process, flags, path, size):
            self.assertEqual((process, flags), (123, 0))
            path.value = str(image)
            return True

        kernel.GetNamedPipeServerProcessId.side_effect = identify
        kernel.GetNamedPipeClientProcessId.side_effect = identify
        kernel.QueryFullProcessImageNameW.side_effect = locate
        for server in (True, False):
            check_pipe_child(kernel, 11, child, digest, server=server)
        kernel.GetNamedPipeServerProcessId.assert_called_once()
        kernel.GetNamedPipeClientProcessId.assert_called_once()
        with self.assertRaisesRegex(RuntimeError, 'digest'):
            check_pipe_child(kernel, 11, child, '0' * 64, server=True)
        child.pid = 99
        with self.assertRaisesRegex(RuntimeError, 'unexpected peer'):
            check_pipe_child(kernel, 11, child, digest, server=False)
        child.pid = 42
        child.poll.side_effect = [None, 0]
        with self.assertRaisesRegex(RuntimeError, 'exited'):
            check_pipe_child(kernel, 11, child, digest, server=True)


@unittest.skipUnless(sys.platform in ('darwin', 'linux'), 'requires native Unix socket credentials')
class NativePeerTests(unittest.TestCase):
    def test_only_current_child_matches(self):
        digest = sha256(Path(sys.executable))
        with tempfile.TemporaryDirectory(dir='/tmp') as work, socket.socket(socket.AF_UNIX) as listener:
            endpoint = work + '/instance.sock'
            listener.settimeout(10)
            listener.bind(endpoint)
            listener.listen(2)

            def connect():
                return subprocess.Popen([
                    sys.executable, '-I', '-c',
                    'import socket,sys; s=socket.socket(socket.AF_UNIX); '
                    's.settimeout(10); s.connect(sys.argv[1]); s.recv(1)', endpoint,
                ])

            with connect() as child, listener.accept()[0] as peer:
                check_child(peer, child, digest)
                with self.assertRaisesRegex(RuntimeError, 'digest'):
                    check_child(peer, child, '0' * 64)
                with connect() as other, listener.accept()[0] as second:
                    with self.assertRaisesRegex(RuntimeError, 'unexpected peer'):
                        check_child(peer, other, digest)
                    second.sendall(b'.')
                    self.assertEqual(other.wait(timeout=5), 0)
                peer.sendall(b'.')
                self.assertEqual(child.wait(timeout=5), 0)
                with self.assertRaisesRegex(RuntimeError, 'exited'):
                    check_child(peer, child, digest)


if __name__ == '__main__':
    unittest.main()
