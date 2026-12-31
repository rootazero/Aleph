import hashlib
import json
import os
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

    def phase(self, phase, success=True, *, script=SCRIPT, build=False):
        args = ['pwsh', '-NoProfile', '-File', script, '-Phase', phase, '-Root', self.root]
        if phase == 'Prepare' and not build:
            args.extend(['-BinaryDir', self.source])
        env = dict(os.environ, CARGO_TARGET_DIR=str(self.source / 'other'))
        if build:
            env['CARGO_BUILD_TARGET'] = 'x86_64-pc-windows-msvc'
        result = subprocess.run(args, capture_output=True, timeout=30, env=env)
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

    def test_nested_prepare(self):
        self.phase('Prepare')
        outer = self.root
        original = (outer / '.qa-owner').read_bytes()
        self.root = outer / 'bin' / 'nested'
        self.phase('Prepare', False)
        self.assertFalse(self.root.exists())
        self.assertEqual((outer / '.qa-owner').read_bytes(), original)

    def test_nested_cleanup(self):
        self.phase('Prepare')
        nested = self.root / 'bin'
        marker = nested / '.qa-owner'
        marker.write_bytes(b'other run')
        self.phase('Cleanup', False)
        self.assertEqual(marker.read_bytes(), b'other run')
        self.assertEqual((nested / 'aleph.exe').read_bytes(), b'aleph')
        self.assertTrue((self.root / '.qa-owner').exists())

    def instrument(self, anchor, insertion):
        script = self.source / 'qa' / 'sandbox' / SCRIPT.name
        script.parent.mkdir(parents=True, exist_ok=True)
        text = SCRIPT.read_text(encoding='utf-8')
        self.assertEqual(text.count(anchor), 1)
        script.write_text(text.replace(anchor, insertion + '\n' + anchor), encoding='utf-8')
        self.root = self.source / 'target' / 'qa' / 'private'
        self.root.parent.mkdir(parents=True, exist_ok=True)
        return script

    def test_native_libtest_prefix_and_required_records(self):
        script = self.instrument('function Invoke-Native', r"""
function cargo {
    if ($args -contains 'windows_diagnostics') { Get-Content -LiteralPath (Join-Path $repo 'probes') }
    $global:LASTEXITCODE = 0
}
""")
        self.phase('Prepare', script=script)
        probes = self.source / 'probes'
        records = [{'phase': phase, 'stage': 'exit'}
                   for phase in ('empty', 'host', 'isolated', 'denied', 'abrupt')]
        records.extend({'phase': phase, 'stage': 'cleanup'} for phase in ('host', 'isolated'))
        lines = ['native ' + json.dumps(record) for record in records]
        prefix = 'test empty_output_keeps_status ... '
        probes.write_text(prefix + '\n'.join(lines), encoding='utf-8')
        with self.subTest(case='libtest prefix'):
            self.assertEqual(self.phase('Native', script=script)['probes'], records)
        for invalid in ('warning: ' + lines[0], prefix + lines[0] + ' trailing'):
            with self.subTest(invalid=invalid):
                probes.write_text('\n'.join([invalid, *lines[1:]]), encoding='utf-8')
                self.phase('Native', success=False, script=script)
        for index, record in enumerate(records):
            if record['stage'] == 'exit' and record['phase'] != 'empty':
                continue
            for count in (0, 2):
                with self.subTest(record=record, count=count):
                    changed = lines[:index] + [lines[index]] * count + lines[index + 1:]
                    probes.write_text('\n'.join(changed), encoding='utf-8')
                    self.phase('Native', success=False, script=script)

    def test_build_uses_explicit_target(self):
        script = self.instrument('function Install-Binaries', r"""
function cargo {
    $index = [array]::IndexOf($args, '--target-dir')
    $target = if ($index -lt 0) { $env:CARGO_TARGET_DIR } else { $args[$index + 1] }
    $index = [array]::IndexOf($args, '--target')
    $triple = if ($index -lt 0) { $env:CARGO_BUILD_TARGET } else { $args[$index + 1] }
    if ($index -ge 0) { [IO.File]::AppendAllText((Join-Path $repo 'targets'), "$triple`n") }
    $debug = [IO.Directory]::CreateDirectory((Join-Path $target $triple 'debug'))
    $names = if ($args -contains 'alephcore') { 'aleph-server' } else { 'aleph','aleph-sandbox-provider' }
    foreach ($name in $names) { [IO.File]::WriteAllText((Join-Path $debug.FullName "$name.exe"), $name) }
    $global:LASTEXITCODE = 0
}
""")
        stale = self.source / 'target' / 'debug'
        stale.mkdir()
        for name in ('aleph', 'aleph-server', 'aleph-sandbox-provider'):
            (stale / f'{name}.exe').write_bytes(b'stale')
        receipt = self.phase('Prepare', script=script, build=True)
        for key, name in [('server', 'aleph-server'), ('cli', 'aleph'), ('provider', 'aleph-sandbox-provider')]:
            self.assertEqual(receipt['sha256'][key], hashlib.sha256(name.encode()).hexdigest())
        self.assertEqual((self.source / 'targets').read_text().splitlines(), ['x86_64-pc-windows-msvc'] * 2)
        self.assertFalse((self.source / 'other').exists())

    def test_parent_replacement_after_check(self):
        self.assert_replacement_blocked('    $security =', '$parent.FullName')

    def test_root_replacement_after_check(self):
        self.assert_replacement_blocked('    foreach ($path in $bin,', '$Root')

    def assert_replacement_blocked(self, anchor, path):
        outside = self.source / 'untouched'
        outside.mkdir()
        script = self.instrument(anchor, f"""
    $victim = {path}
    [IO.File]::WriteAllText((Join-Path $repo 'attempt'), 'started')
    [IO.Directory]::Move($victim, "$victim-old")
    New-Item -ItemType Junction -Path $victim -Target (Join-Path $repo 'untouched') | Out-Null
""")
        self.phase('Prepare', False, script=script)
        (self.source / 'attempt').unlink()
        self.assertEqual(list(outside.iterdir()), [])
        self.assertFalse(self.root.parent.is_junction())
        self.assertFalse(self.root.is_junction())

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
