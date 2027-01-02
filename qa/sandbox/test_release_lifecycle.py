"""Check installed lifecycle commands and receipts without starting a server."""
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import release_lifecycle as lifecycle


PROVIDER = Path(__file__).resolve()
EXIT_15 = '\n=== Error ===\nexecution failed: sandbox provider exited with exit code: 15\n'


class ReleaseLifecycleTests(unittest.TestCase):
    def setUp(self):
        self.receipt = {'platform': 'win32', 'summary': {'exit': 0, 'provider_processes': []}}
        self.case = {'provider_processes': [{'image': str(PROVIDER)}], 'remaining_provider_pids': []}

    def test_windows_sleep_precedes_marker_and_stops_on_error(self):
        with patch.object(sys, 'platform', 'win32'):
            for seconds, command in [(5, lifecycle.shell_command()), (15, lifecycle.shell_command(15))]:
                with self.subTest(seconds=seconds):
                    self.assertEqual(command, [
                        r'C:\Program Files\PowerShell\7\pwsh.exe', '-NoProfile', '-NonInteractive', '-Command',
                        f"$ErrorActionPreference = 'Stop'; Start-Sleep -Seconds {seconds}; Write-Output '{lifecycle.MARKER}'",
                    ])

    def test_windows_native_rejects_early_success(self):
        native = dict(self.case, exit=0, stdout=f'\n{lifecycle.MARKER}\n', elapsed_seconds_including_observation=5)
        self.receipt.update(native=native, disabled={'exit': 1, 'stderr': 'disabled', 'provider_processes': []})
        lifecycle.validate(self.receipt, PROVIDER)
        native['elapsed_seconds_including_observation'] = 0.431
        with self.assertRaises(AssertionError):
            lifecycle.validate(self.receipt, PROVIDER)
        self.receipt['platform'] = 'linux'
        lifecycle.validate(self.receipt, PROVIDER)

    def test_provider_crash_accepts_both_transport_errors(self):
        for error in ('sandbox provider connection closed', EXIT_15):
            with self.subTest(error=error):
                self.receipt['provider_crash'] = dict(self.case, terminated='provider', native_launcher_pids=[3],
                                                      exit=1, stdout='', stderr=error)
                lifecycle.validate(self.receipt, PROVIDER)

    def test_exit_15_requires_exact_error_and_confirmed_windows_termination(self):
        crash = dict(self.case, terminated='provider', native_launcher_pids=[3], exit=1, stdout='', stderr=EXIT_15)
        self.receipt['provider_crash'] = crash
        for changes in ({'stderr': EXIT_15.replace('15', '150')}, {'stderr': EXIT_15.replace('15', '1')},
                        {'stderr': EXIT_15 + 'other error\n'}, {'stderr': 'other error' + EXIT_15},
                        {'terminated': None}, {'native_launcher_pids': []}, {'exit': 0},
                        {'stdout': lifecycle.MARKER}, {'remaining_provider_pids': [2]}):
            with self.subTest(changes=changes), patch.dict(crash, changes), self.assertRaises(AssertionError):
                lifecycle.validate(self.receipt, PROVIDER)
        self.receipt['platform'] = 'linux'
        with self.assertRaises(AssertionError):
            lifecycle.validate(self.receipt, PROVIDER)


if __name__ == '__main__':
    unittest.main()
