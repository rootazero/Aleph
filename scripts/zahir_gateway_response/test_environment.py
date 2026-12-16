import hashlib
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest

from environment import create_run, record


class EnvironmentTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.sha = 'a' * 40

    def test_run_is_exclusive(self):
        out = create_run(self.root, 'A01', self.sha)
        self.assertEqual(out.stat().st_mode & 0o777, 0o700)
        with self.assertRaises(FileExistsError):
            create_run(self.root, 'A01', self.sha)

    def test_alias_and_escape(self):
        link = self.root / 'alias'
        link.symlink_to(self.root)
        for root, name in [(link, 'run'), (self.root, '../run'), (self.root, 'alias/run')]:
            with self.assertRaises(ValueError):
                create_run(root, name, self.sha)

    @unittest.skipIf(os.name == 'nt', 'POSIX virtual environment links')
    def test_venv_entrypoint(self):
        import venv
        base = self.root / 'venv'
        venv.EnvBuilder(symlinks=True).create(base)
        out = create_run(self.root, 'venv-run', self.sha)
        env = dict(os.environ, PATH=str(base / 'bin'))
        self.assertEqual(record(out, ['python3', '-c', 'import sys; print(sys.prefix)'], env, self.root), 0)
        self.assertEqual(Path((out / 'stdout').read_text().strip()), base)

    def test_exit_preserved(self):
        out = create_run(self.root, 'fail', self.sha)
        args = [sys.executable, '-c', 'import sys; print(1); print(2,file=sys.stderr); sys.exit(7)']
        self.assertEqual(record(out, args, dict(os.environ), self.root), 7)
        for name, expected in [('exit', '7'), ('stdout', '1'), ('stderr', '2')]:
            self.assertEqual((out / name).read_text().strip(), expected)
        meta = json.loads((out / 'launch.json').read_text())
        self.assertEqual(meta['sha256'], hashlib.sha256(Path(sys.executable).read_bytes()).hexdigest())
        self.assertGreater(meta['pid'], 0)
        self.assertTrue(meta['launch'])
        with self.assertRaises(FileExistsError):
            record(out, args, dict(os.environ), self.root)
