import os
from pathlib import Path
import sys
import subprocess
import tempfile
import unittest
from unittest.mock import call, patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
from native_build import build, MIN_START, RESERVE


class NativeBuildTests(unittest.TestCase):
    def test_previous_disk_failure_never_starts_cargo(self):
        with tempfile.TemporaryDirectory() as folder:
            marker = Path(folder) / 'started'
            command = [sys.executable, '-c', 'import sys,pathlib; pathlib.Path(sys.argv[1]).touch()', str(marker)]
            for available in [466_604_032, MIN_START - 1]:
                with self.assertRaisesRegex(RuntimeError, 'before build'):
                    build(command, folder, free=lambda _: available)
                self.assertFalse(marker.exists())

    def test_stops_started_child_when_disk_falls(self):
        with tempfile.TemporaryDirectory() as folder:
            marker = Path(folder) / 'started'
            def remaining(path):
                self.assertEqual(path, folder)
                return RESERVE - 1 if marker.exists() else MIN_START
            command = [sys.executable, '-c',
                       'import sys,os,time,pathlib; pathlib.Path(sys.argv[1]).write_text(str(os.getpid())); time.sleep(5)',
                       str(marker)]
            with self.assertRaisesRegex(RuntimeError, 'during build'):
                build(command, folder, free=remaining)
            pid = int(marker.read_text())
            if os.name != 'nt':
                with self.assertRaises(ProcessLookupError):
                    os.kill(pid, 0)

    @unittest.skipUnless(os.name == 'nt', 'Windows taskkill')
    def test_taskkill_failure_requires_confirmed_exit(self):
        failure = subprocess.CalledProcessError(255, 'taskkill')
        for error, status in ((None, 0), (failure, 0), (failure, None)):
            with self.subTest(error=error, status=status), patch('subprocess.Popen') as popen, \
                    patch('subprocess.run', side_effect=error):
                child = popen.return_value.__enter__.return_value
                child.wait.side_effect = [subprocess.TimeoutExpired('fixture', 0.25), status]
                child.poll.side_effect = [None, status]
                remaining = iter([MIN_START, RESERVE - 1])
                expected = subprocess.CalledProcessError if status is None else RuntimeError
                with self.assertRaisesRegex(expected, '255' if status is None else 'during build'):
                    build(['fixture'], '.', free=lambda _: next(remaining))
                self.assertEqual(child.poll.call_count, 2 if error else 1)
                if status is not None:
                    self.assertEqual(child.wait.call_args_list, [call(timeout=0.25), call(timeout=15)])

    def test_preserves_compiler_status(self):
        for code in (0, 101):
            self.assertEqual(build([sys.executable, '-c', f'raise SystemExit({code})'], '.',
                                   free=lambda _: MIN_START), code)


if __name__ == '__main__':
    unittest.main()
