"""Check Core's workspace projection against actual Panel renderers and reference links."""
import json
import re
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[1]
REFERENCE = ROOT / 'docs/reference'
CHAT = (ROOT / 'interfaces/panel/modules/Chat.tsx').read_text()
LEGACY = 'files canvas research browser design tray activity approvals'.split()


def markdown_headings(text):
    closing = None
    for line in text.splitlines():
        if closing is not None:
            if closing.fullmatch(line):
                closing = None
            continue
        opening = re.match(r' {0,3}(`{3,}|~{3,})(.*)', line)
        if opening:
            fence, info = opening.groups()
            if fence[0] == '~' or '`' not in info:
                closing = re.compile(r' {0,3}' + fence + fence[0] + r'*[ \t]*')
            continue
        heading = re.fullmatch(r' {0,3}#{1,6}[ \t]+(.+?)[ \t]*', line)
        if heading:
            yield heading[1]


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

    def check_link(self, link):
        path, separator, fragment = link.partition('#')
        target = REFERENCE / path
        self.assertTrue(target.is_file(), link)
        if separator:
            self.assertTrue(fragment, link)
            self.assertEqual(target.suffix, '.md', link)
            # The locator links directly to plain Chinese ATX headings.
            self.assertIn(fragment, list(markdown_headings(target.read_text())), link)

    def test_canvas_review_boundary(self):
        canvas = (REFERENCE / 'CANVAS.md').read_text()
        entry = canvas.split('## 当前 NSH 入口', 1)[1].split('\n## ', 1)[0]
        for phrase in ('保存图元时仍用 `canvas.apply`', '`presentation=design_draft` 时建立会话关联',
                       '选区说明加入聊天草稿，由用户决定是否发送'):
            self.assertIn(phrase, entry)
        for obsolete in ('Design 评审走同一入口', 'Design review uses these same entry points'):
            self.assertNotIn(obsolete, entry, obsolete)
        review = canvas.split('## 设计稿选区与评审边界', 1)[1].split('\n## ', 1)[0]
        for token in ('presentation=design_review', 'workbench.create', 'workbench.apply',
                      'workbench.get', 'design_reviews', '只读', '冲突'):
            self.assertIn(token, review)
        for link in re.findall(r'\]\(([^)]+)\)', review + entry):
            self.check_link(link)

    def test_workbench_links(self):
        with TemporaryDirectory() as directory:
            guide = Path(directory) / 'guide.md'
            guide.write_text('## 三稿评审\n仅有正文\n')
            self.check_link(str(guide))
            self.check_link(f'{guide}#三稿评审')
            for link in (f'{directory}/missing.md#三稿评审', f'{guide}#缺失标题',
                         f'{guide}#', f'{guide}#仅有正文'):
                with self.subTest(link=link), self.assertRaises(AssertionError):
                    self.check_link(link)

    def test_workbench_fenced_headings(self):
        with TemporaryDirectory() as directory:
            guide = Path(directory) / 'guide.md'
            for opening, closing in [('```md', '```'), ('   ~~~~md', '  ~~~~~ \t')]:
                with self.subTest(opening=opening):
                    guide.write_text(f'{opening}\n## 三稿评审\n{closing}\n## 真实标题\n')
                    with self.assertRaises(AssertionError):
                        self.check_link(f'{guide}#三稿评审')
                    self.check_link(f'{guide}#真实标题')
            for invalid in ('~~~~', '```', '    ````', '````md'):
                with self.subTest(invalid=invalid), self.assertRaises(AssertionError):
                    guide.write_text(f'````md\n{invalid}\n## 三稿评审\n')
                    self.check_link(f'{guide}#三稿评审')
            for ordinary in ('``', '    ~~~', '```a`b'):
                with self.subTest(ordinary=ordinary):
                    guide.write_text(f'{ordinary}\n## 三稿评审\n')
                    self.check_link(f'{guide}#三稿评审')

    def test_research_feedback_replay(self):
        link = '../../qa/workbench/MACOS.md#研究证据四连接复测'
        guide = (REFERENCE / 'INTELLIGENT_UI_WORKSPACE.md').read_text()
        self.assertTrue(f']({link})' in guide, 'Missing research-feedback replay link')
        self.check_link(link)
        section = (ROOT / 'qa/workbench/MACOS.md').read_text().split('## 研究证据四连接复测')[1].split('\n## ')[0]
        self.assertRegex(section, r'(?m)^python3 qa/workbench_dual\.py \S+ \S+ --case research-feedback$')
        for field in ('rpc_batches', 'history_hosts', 'passed', 'stage'):
            self.assertIn(f'`{field}`', section)

    def test_application_directory_request(self):
        guide = (REFERENCE / 'INTELLIGENT_UI_APPLICATIONS.md').read_text()
        paragraph = next((p for p in guide.split('\n\n') if '`workbench.list`' in p), '')
        example = re.search(r'`workbench\.list`[^。]*?`(\{[^`]+\})`', paragraph)
        self.assertIsNotNone(example, 'Missing workbench.list directory request example')
        params = json.loads(example[1])
        self.assertTrue(params['session'].strip())
        self.assertEqual(params['presentation'], 'editor')
        self.assertRegex(paragraph, r'`session_instance`.*workbench\.application.*`instance`')

    def test_application_runtime_examples(self):
        guide = (REFERENCE / 'INTELLIGENT_UI_APPLICATIONS.md').read_text()
        link = '../../qa/workbench/MACOS.md#受管应用探针复测'
        self.assertIn(f']({link})', guide)
        self.check_link(link)
        section = (ROOT / 'qa/workbench/MACOS.md').read_text().split('## 受管应用探针复测')[1].split('\n## ')[0]
        bash = '\n'.join(re.findall(r'```bash\n(.*?)```', section, re.S))
        powershell = '\n'.join(re.findall(r'```powershell\n(.*?)```', section, re.S))
        for script, host, args in ((bash, 'macos', '--probe "$probe" --out "$out"'),
                                   (powershell, 'windows', '--probe $probe --out $out')):
            commands = re.findall(r'app_runtime\.py ([^|}\n]+)', script)
            self.assertEqual([cmd.strip() for cmd in commands], [f'--host {host} {args}'])
        jobs = re.findall(r'app_windows_job\.py ([^}\n]+)', powershell)
        self.assertCountEqual([cmd.strip() for cmd in jobs],
                              ['--probe $probe --out $out', '--probe $probe --out $out --stop-after-frame'])
        self.assertIn('$(uuidgen)', bash)
        self.assertIn('[guid]::NewGuid()', powershell)
        verdict = next((p for p in section.split('\n\n') if '监督脚本退出' in p), '')
        for token in ('退出 1', '退出 2', 'observation=complete', 'errors=[]', 'qualification=unsupported',
                      '探针正常退出 0'):
            self.assertIn(token, verdict)
        preflight, offline, _ = powershell.partition('python -B -m unittest discover')
        self.assertTrue(offline)
        self.assertIn('TemporaryDirectory', preflight)
        self.assertEqual(preflight.count('symlink_to('), 2)
        self.assertIn('target_is_directory=True', preflight)
        self.assertIn('WinError 1314', section)
        self.assertIn('$linkExit = $LASTEXITCODE', preflight)
        self.assertIn('$offlineExit = $LASTEXITCODE', powershell)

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
        for link in links:
            self.check_link(link)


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
