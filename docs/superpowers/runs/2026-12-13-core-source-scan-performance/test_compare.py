"""Fail closed on a passing omission, a changed reason, or a mismatched checkout."""
import unittest
from pathlib import Path
import tempfile
import json

from compare import compare, binary


class Comparison(unittest.TestCase):
    def test_coverage(self):
        old = {'a': 'ok', 'b': 'ignored, machine'}
        for changed in [{'b': old['b']}, {**old, 'b': 'ignored, other'}, {**old, 'c': 'ignored'}]:
            with self.assertRaises(ValueError):
                compare(old, changed)
        self.assertEqual(compare(old, {**old, 'c': 'ok'}), ['c'])

    def test_stage_identity(self):
        import subprocess
        from measure import verify_revision

        with tempfile.TemporaryDirectory(dir='target') as tmp:
            root = Path(tmp).resolve()
            def git(*args):
                return subprocess.check_output(['git', '-C', root, *args], text=True).strip()

            git('init', '-q')
            (root / 'lib.rs').write_text('fn a() {}')
            git('add', '.')
            git('-c', 'user.name=Test', '-c', 'user.email=test@example.org',
                'commit', '-qm', 'source', '--no-gpg-sign')
            revision = git('rev-parse', 'HEAD')
            verify_revision(root, revision)
            with self.assertRaises(ValueError):
                verify_revision(root, '0' * 40)
            (root / 'lib.rs').write_text('fn b() {}')
            with self.assertRaises(ValueError):
                verify_revision(root, revision)
            git('restore', 'lib.rs')
            (root / 'extra.rs').touch()
            with self.assertRaises(ValueError):
                verify_revision(root, revision)
            (root / 'extra.rs').unlink()
            verify_revision(root, revision)

    def test_checkout(self):
        with tempfile.TemporaryDirectory(dir='target') as tmp:
            root = Path(tmp).resolve()
            evidence = root / 'target/evidence'
            evidence.mkdir(parents=True)
            exe = root / 'target/verification/debug/deps/libtest'
            exe.parent.mkdir(parents=True)
            exe.touch()
            row = dict(reason='compiler-artifact', executable=str(exe), profile={'test': True})
            for src in (root / 'other', root):
                row['target'] = dict(kind=['rlib'], src_path=str(src / 'src/lib.rs'))
                (evidence / 'alephcore.jsonl').write_text(json.dumps(row) + '\n' +
                    json.dumps({'reason': 'build-finished', 'success': True}) + '\n')
                if src == root:
                    self.assertEqual(binary(root, 'alephcore'), exe)
                else:
                    with self.assertRaises(ValueError):
                        binary(root, 'alephcore')


if __name__ == '__main__':
    unittest.main()
