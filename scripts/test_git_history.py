import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

CHECK = Path(__file__).with_name('check_git_history.py').resolve()


class HistoryTest(unittest.TestCase):
    def git(self, *args):
        return subprocess.check_output(['git', *args], cwd=self.root, text=True).strip()

    def commit(self, path, content=b'x'):
        file = self.root / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_bytes(content)
        self.git('add', '-f', '--', path)
        self.git('commit', '-qm', 'fixture')

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.git('init', '-q', '-b', 'main')
        self.git('config', 'user.name', 'Test')
        self.git('config', 'user.email', 'test@example.invalid')
        self.commit('.gitignore', b'cache/\n*.tmp\n!keep.tmp\n')
        self.base = self.git('rev-parse', 'HEAD')

    def check(self, *errors):
        result = subprocess.run([sys.executable, str(CHECK), self.base], cwd=self.root,
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, int(bool(errors)), result.stderr)
        for error in errors:
            self.assertIn(error, result.stderr)

    def test_accept_source_exceptions_and_existing_large_files(self):
        self.commit('archive.tar.gz', bytes(5 * 1024**2 + 1))
        self.base = self.git('rev-parse', 'HEAD')
        self.commit('keep.tmp')
        self.commit('src/功能 test.rs')
        self.check()

    def test_intermediate_artifacts_and_sizes(self):
        self.commit('panel/dist/index.js')
        self.commit('module.WASM')
        self.commit('large.dat', bytes(5 * 1024**2 + 1))
        self.commit('large.dat', b'small')
        self.git('rm', '-qr', 'panel', 'module.WASM')
        self.git('commit', '-qm', 'remove')
        self.check('panel/dist/index.js', 'module.WASM', 'large.dat')

    def test_ignored_paths_including_new_rules(self):
        self.commit('local/settings')
        self.commit('local/.gitignore', b'/settings\n')
        self.commit('cache/a b')
        self.check('local/settings', 'cache/a b')

    def test_merge_preserving_tree_still_checks_side_history(self):
        self.git('switch', '-qc', 'legacy')
        self.commit('old.dylib.new')
        self.git('switch', '-q', 'main')
        self.git('merge', '-q', '--no-ff', '-s', 'ours', 'legacy', '-m', 'merge')
        self.check('old.dylib.new')
