"""Exercise the installation evidence probe against packages built by macOS."""

from contextlib import redirect_stdout
import io
import json
from pathlib import Path
import plistlib
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock
import xml.etree.ElementTree as ET

import native_install


class FixedReleaseTests(unittest.TestCase):
    def test_guided_install_inventory_is_independent_and_never_executes_payload(self):
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(subprocess, 'run') as run:
            target = Path(folder) / 'aleph-release-info'
            digest = native_install.sha256(b'approved')
            self.assertEqual(native_install.fixed_inventory(target, digest), 'absent')
            target.write_bytes(b'wrong')
            self.assertEqual(native_install.fixed_inventory(target, digest), 'unknown')
            target.write_bytes(b'approved')
            self.assertEqual(native_install.fixed_inventory(target, digest), 'digest-match')
            self.assertEqual(native_install.fixed_inventory(target, ''), 'unknown')
            run.assert_not_called()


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

    def test_package_plan_rejects_distribution_target_and_dependency_script_drift(self):
        with tempfile.TemporaryDirectory() as tmp:
            workspace = Path(tmp)
            native_install.build_component(workspace, 'original', native_install.ORIGINAL_PAYLOAD)
            native_install.command(
                workspace, native_install.PKGBUILD, '--nopayload', '--identifier',
                native_install.DEPENDENCY_ID, '--version', native_install.VERSION,
                workspace / 'original' / native_install.DEPENDENCY,
            )
            package = native_install.build_product(workspace, 'product', {
                native_install.COMPONENT_ID: native_install.COMPONENT,
                native_install.DEPENDENCY_ID: native_install.DEPENDENCY,
            })
            native_install.command(workspace, native_install.PKGUTIL, '--expand', package, workspace / 'tree')
            tree = workspace / 'tree'
            cases = (
                (tree / 'Distribution', './pkg-ref[@version]', 'version', '7.0', 'component references'),
                (tree / native_install.COMPONENT / 'PackageInfo', '.', 'install-location', '/tmp', 'target'),
                (tree / native_install.DEPENDENCY / 'PackageInfo', '.', None, None, 'dependency scripts'),
            )
            for number, (path, selector, attribute, value, expected) in enumerate(cases):
                with self.subTest(expected=expected):
                    original = path.read_bytes()
                    document = ET.parse(path)
                    node = document.find(selector)
                    self.assertIsNotNone(node)
                    if attribute is None:
                        scripts = ET.SubElement(node, 'scripts')
                        ET.SubElement(scripts, 'postinstall', file='./postinstall')
                    else:
                        node.set(attribute, value)
                    document.write(path, encoding='utf-8', xml_declaration=True)
                    modified = workspace / f'modified-{number}.pkg'
                    native_install.command(workspace, native_install.PKGUTIL, '--flatten', tree, modified)
                    path.write_bytes(original)
                    with self.assertRaisesRegex(native_install.ProbeError, expected):
                        native_install.inspect_product(workspace, modified)


