import hashlib
import json
import os
import shutil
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

    def phase(self, phase, success=True, *, script=SCRIPT, build=False, extra=()):
        args = ['pwsh', '-NoProfile', '-File', script, '-Phase', phase, '-Root', self.root, *extra]
        if phase == 'Prepare' and not build:
            args.extend(['-BinaryDir', self.source])
        env = dict(os.environ, CARGO_TARGET_DIR=str(self.source / 'other'))
        if build:
            env['CARGO_BUILD_TARGET'] = 'x86_64-pc-windows-msvc'
        result = subprocess.run(args, capture_output=True, timeout=30, env=env)
        self.assertEqual(result.returncode == 0, success, result)
        self.assertEqual(self.outside_marker.read_bytes(), b'unchanged')
        self.assertNotIn(str(self.source).encode(), result.stdout + result.stderr)
        data = json.loads(result.stdout)
        self.assertEqual(data['phase'], phase)
        self.assertIs(data['ok'], success)
        return data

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

    def test_community_verifies_installation_and_receipt_before_admission(self):
        script = self.instrument('function Install-Binaries', r"""
function rustc { [IO.File]::WriteAllText($peer, 'peer'); $global:LASTEXITCODE = 0 }
function cl.exe { rustc }
function dumpbin.exe { 'kernel32.dll'; $global:LASTEXITCODE = 0 }
function python {
    [void][IO.Directory]::CreateDirectory($peerWork)
    $data = @{runs=@(1,2,3,4); peer=$result.sha256}
    foreach ($key in 'server','cli','provider') {
        $data[$key] = (Get-FileHash -LiteralPath $installation[$key]).Hash.ToLowerInvariant()
    }
    if ($env:QA_MISMATCH) { $data[$env:QA_MISMATCH] = '0' * 64 }
    [IO.File]::WriteAllText($summary, ($data | ConvertTo-Json))
    $global:LASTEXITCODE = 0
}
""")
        self.phase('Prepare', script=script)
        archive = self.root
        self.root = archive.with_name('work')
        self.phase('Prepare', script=script)
        work, self.root = self.root, archive
        extra = ['-WorkRoot', work]
        for binary in ('aleph-server.exe', 'aleph.exe', 'aleph-sandbox-provider.exe'):
            with self.subTest(binary=binary):
                path = next(work.rglob(binary))
                original = path.read_bytes()
                path.write_bytes(b'mismatch')
                try:
                    self.phase('Community', False, script=script, extra=extra)
                    self.assertFalse(list(archive.glob('community-*')))
                finally:
                    path.write_bytes(original)
        from unittest.mock import patch
        for key in ('', 'server', 'cli', 'provider', 'peer'):
            with self.subTest(key=key), patch.dict(os.environ, QA_MISMATCH=key):
                result = self.phase('Community', not key, script=script, extra=extra)
                self.assertEqual([p['admission'] for p in result['peers']],
                                 ['invalid_receipt' if key else 'accepted'] * 2)

    def test_policy_claim_and_installation_digest(self):
        script = self.instrument('function Install-Binaries', r"""
function python {
    if ($args -notcontains 'Policy') { throw 'wrong phase' }
    $global:LASTEXITCODE = 0
}
""")
        hashes = self.phase('Prepare', script=script)['sha256']
        archive = self.root
        self.root = archive.with_name('work')
        self.phase('Prepare', script=script)
        work, self.root = self.root, archive
        cli = work / 'bin/aleph.exe'
        cli.write_bytes(b'mismatch')
        extra = ['-WorkRoot', work]
        self.phase('Policy', False, script=script, extra=extra)
        cli.write_bytes(b'aleph')
        run = self.phase('Policy', script=script, extra=extra)['run']
        self.assertEqual(json.loads((archive / run / 'installation.json').read_bytes()), hashes)
        self.assertTrue((work / run).is_dir())
        self.phase('Policy', False, script=script, extra=extra)

    def write_verification_fixtures(self):
        for relative, name in [('tests/worktree_isolation.rs', 'aleph-h-t5-baseline-'),
                               ('src/sandbox/worktree.rs', 'aleph-subagent-')]:
            path = self.source / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text('std::env::temp_dir().join(format!("' + name + '{}"))')

    def test_python_verification_private_temp(self):
        script = self.instrument("    if ($Phase -eq 'Prepare') {", r"""
    New-PrivateRoot
    function python {
        $index = [array]::IndexOf($args, '--python-temp')
        if ($index -lt 0) { throw 'missing python temp' }
        $dir = [IO.DirectoryInfo]::new($args[$index + 1])
        Assert-PrivateEntry $dir
        if (!([IO.FileSystemAclExtensions]::GetAccessControl($dir)).AreAccessRulesProtected) { throw 'inheritance' }
        try {
            [IO.Directory]::Move($dir.FullName, $dir.FullName + '-moved')
            throw 'unlocked'
        } catch [IO.IOException] {}
        [IO.File]::WriteAllText((Join-Path $repo 'observed'), $dir.FullName)
        $global:LASTEXITCODE = [int]($VerifyGroup -eq 'All')
    }
""")
        self.write_verification_fixtures()
        for group in ('Python', 'All'):
            self.root = self.root.with_name(group + '-' + 'x' * 32)
            self.phase('Verify', group == 'Python', script=script, extra=['-VerifyGroup', group])
            directory = Path((self.source / 'observed').read_text())
            self.assertEqual(directory.parent, self.root.parent)
            self.assertLessEqual(len(directory.name), 12)
            self.assertFalse(directory.exists())
            (self.source / 'observed').unlink()

    def test_verify_group_uses_unique_output(self):
        script = self.instrument('function Install-Binaries', r"""
function python {
    if ($args -notcontains 'Full') { throw 'wrong group' }
    $global:LASTEXITCODE = 0
}
""")
        self.write_verification_fixtures()
        self.phase('Prepare', script=script)
        runs = [self.phase('Verify', script=script, extra=['-VerifyGroup', 'Full'])['run'] for _ in range(2)]
        self.assertNotEqual(*runs)
        for name in runs:
            self.assertEqual((self.root / name / 'phase.exit').read_text(), '0')
        (self.source / 'tests/worktree_isolation.rs').write_text('other_location')
        self.phase('Verify', False, script=script, extra=['-VerifyGroup', 'Full'])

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
        self.assert_replacement_blocked('    $security = New-PrivateSecurity', '$parent.FullName')

    def test_root_replacement_after_check(self):
        self.assert_replacement_blocked("    foreach ($path in $bin, (Join-Path $bin 'aleph-providers'), $sandbox, $folder)", '$Root')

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


