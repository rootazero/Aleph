"""Check the native IPC measurement against actual children, including refusals."""

from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from nsh_desktop_ipc_smoke import check_child, sha256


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
