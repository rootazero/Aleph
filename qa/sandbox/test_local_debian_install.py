"""Exercise the embedded worker without an interactive login or an apt cache."""
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest

HELPER = Path(__file__).with_name('local_debian_install.py').read_text()


@unittest.skipUnless(sys.platform == 'linux', 'Debian worker requires procfs')
class LocalInstallTests(unittest.TestCase):
    def test_closed_parent_never_starts_a_phase(self):
        with tempfile.TemporaryDirectory() as work:
            for action in ('stage', 'install', 'observe'):
                result = subprocess.run([sys.executable, '-IB', '-c', HELPER, action],
                                        input=b'', stderr=subprocess.PIPE, cwd=work, timeout=5)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(b'owner retired', result.stderr)
                self.assertEqual(list(Path(work).iterdir()), [])

    def test_retirement_reaps_the_running_child(self):
        code = HELPER.split('if __name__')[0] + "\nrun('/usr/bin/sleep', '10')"
        with subprocess.Popen([sys.executable, '-IB', '-c', code], stdin=subprocess.PIPE,
                              stderr=subprocess.DEVNULL) as worker:
            children = Path(f'/proc/{worker.pid}/task/{worker.pid}/children')
            deadline = time.monotonic() + 3
            while not (pid := children.read_text().strip()) and time.monotonic() < deadline:
                time.sleep(0.01)
            self.assertTrue(pid.isdecimal())
            worker.stdin.close()
            self.assertNotEqual(worker.wait(3), 0)
            self.assertFalse(Path('/proc', pid).exists())


if __name__ == '__main__':
    unittest.main()
