import tempfile
import tomllib
import unittest
from pathlib import Path
from unittest.mock import patch

from scripts import check_nsh_glass as glass


class GlassIsolation(unittest.TestCase):
    def test_inherited_disabled_state_has_static_material(self):
        # NSH's viewStyle test API omits glassEffect. Guard the state binding too.
        source = (glass.PACKAGE / 'index.tsx').read_text()
        self.assertIn('nativeGlassStyle(platform.os, route() === "native", interactive, reduced(), props.glassVariant)', source)
        self.assertRegex(source, r'disabledStyle=\{\[own\.disabledStyle,\s*style\(false\)\]\}')

    def test_pipeline_failure_reaches_settings_and_keeps_fill_background(self):
        source = (glass.PACKAGE / 'index.tsx').read_text()
        panel = (glass.ROOT / 'interfaces/panel/ui/Glass.tsx').read_text()
        self.assertIn('onError={() => shaderFailed.set(true)}', source)
        self.assertIn('glassShadersAvailable()', panel)
        self.assertRegex(source, r'<Shader\b[^>]*backgroundColor: base\(\)')

    def test_desktop_hosts_link_shader_for_the_embedded_panel(self):
        manifest = tomllib.loads((glass.ROOT / 'desktop/nsh-shell/Cargo.toml').read_text())
        panel = manifest['features']['tsx-panel']
        for platform in ('linux', 'windows'):
            self.assertIn(f'nsh-platform-{platform}/shader', panel)

    def test_d3d_device_types_match_across_the_allocator_boundary(self):
        packages = tomllib.loads((glass.ROOT / 'Cargo.lock').read_text())['package']
        def binding(name):
            package, = (p for p in packages if p['name'] == name)
            return next(dep for dep in package['dependencies'] if dep.split()[0] == 'windows')
        self.assertEqual(binding('gpu-allocator'), binding('wgpu-hal'))

    def test_platform_evidence_triggers_ci(self):
        workflow = (glass.ROOT / '.github/workflows/aleph-core-ci.yml').read_text()
        for path in ('packages/nsh-liquid-glass/**', 'qa/nsh_s3_chat/*glass_platform.py',
                     'qa/nsh_s3_chat/glass_desktop.py', 'qa/nsh_s3_chat/glass_load.py'):
            self.assertEqual(workflow.count(f"- '{path}'"), 2, path)
        self.assertEqual(workflow.count("'qa/nsh_s3_chat/*glass_picker.py'"), 2)
        self.assertIn("'test_glass_picker'", workflow)
        self.assertEqual(workflow.count("'qa/nsh_s3_chat/*glass_picker_trace.py'"), 2)
        self.assertIn("'test_glass_picker_trace'", workflow)
        self.assertIn("'test_glass_platform'", workflow)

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

            entries = []

            def build(command, cwd, check):
                self.assertFalse((cwd / 'example/target').exists())
                if 'build' in command:
                    entries.append(command[-1])
                    output = cwd / command[command.index('-o') + 1]
                    output.mkdir()
                    (output / 'bundle.js').write_text('bundle')

            with patch.object(glass, 'PACKAGE', kit), patch.object(glass.subprocess, 'run', build):
                glass.check()
                self.assertEqual(entries, ['example', 'example/Mobile.tsx'])
                source.write_text('import "../aleph"')
                with self.assertRaisesRegex(SystemExit, 'depends on'):
                    glass.check()
