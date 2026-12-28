"""Check Core's workspace projection against actual Panel renderers and reference links."""
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
REFERENCE = ROOT / 'docs/reference'
CHAT = (ROOT / 'interfaces/panel/modules/Chat.tsx').read_text()
LEGACY = 'files canvas research browser design tray activity approvals'.split()


class WorkbenchDocs(unittest.TestCase):
    def check_renderers(self, chat):
        protocol = (ROOT / 'shared/protocol/src/workbench.rs').read_text().split('impl ViewId {', 1)[1]
        names = dict(re.findall(r'Self::(\w+) => "(\w+)"', protocol.split('pub fn as_str', 1)[1].split('}', 1)[0]))
        legacy = re.findall(r'Self::(\w+)', protocol.split('];', 1)[0])
        self.assertEqual([names[k] for k in legacy], LEGACY)
        projection = protocol.split('ViewId::LEGACY', 1)[1].split('fn declarations', 1)[0]
        projected = [names[k] for k in legacy + re.findall(r'then_some\(ViewId::(\w+)\)', projection)]
        projected_ids = set(projected)
        self.assertEqual(len(projected), 13)
        self.assertEqual(len(projected_ids), 13)
        branches = chat.split('render={{', 1)[1].split('\n      }} />', 1)[0]
        rendered_ids = re.findall(r'^\s*(\w+): \(\) =>', branches, re.M)
        # The workspace picker offers context under Core's files authorization.
        self.assertNotIn('context', projected_ids)
        self.assertCountEqual(rendered_ids, [*projected, 'context'])

    def test_renderers(self):
        self.check_renderers(CHAT)
        for name in ('research', 'context'):
            branch = f'{name}: () =>'
            for replacement in ('', f'{branch} null,\n        {branch}'):
                with self.subTest(name=name, replacement=replacement), self.assertRaises(AssertionError):
                    self.check_renderers(CHAT.replace(branch, replacement))

    def test_workbench_entry(self):
        locator = (REFERENCE / 'FEATURE_LOCATOR.md').read_text()
        self.assertTrue('### 对话右栏工作台' in locator, 'Missing workbench entry')
        entry = locator.split('### 对话右栏工作台')[1].split('\n#')[0]
        for token in LEGACY + ['模拟交易', 'Desktop IPC', 'Windows', 'Auto', '六个固定模式']:
            self.assertIn(token, entry)
        files = next((p for p in entry.split('\n\n') if '打开会话文件' in p), '')
        self.assertRegex(files, r'工作区列表[^。]*“文件”')
        for token in ('非完整对话布局', '非全屏', '历史工具', '`files` 可用', '“文件”按钮'):
            self.assertIn(token, files)
        self.assertRegex(files, r'无障碍名称[^。]*“打开会话文件”')
        context = next((p for p in entry.split('\n\n') if '上下文' in p), '')
        self.assertIn('搜索工作区', context)
        self.assertNotIn('本地标签', context)
        self.assertRegex(context, r'完整对话[^。]*`files`\s*可用')
        self.assertRegex(context, r'`files`[^。]*授权')
        links = re.findall(r'\]\(([^)]+)\)', entry)
        for path in ['MODE_SYSTEM.md', 'DESKTOP_SHELL.md', '../../qa/workbench_dual.py',
                     '../superpowers/runs/2026-12-17-workbench.md']:
            self.assertIn(path, links)
        for path in links:
            self.assertTrue((REFERENCE / path).is_file(), path)


class TriggerTests(unittest.TestCase):
    def test_single_workbench_change_matches_both_branches(self):
        from fnmatch import fnmatchcase
        workflow = (ROOT / '.github/workflows/aleph-core-ci.yml').read_text()
        for event in ('push', 'pull_request'):
            paths = re.search(
                rf'  {event}:\n    paths:\n((?:      - .*\n)+)', workflow)[1]
            patterns = re.findall(r"- '([^']+)'", paths)
            for filename in ('qa/workbench_dual.py', 'qa/workbench/run.py', 'docs/reference/FEATURE_LOCATOR.md',
                             'docs/superpowers/runs/2026-12-17-workbench.md'):
                self.assertTrue(any(fnmatchcase(filename, rule) for rule in patterns), (event, filename))
