"""Read-only checks for the platform prerequisites of native key use."""
from contextlib import redirect_stderr, redirect_stdout
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import native_key


class NativeKeyTests(unittest.TestCase):
    def test_guided_key_rejects_manual_inputs_without_echo(self):
        for flag in ('--password', '--url', '--command'):
            with self.subTest(flag=flag), tempfile.TemporaryDirectory() as folder:
                error = io.StringIO()
                out = Path(folder) / 'result'
                with patch.object(native_key, 'observe') as observe, redirect_stderr(error):
                    with self.assertRaises(SystemExit):
                        native_key.main(['--native', '--binary', sys.executable, '--out', str(out),
                                         flag, 'SYNTHETIC_KEY_MARKER'])
                observe.assert_not_called()
                self.assertFalse(out.exists())
                self.assertNotIn('SYNTHETIC_KEY_MARKER', error.getvalue())

    def test_even_available_hardware_cannot_confirm_key_use(self):
        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder) / 'result'
            with patch.object(native_key, 'observe', return_value={'hardware': True}), redirect_stdout(io.StringIO()):
                self.assertEqual(native_key.main(['--native', '--binary', sys.executable, '--out', str(out)]), 2)
            receipt = json.loads((out / 'native-key.json').read_text())
            self.assertFalse(receipt['binary']['executed'])
            self.assertEqual(receipt['acceptance'], 'unverifiable')
            self.assertEqual(receipt['observation'], {'hardware': True})

    def test_macos_reports_only_exact_boolean_pair(self):
        with patch('subprocess.run') as run:
            run.return_value = subprocess.CompletedProcess([], 0, b'1 0\n')
            self.assertEqual(native_key.observe('darwin'), {'secure_enclave': True, 'owner_auth_available': False})
            for status, output in [(0, b'1 1 unexpected'), (1, b'1 1\n')]:
                run.return_value = subprocess.CompletedProcess([], status, output)
                self.assertEqual(native_key.observe('darwin'), {'secure_enclave': None, 'owner_auth_available': None})
            run.side_effect = subprocess.TimeoutExpired('swift', 30)
            self.assertIsNone(native_key.observe('darwin')['owner_auth_available'])

    def test_linux_missing_and_inaccessible_are_distinct(self):
        with patch.object(Path, 'lstat', side_effect=[FileNotFoundError(), PermissionError(), FileNotFoundError()]):
            self.assertEqual(native_key.observe('linux'), {'tpm_device': False, 'broker_image': None, 'broker_unit': False})

    def test_windows_releases_provider_on_missing_or_invalid_property(self):
        class Api:
            freed = 0

            def NCryptOpenStorageProvider(self, handle, name, flags):
                handle._obj.value = 42
                return 0

            def NCryptGetProperty(self, handle, name, buffer, size, used, flags):
                buffer._obj.value = self.bits
                used._obj.value = self.size
                return self.status

            def NCryptFreeObject(self, handle):
                self.freed += 1
                return 0

        api = Api()
        for api.status, api.size, api.bits, result in [(1, 4, 1, None), (0, 1, 1, None), (0, 4, 2, False), (0, 4, 1, True)]:
            self.assertIs(native_key.platform_hardware(api), result)
        self.assertEqual(api.freed, 4)
