import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from scripts.check_nsh_selectors import inventory

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/check_nsh_selectors.py"


class SelectorInventory(unittest.TestCase):
    def test_agent_settings_selectors(self):
        rows = inventory(ROOT / 'interfaces/panel')
        self.assertEqual([(row['kind'], row['purpose']) for row in rows
                          if row['path'] == 'modules/AgentSettings.tsx' and row['component'] == 'PanelSelect'],
                         [('selector', 'primary model'), ('selector', 'recovery mode')])

    def test_workspace_picker_is_inline_in_workbench(self):
        rows = inventory(ROOT / 'interfaces/panel')
        self.assertEqual([(row['path'], row['kind'], row['purpose']) for row in rows
                          if row['component'] == 'WorkspacePicker'],
                         [('modules/chat/Workbench.tsx', 'inline', 'workspace views')])

    def test_live_inventory(self):
        rows = inventory(ROOT / "interfaces/panel")
        for component, total in [('PanelSelect', 23), ('PanelDatePicker', 3),
                                 ('PanelPopover', 5), ('ComposerPopover', 6)]:
            self.assertEqual(sum(row['component'] == component for row in rows), total)
        self.assertTrue(all(row['purpose'] for row in rows))
        self.assertTrue(any(row['component'] == 'ProviderPresetPicker' and row['kind'] == 'inline'
                            for row in rows))

    def test_new_or_duplicate_call_requires_classification(self):
        with tempfile.TemporaryDirectory() as directory:
            panel = Path(directory) / 'panel'
            for source in (ROOT / 'interfaces/panel').rglob('*.tsx'):
                relative = source.relative_to(ROOT / 'interfaces/panel')
                if 'node_modules' in relative.parts or '.nsh' in relative.parts:
                    continue
                dest = panel / relative
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(source, dest)
            def check():
                return subprocess.run([sys.executable, '-B', SCRIPT, '--root', panel],
                                      capture_output=True, text=True)
            self.assertEqual(check().returncode, 0)
            workbench = panel / 'modules/chat/Workbench.tsx'
            original = workbench.read_text()
            workbench.write_text(original + '\n<WorkspacePicker />')
            result = check()
            self.assertNotEqual(result.returncode, 0)
            self.assertIn('WorkspacePicker unknown', result.stderr)
            workbench.write_text(original)
            source = panel / 'modules/AgentManage.tsx'
            original = source.read_text()
            for extra in ['<PanelSelect />', '<NewCandidates />', '<View role="listbox" />',
                          '<PanelFloat inset />', '<SomePicker />', '<InlineSuggestions />',
                          '<WorkspacePicker />', '<LanguageChoices />', '<View role={"listbox"} />',
                          'import { PanelSelect as Region } from "../ui";\n<Region />']:
                with self.subTest(extra=extra):
                    source.write_text(original + '\n' + extra)
                    result = check()
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn('AgentManage.tsx', result.stderr)
