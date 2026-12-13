"""Exercise the installation evidence probe against packages built by macOS."""

import json
from pathlib import Path
import subprocess
import sys
import unittest
from unittest import mock

import native_install


@unittest.skipUnless(sys.platform == 'darwin', 'requires macOS native package tools')
class NativeInstallTests(unittest.TestCase):
    def test_self_test_reports_unsigned_and_isolated_changes(self):
        result = subprocess.run(
            [sys.executable, Path(native_install.__file__), '--self-test'],
            check=True, capture_output=True, text=True, timeout=60,
        )
        receipt = json.loads(result.stdout)
        self.assertEqual(receipt['scope'], 'macOS package evidence only')
        self.assertEqual(receipt['native_signature'], {'exit_code': 1, 'status': 'no signature'})
        baseline = receipt['baseline']
        self.assertEqual(baseline['product_id'], 'org.aleph.qa.native-install')
        self.assertEqual(baseline['version'], '1.0')
        self.assertEqual(baseline['component_versions'], {'org.aleph.qa.native-install.fixture': '1.0'})
        self.assertRegex(baseline['archive_sha256'], r'^[a-f0-9]{64}$')
        variants = receipt['variants']
        self.assertEqual(set(variants), {'tampered', 'changed-script', 'added-dependency'})
        for name, field in (
            ('tampered', 'payload_sha256'),
            ('changed-script', 'postinstall_sha256'),
            ('added-dependency', 'component_versions'),
        ):
            with self.subTest(name=name):
                evidence = variants[name]
                self.assertEqual(set(evidence), set(baseline))
                self.assertEqual(
                    {key for key in baseline if evidence[key] != baseline[key]},
                    {field, 'archive_sha256'},
                )
        self.assertEqual(variants['added-dependency']['component_versions'], {
            'org.aleph.qa.native-install.fixture': '1.0',
            'org.aleph.qa.native-install.dependency': '1.0',
        })

    def test_self_test_rejects_unchanged_archive_evidence(self):
        inspect_product = native_install.inspect_product

        def unchanged_archive(workspace, package):
            evidence = inspect_product(workspace, package)
            evidence['archive_sha256'] = '0' * 64
            return evidence

        with mock.patch.object(native_install, 'inspect_product', side_effect=unchanged_archive):
            with self.assertRaisesRegex(native_install.ProbeError, 'matches the original archive SHA-256'):
                native_install.run_self_test()


if __name__ == '__main__':
    unittest.main()