class NativeInstallReadbackTests(unittest.TestCase):
    def test_native_cli_observes_a_version_but_cannot_certify_an_install(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / 'receipt'
            with mock.patch.object(native_install, 'observe_version', return_value='version_matches'), \
                    redirect_stdout(io.StringIO()) as stdout:
                status = native_install.main([
                    '--native', '--binary', sys.executable, '--out', str(out),
                    '--package', 'org.example.fixture', '--version', '1.2',
                ])
            self.assertEqual(status, 2)
            receipt = json.loads((out / 'native-install.json').read_text())
            self.assertEqual(json.loads(stdout.getvalue()), receipt)
            self.assertEqual(receipt['acceptance'], 'unverifiable')
            self.assertIn(receipt['binary']['format'], {'mach-o', 'elf', 'pe'})
            self.assertRegex(receipt['binary']['sha256'], '^[0-9a-f]{64}$')
            self.assertFalse(receipt['binary']['executed'])
            self.assertEqual(receipt['observation'], 'version_matches')
            self.assertNotIn(sys.executable, json.dumps(receipt))

    def test_native_does_not_execute_or_copy_an_unrecognized_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            fake = root / 'PRIVATE_CANARY.sh'
            fake.write_text('#!/bin/sh\ntouch executed\n# PRIVATE_CANARY\n')
            fake.chmod(0o700)
            with redirect_stdout(io.StringIO()) as stdout:
                status = native_install.main([
                    '--native', '--binary', str(fake), '--out', str(root / 'receipt'),
                ])
            self.assertEqual(status, 2)
            self.assertFalse((root / 'executed').exists())
            self.assertNotIn('PRIVATE_CANARY', stdout.getvalue())
            receipt = json.loads(stdout.getvalue())
            self.assertEqual(receipt['binary'], {'status': 'unrecognized_executable', 'executed': False})
            self.assertEqual(receipt['observation'], 'target_not_supplied')

    def test_failed_or_malformed_queries_do_not_expose_output(self):
        canary = b'SECRET_CANARY\n'
        for code, data, expected in (
            (1, canary, 'query_failed'),
            (0, b'bad plist ' + canary, 'invalid_package_record'),
        ):
            with self.subTest(code=code), mock.patch.object(native_install.subprocess, 'run',
                    return_value=subprocess.CompletedProcess([], code, data, canary)) as run:
                result = native_install.observe_version('darwin', 'org.example.fixture', '1.2')
                self.assertEqual(result, expected)
                self.assertEqual(run.call_args.args[0], (
                    '/usr/sbin/pkgutil', '--volume', '/', '--pkg-info-plist', 'org.example.fixture',
                ))
                self.assertNotIn('SECRET_CANARY', result)

    def test_macos_package_record_matches_system_volume_identity_and_exact_version(self):
        for volume, package, version, expected in (
            ('/', 'org.example.fixture', '1.2', 'version_matches'),
            ('/', 'org.example.fixture', '1.3', 'version_mismatch'),
            ('/', 'org.example.other', '1.2', 'package_mismatch'),
            ('/Volumes/Other', 'org.example.fixture', '1.2', 'volume_mismatch'),
            ('', 'org.example.fixture', '1.2', 'invalid_package_record'),
            (None, 'org.example.fixture', '1.2', 'invalid_package_record'),
        ):
            record = {'pkgid': package, 'pkg-version': version}
            if volume is not None:
                record['volume'] = volume
            data = plistlib.dumps(record)
            with self.subTest(volume=volume, package=package, version=version), mock.patch.object(
                native_install, 'query_package', return_value=data,
            ):
                self.assertEqual(native_install.observe_version('darwin', 'org.example.fixture', '1.2'), expected)

    def test_debian_readback_requires_fully_installed_exact_package(self):
        for record, expected in (
            (b'install ok installed\tfixture\tamd64\t2:1.2-3\n', 'version_matches'),
            (b'hold ok installed\tfixture\tamd64\t2:1.2-3\n', 'version_matches'),
            (b'deinstall ok config-files\tfixture\tamd64\t2:1.2-3\n', 'package_not_installed'),
            (b'install ok installed\tsubstitute\tamd64\t2:1.2-3\n', 'package_mismatch'),
            (b'install ok installed\tfixture\tamd64\t2:1.2-4\n', 'version_mismatch'),
            (b'install ok installed\tfixture\tamd64\t2:1.2-3\nextra\n', 'invalid_package_record'),
        ):
            with self.subTest(expected=expected), mock.patch.object(
                native_install, 'query_package', return_value=record,
            ) as query:
                self.assertEqual(native_install.observe_version('linux', 'fixture:amd64', '2:1.2-3'), expected)
                self.assertEqual(query.call_args.args[0], '/usr/bin/dpkg-query')
                self.assertEqual(query.call_args.args[-2:], ('--', 'fixture:amd64'))

    def test_windows_success_requires_one_machine_msi_registration(self):
        package = '{01010101-0202-0303-0404-050505050505}'
        checks = (
            (['1.2'], 'version_matches'),
            (['1.3'], 'version_mismatch'),
            ([], 'package_not_installed'),
            (['1.2', '1.2'], 'ambiguous_package_record'),
            (['bad\nSECRET_CANARY'], 'invalid_package_record'),
        )
        for versions, expected in checks:
            with self.subTest(expected=expected), mock.patch.object(
                native_install, 'windows_msi_versions', return_value=versions,
            ):
                self.assertEqual(native_install.observe_version('win32', package, '1.2'), expected)

    def test_windows_queries_only_the_exact_machine_msi_key_in_both_views(self):
        key = mock.MagicMock()
        winreg = SimpleNamespace(
            HKEY_LOCAL_MACHINE=1, KEY_READ=2, KEY_WOW64_32KEY=4, KEY_WOW64_64KEY=8,
            REG_DWORD=9, REG_SZ=10,
            OpenKey=mock.Mock(side_effect=[FileNotFoundError, key]),
            QueryValueEx=mock.Mock(side_effect=[(1, 9), ('1.2', 10)]),
        )
        package = '{01010101-0202-0303-0404-050505050505}'
        with mock.patch.dict(sys.modules, {'winreg': winreg}):
            self.assertEqual(native_install.observe_version('win32', package, '1.2'), 'version_matches')
        path = r'SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall' + '\\' + package
        self.assertEqual(winreg.OpenKey.call_args_list, [mock.call(1, path, 0, 6), mock.call(1, path, 0, 10)])
        self.assertEqual(winreg.QueryValueEx.call_args_list, [
            mock.call(key, 'WindowsInstaller'), mock.call(key, 'DisplayVersion'),
        ])

    def test_wrong_target_is_rejected_before_any_package_query(self):
        for platform, package in (
            ('darwin', '--help'), ('linux', 'fixture*'), ('win32', 'Not An MSI Product Code'),
        ):
            with self.subTest(platform=platform), mock.patch.object(native_install, 'query_package') as query, \
                    mock.patch.object(native_install, 'windows_msi_versions') as registry:
                self.assertEqual(native_install.observe_version(platform, package, '1.2'), 'invalid_target')
                query.assert_not_called()
                registry.assert_not_called()


if __name__ == '__main__':
    unittest.main()
