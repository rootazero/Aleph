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

    def test_verify_group_uses_unique_output(self):
        script = self.instrument('function Install-Binaries', r"""
function python {
    if ($args -notcontains 'Full') { throw 'wrong group' }
    $global:LASTEXITCODE = 0
}
""")
        for relative, name in [('tests/worktree_isolation.rs', 'aleph-h-t5-baseline-'),
                               ('src/sandbox/worktree.rs', 'aleph-subagent-')]:
            path = self.source / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text('std::env::temp_dir().join(format!("' + name + '{}"))')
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
        source = root / 'fixture.py'
        source.write_text(f'data = {self.fixture()!r}\nbuild = {build!r}\n' + r'''
from types import SimpleNamespace
import nsh_desktop_ipc_smoke as desktop
import nsh_panel_gateway as panel
import shell_interaction as qa
from shell_interaction import milliseconds, policy

qa.build_evidence = lambda server: build
desktop.desktop_network_listeners = lambda pid: 0

async def call(method, params):
    pass

async def turn(rpc, model, root, origin, tier, reason, approve_fixture, attempt):
    with attempt.phase('request'):
        await rpc('chat.send', {})
    await rpc('chat.history', {})

async def capture(server, evidence, *, gateway_only, journal, startup_order):
    assert startup_order == panel.SHELL_ORIGINS[::-1]
    for i, origin in enumerate(startup_order):
        for group, reason in enumerate((None, 'ingress', 'global', 'agent'), 1):
            endpoint = journal.endpoint(group, origin, group * 2 + i)
            for tier in (('full',) if reason else (*panel.SHELL_TIERS, 'full', 'full', 'ask', 'ask')):
                model = SimpleNamespace(roundtrip_ns=5000000 if not reason else None)
                await panel.shell_policy_turn(call, model, (group, i), origin, tier, reason, journal=endpoint)
            desktop.desktop_network_listeners(0)
    evidence.update(data)
    with journal.phase('cleanup'):
        pass

qa.capture_policy = capture
panel._policy_turn = turn
''', encoding='utf-8')
        out = root / 'trial'
        result = matrix.measure(source, source, out, out, 'reverse', 'candidate', build)
        self.assertTrue(result['ok'], (result, (out / 'process.log').read_bytes()))
        self.assertGreater(result['qa_peak_bytes'], 0)
        self.assertEqual(len(result['turns']), 22)
        summary = matrix.summarize([dict(load='reverse', side='candidate', runs=[result], seconds=1)])
        stats = summary['reverse']['candidate']
        self.assertEqual(stats['cold']['response_ms']['n'], 8)
        self.assertEqual(stats['warm']['tool_ms'], dict(n=14, p50=5., p95=5.))
        first = (out / 'policy/policy.json').read_bytes()
        self.assertFalse(matrix.measure(source, source, out, out, 'reverse', 'candidate', build)['ok'])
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
                elif command[1] == 'test':
                    self.assertEqual(options['env']['TMP'], str(out / 'temp'))
                return subprocess.CompletedProcess(command, 7 if 'windows_input' in command else 0)

            execute.side_effect = fake
            self.assertEqual(verify.run('All', out, out / 'temp', None), 1)
            self.assertEqual(execute.call_count, 11)
            self.assertEqual((out / 'Input.exit').read_text(), '7')
            self.assertEqual((out / 'Full.exit').read_text(), '0')
            self.assertEqual((out / 'metadata.json').read_bytes(), b'{}')
