import asyncio
import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from types import SimpleNamespace
from unittest.mock import patch

import baseline


class BaselineTests(unittest.IsolatedAsyncioTestCase):
    def test_machine_identity_hashes_the_platform_uuid(self):
        uuid = '12345678-1234-5678-1234-123456789ABC'
        with patch.object(baseline.sys, 'platform', 'darwin'), \
                patch.object(baseline, 'run', side_effect=['Mac15,10', f'"IOPlatformUUID" = "{uuid}"'] * 2):
            identity = baseline.machine_identity()
            self.assertEqual(identity, baseline.machine_identity())
            self.assertEqual(identity['hardware_model'], 'Mac15,10')
            self.assertRegex(identity['machine_id'], r'^[a-f0-9]{64}$')
            self.assertNotIn(uuid, json.dumps(identity))

    def test_runs_installs_subagents_from_the_selected_cargo_target(self):
        with tempfile.TemporaryDirectory() as root:
            source = Path(root)
            target = source / 'custom-target'
            debug = target / 'debug'
            (debug / 'aleph-providers/sandbox').mkdir(parents=True)
            for exe in ('aleph-server', 'aleph-terminal-provider', 'aleph-browser-provider', 'aleph-subagents-provider'):
                (debug / exe).write_bytes(exe.encode())
            metadata = json.dumps({'target_directory': str(target), 'packages': [
                {'name': 'aleph-terminal-provider', 'version': '1.0.0'}]})
            with patch.object(baseline, 'machine_identity', return_value={}), \
                    patch.object(baseline, 'run', return_value=metadata), \
                    patch.object(baseline.subprocess, 'run') as command:
                binary, _ = baseline.build(source, source, {}, with_subagents=True)
            self.assertTrue(any('aleph-subagents-provider' in call.args[0] and call.kwargs['cwd'] == source
                                for call in command.call_args_list))
            providers = binary.parent / 'aleph-providers/subagents'
            revision = (providers / 'default-revision').read_text().strip()
            release = providers / revision
            worker = (release / 'aleph-subagents-provider').read_bytes()
            self.assertEqual(worker, b'aleph-subagents-provider')
            manifest = json.loads((release / 'manifest.json').read_text())
            self.assertEqual(manifest['revision'], revision)
            self.assertEqual(manifest['sha256'], hashlib.sha256(worker).hexdigest())

    def test_stage_uses_archive_installer_and_protocol(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            source, out = root / 'archive', root / 'stage'
            out.mkdir()
            protocol = source / 'crates/aleph-browser-provider-ipc/src/lib.rs'
            protocol.parent.mkdir(parents=True)
            protocol.write_text('pub const PROTOCOL_VERSION: u16 = 4567;\n')
            (source / 'scripts').mkdir()
            (source / 'scripts/install.sh').write_text('stage_provider() { test "$6" = 4567 || exit 1; }\nselect_provider() { :; }\n')
            args = SimpleNamespace(server=protocol, provider=protocol, require_epochs=False)
            self.assertTrue(baseline.browser.stage(out, args, source=source).is_file())

    def test_archive_builds_isolate_path_dependencies_and_restore_the_callers_target(self):
        with tempfile.TemporaryDirectory() as root, patch.dict(baseline.os.environ, CARGO_TARGET_DIR=root):
            targets = []
            for revision in ('a' * 40, 'b' * 40):
                with self.assertRaisesRegex(RuntimeError, 'build failed'), baseline.archive_target(revision):
                    target = Path(baseline.os.environ['CARGO_TARGET_DIR'])
                    self.assertTrue(target.is_relative_to(Path(root).resolve()))
                    targets.append(target)
                    raise RuntimeError('build failed')
                self.assertEqual(baseline.os.environ['CARGO_TARGET_DIR'], root)
            self.assertNotEqual(*targets)

    def test_default_browser_provider_survives_benchmark_archive_cleanup(self):
        def run(*args, cwd=None):
            if args[:2] != ('cargo', 'metadata'):
                return 'c' * 40
            target = cwd / 'target'
            debug = target / 'debug'
            (debug / 'aleph-providers/sandbox').mkdir(parents=True)
            for exe in ('aleph-server', 'aleph-terminal-provider', 'aleph-browser-provider'):
                (debug / exe).write_bytes(exe.encode())
                (debug / exe).chmod(0o755)
            return json.dumps({'target_directory': str(target), 'packages': [
                {'name': 'aleph-terminal-provider', 'version': '1.0.0'}]})

        with tempfile.TemporaryDirectory() as root, patch.object(baseline, 'ROOT', Path(root)), \
                patch.object(baseline, 'machine_identity', return_value={}), \
                patch.object(baseline, 'run', side_effect=run), patch.object(baseline.subprocess, 'run'), \
                patch.object(baseline.subprocess, 'Popen') as archive, patch.object(baseline, 'project'), \
                patch.object(baseline, 'first_frame'), patch.object(baseline, 'render'), \
                patch.object(baseline, 'production', return_value={}):
            archives = Path(root) / '.superpowers/worktree-baselines'
            archives.mkdir(parents=True)
            archive.return_value.__enter__.return_value.wait.return_value = 0
            binary, provider = baseline.benchmark('c' * 40, 30, 'chrome', Path(root), {})
            self.assertFalse(list(archives.iterdir()))
            self.assertEqual(provider.read_bytes(), b'aleph-browser-provider')
            self.assertEqual(provider.parent, binary.parent)
            self.assertTrue(provider.stat().st_mode & 0o100)

    async def test_parallel_project_checks_stay_out_of_timings(self):
        overlap = asyncio.Barrier(2)
        parallel_calls = []
        closed = []

        def client(name):
            opened = 0

            async def call(method, params):
                nonlocal opened
                if method == 'projects.create':
                    return {'project': {'id': name}}
                if method == 'projects.bind_workspace':
                    return {}
                if method == 'pty.spawn':
                    opened += 1
                    return {'session_id': f'{name}-{opened}'}
                if method == 'pty.close':
                    closed.append(params['session_id'])
                    return {}
                if opened == 2:
                    parallel_calls.append(method)
                    await overlap.wait()
                if method == 'projects.room_session':
                    self.assertEqual(params['id'], name)
                    return {'session_key': f'room-{name}'}
                self.assertEqual(method, 'pty.attach')
                self.assertEqual(params['session_id'], f'{name}-{opened}')
                return {'scrollback_len': 0}

            return call

        report = {}
        with tempfile.TemporaryDirectory() as root, patch.object(baseline.dual, 'elapsed', return_value=1.0):
            path = Path(root) / 'project'
            path.mkdir()
            async with asyncio.timeout(3):
                await baseline.check_projects(client('desktop'), client('gateway'), path, 2, report)
        self.assertTrue(report['parallel_projects'])
        self.assertEqual(parallel_calls, ['projects.room_session'] * 2 + ['pty.attach'] * 2)
        self.assertCountEqual(closed, ['desktop-1', 'gateway-1', 'desktop-2', 'gateway-2'])
        for name in ('desktop', 'gateway'):
            for metric in ('project_reopen', 'pty_attach'):
                self.assertEqual(len(report[name][metric]['warm_ms']), 2)

    def test_added_lines_include_modified_files_without_comments_or_tests(self):
        with tempfile.TemporaryDirectory() as root, patch.object(baseline.measure, 'ROOT', Path(root)):
            def git(*args):
                return baseline.run('git', *args, cwd=root)

            def commit():
                git('add', '.')
                git('-c', 'user.name=QA', '-c', 'user.email=qa@example.invalid', 'commit', '-qm', 'fixture')
                return git('rev-parse', 'HEAD')

            git('init', '-q')
            source = Path(root) / 'src/projects/mod.rs'
            source.parent.mkdir(parents=True)
            source.write_text('fn old() {}\nfn kept() {}\n')
            panel = Path(root) / 'panel.ts'
            panel.write_text('const kept = 1;\n')
            base = commit()
            source.write_text('fn changed() {}\nfn kept() {}\n\n// comment\nmod added;\n#[cfg(test)]\nmod tests {}\n')
            (source.parent / 'added.rs').write_text('/* comment */\nfn added() {}\n#[test]\nfn check() {}\n')
            panel.write_text('const kept = 1;\n// comment\nconst a = 1; // trailing\n')
            (Path(root) / 'added.test.ts').write_text('test()\n')
            with patch.object(baseline, 'BASE', base), \
                    patch.object(baseline, 'MIGRATION_FILES', {'src/projects/added.rs', 'panel.ts'}):
                self.assertEqual(baseline.production(base)['added_lines'], 0)
                migration = commit()
                counts = baseline.production(migration)
                before = baseline.production(base, comparison=migration)
                for name in ('script.py', 'App.swift', 'style.css', 'unrelated.rs'):
                    (Path(root) / name).write_text('unrelated change\n')
                later = commit()
                self.assertEqual(baseline.production(later), counts)
                self.assertEqual(baseline.production(base, comparison=later), before)
        self.assertEqual(counts['added_lines_by_file'], {
            'src/projects/mod.rs': 2, 'src/projects/added.rs': 1, 'panel.ts': 1,
        })
        self.assertEqual(counts['added_lines'], 4)
        self.assertEqual(counts['new_files'], 1)
        self.assertEqual(counts['original_modules'], 3)
        self.assertEqual(counts['all_measured_files'], 6)


if __name__ == '__main__':
    unittest.main()
