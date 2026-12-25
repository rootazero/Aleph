import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from scripts import check_nsh_glass as glass


class GlassIsolation(unittest.TestCase):
    def test_only_source_is_checked(self):
        (glass.ROOT / 'target').mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(dir=glass.ROOT / 'target') as work:
            kit = Path(work)
            cache = kit / 'example/target'
            cache.mkdir(parents=True)
            (cache / 'ignored.ts').write_text('import "build-artifact"')
            source = kit / 'index.tsx'
            source.write_text('import "nsh"')

            def build(command, cwd, check):
                self.assertFalse((cwd / 'example/target').exists())
                if 'build' in command:
                    (cwd / 'out').mkdir()
                    (cwd / 'out/bundle.js').write_text('bundle')

            with patch.object(glass, 'PACKAGE', kit), patch.object(glass.subprocess, 'run', build):
                glass.check()
                source.write_text('import "../aleph"')
                with self.assertRaisesRegex(SystemExit, 'depends on'):
                    glass.check()
