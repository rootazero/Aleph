import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).with_name('windows_diagnostics.ps1').resolve()
QA = SCRIPT.parents[2] / 'target' / 'qa'


@unittest.skipUnless(sys.platform == 'win32', 'requires Windows ACLs')
class WindowsDiagnosticsTests(unittest.TestCase):
    def setUp(self):
        QA.mkdir(parents=True, exist_ok=True)
        fixture = tempfile.TemporaryDirectory(dir=QA)
        self.addCleanup(fixture.cleanup)
        self.source = Path(fixture.name)
        self.root = self.source / 'private'
        self.outside_marker = self.source / 'outside'
        self.outside_marker.write_bytes(b'unchanged')
        for name in ('aleph', 'aleph-server', 'aleph-sandbox-provider'):
            (self.source / f'{name}.exe').write_bytes(name.encode())

    def phase(self, phase, success=True):
        args = ['pwsh', '-NoProfile', '-File', SCRIPT, '-Phase', phase, '-Root', self.root]
        if phase == 'Prepare':
            args.extend(['-BinaryDir', self.source])
        result = subprocess.run(args, capture_output=True, timeout=30)
        self.assertEqual(result.returncode == 0, success, result)
        self.assertEqual(self.outside_marker.read_bytes(), b'unchanged')
        self.assertNotIn(str(self.source).encode(), result.stdout + result.stderr)
        if success:
            return json.loads(result.stdout)

    def test_private_install_and_cleanup(self):
        receipt = self.phase('Prepare')
        installs = self.root / 'bin'
        provider = installs / 'aleph-providers' / 'sandbox'
        digest = hashlib.sha256(b'aleph-sandbox-provider').hexdigest()
        revision = (provider / 'default-revision').read_text().strip()
        self.assertEqual(revision, 'dev-' + digest)
        folder = provider / revision
        manifest = json.loads((folder / 'manifest.json').read_bytes())
        self.assertEqual(manifest['revision'], revision)
        self.assertEqual(manifest['platform'], 'windows-x86_64')
        self.assertEqual(manifest["protocol"], 5)
        self.assertEqual(manifest["sha256"], digest)
        for key, path in [('server', installs / 'aleph-server.exe'), ('cli', installs / 'aleph.exe'),
                          ('provider', folder / 'aleph-sandbox-provider.exe'), ('manifest', folder / 'manifest.json')]:
            self.assertEqual(receipt['sha256'][key], hashlib.sha256(path.read_bytes()).hexdigest())
        outside_marker = self.outside_marker
        self.phase('Cleanup')
        self.assertFalse(self.root.exists())
        self.assertTrue(outside_marker.exists())

    def test_duplicate_and_mismatched_marker(self):
        self.phase('Prepare')
        marker = self.root / '.qa-owner'
        original = marker.read_bytes()
        self.phase('Prepare', False)
        self.assertEqual(marker.read_bytes(), original)
        marker.write_bytes(b'wrong')
        self.phase('Cleanup', False)
        self.assertTrue((self.root / 'bin' / 'aleph.exe').exists())

    def test_non_owner_writable(self):
        self.phase('Prepare')
        subprocess.run(['icacls', self.root / 'bin', '/grant', '*S-1-1-0:(M)'], check=True, capture_output=True)
        self.phase('Cleanup', False)
        self.assertTrue((self.root / '.qa-owner').exists())

    def test_missing_binary_leaves_owned_root_for_cleanup(self):
        (self.source / 'aleph.exe').unlink()
        self.phase('Prepare', False)
        self.phase('Cleanup')
        self.assertFalse(self.root.exists())

    def test_junction_before_first_write(self):
        link = self.source / 'link'
        subprocess.run(['cmd', '/d', '/c', 'mklink', '/J', link, self.source], check=True, capture_output=True)
        try:
            self.root = link / 'private'
            self.phase('Prepare', False)
            self.assertFalse((self.source / 'private').exists())
        finally:
            link.rmdir()

    def test_junction(self):
        self.phase('Prepare')
        link = self.root / 'link'
        subprocess.run(['cmd', '/d', '/c', 'mklink', '/J', link, self.source], check=True, capture_output=True)
        try:
            self.phase('Cleanup', False)
            self.assertTrue((self.root / '.qa-owner').exists())
        finally:
            link.rmdir()
