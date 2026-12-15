"""Offline checks for the Windows appearance replay and its evidence format."""
import argparse
import json
import sys
import tempfile
import unittest
from unittest.mock import patch
from pathlib import Path

import appearance


class AppearanceTests(unittest.TestCase):
    def test_appearance_isolation_and_restart(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            desktop = appearance.profile(root / 'desktop')
            web = appearance.profile(root / 'web')
            for key in ('ALEPH_HOME', 'APPDATA', 'LOCALAPPDATA', 'USERPROFILE', 'HOME'):
                self.assertNotEqual(web[key], desktop[key])
                self.assertTrue(Path(desktop[key]).is_relative_to(root / 'desktop'))
            with self.assertRaises(FileExistsError):
                appearance.profile(root / 'desktop')
        saved = {'scheme': 'dark', 'translucency': 'solid'}
        windows = [{'window': 'console', 'outcome': 'applied'}, {'window': 'pty', 'outcome': 'unsupported'}]
        appearance.check_replay(saved, saved.copy(), 0, windows)
        for restored, delta, hosts in [({}, 0, windows), (saved, 1, windows),
                                       (saved, 0, windows[:1] * 2),
                                       (saved, 0, [windows[0], dict(windows[1], outcome='applied')])]:
            with self.assertRaises(AssertionError):
                appearance.check_replay(saved, restored, delta, hosts)

    def test_summary_excludes_warmups_and_errors_and_uses_nearest_rank(self):
        records = [{'warmup': True, 'milliseconds': 999} for _ in range(5)]
        records += [{'warmup': False, 'milliseconds': n} for n in range(1, 31)]
        records[10]['error'] = 'unavailable'
        self.assertEqual(appearance.summary(records), dict(samples=29, median_ms=16, p95_ms=29, errors=1))
        self.assertEqual(appearance.summary(records[:5]), dict(samples=0, median_ms=None, p95_ms=None, errors=0))

    def test_snapshot_preserves_binaries_and_asset_hashes(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name in ['debug/aleph-server.exe', 'debug/aleph-nsh-shell.exe', 'nsh-web-panel/index.html']:
                path = root / 'target' / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(name)
            artifacts = appearance.snapshot(root, root / 'snapshot')
            self.assertEqual(len(artifacts), 3)
            (root / 'target/debug/aleph-server.exe').write_text('different')
            for name, digest in artifacts.items():
                self.assertEqual(appearance.sha256(root / 'snapshot' / name), digest)
            with self.assertRaises(FileExistsError):
                appearance.snapshot(root, root / 'snapshot')

    def test_baseline_uses_explicit_artifacts_and_runs_surfaces_separately(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name in ['server.exe', 'shell.exe', 'bundle/index.html', 'bundle/main.js']:
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(name)
            args = ['--mode', 'baseline', '--revision', 'HEAD', '--samples', '2',
                    '--server', str(root / 'server.exe'), '--shell', str(root / 'shell.exe'),
                    '--panel-web-dir', str(root / 'bundle'), '--out', str(root / 'out')]
            seen = []

            def replay(options, surface):
                seen.append(surface)
                self.assertEqual(options.server.read_text(), 'server.exe')
                self.assertEqual(options.shell.read_text(), 'shell.exe')
                self.assertEqual((options.panel_web_dir / 'main.js').read_text(), 'bundle/main.js')
                self.assertTrue(options.server.is_relative_to(root / 'out'))
                return {'records': [dict(operation=op, sample=i, warmup=i < 5, milliseconds=1)
                                    for i in range(7) for op in appearance.OPERATIONS]}

            with patch.object(appearance, 'replay', replay):
                report = appearance.main(args)
                self.assertEqual(seen, ['desktop', 'web'])
                self.assertEqual(report['web']['summary']['paint']['samples'], 2)
                self.assertEqual(len(report['sha256']), 4)
                with self.assertRaises(FileExistsError):
                    appearance.main(args)

    def test_desktop_remote_counts_dispatch_without_counting_response_or_span(self):
        windows = appearance.load_script('windows-settings')
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            logs = home / 'logs'
            logs.mkdir()
            self.assertEqual(windows.remote_methods(home), [])
            (logs / 'aleph-server.log.2026-12-14').write_text(
                'DEBUG alephcore::gateway::server::connection: RPC dispatch, method=chat.history\n'
                'DEBUG alephcore::gateway::middleware::trace: response, method=chat.send\n'
                'DEBUG alephcore::gateway::server::connection: RPC dispatch, method=chat.send '
                'in rpc{method=chat.send}\n', encoding='utf-8')
            self.assertEqual(windows.remote_methods(home), ['chat.history', 'chat.send'])

    def test_desktop_remote_launch_only_accepts_an_isolated_loopback_port(self):
        windows = appearance.load_script('windows-settings')
        self.assertEqual(windows.remote_argv('shell.exe', 40234),
                         ['shell.exe', '--connect', 'http://127.0.0.1:40234'])
        for port in (0, 18790, 65536, '1234@example.invalid'):
            with self.assertRaises(ValueError):
                windows.remote_argv('shell.exe', port)

    def test_windows_replay_starts_one_loopback_gateway_and_passes_its_port_to_remote(self):
        windows = appearance.load_script('windows-settings')
        with (tempfile.TemporaryDirectory() as directory,
              patch.dict(sys.modules, {'nsh_panel_gateway': object()}),
              patch.object(appearance, 'load_script', side_effect=[windows, object()]),
              patch.object(windows.s2, 'fixture_port', return_value=40234),
              patch.object(windows, 'port_is_open', return_value=True),
              patch.object(windows, 'appearance_replay', return_value={'transport': 'Windows native Remote'}) as replay,
              patch.object(appearance.subprocess, 'Popen') as launch):
            args = argparse.Namespace(out=Path(directory), server='core.exe')
            launch.return_value.poll.return_value = None
            report = appearance.replay(args, 'desktop')
            self.assertEqual(report['transport'], 'Windows native Remote')
            self.assertEqual(launch.call_args.args[0], ['core.exe', '--bind', '127.0.0.1', '--port', '40234',
                                                       '--bundled-content-only', 'start'])
            _, out, env, _, port = replay.call_args.args
            self.assertEqual(port, 40234)
            self.assertEqual(Path(env['ALEPH_HOME']), out / 'profile/aleph')
            self.assertNotIn('ALEPH_SHELL_PANEL_IPC', env)
            launch.return_value.terminate.assert_called_once()

    def test_desktop_appearance_preserves_local_axes_across_native_migration(self):
        windows = appearance.load_script('windows-settings')
        with tempfile.TemporaryDirectory() as directory:
            legacy = Path(directory) / 'storage.json'
            native = Path(directory) / 'desktop.json'
            axes = {'scheme': 'dark', 'translucency': 'solid', 'roundness': 'round'}
            legacy.write_text(json.dumps({'aleph.panel.prefs.v1': json.dumps({'appearance': axes})}))
            self.assertEqual(windows.desktop_preferences(legacy, native), axes)
            native.write_text(json.dumps({'revision': 2, 'scheme': 'light', 'size': {'kind': 'points', 'value': 23}, 'translucency': 'solid', 'roundness': 'round'}))
            self.assertEqual(windows.desktop_preferences(legacy, native),
                             dict(axes, scheme='light', revision=2, size={'kind': 'points', 'value': 23}))
            native.write_text(json.dumps({'revision': 3, 'size': None}))
            self.assertNotIn('scheme', windows.desktop_preferences(legacy, native))

    def test_cross_surface_requires_live_evidence_in_both_directions(self):
        record = dict(tui_saw_theme='amber', desktop_saw_size=23, methods=['events.subscribe'])
        appearance.check_cross_surface(record)
        for invalid in [dict(tui_saw_theme='jade'), dict(desktop_saw_size=19),
                        dict(methods=[]), dict(methods=['events.subscribe', 'chat.send'])]:
            with self.assertRaises(AssertionError):
                appearance.check_cross_surface({**record, **invalid})

    def test_incomplete_bench_cannot_pass(self):
        with self.assertRaises(AssertionError):
            appearance.summarize([], 30)


if __name__ == '__main__':
    unittest.main()
