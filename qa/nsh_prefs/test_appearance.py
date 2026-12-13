"""Offline checks for the Windows appearance replay and its evidence format."""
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

    def test_incomplete_bench_cannot_pass(self):
        with self.assertRaises(AssertionError):
            appearance.summarize([], 30)


if __name__ == '__main__':
    unittest.main()
