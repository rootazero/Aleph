import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from scripts import check_nsh_glass as glass


class GlassIsolation(unittest.TestCase):
    def test_inherited_disabled_state_has_static_material(self):
        # NSH's viewStyle test API omits glassEffect. Guard the state binding too.
        source = (glass.PACKAGE / 'index.tsx').read_text()
        self.assertRegex(source, r'disabledStyle=\{\[own\.disabledStyle,\s*material\(own, false\)\]\}')

    def test_ci_checks_standalone_changes(self):
        workflow = (glass.ROOT / '.github/workflows/aleph-core-ci.yml').read_text()
        for path in ('packages/nsh-liquid-glass/**', 'scripts/check_nsh_glass.py',
                     'scripts/tests/test_check_nsh_glass.py', 'qa/nsh_s3_chat/*glass_macos.py'):
            self.assertEqual(workflow.count(f"- '{path}'"), 2, path)
        for command in ('python3 scripts/check_nsh_glass.py', 'scripts.tests.test_check_nsh_glass',
                        "'test_glass_macos'"):
            self.assertIn(command, workflow)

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
