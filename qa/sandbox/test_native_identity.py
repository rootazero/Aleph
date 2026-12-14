"""Test the desktop release qualification evidence contract."""

import json
from pathlib import Path
import subprocess
import sys
import unittest
from unittest import mock

import native_identity


class NativeIdentityTests(unittest.TestCase):
    def probe_macos(self, observation):
        installation = Path('/Applications/Aleph.app')
        with mock.patch.object(native_identity.sys, 'platform', 'darwin'), \
                mock.patch.object(native_identity, '_read_macos_signature') as read:
            if isinstance(observation, Exception):
                read.side_effect = observation
            else:
                read.return_value = observation
            report = native_identity.probe(installation)
            read.assert_called_once_with(installation)
        self.assertEqual(report['publication_evidence'], 'absent')
        self.assertEqual(report['probe_prompt_attempts'], 0)
        return report

    def test_verified_ad_hoc_bundle_is_ineligible(self):
        report = self.probe_macos(native_identity.MacSignature(0, flags=0x10002))
        self.assertEqual(report['native_signature'], 'ad_hoc')
        self.assertIs(report['bundle_integrity_verified'], True)
        self.assertIs(report['release_eligible'], False)

    def test_verified_certificate_backed_bundle_lacks_release_evidence(self):
        report = self.probe_macos(native_identity.MacSignature(0, flags=0x10000, has_certificates=True))
        self.assertEqual(report['native_signature'], 'certificate_backed')
        self.assertIs(report['bundle_integrity_verified'], True)
        self.assertIsNone(report['release_eligible'])

    def test_unsigned_and_invalid_signatures_are_known_negatives(self):
        for status, kind in ((-67062, 'unsigned'), (-67061, 'invalid')):
            with self.subTest(status=status):
                report = self.probe_macos(native_identity.MacSignature(status))
                self.assertEqual(report['native_signature'], kind)
                self.assertEqual(report['os_status'], status)
                self.assertIs(report['bundle_integrity_verified'], False)
                self.assertIs(report['release_eligible'], False)

    def test_operational_errors_preserve_unknown(self):
        for observation in (native_identity.MacSignature(-50),
                            native_identity.MacSignature(-60005, flags=2),
                            native_identity.MacSignature(-60005, flags=0, has_certificates=True),
                            FileNotFoundError('private installation path'),
                            PermissionError('private installation path')):
            with self.subTest(observation=observation):
                report = self.probe_macos(observation)
                self.assertEqual(report['native_signature'], 'unknown')
                self.assertIsNone(report['bundle_integrity_verified'])
                self.assertIsNone(report['release_eligible'])
                self.assertNotIn('private installation path', json.dumps(report))

    def test_verified_bundle_with_incomplete_signing_information_is_unknown(self):
        for observation in (native_identity.MacSignature(0),
                            native_identity.MacSignature(0, flags=0),
                            native_identity.MacSignature(0, has_certificates=True),
                            native_identity.MacSignature(0, flags=2, has_certificates=True)):
            with self.subTest(observation=observation):
                report = self.probe_macos(observation)
                self.assertEqual(report['native_signature'], 'unknown')
                self.assertIs(report['bundle_integrity_verified'], True)
                self.assertIsNone(report['release_eligible'])

    def test_linux_and_windows_take_no_native_actions(self):
        for platform in ('linux', 'win32'):
            with self.subTest(platform=platform), \
                    mock.patch.object(native_identity.sys, 'platform', platform), \
                    mock.patch.object(native_identity, '_read_macos_signature') as read:
                report = native_identity.probe(Path('uninspected-installation'))
                read.assert_not_called()
                self.assertEqual(report['platform'], platform)
                self.assertEqual(report['native_signature'], 'unknown')
                self.assertIsNone(report['bundle_integrity_verified'])
                self.assertIsNone(report['release_eligible'])
                self.assertIsNone(report['os_status'])
                self.assertEqual(report['publication_evidence'], 'absent')
                self.assertEqual(report['probe_prompt_attempts'], 0)

    def test_cli_reports_missing_installation_as_unknown(self):
        missing = Path(native_identity.__file__).resolve() / 'missing.app'
        result = subprocess.run(
            [sys.executable, '-B', native_identity.__file__, str(missing)],
            check=True, capture_output=True, text=True, timeout=15,
            stdin=subprocess.DEVNULL,
        )
        report = json.loads(result.stdout)
        self.assertEqual(result.stderr, '')
        self.assertEqual(report['native_signature'], 'unknown')
        self.assertIsNone(report['release_eligible'])
        self.assertEqual(report['probe_prompt_attempts'], 0)


if __name__ == '__main__':
    unittest.main()