class MatrixTests(unittest.TestCase):
    def fixture(self):
        origins = ('desktop_ipc', 'gateway_panel')

        def row(origin, tier, reason, approve=False):
            allowed = not reason and (approve or tier in ('auto', 'full'))
            return dict(origin=origin, tier=tier, denied_by=reason, effects=int(allowed),
                        prompts=int(tier == 'ask'), tool_sent=reason != 'live')

        return dict(status='complete', scope='dual_transport', desktop_tcp_samples=[0] * 8,
                    denied_effects=0, effects=4, prompts=2, desktop_network_listeners=0,
                    turns=[row(o, t, r) for o in origins for r in (None, 'global', 'agent', 'ingress')
                           for t in (('full',) if r else ('plan', 'ask', 'auto', 'full'))],
                    unbound_refusals={o: ['github_login', 'install', 'unlock', 'unpublished_terminal'] for o in origins},
                    live_changes={o: [row(o, 'full', r) for r in ('live', None)] for o in origins},
                    approval_checks={o: [row(o, 'ask', r, True) for r in (None, 'restored')] for o in origins})

    def test_matrix_uses_equal_private_short_temp_paths(self):
        from unittest.mock import patch
        import windows_matrix as matrix

        paths = []

        def observe(command, *, env, **options):
            self.assertEqual(env['TEMP'], env['TMP'])
            self.assertEqual(env['TEMP'], env['TMPDIR'])
            directory = Path(env['TEMP'])
            self.assertTrue(directory.is_dir())
            paths.append(directory)
            raise OSError('controlled launch failure')

        with tempfile.TemporaryDirectory() as directory, patch.object(matrix.subprocess, 'run', observe):
            root = Path(directory)
            work = root / ('policy-' + 'a' * 32)
            work.mkdir()
            out = root / 'evidence'
            out.mkdir()
            (out / 'installation.json').write_text(json.dumps(dict(server='s', provider='p', manifest='m')))
            schedule = [('first', side, 1) for side in ('baseline', 'candidate')]
            with patch.object(matrix, 'schedule', return_value=schedule):
                self.assertEqual(matrix.matrix('Compare', out, work, Path(__file__)), 1)
            for index, (_, side, _) in enumerate(schedule, 1):
                name = f'{index:02}-first-{side}-1'
                self.assertEqual(paths[index - 1].parent, root)
                self.assertFalse(paths[index - 1].exists())
                self.assertTrue((out / name / 'process.log').exists())
            self.assertNotEqual(*paths)
            self.assertEqual(len(str(paths[0])), len(str(paths[1])))
            old_suffix = len(str((work / name).relative_to(root))) + 1
            new_suffix = len(paths[1].name) + 1
            self.assertLessEqual(270 - old_suffix + new_suffix, 219)

    def test_matrix_is_not_a_retry_sum(self):
        from windows_matrix import check_matrix
        turns, samples, denied_effects = check_matrix(self.fixture())
        self.assertEqual(len(turns), 14)
        self.assertEqual(samples, [0] * 8)
        self.assertEqual(denied_effects, 0)
        for change in [lambda d: d['turns'].pop(), lambda d: d['turns'].__setitem__(0, d['turns'][1]),
                       lambda d: d['desktop_tcp_samples'].pop(), lambda d: d['turns'][0].update(effects=1),
                       lambda d: d['approval_checks']['desktop_ipc'][1].update(effects=1),
                       lambda d: d['live_changes']['gateway_panel'][0].update(tool_sent=True),
                       lambda d: d['unbound_refusals'].clear(), lambda d: d.update(cleanup=[dict(state='failed')])]:
            data = self.fixture()
            change(data)
            with self.assertRaises(ValueError):
                check_matrix(data)

    def test_compare_keeps_reverse_separate(self):
        from windows_matrix import schedule
        batches = list(schedule('Compare'))
        self.assertEqual([side for load, side, width in batches if load == 'normal'], ['baseline', 'candidate'] * 5)
        self.assertEqual([side for load, side, width in batches if width == 2], ['baseline', 'candidate'])
        self.assertEqual(batches[-1], ('reverse', 'candidate', 1))
        self.assertEqual(list(schedule('Policy')), [('first', 'candidate', 1)])

    def test_verify_groups_preserve_exit_and_counts(self):
        from windows_verify import COMMANDS, counts
        self.assertEqual(len(COMMANDS), 11)
        self.assertEqual(COMMANDS['Full'], 'cargo test --locked --offline -j 4 --no-fail-fast')
        self.assertEqual(counts('Ran 11 tests in 2.3s\nFAILED (failures=1, errors=2, skipped=3)'),
                         [dict(samples=11, failed=3, skipped=3)])
        self.assertEqual(counts('test result: ok. 3 passed; 0 failed; 2 ignored; 0 measured; 25 filtered out'),
                         [dict(samples=5, failed=0, skipped=2)])

    @unittest.skipUnless(sys.platform == 'win32', 'requires Windows process counters')
    def test_observe_fresh_process_and_check_both_receipts(self):
        import windows_matrix as matrix
        QA.mkdir(parents=True, exist_ok=True)
        fixture = tempfile.TemporaryDirectory(dir=QA)
        self.addCleanup(fixture.cleanup)
        root = Path(fixture.name)
        build = dict.fromkeys(('server_sha256', 'provider_sha256', 'provider_manifest_sha256'), 'a' * 64)
        qa = root / 'qa'
        for name in ('nsh_panel_gateway.py', 'nsh_desktop_ipc_smoke.py', 'memory/graph_provider_lifecycle.py',
                     'channels/webhook_provider_lifecycle.py', 'sandbox/shell_interaction.py',
                     'sandbox/gateway_shell_interaction.py', 'sandbox/gateway_execution.py',
                     'sandbox/gateway_startup.py', 'sandbox/interaction_fixture.py', 'sandbox/policy_evidence.py',
                     'sandbox/release_lifecycle.py', 'sandbox/shell_security_native.py'):
            (qa / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(SCRIPT.parents[1] / name, qa / name)
        source = qa / 'sandbox/fixture.py'
        shutil.copyfile(SCRIPT.with_name('test_shell_interaction.py'), qa / 'sandbox/test_shell_interaction.py')
        source.write_text(f'build = {build!r}\n' + r'''
import nsh_desktop_ipc_smoke as desktop
import nsh_panel_gateway as panel
import shell_interaction as qa
from shell_interaction import milliseconds
from test_shell_interaction import policy_peers

qa.build_evidence = lambda server: build
desktop.desktop_network_listeners = lambda pid: 0

def policy(args):
    assert args.startup_order == panel.SHELL_ORIGINS[::-1]
    with policy_peers():
        return qa.policy(args)
''', encoding='utf-8')
        out = root / 'trial'
        result = matrix.measure(source, source, out, QA, 'reverse', 'candidate', build)
        self.assertTrue(result['ok'], (result, (out / 'process.log').read_bytes()))
        self.assertGreater(result['qa_peak_bytes'], 0)
        self.assertEqual(len(result['turns']), 22)
        summary = matrix.summarize([dict(load='reverse', side='candidate', runs=[result], seconds=1)])
        stats = summary['reverse']['candidate']
        self.assertEqual(stats['cold']['response_ms']['n'], 8)
        # Two live denials never dispatch a tool.
        self.assertEqual(stats['warm']['tool_ms'], dict(n=12, p50=5., p95=5.))
        first = (out / 'policy/policy.json').read_bytes()
        self.assertFalse(matrix.measure(source, source, out, QA, 'reverse', 'candidate', build)['ok'])
        self.assertEqual(first, (out / 'policy/policy.json').read_bytes())

    def test_failed_verify_command_does_not_skip_independent_groups(self):
        from unittest.mock import patch
        import windows_verify as verify
        QA.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=QA) as folder, patch.object(verify.subprocess, 'run') as execute:
            out = Path(folder)
            execute.return_value.returncode = 0

            def fake(command, **options):
                if command[1] == 'metadata':
                    options['stdout'].write(b'{}')
                elif command[0] == 'python' and 'unittest' in command:
                    for key in ('TMPDIR', 'TMP', 'TEMP'):
                        self.assertEqual(options['env'][key], str(out / 'python'))
                elif command[1] == 'test':
                    self.assertEqual(options['env']['TMP'], str(out / 'temp'))
                return subprocess.CompletedProcess(command, 7 if 'windows_input' in command else 0)

            execute.side_effect = fake
            status = verify.run('All', out, out / 'temp', None, python_temp=out / 'python')
            self.assertEqual(status, 1)
            self.assertEqual(execute.call_count, 11)
            self.assertEqual((out / 'Input.exit').read_text(), '7')
            self.assertEqual((out / 'Full.exit').read_text(), '0')
            self.assertEqual((out / 'metadata.json').read_bytes(), b'{}')

    @unittest.skipUnless(sys.platform == 'win32', 'requires Windows process counters')
    def test_observe_uses_selected_qa_helpers_without_roundtrip(self):
        import windows_matrix as matrix
        QA.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=QA) as folder:
            for version in ('baseline', 'candidate'):
                root = Path(folder) / version
                sandbox = root / 'qa/sandbox'
                sandbox.mkdir(parents=True)
                source = sandbox / 'shell_interaction.py'
                marker = f'VERSION = {version!r}\n'
                helpers = {
                    'nsh_panel_gateway': (sandbox.parent / 'nsh_panel_gateway.py', '''
async def shell_policy_turn(call, model, root, origin, tier, reason):
    await call('chat.send', {})
    await call('chat.history', {})
'''),
                    'nsh_desktop_ipc_smoke': (sandbox.parent / 'nsh_desktop_ipc_smoke.py',
                                              'def desktop_network_listeners(pid): return 0\n'),
                    'gateway_shell_interaction': (sandbox / 'gateway_shell_interaction.py', ''),
                }
                for path, text in helpers.values():
                    path.write_text(marker + text, encoding='utf-8')
                source.write_text(marker + '''
import asyncio
import nsh_panel_gateway as panel
import nsh_desktop_ipc_smoke as desktop
import gateway_shell_interaction as gateway

def milliseconds(start, end): return (end - start) / 1e6
async def call(method, params): pass

def policy(args):
    assert VERSION == panel.VERSION == desktop.VERSION == gateway.VERSION
    for i in range(22):
        asyncio.run(panel.shell_policy_turn(call, object(), i % 8, 'desktop_ipc', 'full', None))
    for i in range(8):
        desktop.desktop_network_listeners(i)
    return 0
''', encoding='utf-8')
                process = subprocess.run([sys.executable, '-B', matrix.__file__, 'Observe', root, source,
                                          '--source', source, '--load', 'normal'], capture_output=True, timeout=30)
                self.assertEqual(process.returncode, 0, process.stderr)
                metrics = json.loads((root / 'metrics.json').read_bytes())
                self.assertEqual(len(metrics['turns']), 22)
                self.assertEqual(len(metrics['listener_ms']), 8)
                self.assertFalse(any('tool_ms' in row for row in metrics['turns']))
                self.assertEqual(metrics['helper_sha256'], {name: hashlib.sha256(path.read_bytes()).hexdigest()
                                                            for name, (path, _) in helpers.items()})

    def test_full_generates_required_metadata_and_blocks_on_failure(self):
        from unittest.mock import patch
        import windows_verify as verify
        QA.mkdir(parents=True, exist_ok=True)
        for code in (0, 7):
            with tempfile.TemporaryDirectory(dir=QA) as folder, patch.object(verify.subprocess, 'run') as execute:
                out = Path(folder)
                payload = b'{"packages":[],"resolve":{"nodes":[]}}'

                def fake(command, **options):
                    if command[1] == 'metadata':
                        options['stdout'].write(payload)
                        return subprocess.CompletedProcess(command, code)
                    path = Path(options['env']['ALEPH_TASK9_METADATA_JSON'])
                    self.assertEqual(path, out / 'metadata.json')
                    self.assertTrue(path.is_file())
                    self.assertEqual(path.read_bytes(), payload)
                    return subprocess.CompletedProcess(command, 0)

                execute.side_effect = fake
                self.assertEqual(verify.run('Full', out, out / 'temp', None), int(bool(code)))
                self.assertEqual(execute.call_count, 1 if code else 2)
                self.assertEqual((out / 'Metadata.exit').read_text(), str(code))
                self.assertEqual(json.loads((out / 'verify.json').read_bytes())['Full']['exit'], None if code else 0)
