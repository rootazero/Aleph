import json
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path

from adaptive import ROOT, compare, count_scope, summarize_run


def temporary():
    root = ROOT / 'target/qa'
    root.mkdir(parents=True, exist_ok=True)
    return tempfile.TemporaryDirectory(dir=root)



def complete_evidence(folder, run):
    from adaptive import HERE, LOAD, SHEET, digest, save
    from PIL import Image, ImageDraw
    conditions = run['conditions']
    conditions.update(notification_source='driver-only', scope=digest(HERE / 'host_scope.json'), observer=digest(HERE / 'adaptive.py'),
                      drag_capture='desktop-title-strip', window={'size': [180, 50], 'dpi': 96})
    run['build'] = {'revision': run['revision'], 'host_sha256': 'c'*64, 'server_sha256': 'd'*64}
    run['workbench_get'].update(sheet_actions=['sheets', SHEET['id']], notification_source='driver-only', client_notifications=None, writes=100, revision=101, driver_reads=2, timing=False)
    run['workbench_get']['sheet_entry'] = {'first_workspace': 'files', 'actions': ['open'], 'picker_available': False,
                                           'expected': 'Conversationfiles'}
    run['workbench_get']['notifications'] = [[i, {'session_key': SHEET['session'], 'kind': 'sheet', 'id': SHEET['id'],
                                                 'revision': str(i)}] for i in range(2, 102)]
    times = [1500, 13000, 14000, 14100, 16000, 50300, 50800, 51500, 62500, 63000, 65000, 67000]
    for i, name in enumerate(('opened', 'hidden_start', 'hidden_end', 'finished', 'drag_opened', 'drag_finished',
                              'sheet_opened', 'update_start', 'update_end', 'burst_start', 'burst_end', 'sheet_finished')):
        run[name] = {'time_ms': times[i], 'handles': 3, 'working_set_bytes': 2048, 'cpu_ms': 1,
                     'process_io': {'ReadTransferCount': 100, 'WriteTransferCount': 40}}
    final = 102 + LOAD['update']
    run['final_document'] = {'key': SHEET, 'revision': str(final), 'body': {'cells': {'r': {'c': str(3201+(final-2)%3)}}}}
    run['preparation'] = [run['rows'][0] | {'scenario': 'prepare', 'seq': LOAD['cold']+i} for i in (1, 2)]
    for row in run['rows'] + run['preparation']:
        name, seq = row['scenario'], row['seq']
        path = folder / run['run'] / f'{name}-{seq}.png'
        duration = row['visible_ms'] - row['start_ms']
        pid = {'warm': LOAD['cold'], 'drag': LOAD['cold']+1}.get(name, LOAD['cold']+2)
        if name in ('cold', 'prepare'):
            pid = seq
        start = {'cold': seq*100, 'warm': 2000+seq*100, 'prepare': 15000 if seq == LOAD['cold']+1 else 50500,
                 'drag': 20000+seq*300, 'edit': 51000, 'update': 52000+seq*100, 'burst': 64000, 'switch': 66000}[name]
        bounds = [0, 0, 180, 50]
        row.update(pid=pid, created_filetime=1000+pid, start_ms=start, visible_ms=start+duration, bounds=bounds, input_bounds=bounds)
        if name == 'cold':
            row['launch_ms'] = start-5
            save(path.with_name(f'cold-{seq}-input.json'), {k: row[k] for k in ('start_ms', 'pid', 'created_filetime', 'run', 'revision')} | {'bounds': bounds})
        if name in ('cold', 'warm', 'prepare'):
            row.update(first_workspace='files', actions=['open'], expected='Conversationfiles', picker_available=False)
            if name == 'prepare' and seq == LOAD['cold'] + 1:
                row.update(content_bounds=bounds, content_observed='Nofilesinthisconversation.')
        elif name == 'switch':
            row['expected'] = '独立会话内容'
        elif name == 'drag':
            row.update(workspace='files', final_bounds=[29, 0, 2, 10], captured_ns=start*1000000+1, move_ns=start*1000000+2,
                       release=(start+210)*1000000, frames=[[(start-1)*1000000, 15], [(start+duration)*1000000, 30],
                                                           [(start+260)*1000000, 30]])
        else:
            revision = {'edit': 2, 'update': 2+seq, 'burst': final}[name]
            row.update(resource=SHEET, resource_revision=revision, expected=str(3201+(revision-2)%3), input_ms=start-1)
            if name == 'edit':
                row.update(cell_click_ms=start-2, typing_ms=1, commit='Enter')
                run['sheet_actions'] = ['sheets', 'sample-sheet']
            else:
                batch = 1 if name == 'update' else 100
                writes = [str(n) for n in range(revision-batch+1, revision+1)]
                row.update(notification_source='driver-only', batch=batch, events=batch, bounds=[0, 0, 80, 20],
                           revision_bounds=[80, 0, 100, 20], writes=writes,
                           notifications=[[start, {'session_key': SHEET['session'], 'kind': 'sheet', 'id': SHEET['id'],
                                                   'revision': n}] for n in writes])
        image = Image.new('RGB', (180, 50), 'white')
        row['observed'] = row.get('expected', 'drag')
        ImageDraw.Draw(image).text((2, 2), row['observed'], fill='black')
        if 'revision_bounds' in row:
            ImageDraw.Draw(image).text((82, 2), f'Saved v{revision}', fill='black')
        image.save(path)
        row.update(sha256=digest(path), shot=path.relative_to(folder).as_posix())
    save(folder / 'run.json', run)


class AdaptiveTests(unittest.TestCase):
    def test_open_sessions_visible_routes(self):
        import os
        from unittest.mock import Mock
        from adaptive import WebPanel, mac
        from workspace_composition import open_sample
        chrome = os.getenv('ALEPH_BROWSER_LIVE_CHROME_PATH', mac.CHROME if sys.platform == 'darwin' else
                           'C:/Program Files/Google/Chrome/Application/chrome.exe')
        if not Path(chrome).is_file():
            self.skipTest('requires Chrome')
        try:
            from playwright.sync_api import sync_playwright
        except ImportError:
            self.skipTest('requires Playwright')
        with sync_playwright() as driver:
            browser = driver.chromium.launch(executable_path=chrome)
            panel = WebPanel.__new__(WebPanel)
            panel.check = Mock()
            page = panel.page = browser.new_page()
            page.set_default_timeout(1500)
            for route in [['sample'], ['Open sessions', 'sample'], ['More', 'More: Sessions', 'sample'],
                          ['More', 'More: Chat', 'sample'], ['More', 'sample'],
                          ['Chat tools and pages', 'More: Chat', 'sample'],
                          ['聊天工具与页面', '更多：聊天', '返回会话列表', 'sample'],
                          ['More', 'More: Chat', 'Back to sessions']]:
                with self.subTest(route=route):
                    zh = route[0] == '聊天工具与页面'
                    sample = ('打开聊天 ' if zh else 'Open chat ') + '工作空间样本'
                    page.set_content('<button style="width:0;height:0;border:0;padding:0">More: Chat</button>')
                    page.evaluate("""([route, sample]) => {
                        const compete = route[0] === 'Chat tools and pages' || route.length < 3;
                        window.hits = [];
                        function show() {
                            const name = route.shift();
                            if (!name) { document.body.innerHTML = '<span>固定工作空间内容</span>'; return; }
                            const button = document.createElement('button');
                            button.innerText = name === 'sample' ? sample : name;
                            button.onclick = () => {
                                hits.push(name);
                                button.remove();
                                if (route.length) setTimeout(show, 60);
                                else show();
                            };
                            document.body.append(button);
                            if (name === 'sample' && compete) {
                                for (const label of ['Back to sessions', 'More: Chat', 'Open sessions']) {
                                    const other = document.createElement('button');
                                    other.innerText = label;
                                    other.onclick = () => hits.push(label);
                                    document.body.prepend(other);
                                }
                            }
                        }
                        show();
                    }""", [route, sample])
                    if route[-1] == 'sample':
                        open_sample(panel, zh)
                    else:
                        panel.open_sessions()
                    self.assertEqual(page.evaluate('hits'), route)
            for menu in ['More: Chat', 'More: Sessions']:
                with self.subTest(overlay=menu):
                    page.set_content('''<style>
                        #sample, #menu {position:absolute; left:20px; top:50px; width:200px; height:40px}
                        #menu {z-index:1}
                        </style>
                        <button onclick="hits.push('More'); sample.hidden = menu.hidden = false">More</button>
                        <button id="sample" hidden aria-label="Open chat 工作空间样本"
                                onclick="hits.push('sample'); result.hidden = false">Sample</button>
                        <button id="menu" hidden onclick="hits.push(this.textContent); this.remove()"></button>
                        <span id="result" hidden>固定工作空间内容</span>
                        <script>window.hits = []</script>''')
                    page.evaluate('label => menu.textContent = label', menu)
                    open_sample(panel, False)
                    self.assertEqual(page.evaluate('hits'), ['More', menu, 'sample'])
            for nested in (False, True):
                with self.subTest(nested_scroll=nested):
                    page.set_content('''<style>
                        #menu {position:fixed; inset:0; z-index:1}
                        .nested {height:100px; overflow:auto}
                        </style>
                        <button onclick="hits.push('More'); this.remove(); list.hidden = menu.hidden = false">More</button>
                        <button id="menu" hidden onclick="hits.push('More: Chat');
                                window.beforeChat = [scrollY, list.scrollTop, inner.scrollTop]; this.remove()">More: Chat</button>
                        <section id="list" hidden><div style="height:300px"></div><div id="inner">
                            <div style="height:2000px"></div>
                            <button aria-label="Open chat 工作空间样本"
                                    onclick="hits.push('sample'); result.hidden = false">Sample</button>
                            <span id="result" hidden>固定工作空间内容</span>
                        </div></section>
                        <script>window.hits = []</script>''')
                    if nested:
                        page.evaluate("list.className = inner.className = 'nested'")
                    open_sample(panel, False)
                    self.assertEqual(page.evaluate('hits'), ['More', 'More: Chat', 'sample'])
                    self.assertEqual(page.evaluate('beforeChat'), [0, 0, 0])
                    self.assertGreater(page.evaluate('inner.scrollTop' if nested else 'scrollY'), 0)
                    if nested:
                        self.assertGreater(page.evaluate('list.scrollTop'), 0)
            with self.subTest(focus_lost_after_scroll=True):
                page.evaluate('inner.scrollTop = list.scrollTop = 0; hits = []')

                def check_focus():
                    if page.evaluate('inner.scrollTop > 0'):
                        raise RuntimeError('focus lost after scroll')

                panel.check.side_effect = check_focus
                with self.assertRaisesRegex(RuntimeError, 'focus lost after scroll'):
                    open_sample(panel, False)
                self.assertEqual(page.evaluate('hits'), [])
            browser.close()

    def test_sheet_feedback_scope_tracks_only_the_frozen_callback_and_its_rename(self):
        from adaptive import HERE, read
        name = 'interfaces/panel/modules/chat/SheetEditor.tsx'
        prefix = 'open(key: ResourceKey): void; directory(): void; '
        marker = prefix + 'feedback?'
        entry = [name, marker, marker]
        self.assertIn(entry, read(HERE / 'host_scope.json')['additions'])
        scope = {'legacy': [], 'new': [], 'catalog': ['catalog.ts'],
                 'migrated': [['catalog.ts']], 'additions': [entry], 'symbols': {}}
        with temporary() as tmp:
            root = Path(tmp)
            (root / 'catalog.ts').write_text('export type CatalogRead = {};')
            path = root / name
            path.parent.mkdir(parents=True)
            for callback in ('feedback?(feedback: SelectionFeedback): void',
                             'beginFeedback?(): (feedback: SelectionFeedback) => void'):
                path.write_text(f'  {prefix}{callback} }};\nother();')
                self.assertEqual(count_scope(root, scope), {
                    'files': {'catalog.ts': 1, name: 1}, 'legacy': 1, 'new': 1, 'total': 2})
            for callback in ('', 'beginFeedbackLater?(): void', 'other?(): void; beginFeedback?()'):
                path.write_text(f'  {prefix}{callback} }};')
                with self.assertRaisesRegex(ValueError, '范围符号缺失'):
                    count_scope(root, scope)

    def test_chat_evidence_scope_tracks_only_the_frozen_declaration_and_its_rename(self):
        from adaptive import HERE, read
        name = 'interfaces/panel/modules/Chat.tsx'
        entry = [name, 'const selectedEvidence =', 'const recentTools =']
        self.assertIn(entry, read(HERE / 'host_scope.json')['additions'])
        scope = {'legacy': [], 'new': [entry]}
        with temporary() as tmp:
            root = Path(tmp)
            path = root / name
            path.parent.mkdir(parents=True)
            end = '  const recentTools = () => [];'
            old = '  const selectedEvidence = () => {\n    return null;\n  };\n'
            renamed = '  const resolveEvidence = (ref: EvidenceRef | null) => {\n    return null;\n  };\n'
            unrelated = 'function unrelated() {\n  const resolveEvidence = () => null;\n}\n'
            same_signature = f'function unrelated() {{\n{renamed}}}\n'
            for source in (old, renamed, unrelated + renamed, same_signature + renamed, unrelated + old):
                path.write_text(f'other();\n{source}{end}')
                self.assertEqual(count_scope(root, scope), {
                    'files': {name: 3}, 'legacy': 0, 'new': 3, 'total': 3})
            for source in (end, 'const resolveEvidence = () => null;', renamed,
                           unrelated + end, same_signature + end, renamed + renamed + end,
                           f'function unrelated() {{\n{renamed}{end}\n}}',
                           renamed.replace('  const', '    const') + end,
                           renamed.replace('resolveEvidence', 'resolveEvidenceLater') + end,
                           f'const resolveEvidenceLater = () => null;\n{end}',
                           f'// const resolveEvidence = () => null;\n{end}',
                           f'const other = resolveEvidence();\n{end}'):
                path.write_text(source)
                with self.assertRaisesRegex(ValueError, '范围符号缺失'):
                    count_scope(root, scope)
            other = path.with_name('Other.tsx')
            other.write_text(renamed + end)
            with self.assertRaisesRegex(ValueError, '范围符号缺失'):
                count_scope(root, {'legacy': [], 'new': [[other.relative_to(root).as_posix(), *entry[1:]]]})

    def test_canvas_feedback_scope_tracks_only_the_frozen_condition_and_its_rename(self):
        from adaptive import HERE, read
        name = 'interfaces/panel/modules/chat/CanvasLibrary.tsx'
        entry = [name, '            <If when={props.feedbackSession', '          </View>']
        self.assertIn(entry, read(HERE / 'host_scope.json')['additions'])
        scope = {'legacy': [], 'new': [entry]}
        with temporary() as tmp:
            root = Path(tmp)
            path = root / name
            path.parent.mkdir(parents=True)
            original = '            <If when={props.feedbackSession && selectedShape()}>'
            renamed = '            <If when={session || (props.feedbackSession && selectedShape())}>'
            end = entry[2]
            for condition in (original, renamed):
                path.write_text(f'<View>\n{condition}\n              <Text />\n            </If>\n{end}')
                self.assertEqual(count_scope(root, scope), {
                    'files': {name: 3}, 'legacy': 0, 'new': 3, 'total': 3})
            for source in (end, renamed, f'  {renamed}\n{end}',
                           f'{renamed.replace("selectedShape()", "other()")}\n{end}'):
                path.write_text(source)
                with self.assertRaisesRegex(ValueError, '范围符号缺失'):
                    count_scope(root, scope)

    def test_chat_history_scope_tracks_only_the_frozen_import_and_its_rename(self):
        from adaptive import HERE, read
        name = 'interfaces/panel/modules/Chat.tsx'
        marker = 'import { createHistoryResults'
        entry = [name, marker, marker]
        self.assertIn(entry, read(HERE / 'host_scope.json')['additions'])
        scope = {'legacy': [], 'new': [entry]}
        original = ('import { createHistoryResults, type HistoryResult, appendFeedback, evidenceRow, '
                    'sameResource, toolObjects, type EvidenceRef, type ResultActions, type ResultLink, '
                    'type SelectionFeedback } from "./chat/workspaceReferences";')
        renamed = original.replace('import { ', 'import { applicationReceipt, ')
        with temporary() as tmp:
            root = Path(tmp)
            path = root / name
            path.parent.mkdir(parents=True)
            for declaration in (original, renamed):
                path.write_text(f'import {{ other }} from "./other";\n{declaration}\ncreateHistoryResults();')
                self.assertEqual(count_scope(root, scope), {
                    'files': {name: 1}, 'legacy': 0, 'new': 1, 'total': 1})
            for source in ('', 'createHistoryResults();', renamed.replace('createHistoryResults', 'other'),
                           renamed.replace('workspaceReferences', 'other'), '// ' + renamed):
                path.write_text(source)
                with self.assertRaisesRegex(ValueError, '范围符号缺失'):
                    count_scope(root, scope)
            (root / 'Other.tsx').write_text(renamed)
            with self.assertRaisesRegex(ValueError, '范围符号缺失'):
                count_scope(root, {'legacy': [], 'new': [['Other.tsx', marker, marker]]})

    def test_chat_tray_scope_tracks_only_the_frozen_condition_and_its_rename(self):
        from adaptive import HERE, read
        name = 'interfaces/panel/modules/Chat.tsx'
        marker = '<If when={trayAvailable() && !("selection"'
        entry = [name, marker, marker]
        self.assertIn(entry, read(HERE / 'host_scope.json')['additions'])
        scope = {'legacy': [], 'new': [entry]}
        original = ('<If when={trayAvailable() && !("selection" in entry()) && '
                    '(!("capture" in entry()) || !!draftAttachmentImage(entry()))}>')
        renamed = original.replace('!("selection"', '!("expiredResearch" in entry()) && !("selection"')
        with temporary() as tmp:
            root = Path(tmp)
            path = root / name
            path.parent.mkdir(parents=True)
            for condition in (original, renamed):
                path.write_text(f'<View>\n                    {condition}\n<PanelAction />\n</If>')
                self.assertEqual(count_scope(root, scope), {
                    'files': {name: 1}, 'legacy': 0, 'new': 1, 'total': 1})
            for source in ('<View />', '<If when={trayAvailable()}>',
                           renamed.replace('selection', 'other'),
                           renamed.replace('draftAttachmentImage', 'otherImage')):
                path.write_text(source)
                with self.assertRaisesRegex(ValueError, '范围符号缺失'):
                    count_scope(root, scope)
            (root / 'Other.tsx').write_text(renamed)
            with self.assertRaisesRegex(ValueError, '范围符号缺失'):
                count_scope(root, {'legacy': [], 'new': [['Other.tsx', marker, marker]]})

    def test_draft_attachments_scope_distinguishes_frozen_selection_returns(self):
        from adaptive import HERE, read
        name = 'interfaces/panel/modules/chat/draftAttachments.ts'
        additions = read(HERE / 'host_scope.json')['additions']
        with temporary() as tmp:
            root = Path(tmp)
            path = root / name
            path.parent.mkdir(parents=True)
            for value, other in [('0', 'null'), ('null', '0')]:
                with self.subTest(value=value):
                    original = f'if ("selection" in entry) return {value};'
                    renamed = f'if ("selection" in entry || "expiredResearch" in entry) return {value};'
                    entry = [name, original, original]
                    self.assertIn(entry, additions)
                    scope = {'legacy': [], 'new': [entry]}
                    for condition in (original, renamed):
                        path.write_text(f'  {condition}\n  return fallback;')
                        self.assertEqual(count_scope(root, scope), {
                            'files': {name: 1}, 'legacy': 0, 'new': 1, 'total': 1})
                    for source in ('', renamed.replace('expiredResearch', 'other'),
                                   renamed.replace(f'return {value}', f'return {other}')):
                        path.write_text(source)
                        with self.assertRaisesRegex(ValueError, '范围符号缺失'):
                            count_scope(root, scope)

    def test_migrated_catalog_and_workspace_reads_remain_in_scope(self):
        from adaptive import HERE, read
        scope = read(HERE / 'host_scope.json')
        counts = count_scope(ROOT, scope)['files']
        for name in ('workspaceReads.ts', 'WorkspacePicker.tsx', 'CatalogView.tsx', 'workbenchDraft.ts'):
            self.assertGreater(counts['interfaces/panel/modules/chat/' + name], 0)
        self.assertGreater(counts['interfaces/panel/ui/TitleBand.tsx'], 0)
        self.assertGreater(counts['interfaces/panel/shell/Shell.tsx'], 0)
        self.assertGreater(counts['interfaces/panel/modules/chat/CanvasEditor.tsx'], 0)

    def test_migrated_read_scope_ignores_unrelated_selection_and_detects_missing_symbols(self):
        from adaptive import HERE, read
        scope = read(HERE / 'host_scope.json')
        draft = 'interfaces/panel/modules/chat/workbenchDraft.ts'
        with temporary() as tmp:
            root = Path(tmp)
            for name in count_scope(ROOT, scope)['files']:
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes((ROOT / name).read_bytes())
            path = root / draft
            src = path.read_text(encoding='utf-8')
            original = count_scope(root, scope)
            marker = 'const selectionGrid = findGrid('
            self.assertIn(marker, src)
            path.write_text(src.replace(marker, 'updateSelection();\n    ' + marker), encoding='utf-8')
            self.assertEqual(count_scope(root, scope), original)
            path.write_text(src.replace('const previous = instance;', ''), encoding='utf-8')
            with self.assertRaises(ValueError):
                count_scope(root, scope)

    def test_workspace_rejects_missing_tree_wrong_title_and_revoked_picker(self):
        from adaptive import workspace_state
        close = {'name': '关闭工作区', 'id': 'workspace-close', 'role': 'Button'}
        title = {'name': '打开', 'id': 'workspace-title', 'role': 'Button'}
        search = {'name': '搜索工作区', 'id': '', 'role': 'Edit'}
        files = {'name': '文件', 'id': '', 'role': 'Button'}
        sheets = {'name': '表格', 'id': '', 'role': 'Button'}
        for rows in ([], [close], [close, title, files, sheets], [close, title, search],
                     [close, title, search, files], [close, title | {'name': 'sample-sheet'}],
                     [close, title | {'name': '其他'}, search, files, sheets]):
            with self.subTest(rows=rows), self.assertRaises(RuntimeError):
                workspace_state(rows)
        self.assertEqual(workspace_state([close, title, search, files, sheets]), ('picker', '搜索工作区'))
        self.assertEqual(workspace_state([close, title | {'name': '会话文件'}]), ('files', '会话文件'))
        self.assertEqual(workspace_state([close, title | {'name': 'sample-sheet'},
                                          {'name': 'A 1', 'id': '', 'role': 'Edit'}]), ('recent', 'sample-sheet'))

    def opening_picker(self):
        from unittest.mock import Mock
        from adaptive import WebPanel

        panel = WebPanel.__new__(WebPanel)
        panel.locate = Mock(return_value=[1, 2, 3, 4])
        panel.activate = Mock(return_value=17)
        panel.visible = Mock()
        # Reduced from the Web warm-open snapshots before and after layout.
        pending = [{'name': 'Open', 'id': 'panel-workspace-pane', 'role': 'Group'},
                   {'name': 'Close workspace', 'id': 'workspace-close', 'role': 'Button'},
                   {'name': 'Files', 'id': None, 'role': 'Button'},
                   {'name': 'Files', 'id': None, 'role': 'Group'},
                   {'name': 'Sheets', 'id': None, 'role': 'Button'}]
        title = {'name': 'Open', 'id': 'workspace-title', 'role': 'Button'}
        search = {'name': 'Search workspace', 'id': None, 'role': 'Edit'}
        panel.tree = Mock()
        return panel, pending, title, search

    def test_expand_waits_for_picker_without_restarting_input(self):
        panel, pending, title, search = self.opening_picker()
        panel.tree.side_effect = [pending, pending + [title], pending + [title, search]]
        panel.expand('warm', 1)
        panel.activate.assert_called_once()
        panel.visible.assert_called_once_with('warm', 1, 17, [1, 2, 3, 4], 'Searchworkspace',
                                              input_bounds=[1, 2, 3, 4], first_workspace='picker',
                                              actions=['open'], picker_available=True)

    def test_expand_rejects_duplicate_pane_with_unnamed_copy_without_retry(self):
        for name in (None, ''):
            with self.subTest(name=name):
                panel, pending, title, search = self.opening_picker()
                panel.tree.side_effect = [pending + [pending[0] | {'name': name}], pending + [title, search]]
                with self.assertRaisesRegex(RuntimeError, '不唯一'):
                    panel.expand('warm', 1)
                panel.tree.assert_called_once()
                panel.activate.assert_called_once()
                panel.visible.assert_not_called()

    def test_expand_accepts_single_unnamed_pane_until_deadline(self):
        from unittest.mock import patch
        for name in (None, ''):
            with self.subTest(name=name), patch('adaptive.now', side_effect=[0, 11969, 11999]):
                panel, pending, title, search = self.opening_picker()
                pending[0]['name'] = name
                panel.tree.side_effect = [pending, pending + [title, search]]
                panel.expand('warm', 1)
                panel.activate.assert_called_once()
                self.assertEqual(panel.visible.call_args.args[2], 17)

    def test_expand_rejects_complete_picker_returned_at_or_after_deadline(self):
        from unittest.mock import patch
        for returned in (12000, 12029):
            with self.subTest(returned=returned), temporary() as tmp, patch(
                    'adaptive.now', side_effect=[0, 11999, returned]):
                panel, pending, title, search = self.opening_picker()
                panel.folder = Path(tmp)
                complete = pending + [title, search]
                panel.tree.side_effect = [pending, complete]
                with self.assertRaisesRegex(RuntimeError, '不完整'):
                    panel.expand('warm', 1)
                self.assertEqual(json.loads((panel.folder / 'unmatched.json').read_text()), complete)
                self.assertEqual(panel.tree.call_count, 2)
                panel.activate.assert_called_once()
                panel.visible.assert_not_called()

    def test_expand_preserves_last_incomplete_picker_on_timeout(self):
        from unittest.mock import patch
        panel, pending, title, _ = self.opening_picker()
        panel.tree.side_effect = [pending, pending + [title]]
        with temporary() as tmp, patch('adaptive.now', side_effect=[0, 1, 12001]):
            panel.folder = Path(tmp)
            with self.assertRaisesRegex(RuntimeError, '不完整'):
                panel.expand('warm', 1)
            self.assertEqual(json.loads((panel.folder / 'unmatched.json').read_text()), pending + [title])
        panel.activate.assert_called_once()
        panel.visible.assert_not_called()

    def test_expand_propagates_host_errors_during_picker_layout(self):
        for reason in ('lost focus', 'window changed', 'access denied'):
            panel, pending, title, search = self.opening_picker()
            panel.tree.side_effect = [pending, RuntimeError(reason), pending + [title, search]]
            with self.subTest(reason=reason), self.assertRaisesRegex(RuntimeError, reason):
                panel.expand('warm', 1)
            self.assertEqual(panel.tree.call_count, 2)
            panel.activate.assert_called_once()

    def test_expand_rejects_picker_replaced_by_files_during_layout(self):
        panel, pending, title, search = self.opening_picker()
        files = [pending[1], title | {'name': 'Conversation files'}]
        panel.tree.side_effect = [pending, files, pending + [title, search]]
        with self.assertRaises(RuntimeError):
            panel.expand('warm', 1)
        self.assertEqual(panel.tree.call_count, 2)
        panel.visible.assert_not_called()

    def test_expand_rejects_conflicting_picker_without_retry(self):
        panel, pending, title, search = self.opening_picker()
        for extra in ([title | {'name': 'Other'}], [title, title], [pending[1]],
                      [search | {'name': 'A 1'}], [title | {'name': 'Conversation files'}],
                      [title, search, search]):
            panel.tree.reset_mock()
            panel.tree.side_effect = [pending + extra, pending + [title, search]]
            with self.subTest(extra=extra), self.assertRaises(RuntimeError):
                panel.expand('warm', 1)
            self.assertEqual(panel.tree.call_count, 1)
        panel.visible.assert_not_called()

    def test_picker_activate_waits_for_moving_button_and_clicks_once(self):
        import os
        from unittest.mock import Mock

        from adaptive import FILES, SHEETS, WebPanel
        chrome = os.getenv('ALEPH_BROWSER_LIVE_CHROME_PATH', 'C:/Program Files/Google/Chrome/Application/chrome.exe')
        if sys.platform != 'win32' or not Path(chrome).is_file():
            self.skipTest('requires Windows Chrome')
        from playwright.sync_api import sync_playwright
        with sync_playwright() as driver:
            browser = driver.chromium.launch(executable_path=chrome)
            try:
                panel = WebPanel.__new__(WebPanel)
                panel.gateway = Mock()
                panel.gateway.poll.return_value = None
                page = panel.page = browser.new_page()
                for names in (FILES, SHEETS):
                    label = names[0]
                    page.set_content(f'''<style>button{{display:block;width:352px;height:29px}}</style>
                        <div id="picker" style="transform:translateY(29px)">
                        <button aria-label="{label}"><span aria-label="{label}">{label}</span></button>
                        <button aria-label="画布">画布</button></div>''')
                    rect = panel.locate(*names)
                    page.evaluate("""() => {
                        window.hits = [];
                        document.onpointerdown = e => hits.push([e.target.closest('button').ariaLabel,
                            picker.getBoundingClientRect().top]);
                        picker.animate([{transform:'translateY(29px)'}, {transform:'translateY(0)'}],
                            {duration:250, fill:'forwards'});
                    }""")
                    panel.activate(rect, names)
                    self.assertEqual(page.evaluate('hits'), [[label, 8]])
            finally:
                browser.close()

    def test_picker_open_close_drag_setup_and_manual_sheet_in_browser(self):
        import os
        from unittest.mock import Mock

        from adaptive import LOAD, SHEET, WebPanel, validate_open_frame
        chrome = os.getenv('ALEPH_BROWSER_LIVE_CHROME_PATH', 'C:/Program Files/Google/Chrome/Application/chrome.exe')
        if sys.platform != 'win32' or not Path(chrome).is_file():
            self.skipTest('requires Windows Chrome and OCR')
        from playwright.sync_api import sync_playwright
        with temporary() as tmp, sync_playwright() as driver:
            browser = driver.chromium.launch(executable_path=chrome)
            try:
                page = browser.new_page()
                page.set_content('''<style>input,button,section{font:18px Arial}input{width:330px;padding:6px}</style>
                    <button aria-label="Open chat 工作空间样本">Sample</button><span>固定工作空间内容</span>
                    <button aria-label="Open workspace" onclick="pane.hidden=false">Open</button>
                    <section hidden id="pane" data-testid="panel-workspace-pane">
                    <button data-testid="workspace-title" id="heading" aria-label="Open"
                      onclick="picker.hidden=false;heading.textContent='Open';heading.setAttribute('aria-label','Open');content.hidden=true">Open</button>
                    <button data-testid="workspace-close" aria-label="Close workspace" onclick="pane.hidden=true">Close</button>
                    <div id="picker"><input aria-label="Search workspace" placeholder="Search workspace">
                    <button aria-label="Files" onclick="picker.hidden=true;heading.textContent='Conversation files';
                      heading.setAttribute('aria-label','Conversation files');content.hidden=false">Files</button>
                    <button aria-label="Sheets" onclick="picker.hidden=true;catalog.hidden=false">Sheets</button></div>
                    <div hidden id="content"><span>No files in this conversation.</span></div>
                    <button hidden id="catalog" aria-label="sample-sheet" onclick="grid.hidden=false;catalog.hidden=true;
                      heading.textContent='sample-sheet';heading.setAttribute('aria-label','sample-sheet')">sample-sheet</button>
                    <div hidden id="grid" style="font:14px/19px Arial">
                    <div style="display:flex;gap:4px"><span style="width:40px"></span><span style="width:128px">A</span></div>
                    <div style="display:flex;gap:4px;align-items:center;margin-top:4px"><span style="width:40px">1</span>
                    <div id="outer" style="box-sizing:border-box;width:128px;height:28px;padding:5px 9px">
                    <input style="display:block;box-sizing:border-box;width:110px;height:18px" id="cell" aria-label="A 1">
                    </div></div></div></section>''')
                gateway = Mock()
                gateway.poll.return_value = None
                run = {'run': 'probe', 'revision': 'sample', 'conditions': {'device': 'test'}, 'rows': []}
                panel = WebPanel(gateway, browser, page, Path(tmp), run)
                panel.expand('cold', 1)
                self.assertEqual(run['rows'][0]['expected'], 'Searchworkspace')
                self.assertEqual(run['rows'][0]['actions'], ['open'])
                panel.collapse()
                self.assertFalse(page.locator('#pane').is_visible())
                panel.expand('prepare', LOAD['cold'] + 1)
                self.assertEqual(run['preparation'][0]['actions'], ['open', 'files'])
                self.assertEqual(run['preparation'][0]['first_workspace'], 'picker')
                self.assertIn('Conversationfiles', run['preparation'][0]['observed'])
                panel.open_sheet(SHEET)
                self.assertEqual(run['sheet_actions'], ['picker', 'sheets', 'sample-sheet'])
                self.assertTrue(page.locator('#cell').is_visible())
                cell = page.locator('#outer').bounding_box()
                self.assertEqual(page.locator('#cell').bounding_box()['x'], cell['x'] + 9)
                self.assertEqual(panel.grid_bounds(), [round(cell['x'])-44, round(cell['y'])-24, 58, 48])
                panel.collapse()
                panel.expand('warm', 1)
                self.assertEqual(run['rows'][-1]['first_workspace'], 'recent')
                self.assertIn('sample-sheet', run['rows'][-1]['observed'])
                row = run['rows'][-1]
                from PIL import Image
                with Image.open(Path(tmp) / 'warm-1.png') as image:
                    x, y, w, h = row['bounds']
                    title = image.crop((x, y, x+w, y+h))
                    cache = {}
                    validate_open_frame(row, image, title, 'web', cache)
                    x, y, w, h = row['content_bounds']
                    for label, mask in [('A', (x+44, y, x+58, y+20)), ('1', (x, y+28, x+14, y+48))]:
                        covered = image.copy()
                        covered.paste('white', mask)
                        with self.subTest(covered=label), self.assertRaises(ValueError):
                            validate_open_frame(row, covered, title, 'web', cache)
                    with self.assertRaises(ValueError):
                        validate_open_frame(row | {'content_bounds': [x+9, y+5, w, h]}, image, title, 'web', cache)
            finally:
                browser.close()

    def test_recent_requires_grid_in_title_frame(self):
        from unittest.mock import Mock, patch

        from adaptive import Panel, validate_open_frame
        from PIL import Image, ImageDraw
        with temporary() as tmp:
            panel = Panel.__new__(Panel)
            panel.pid, panel.folder = 7, Path(tmp)
            panel.created_filetime = 1001
            panel.run = {'run': 'test', 'revision': 'sample', 'conditions': {'device': 'd'}, 'rows': []}
            panel.tree = Mock(return_value=[{'name': '关闭工作区', 'role': 'Button', 'id': 'workspace-close'},
                                            {'name': 'sample-sheet', 'role': 'Button', 'id': 'workspace-title'},
                                            {'name': 'A 1', 'role': 'Edit', 'id': ''}])
            panel.locate = lambda name, *args: [60, 72, 128, 28] if name == 'A 1' else [0, 0, 100, 28]
            panel.activate = Mock(return_value=1)
            title = Image.new('RGB', (200, 110), 'white')
            ImageDraw.Draw(title).text((2, 2), 'sample-sheet', fill='black')
            grid = title.copy()
            for x, y, label in [(60, 48, 'A'), (16, 76, '1')]:
                ImageDraw.Draw(grid).text((x, y), label, fill='black')

            def recognize(crop, scale):
                if crop.size == (100, 28):
                    return 'sample-sheet'
                return 'A1A1' if crop.getcolors(1) is None else ''

            panel.screen = Mock(side_effect=[title, grid])
            with patch('adaptive.recognize_crop', recognize), patch('adaptive.now', side_effect=[1, 2, 3, 4]):
                panel.expand('warm', 1)
            self.assertEqual(panel.run['rows'][0]['visible_ms'], 4)
            row = panel.run['rows'][0]
            self.assertEqual(row['content_observed'], 'A1A1')
            cache = {}
            with patch('adaptive.recognize_crop', side_effect=recognize) as ocr:
                for image in (grid, grid.copy()):
                    validate_open_frame(row, image, title.crop((0, 0, 100, 28)), 'windows', cache)
                self.assertEqual(ocr.call_count, 2)
                with self.assertRaises(ValueError):
                    validate_open_frame(row, title, title.crop((0, 0, 100, 28)), 'windows', cache)
            panel.screen = Mock(return_value=title)
            with patch('adaptive.recognize_crop', recognize), patch('adaptive.now', side_effect=[1, 2, 13000]), self.assertRaises(RuntimeError):
                panel.expand('warm', 2)
            self.assertEqual(len(panel.run['rows']), 1)

    def test_native_prepare_retries_ocr_on_same_frame_without_moving_drag_marker(self):
        from unittest.mock import Mock, patch

        from adaptive import Panel
        from PIL import Image, ImageDraw
        with temporary() as tmp:
            panel = Panel.__new__(Panel)
            panel.pid, panel.folder = 7, Path(tmp)
            panel.created_filetime = 1001
            panel.run = {'run': 'test', 'revision': 'sample', 'conditions': {'device': 'd'}}
            image = Image.new('RGB', (800, 440), 'white')
            ImageDraw.Draw(image).text((24, 24), 'files', fill='black')
            ImageDraw.Draw(image).text((292, 304), 'empty', fill='black')
            panel.screen = Mock(side_effect=[image])
            panel.tree = Mock(return_value=[{'name': '关闭工作区', 'role': 'Button', 'id': 'workspace-close'},
                                            {'name': '会话文件', 'role': 'Button', 'id': 'workspace-title'}])
            panel.title = [0, 0, 800, 145]

            def recognize(crop, scale):
                return {(800, 145): '关闭', (820, 165): '会话文件关闭', (216, 32): '',
                        (236, 52): '当前会话暂无文件。'}[crop.size]

            with patch('adaptive.recognize_crop', recognize), patch('adaptive.now', side_effect=[1, 2, 13000]):
                panel.visible('prepare', 11, 1, panel.title, '会话文件', content_bounds=[292, 304, 216, 32])
            row = panel.run['preparation'][0]
            self.assertEqual(row['visible_ms'], 2)
            self.assertEqual(row['bounds'], [0, 0, 800, 145])
            self.assertEqual(row['observed'], '会话文件关闭')
            self.assertEqual(row['content_observed'], '当前会话暂无文件。')

    def test_chinese_web_reference_rejects_substitution_occlusion_and_tampered_evidence(self):
        import os
        from unittest.mock import Mock, patch

        from adaptive import WebPanel, validate_operation
        from PIL import Image
        chrome = os.getenv('ALEPH_BROWSER_LIVE_CHROME_PATH', 'C:/Program Files/Google/Chrome/Application/chrome.exe')
        if sys.platform != 'win32' or not Path(chrome).is_file():
            self.skipTest('requires Windows Chrome and Noto Sans SC')
        from playwright.sync_api import sync_playwright
        with temporary() as tmp, sync_playwright() as driver:
            browser = driver.chromium.launch(executable_path=chrome)
            page = browser.new_page(locale='zh-Hans')
            gateway = Mock()
            gateway.poll.return_value = None
            run = {'run': 'test', 'revision': 'sample', 'conditions': {'device': 'd'}}
            panel = WebPanel(gateway, browser, page, Path(tmp), run)
            panel.tree = Mock(return_value=[{'name': '关闭工作区', 'role': 'Button', 'id': 'workspace-close'},
                                            {'name': '会话文件', 'role': 'Button', 'id': 'workspace-title'}])

            def sample(text):
                pixels = page.evaluate('''text => {
                    const c = document.createElement('canvas'); c.width = 120; c.height = 28;
                    const ctx = c.getContext('2d');
                    ctx.fillStyle = '#f7fdff'; ctx.fillRect(0,0,120,28);
                    ctx.fillStyle = '#636978'; ctx.font = '12px Noto Sans SC'; ctx.fillText(text,6,18);
                    return [...ctx.getImageData(0,0,120,28).data];
                }''', text)
                return Image.frombytes('RGBA', (120, 28), bytes(pixels)).convert('RGB')

            def attempt(image):
                panel.screen = Mock(side_effect=[image])
                with patch('adaptive.recognize_crop', side_effect=['会话文件', '当前会话无文件。']), patch(
                        'adaptive.now', side_effect=[1, 2, 13000]):
                    panel.visible('prepare', 11, 1, [0, 0, 120, 28], '会话文件', content_bounds=[0, 0, 120, 28],
                                  first_workspace='picker', picker_available=True, actions=['open', 'files'])

            for text in ('当前会话无文件。', '当前会话皙无文件。', ''):
                with self.assertRaises(RuntimeError):
                    attempt(sample(text))
            image = sample('当前会话暂无文件。')
            for color in ((245, 253, 255), (247, 251, 255), (247, 253, 254), (0, 0, 0)):
                image.putpixel((0, 0), color)
                with self.assertRaises(RuntimeError):
                    attempt(image)
            image.putpixel((0, 0), (246, 254, 255))
            attempt(image)
            row = run['preparation'][0]
            self.assertEqual(row['content_observed'], '当前会话无文件。')
            proof = row['content_reference']
            self.assertEqual(proof['max_delta'], [1, 1, 0])
            validate_operation(row, Path(tmp), 'web')
            for field in ('reference_sha256', 'crop_sha256', 'max_delta', 'png'):
                with self.assertRaises(ValueError):
                    validate_operation(row | {'content_reference': proof | {field: ''}}, Path(tmp), 'web')
            with self.assertRaises(ValueError):
                validate_operation(row, Path(tmp), 'windows')
            sample('当前会话无文件。').save(Path(tmp) / 'prepare-11.png')
            with self.assertRaises(ValueError):
                validate_operation(row, Path(tmp), 'web')
            browser.close()

    def test_drag_preparation_rejects_picker_only_and_missing_file_content(self):
        from adaptive import LOAD, validate_operation
        row = {'scenario': 'prepare', 'seq': LOAD['cold']+1, 'start_ms': 10, 'first_workspace': 'picker', 'picker_available': True,
                   'actions': ['open', 'files'], 'expected': 'Conversationfiles', 'observed': 'Conversationfiles',
                   'content_observed': 'NOfilesinthisconversation.'}
        validate_operation(row, None, 'web')
        for change in [{'content_observed': 'Loading'}, {'actions': ['open']},
                       {'expected': 'Searchworkspace', 'observed': 'Searchworkspace'}]:
            with self.subTest(change=change), self.assertRaises(ValueError):
                validate_operation(row | change, None, 'web')

    def test_picker_cannot_continue_after_revocation_or_focus_loss(self):
        from unittest.mock import Mock

        from adaptive import SHEETS, Panel
        panel = Panel.__new__(Panel)
        panel.locate = Mock(return_value=[100, 50, 40, 20])
        panel.activate = Mock(side_effect=AssertionError('unexpected input'))
        for rows in ([], [{'name': 'Search workspace', 'role': 'Edit', 'id': ''}], RuntimeError('focus lost')):
            panel.tree = Mock(side_effect=[rows])
            with self.subTest(rows=rows), self.assertRaises(RuntimeError):
                panel.choose(SHEETS)

    def test_picker_transition_and_collapse_require_live_accessibility_tree(self):
        from unittest.mock import Mock

        from adaptive import SHEETS, Panel
        panel = Panel.__new__(Panel)
        panel.locate = Mock(return_value=[100, 50, 40, 20])
        panel.activate = Mock(return_value=11)
        panel.tree = Mock(side_effect=[[{'name': 'Search workspace', 'role': 'Edit', 'id': ''},
                                       {'name': 'Sheets', 'role': 'Button', 'id': ''},
                                       {'name': 'Close workspace', 'role': 'Button', 'id': 'workspace-close'}], [], []])
        with self.assertRaises(RuntimeError):
            panel.choose(SHEETS)
        with self.assertRaises(RuntimeError):
            panel.collapse()

    def test_missing_or_wrong_frame_fails(self):
        rows = [{'seq': i, 'start_ms': 0, 'visible_ms': i, 'correct': True} for i in range(1, 101)]
        result = summarize_run(rows, 100)
        self.assertEqual((result['p50_ms'], result['p95_ms']), (50, 95))
        self.assertTrue(result['passed'])
        self.assertFalse(summarize_run(rows[:-1], 100)['passed'])
        for change in [{'correct': False}, {'seq': 2}, {'device': 'other'},
                       {'visible_ms': -1}, {'visible_ms': float('nan')},
                       {'position': 10, 'target': 20}, {'dropped': 1}]:
            with self.subTest(change=change):
                self.assertFalse(summarize_run([rows[0] | change, *rows[1:]], 100)['passed'])
        rows[0] = {'seq': 1, 'start_ms': 0, 'rpc_ms': 1, 'correct': True}
        self.assertFalse(summarize_run(rows, 100)['passed'])

    def test_only_drag_requires_under_100_ms(self):
        row = {'seq': 1, 'start_ms': 1, 'visible_ms': 101, 'correct': True}
        self.assertTrue(summarize_run([row], 1)['passed'])
        drag = row | {'scenario': 'drag', 'source': 12, 'position': 22, 'target': 22}
        self.assertFalse(summarize_run([drag | {'frames': [[101_000_000, 22]]}], 1)['passed'])
        self.assertTrue(summarize_run([drag | {'visible_ms': 100, 'frames': [[100_000_000, 22]]}], 1)['passed'])

    def test_scope_excludes_tests_and_counts_overlapping_moves_once(self):
        with temporary() as tmp:
            root = Path(tmp)
            (root / 'a.rs').write_text('// header\nfn a() {}\n\nfn b() {}\n#[cfg(test)]\nmod tests {}')
            scope = {'legacy': [['a.rs'], ['a.rs', 'fn a', 'fn b']], 'new': []}
            self.assertEqual(count_scope(root, scope)['legacy'], 2)
            scope['legacy'][1][1] = 'missing'
            with self.assertRaises(ValueError):
                count_scope(root, scope)

    def test_compare_refuses_empty_capture_even_with_success_flag(self):
        with temporary() as tmp:
            root = Path(tmp)
            (root / 'run.json').write_text(json.dumps({'passed': True, 'rows': []}))
            self.assertNotEqual(compare(root, root, root / 'comparison'), 0)

    def test_drag_cannot_substitute_latency_for_first_matching_frame(self):
        row = {'seq': 1, 'start_ms': 1, 'visible_ms': 10, 'correct': True, 'scenario': 'drag',
                   'source': 12, 'position': 22, 'target': 22, 'frames': [[30_000_000, 22]]}
        self.assertFalse(summarize_run([row], 1)['passed'])

    def test_required_hosts_cannot_fallback(self):
        from adaptive import HOSTS, application_passes
        fallback = dict(executed=False, displayed_revision='9007199254740993', summary_readable=True,
                        reason='runtime_unavailable', frames_after_close=0, duplicate_writes=0, active_leases=0,
                        implicit_sends=0, saves=0, skipped=False, simulated=False)
        actual = dict(fallback, executed=True, reason='', saves=1, curve_changed=True, chart_switched=True,
                      draft_attached=True, source_cleared=True, account_cleared=True, hidden_paused=True,
                      hang_terminated=True, recovered=True, history_readable=True, reopened_without_replay=True,
                      cycles_released=True)
        for host in HOSTS:
            self.assertTrue(application_passes(host, actual))
            self.assertEqual(application_passes(host, fallback), host not in ('windows', 'macos'))
        self.assertTrue(application_passes('remote', dict(fallback, reason='remote_read_only')))
        for key in ('frames_after_close', 'duplicate_writes', 'active_leases', 'implicit_sends', 'saves'):
            self.assertFalse(application_passes('macos', dict(actual, **{key: 2})))
        for host in ('unknown', None, []):
            self.assertFalse(application_passes(host, actual))
        for row in (None, [], {}, dict(passed=True), dict(actual, executed=False), dict(fallback, reason='  '),
                    dict(actual, reason='unknown'), dict(actual, shot='missing.png')):
            self.assertFalse(application_passes('web', row))
        for revision in (1, True, '', '0', '01', '１', '-1', '1.0', '1\n', str(2**64)):
            self.assertFalse(application_passes('windows', dict(actual, displayed_revision=revision)))
        for row in (actual, fallback):
            for key, value in row.items():
                with self.subTest(key=key, executed=row['executed']):
                    missing = row.copy()
                    del missing[key]
                    self.assertFalse(application_passes('web', missing))
                    for bad in (None, 1.0, False if type(value) is int else 0, not value, 'unknown'):
                        self.assertFalse(application_passes('web', dict(row, **{key: bad})))

    def test_stage_three_capture_records_missing_application_adapter(self):
        from unittest.mock import patch
        from adaptive import capture
        with temporary() as tmp, patch('adaptive.sys.platform', 'win32'), redirect_stdout(StringIO()), \
                patch('adaptive.archive', side_effect=RuntimeError('unexpected build')) as archive:
            folder = Path(tmp)
            self.assertNotEqual(capture('HEAD', 'windows', 3, folder), 0)
            run = json.loads((folder / 'run.json').read_text(encoding='utf-8'))
            self.assertFalse(run['complete'])
            self.assertFalse(run['passed'])
            self.assertIn('应用', ' '.join(run['errors']))
            archive.assert_not_called()

    def test_off_host_capture_cannot_pass_or_report_desktop_drag_for_mobile(self):
        from adaptive import capture
        with temporary() as tmp:
            folder = Path(tmp) / 'mobile evidence'
            with redirect_stdout(StringIO()):
                self.assertNotEqual(capture('HEAD', 'mobile', 3, folder), 0)
            run = json.loads((folder / 'run.json').read_text(encoding='utf-8'))
            self.assertFalse(run['passed'])
            self.assertNotIn('drag', run['summary'])

    def test_partial_release_digest_cannot_be_reused(self):
        from adaptive import digest, release
        with temporary() as tmp:
            root = Path(tmp)
            directory = root / 'source/target/release'
            directory.mkdir(parents=True)
            server, host = (directory / name for name in ('aleph-server.exe', 'aleph-nsh-shell.exe'))
            server.write_bytes(b'server')
            host.write_bytes(b'host')
            (root / 'build.json').write_text(json.dumps({'revision': 'commit', 'server_sha256': digest(server),
                                                            'host_sha256': digest(host)}))
            host.write_bytes(b'different')
            with self.assertRaises(ValueError):
                release(root / 'source', root, 'commit', False)

    def test_reject_unbound_non_finite_positions_and_zero_samples(self):
        row = {'seq': 1, 'start_ms': 1, 'visible_ms': 90, 'correct': True, 'target': 12, 'position': float('nan')}
        self.assertFalse(summarize_run([row], 1)['passed'])
        self.assertFalse(summarize_run([], 0)['passed'])

    def test_reject_duplicate_shot_and_mixed_devices_in_complete_comparison(self):
        from unittest.mock import patch

        from adaptive import CORE_OPTIONS, LOAD, digest, save
        from PIL import Image, ImageDraw

        def frame(text):
            image = Image.new('RGB', (180, 50), 'white')
            ImageDraw.Draw(image).text((2, 2), text, fill='black')
            return image

        labels = {frame(text).tobytes(): text for text in ('Conversationfiles', 'Searchworkspace')}
        ocr = patch('adaptive.recognize_crop', side_effect=lambda crop, scale: labels.get(crop.tobytes(), ''))
        self.addCleanup(ocr.stop)
        ocr.start()
        with temporary() as tmp:
            root = Path(tmp)
            before, after, out = root / 'old', root / 'new', root / 'result'
            for index, folder in enumerate((before, after)):
                path = folder / folder.name
                path.mkdir(parents=True)
                rows = []
                conditions = {'host': 'windows', 'build': 'release', 'device': 'A', 'load': LOAD, 'window': [1, 1],
                                  'stage': 1, 'connection': 'desktop-ipc-only', 'observer': 'same', 'platform': 'win', 'scope': 's'}
                for name, count in LOAD.items():
                    for seq in range(1, count + 1):
                        png = path / f'{name}-{seq}.png'
                        Image.new('RGB', (2, 2), (seq, 1, 2)).save(png)
                        row = {'run': folder.name, 'revision': folder.name, 'scenario': name, 'device': 'A',
                                   'seq': seq, 'start_ms': 10, 'visible_ms': 50 if index == 0 else 30, 'correct': True,
                                   'bounds': [0, 0, 1, 1], 'shot': str(png.relative_to(folder)), 'sha256': digest(png)}
                        if name == 'drag':
                            row.update(source=15, target=30, position=30, frames=[[row['visible_ms'] * 1000000, 30]])
                        rows.append(row)
                run = {'conditions': conditions, 'revision': folder.name, 'run': folder.name, 'rows': rows, 'passed': True,
                           'scope': {'legacy': 100 - index * 40, 'new': index * 5, 'total': 100 - index * 35}}
                run['workbench_get'] = {'passed': True, 'reads': 4}
                run['build'] = {}
                conditions['core_options'] = CORE_OPTIONS.copy()
                run['core_build'] = {'revision': folder.name, 'exit': 0, 'command': ['cargo', *CORE_OPTIONS]}
                save(folder / 'run.json', run)
            from adaptive import validated
            with self.assertRaises(ValueError):
                validated(before)
            self.assertNotEqual(compare(before, after, out), 0)
            complete_evidence(before, json.loads((before / 'run.json').read_text(encoding='utf-8')))
            complete_evidence(after, run)
            validated(after)
            self.assertEqual(compare(before, after, out), 0)
            receipt = json.loads((out / 'comparison.json').read_text(encoding='utf-8'))
            self.assertEqual(receipt['latency']['warm']['p95_ms'], {'ratio': 2, 'gap_100x': 98})
            self.assertEqual(receipt['lines'], {'legacy': -40, 'new': 5, 'total': -35, 'gap_half_lines': 10})
            self.assertEqual(receipt['burst'][0], {'writes': 100, 'notifications': None, 'driver_notifications': 100, 'reads': 4})
            originals = [(folder, json.loads((folder / 'run.json').read_text(encoding='utf-8')))
                         for folder in (before, after)]
            for stage, application in ((2, None), (3, None), (3, []), (3, {'passed': True}), (True, None), (3.0, None)):
                with self.subTest(stage=stage, application=application):
                    for folder, original in originals:
                        candidate = dict(original, conditions=dict(original['conditions'], stage=stage))
                        if application is not None:
                            candidate['application'] = application
                        save(folder / 'run.json', candidate)
                    if type(stage) is int and stage == 2:
                        validated(after)
                        self.assertEqual(compare(before, after, out), 0)
                    else:
                        self.assertNotEqual(compare(before, after, out), 0)
                        for reviewing in (False, True):
                            with self.assertRaises(ValueError):
                                validated(after, reviewing=reviewing)
            for folder, original in originals:
                save(folder / 'run.json', original)
            burst = next(r for r in rows if r['scenario'] == 'burst')
            edit = next(r for r in rows if r['scenario'] == 'edit')
            warm = next(r for r in rows if r['scenario'] == 'warm')
            for record, key, value in [(rows[0], 'pid', rows[1]['pid']), (warm, 'pid', rows[0]['pid']),
                                       (edit, 'input_ms', edit['visible_ms']), (burst, 'batch', 1),
                                       (burst, 'notifications', burst['notifications'][-1:]),
                                       (burst, 'notification_source', 'client'),
                                       (run['workbench_get'], 'notification_source', 'client'),
                                       (burst, 'resource_revision', 3), (rows[0], 'observed', 'wrong'),
                                       (rows[0], 'expected', ''), (run['opened'], 'handles', 0),
                                       (run['conditions'], 'observer', 'f'*64),
                                       (run['conditions'], 'scope', 'e'*64),
                                       (run['preparation'][0], 'content_observed', 'Loading'),
                                       (run['workbench_get'], 'notifications', [])]:
                with self.subTest(key=key):
                    old = record.get(key)
                    record[key] = value
                    save(after / 'run.json', run)
                    with self.assertRaises((KeyError, ValueError)):
                        validated(after)
                    record[key] = old
            counts = run['workbench_get']
            entry = counts['sheet_entry']
            counts['sheet_entry'] = {'first_workspace': 'picker', 'actions': ['open'], 'picker_available': True,
                                     'expected': 'Searchworkspace'}
            save(after / 'run.json', run)
            with self.subTest('same sheet actions, different first workspace'):
                self.assertNotEqual(compare(before, after, out), 0)
            for key, value in [('first_workspace', 'picker'), ('actions', ['open', 'files']),
                               ('picker_available', True), ('expected', 'Searchworkspace')]:
                counts['sheet_entry'] = entry | {key: value}
                save(after / 'run.json', run)
                with self.subTest(entry=key), self.assertRaisesRegex(ValueError, '独立计数轮'):
                    validated(after)
            counts['sheet_entry'] = entry
            rows[0].update(first_workspace='picker', picker_available=True, expected='Searchworkspace', observed='Searchworkspace')
            save(after / 'run.json', run)
            with self.subTest('JSON-only picker'):
                self.assertNotEqual(compare(before, after, out), 0)
            shot = after / rows[0]['shot']
            frame('Searchworkspace').save(shot)
            rows[0]['sha256'] = digest(shot)
            save(after / 'run.json', run)
            self.assertEqual(compare(before, after, out), 0)
            receipt = json.loads((out / 'comparison.json').read_text(encoding='utf-8'))
            self.assertNotIn('cold', receipt['latency'])
            self.assertIn('cold', receipt['excluded_scenarios'])
            self.assertIn('drag', receipt['latency'])
            rows[0].update(first_workspace='canvas', picker_available=False, actions=['open', 'files'])
            save(after / 'run.json', run)
            self.assertNotEqual(compare(before, after, out), 0)
            frame('Conversationfiles').save(shot)
            rows[0].update(first_workspace='files', actions=['open'], expected='Conversationfiles',
                           observed='Conversationfiles', sha256=digest(shot))
            runtime = {'variant': 'nsh-0.11.0-rdp', 'original_sha256': 'a'*64, 'presence_sha256': 'b'*64}
            run['build']['runtime'] = runtime
            save(after / 'run.json', run)
            self.assertNotEqual(compare(before, after, out), 0)
            run['conditions']['runtime'] = runtime
            save(after / 'run.json', run)
            self.assertNotEqual(compare(before, after, out), 0)
            del run['build']['runtime'], run['conditions']['runtime']
            run.update(passed=False, timing_passed=True)
            calibrated = run['workbench_get']
            for counts in (None, {'passed': False}, {'passed': True, 'reads': None}):
                run['workbench_get'] = counts
                save(after / 'run.json', run)
                self.assertNotEqual(compare(before, after, out), 0)
            run['workbench_get'] = calibrated
            run['timing_passed'] = False
            for row in rows:
                if row['scenario'] == 'drag':
                    end = row['start_ms'] + 200
                    row.update(visible_ms=end)
                    row['frames'][1][0] = end*1000000
            save(after / 'run.json', run)
            self.assertEqual(compare(before, after, out), 0)
            receipt = json.loads((out / 'comparison.json').read_text(encoding='utf-8'))
            self.assertEqual(receipt['latency']['drag']['p95_ms']['ratio'], .2)
            self.assertEqual(receipt['drag_passed'], [True, False])
            self.assertFalse(receipt['passed'])
            run['core_build']['command'][7] = 'profile.release.package.alephcore.opt-level=3'
            save(after / 'run.json', run)
            self.assertNotEqual(compare(before, after, out), 0)
            run['core_build']['command'] = ['cargo', *CORE_OPTIONS]
            run['conditions']['device'] = 'B'
            save(after / 'run.json', run)
            self.assertNotEqual(compare(before, after, out), 0)
            run['conditions']['device'] = 'A'
            rows[0]['shot'] = rows[1]['shot']
            rows[0]['sha256'] = rows[1]['sha256']
            save(after / 'run.json', run)
            self.assertNotEqual(compare(before, after, out), 0)

    def test_web_counts_reads_separately_from_notifications_and_utf8_bytes(self):
        from adaptive import WebTraffic
        traffic = WebTraffic()
        traffic.sent('{"id":1,"method":"workbench.get"}')
        traffic.sent('{"id":2,"method":"workbench.get"}')
        traffic.received('{"method":"workbench.changed"}')
        traffic.received('{"id":2,"result":"表"}')
        traffic.received('{"id":1,"result":"图"}')
        self.assertEqual(traffic.stats(), {'reads': 2, 'pending': 0, 'peak': 2, 'sent_bytes': 66, 'received_bytes': 76})

    def test_v1_binary_frames_bind_data_to_real_change(self):
        from adaptive import WebTraffic
        traffic = WebTraffic()
        traffic.sent(b'\x00\x00\x00\x21{"id":1,"method":"workbench.get"}')
        frame = b'{"method":"event","params":{"topic":"workbench.changed","data":{"revision":"7"}}}'
        traffic.received(len(frame).to_bytes(4, 'big') + frame)
        self.assertEqual(traffic.stats()['sent_bytes'], 37)
        self.assertEqual(traffic.events[0][1], {'revision': '7'})
        with self.assertRaises(ValueError):
            traffic.received(b'\x00\x00\x00\x03{}')

    def test_ocr_mismatch_beats_success_flag(self):
        row = {'seq': 1, 'start_ms': 0, 'visible_ms': 22, 'correct': True, 'expected': '3202', 'observed': '3203'}
        self.assertFalse(summarize_run([row], 1)['passed'])

    def test_changed_load_is_not_comparable(self):
        from adaptive import save, validated
        with temporary() as tmp:
            root = Path(tmp)
            save(root / 'run.json', {'conditions': {'load': {'cold': 1}, 'build': 'release'},
                                         'rows': [{}], 'passed': True})
            with self.assertRaises(ValueError):
                validated(root)

    def test_native_rpc_count_requires_calibration_and_excludes_driver(self):
        from adaptive import native_reads
        ok = 'DEBUG alephcore::gateway::middleware::metrics: rpc request method={} elapsed_ms=2 status="ok"\n'
        for log in ('', ok.format('workbench.get')):
            with self.assertRaises(ValueError):
                native_reads(log, 1, 1)
        payload = ok.format('workbench.list') + ok.format('workbench.apply') + 3 * ok.format('workbench.get')
        self.assertEqual(native_reads(payload, 1, 1), 2)
        with self.assertRaises(ValueError):
            native_reads(payload.replace('status="ok"', 'status="error"'), 1, 1)

    def test_redirected_server_uses_profile_log_and_ignores_other_components(self):
        from adaptive import native_log, native_reads
        with temporary() as tmp:
            profile = Path(tmp)
            logs = profile / 'logs'
            logs.mkdir()
            (logs / 'aleph-cli.log.2026-12-26').write_text('not server')
            with self.assertRaises(ValueError):
                native_log(profile)
            server = logs / 'aleph-server.log.2026-12-26'
            line = 'DEBUG alephcore::gateway::middleware::metrics: rpc request, method=workbench.list, elapsed_ms=1, status=ok\n'
            server.write_text(line + line.replace('workbench.list', 'workbench.get'))
            self.assertEqual(native_reads(native_log(profile).read_text(), 0, 1), 0)

    def test_web_only_checks_its_same_revision_server_without_waiting_for_shell(self):
        from adaptive import digest, release_server, save
        with temporary() as tmp:
            folder = Path(tmp)
            server = folder / 'source/target/release/aleph-server.exe'
            server.parent.mkdir(parents=True)
            server.write_bytes(b'isolated')
            save(folder / 'server.json', {'revision': 'correct', 'server_sha256': digest(server)})
            with self.assertRaises(ValueError):
                release_server(folder, 'wrong')
            self.assertEqual(release_server(folder, 'correct')[0], server)

    def test_core_build_requires_successful_matching_release_and_exact_options(self):
        from adaptive import core_options
        cmd = ['cargo.exe', 'build', '--locked', '--jobs', '1', '--release', '--config',
               'profile.release.package.alephcore.opt-level=0', '--config',
               'profile.release.package.alephcore.codegen-units=512', '-p', 'alephcore', '--bin', 'aleph-server']
        record = {'revision': 'old', 'exit': 0, 'command': cmd}
        self.assertEqual(core_options(record, 'old'), cmd[1:])
        for change in [{'revision': 'new'}, {'exit': 1}, {'command': cmd[:6] + cmd[10:]},
                       {'command': cmd + ['--features', 'test']}, {'command': cmd[:9] + ['extra'] + cmd[10:]}]:
            with self.assertRaises(ValueError):
                core_options(record | change, 'old')

    def test_web_sessions_then_canvas_switches_to_files_and_waits_for_closing_animation(self):
        import os
        import sys
        from unittest.mock import Mock

        from adaptive import WebPanel
        chrome = os.getenv('ALEPH_BROWSER_LIVE_CHROME_PATH', 'C:/Program Files/Google/Chrome/Application/chrome.exe')
        if sys.platform != 'win32' or not Path(chrome).is_file():
            self.skipTest('requires Windows Chrome and OCR')
        try:
            from playwright.sync_api import sync_playwright
            from winrt.windows.media.ocr import OcrEngine
        except ImportError:
            self.skipTest('requires Playwright and Windows OCR')
        if not OcrEngine.try_create_from_user_profile_languages():
            self.skipTest('no installed Windows OCR language')
        with temporary() as tmp, sync_playwright() as driver:
            browser = driver.chromium.launch(executable_path=chrome)
            try:
                page = browser.new_page()
                page.set_default_timeout(3000)
                page.set_content('''<style>body{font:14px Arial}section{width:400px;height:200px;padding:12px}</style>
                    <button aria-label="Open sessions" onclick="chat.hidden=false">Sessions</button>
                    <button id="chat" hidden aria-label="Open chat 工作空间样本" onclick="openButton.hidden=false">Sample</button>
                    <span>固定工作空间内容</span><button id="openButton" hidden aria-label="Open workspace" onclick="pane.hidden=false">Open</button>
                    <section hidden id="pane" data-testid="panel-workspace-pane">
                    <div id="title">Canvas library</div><br>
                    <button aria-label="Files" onclick="document.getElementById('title').textContent='Conversation files';
                      closer.setAttribute('aria-label','Close conversation files')">Files</button>
                    <button id="closer" aria-label="Close Canvas library" onclick="setTimeout(()=>pane.hidden=true,250)">Close</button>
                    </section>''')
                gateway = Mock()
                gateway.poll.return_value = None
                run = {'run': 'probe', 'revision': 'sample', 'conditions': {'device': 'test'}, 'rows': []}
                panel = WebPanel(gateway, browser, page, Path(tmp), run)
                panel.expand('cold', 1)
                panel.collapse()
                self.assertFalse(page.locator('#pane').is_visible())
                receipt = json.loads((Path(tmp) / 'cold-1-input.json').read_text(encoding='utf8'))
                self.assertIs(type(panel.created_filetime), int)
                self.assertGreater(panel.created_filetime, 0)
                for record in (receipt, run['rows'][0]):
                    self.assertEqual(record['created_filetime'], panel.created_filetime)
                    self.assertEqual(record['pid'], panel.pid)
                self.assertIn('Conversationfiles', run['rows'][0]['observed'])
                self.assertEqual(run['rows'][0]['actions'], ['open', 'files'])
            finally:
                browser.close()

    def test_web_burst_count_needs_a_calibrated_idle_observer(self):
        from adaptive import web_reads
        start = {'reads': 3, 'pending': 0, 'sent_bytes': 200, 'received_bytes': 500}
        end = {'reads': 103, 'pending': 0, 'peak': 2, 'sent_bytes': 700, 'received_bytes': 3000}
        self.assertEqual(web_reads(start, end)['reads'], 100)
        self.assertEqual(web_reads(start, end | {'reads': 3})['reads'], 0)
        for first, last in [(start | {'reads': 0}, end), (start, end | {'pending': 1}),
                            (start, end | {'reads': 1}), (start, end | {'received_bytes': 500})]:
            with self.assertRaises(ValueError):
                web_reads(first, last)

    @unittest.skipUnless(sys.platform == 'win32', 'Windows UIA')
    def test_windows_stale_rectangle_retries_only_snapshot_and_stops_on_focus_loss(self):
        from _ctypes import COMError
        from unittest.mock import Mock

        from adaptive import Panel
        panel = Panel.__new__(Panel)
        panel.window = Mock()
        panel.check = Mock()
        panel.click = Mock()
        node = Mock()
        stale = COMError(-2147220991, 'stale rectangle', (None, None, None, 0, None))
        node.rectangle.side_effect = stale
        panel.window.descendants.side_effect = [[node], []]
        self.assertEqual(panel.tree(), [])
        panel.click.assert_not_called()
        panel.window.descendants.side_effect = [[node], []]
        panel.check.side_effect = [None, RuntimeError('focus lost')]
        with self.assertRaisesRegex(RuntimeError, 'focus lost'):
            panel.tree()
        panel.click.assert_not_called()
        panel.check.side_effect = None
        panel.window.descendants.side_effect = COMError(-1, 'other', (None, None, None, 0, None))
        with self.assertRaises(COMError):
            panel.tree()

    def test_web_cold_clients_preserve_pairing_when_pid_is_reused(self):
        import adaptive as a
        rows = [{'scenario': 'cold', 'pid': 10, 'created_filetime': t} for t in (1001, 1002)]
        launches = [{'group': 'cold', 'pid': 10, 'created_filetime': t, 'ready': True,
                     'paired': True, 'http': [204]} for t in (1001, 1002)]
        a.validate_cold_clients(rows, launches)
        with temporary() as tmp:
            folder = Path(tmp)
            for entry in launches:
                a.save(a.launch_path(folder, entry), entry)
            self.assertCountEqual(a.read_launches(folder), launches)
            first, second = [a.launch_path(folder, entry) for entry in launches]
            a.save(first, launches[1])
            a.save(second, launches[0])
            with self.subTest(issue='swapped'), self.assertRaises(ValueError):
                a.validate_cold_clients(rows, a.read_launches(folder))
            a.save(first, launches[0])
            a.save(second, launches[1])
            first.rename(folder / 'launch-renamed.json')
            with self.subTest(issue='renamed'), self.assertRaises(ValueError):
                a.validate_cold_clients(rows, a.read_launches(folder))
        for issue in ({'pid': 11}, {'created_filetime': 1001}, {'created_filetime': 1002.0},
                      {'paired': False}, {'http': [429]}, {'ready': False}, {'group': 'sheet'}):
            with self.subTest(issue=issue), self.assertRaises(ValueError):
                a.validate_cold_clients(rows, [launches[0], launches[1] | issue])
        with self.assertRaises(ValueError):
            a.validate_cold_clients(rows, launches[:1])
        with self.assertRaises(ValueError):
            a.validate_cold_clients(rows[:1]*2, launches[:1]*2)

    def test_group_launch_must_match_process_creation_time(self):
        from adaptive import validate_cold_clients
        row = {'scenario': 'edit', 'pid': 10, 'created_filetime': 101}
        launch = {'group': 'sheet', 'pid': 10, 'created_filetime': 102,
                  'ready': True, 'paired': True, 'http': [204]}
        with self.assertRaises(ValueError):
            validate_cold_clients([row], [launch])

    def test_windows_runtime_manifest_missing_is_stock_but_explicit_values_must_be_complete(self):
        from adaptive import windows_runtime
        self.assertIsNone(windows_runtime({}))
        valid = {'variant': 'nsh-0.11.0-rdp', 'original_sha256': 'a'*64, 'presence_sha256': 'b'*64}
        self.assertEqual(windows_runtime({'runtime': valid}), valid)
        for value in [None, {}, 'stock', valid | {'variant': 'test'}, valid | {'presence_sha256': '0'},
                      valid | {'original_sha256': 'a'*63}, valid | {'presence_sha256': 'a'*64}]:
            with self.assertRaises(ValueError):
                windows_runtime({'runtime': value})

    def test_screencast_uses_compositor_time_and_rejects_drift_or_stale_frames(self):
        from adaptive import compositor_stamp
        before = [1_000_000_000, 6_000_000_000, 1_000_002_000]
        after = [1_300_000_000, 6_300_000_000, 1_300_002_000]
        self.assertEqual(compositor_stamp(before, after, 6.080, 1_190_000_000), 1_080_001_000)
        self.assertIsNone(compositor_stamp(before, after, 5.990, 1_090_000_000))
        for bad in (None, float('nan'), 6.25):
            with self.assertRaises(ValueError):
                compositor_stamp(before, after, bad, 1_190_000_000)
        with self.assertRaises(ValueError):
            compositor_stamp(before, [1_300_000_000, 6_305_000_000, 1_300_002_000], 6.08, 1_190_000_000)

    def test_drag_threshold_requires_observation_on_right_side_of_deadline(self):
        from adaptive import drag_resolution
        for lower, upper, verdict in [(70, 135, 'indeterminate'), (0, 195, 'indeterminate'),
                                     (115, 180, 'failed'), (12, 79, 'passed')]:
            rows = [{'scenario': 'drag', 'start_ms': 0, 'visible_ms': upper, 'source': 10,
                     'frames': [[lower*1000000, 10], [upper*1000000, 90]]}]
            self.assertEqual(drag_resolution(rows, 'windows')['product_threshold'], verdict)

    def test_screencast_summary_cannot_accept_unbound_or_altered_timestamp(self):
        row = {'seq': 1, 'scenario': 'drag', 'correct': True, 'source': 10, 'target': 20,
               'start_ms': 1000, 'visible_ms': 1080, 'position': 20, 'frames': [[1080000000, 20]],
               'clock_pairs': [[10**9, 6*10**9, 10**9], [2*10**9, 7*10**9, 2*10**9]],
               'compositor_timestamp': 6.08, 'received_ns': 1190000000}
        self.assertTrue(summarize_run([row], 1)['passed'])
        for replacement in ({'compositor_timestamp': 6.09}, {'received_ns': 1050000000}, {'clock_pairs': []}):
            self.assertFalse(summarize_run([row | replacement], 1)['passed'])

    def test_native_drag_moves_only_after_capture_and_releases_on_visible_target(self):
        from unittest.mock import Mock, call

        from adaptive import Panel
        from PIL import Image
        panel = Panel.__new__(Panel)
        panel.title = [100, 0, 220, 20]
        panel.hit = Mock()
        panel.locate = Mock(return_value=[99, 10, 2, 10])
        panel.tree = Mock(return_value=[{'name': 'Resize workspace', 'bounds': [51, 10, 2, 10]},
                                        {'name': '关闭会话文件', 'role': 'Button'}])
        image = Image.new('RGB', (400, 20), 'white')
        image.putpixel((125, 5), (0, 0, 0))
        panel.screen = Mock(return_value=image)
        panel.has_capture = Mock(side_effect=[False, True] + [True] * 500)
        panel.mouse = Mock()
        panel.record = Mock()

        def strip(x, y, width, height):
            moved = call(0x200, 52, 15, True) in panel.mouse.call_args_list
            return image.crop((x + 48 * moved, y, x + width + 48 * moved, y + height))

        panel.strip = strip
        panel.drag(1, 100, 52, 15, 100)
        self.assertEqual(panel.mouse.call_args_list, [call(0x200, 100, 15), call(0x201, 100, 15, True),
                                                      call(0x200, 52, 15, True), call(0x202, 52, 15)])
        fields = panel.record.call_args.kwargs
        self.assertLessEqual(fields['captured_ns'], fields['move_ns'])
        self.assertEqual(fields['final_bounds'], [51, 10, 2, 10])
        self.assertEqual(fields['frames'][0][1], 100)
        self.assertEqual(fields['frames'][-1][1], 52)
        self.assertNotIn('start', fields)
        self.assertEqual(fields['workspace'], 'files')

    def test_drag_35_of_100_counts_65_missing_once(self):
        rows = [{'seq': i, 'scenario': 'drag', 'source': 12, 'target': 22, 'position': 22, 'start_ms': 1,
                     'visible_ms': 80, 'correct': True, 'frames': [[80_000_000, 22]]} for i in range(1, 36)]
        summary = summarize_run(rows, 100)
        self.assertEqual(summary['missing'], 65)
        self.assertEqual(summary['wrong'], 0)
        self.assertFalse(summary['passed'])

    def test_drag_without_observed_frames_cannot_infer_target_from_end(self):
        row = {'seq': 1, 'scenario': 'drag', 'source': 12, 'target': 22, 'position': 22, 'start_ms': 1,
                   'visible_ms': 80, 'correct': True}
        for fields in ({}, {'frames': []}, {'frames': None}):
            summary = summarize_run([row | fields], 1)
            self.assertFalse(summary['passed'])
            self.assertEqual(summary['missing'], 1)
            self.assertIsNone(summary['p95_ms'])

    def test_workspace_invoke_is_single_guarded_action_without_mouse_fallback(self):
        from unittest.mock import Mock

        from adaptive import Panel
        panel = Panel.__new__(Panel)
        panel.origin = (100, 200)
        panel.child = Mock(pid=81)
        panel.hit = Mock()
        panel.click = Mock()
        panel.window = Mock()
        node = Mock()
        node.element_info.name = '展开工作区'
        node.element_info.control_type = 'Button'
        node.element_info.process_id = 81
        node.rectangle.return_value = Mock(left=110, top=220, width=lambda: 30, height=lambda: 40)
        panel.window.descendants.return_value = [node]
        panel.activate([10, 20, 30, 40], ('展开工作区',))
        node.iface_invoke.Invoke.assert_called_once()
        node.element_info.process_id = 101
        with self.assertRaises(RuntimeError):
            panel.activate([10, 20, 30, 40], ('展开工作区',))
        node.iface_invoke.Invoke.assert_called_once()
        panel.click.assert_not_called()

    def test_drag_failure_keeps_sequence_and_requires_known_handle(self):
        from unittest.mock import Mock, patch

        from adaptive import LOAD, Panel
        panel = Panel.__new__(Panel)
        panel.run = {'conditions': {'window': {'dpi': 96}}, 'errors': []}
        panel.locate = Mock(return_value=[99, 10, 2, 10])
        panel.drag = Mock(side_effect=[100, 52, None])
        with patch.dict(LOAD, drag=5):
            panel.drags()
        self.assertEqual([c.args[:3] for c in panel.drag.call_args_list],
                         [(1, 100, 52), (2, 100, 52), (3, 52, 100)])

    def test_native_drag_failure_preserves_frames_and_releases_once(self):
        from unittest.mock import Mock, call, patch

        from adaptive import Panel
        from PIL import Image
        image = Image.new('RGB', (400, 20), 'white')
        image.putpixel((125, 5), (0, 0, 0))
        for reason, states, clock in [('capture_timeout', [False], [1, 1600]),
                                      ('target_timeout', [True], [1, 1600]),
                                      ('capture_lost', [True, False], [1, 10])]:
            with self.subTest(reason=reason), temporary() as tmp:
                panel = Panel.__new__(Panel)
                panel.folder = Path(tmp)
                panel.pid, panel.title = 5, [100, 0, 220, 20]
                panel.created_filetime = 1001
                panel.run = {'run': 'x', 'revision': 'y', 'errors': []}
                panel.hit, panel.mouse = Mock(), Mock()
                panel.locate = Mock(return_value=[99, 10, 2, 10])
                panel.tree = Mock(return_value=[{'name': 'Resize workspace', 'bounds': [99, 10, 2, 10]}])
                panel.has_capture = Mock(side_effect=states)
                panel.screen = Mock(return_value=image)
                panel.strip = Mock(return_value=image.crop((60, 0, 328, 20)))
                with patch('adaptive.now', side_effect=clock):
                    self.assertEqual(panel.drag(4, 100, 52, 15, 100), 100)
                receipt = json.loads((panel.folder / 'drag-failed-4.json').read_text(encoding='utf-8'))
                self.assertEqual(receipt['failure'], reason)
                self.assertTrue(receipt['frames'])
                self.assertTrue((panel.folder / 'drag-failed-4.png').exists())
                self.assertEqual(panel.run['errors'], [f'drag 4: {reason}'])
                released = [c for c in panel.mouse.call_args_list if c.args[0] == 0x202]
                self.assertEqual(released, [call(0x202, 100 if reason == 'capture_timeout' else 52, 15)])

    def test_web_package_requires_successful_bound_manifest(self):
        from unittest.mock import patch

        import adaptive as a
        with temporary() as tmp:
            out = Path(tmp)
            web = out / 'source/interfaces/panel/out-web/Aleph Panel'
            web.mkdir(parents=True)
            index = web / 'index.html'
            index.write_text('old')
            with self.assertRaises(FileNotFoundError):
                a.web_manifest(web, out, 'a')
            with patch('adaptive.sp.run') as build:
                build.side_effect = lambda *args, **kwargs: index.write_text('new')
                a.build_web(web, out, 'a')
            self.assertEqual(a.web_manifest(web, out, 'a')['files']['index.html'], a.digest(index))
            with self.assertRaises(ValueError):
                a.web_manifest(web, out, 'b')
            index.write_text('stale')
            with self.assertRaises(ValueError):
                a.web_manifest(web, out, 'a')

    def test_web_offline_manifest_rejects_missing_stale_or_unsafe_files(self):
        import adaptive as a
        files = {'index.html': 'a'*64}
        manifest = {'revision': 'r', 'files': files, 'command': a.WEB_COMMAND, 'exit_code': 0}
        for bad in [manifest | {'exit_code': 1}, manifest | {'revision': 'q'}, manifest | {'files': {}},
                    manifest | {'command': []}, manifest | {'files': files | {'../other': 'b'*64}},
                    manifest | {'files': files | {'C:/other': 'c'*64}}]:
            with self.assertRaises(ValueError):
                a.validate_web_build(bad, bad['files'], 'r')
        a.validate_web_build(manifest, files, 'r')
        with self.assertRaises(ValueError):
            a.validate_web_build(manifest, {'index.html': 'b'*64}, 'r')

    def test_web_drag_keeps_first_target_pixels_and_tail_in_compositor_order(self):
        from base64 import b64encode
        from io import BytesIO
        from unittest.mock import Mock, patch

        import adaptive as a
        from PIL import Image
        for tail, final in [(200, 152), (-1, 152), (152, 200), (152, 152)]:
            with self.subTest(tail=tail, final=final), temporary() as tmp:
                panel = a.WebPanel.__new__(a.WebPanel)
                panel.run = {'rows': [], 'run': 'r', 'revision': 'v', 'conditions': {'device': 'd'}}
                panel.folder, panel.pid = Path(tmp), 3
                panel.created_filetime = 1001
                panel.locate = Mock(side_effect=[[199, 0, 2, 10], [210, 0, 160, 10], [final-1, 0, 2, 10]])
                panel.page, panel.capture_session = Mock(), Mock()
                panel.tree = Mock(return_value=[{'name': 'Close conversation files', 'role': 'Button'}])

                def screen(pos=200):
                    im = Image.new('RGB', (400, 10))
                    if pos > 0:
                        im.putpixel((pos+10, 2), (255, 255, 255))
                    return im

                def emit(panel=panel, tail=tail):
                    for stamp, pos in [(51, 200), (91, tail), (71, 152), (81, 152)]:
                        buf = BytesIO()
                        image = screen(pos)
                        image.putpixel((0, 0), (stamp, 0, 0))
                        image.save(buf, format='PNG')
                        panel.capture_session.on.call_args.args[1]({'sessionId': 1, 'data': b64encode(buf.getvalue()),
                                                                    'metadata': {'timestamp': stamp / 1000}})
                panel.screen = screen
                panel.page.mouse.up.side_effect = emit
                with patch('adaptive.clock_pair', side_effect=[[1000000]*3, [150000000]*3]), patch(
                        'adaptive.time.monotonic_ns', side_effect=[60000000, 100000000, 110000000, 120000000, 130000000]):
                    panel.drag_frame(1)
                row = panel.run['rows'][0]
                self.assertEqual(row['frames'], [[51000000, 200], [71000000, 152], [81000000, 152], [91000000, tail]])
                self.assertEqual((row['visible_ms'], row['compositor_timestamp'], row['received_ns']), (71, .071, 110000000))
                self.assertEqual(row['workspace'], 'files')
                for suffix, marker in [('-prior-1', 51), ('', 71), ('-tail-3', 81), ('-tail-4', 91)]:
                    with Image.open(panel.folder / f'drag-1{suffix}.png') as image:
                        self.assertEqual(image.getpixel((0, 0)), (marker, 0, 0))
                evidence = a.read(panel.folder / 'drag-clock-1.json')
                self.assertEqual(evidence['metadata'], [[60000000, {'timestamp': .051}], [100000000, {'timestamp': .091}],
                                                        [110000000, {'timestamp': .071}], [120000000, {'timestamp': .081}]])
                a.validate_operation(row, panel.folder, 'web')
                self.assertEqual(summarize_run([row], 1)['passed'], tail == final == 152)

    def test_edit_commit_excludes_typing_and_last_wait(self):
        from unittest.mock import Mock, patch

        import adaptive as a
        clock = [0]

        def delay(seconds):
            clock[0] += seconds * 1000
        panel = a.Panel.__new__(a.Panel)
        panel.gui = Mock()
        panel.gui.ScreenToClient.return_value = (1, 2)
        panel.hwnd, panel.pointer, panel.hit = 1, (1, 2), Mock()
        api = Mock()
        api.GetAsyncKeyState.return_value = 0
        with patch.dict(sys.modules, win32api=api), patch('adaptive.last_input'), patch('adaptive.time.sleep', delay), patch(
                'adaptive.now', side_effect=lambda: clock[0]):
            self.assertEqual(panel.enter_value(), (250, 470))
            self.assertEqual(clock[0], 470)
            web = a.WebPanel.__new__(a.WebPanel)
            web.page = Mock()
            web.page.keyboard.type.side_effect = lambda _: delay(.1)
            self.assertEqual(web.enter_value(), (470, 570))

    def test_notification_sequence_exact_identity_and_order(self):
        import adaptive as a
        key = {'session': 's', 'id': 'x', 'kind': 'sheet'}
        events = [(i, {'session_key': 's', 'kind': 'sheet', 'id': 'x', 'revision': str(i)}) for i in range(3, 103)]
        for bad in [events[-1:], events + events[-1:], events[::-1], events[1:],
                    [(3, events[0][1] | {'session_key': 'b'})] + events[1:]]:
            with self.assertRaises(ValueError):
                a.notification_batch(bad, key, 102, 100)
        self.assertEqual(a.notification_batch([(1, {'id': 'other'})] + events, key, 102, 100), events)

    def test_first_workspace_tracks_each_open_even_with_cached_title(self):
        from unittest.mock import Mock

        import adaptive as a
        panel = a.Panel.__new__(a.Panel)
        panel.title = [0, 0, 40, 12]
        panel.locate = Mock(return_value=panel.title)
        panel.tree = Mock(side_effect=[[{'name': '关闭画布库', 'role': 'Button'}], [{'name': '关闭会话文件', 'role': 'Button'}],
                                      [{'name': 'Close conversation files', 'role': 'Button'}]])
        panel.activate, panel.click, panel.visible = Mock(return_value=1), Mock(return_value=2), Mock()
        panel.expand('warm', 1)
        self.assertEqual(panel.visible.call_args.kwargs['actions'], ['open', 'files'])
        self.assertEqual(panel.visible.call_args.kwargs['first_workspace'], 'canvas')
        panel.expand('warm', 2)
        self.assertEqual(panel.visible.call_args.kwargs['actions'], ['open'])

    def test_cold_reuse_requires_distinct_instances_and_exact_input_receipts(self):
        from unittest.mock import patch

        import adaptive as a
        with patch.dict(a.LOAD, cold=2, warm=1, drag=1, update=1), temporary() as tmp:
            run = {'conditions': {'host': 'windows'}, 'run': 'sample', 'revision': 'v', 'workbench_get': {},
                   'rows': [{'scenario': name, 'seq': 1, 'start_ms': 10, 'visible_ms': 30,
                             'run': 'sample', 'revision': 'v'} for name in a.LOAD]}
            first = next(r for r in run['rows'] if r['scenario'] == 'cold')
            second = first | {'seq': 2}
            run['rows'].append(second)
            complete_evidence(Path(tmp), run)
            folder = Path(tmp) / 'sample'
            path = folder / 'cold-1-input.json'
            receipt = a.read(path)
            a.validate_operation(first, folder, 'windows')
            for value in (second['created_filetime'], float(first['created_filetime'])):
                a.save(path, receipt | {'created_filetime': value})
                with self.subTest(value=value), self.assertRaises(ValueError):
                    a.validate_operation(first, folder, 'windows')
            first['pid'] = second['pid']
            a.validate_clients(run)
            first['created_filetime'] = second['created_filetime']
            with self.assertRaises(ValueError):
                a.validate_clients(run)

    def test_validate_clients_binds_group_windows_and_last_drag_frame(self):
        from unittest.mock import patch

        import adaptive as a
        with patch.dict(a.LOAD, cold=1, warm=1, drag=1, update=1), temporary() as tmp:
            run = {'conditions': {'host': 'windows'}, 'run': 'sample', 'revision': 'v', 'workbench_get': {},
                   'rows': [{'scenario': name, 'seq': 1, 'start_ms': 10, 'visible_ms': 30,
                             'run': 'sample', 'revision': 'v'} for name in a.LOAD]}
            complete_evidence(Path(tmp), run)
            rows = {r['scenario']: r for r in run['rows']}
            for target, key, value in [(rows['warm'], 'created_filetime', 9001),
                                       (rows['drag'], 'created_filetime', 9002),
                                       (run['preparation'][1], 'created_filetime', 9003),
                                       (rows['edit'], 'created_filetime', None),
                                       (run['sheet_finished'], 'time_ms', 11000),
                                       (run['drag_opened'], 'time_ms', 20400),
                                       (run['preparation'][1], 'start_ms', 40000),
                                       (rows['edit'], 'input_ms', 49000),
                                       (rows['edit'], 'cell_click_ms', 49000),
                                       (rows['burst']['notifications'][0], 0, 62000),
                                       (rows['burst'], 'input_ms', 52000),
                                       (rows['switch'], 'start_ms', 63000),
                                       (rows['warm'], 'visible_ms', 15000),
                                       (rows['drag'], 'frames', rows['drag']['frames'] + [[51000000000, 30]])]:
                with self.subTest(key=key, value=value):
                    old = target[key]
                    target[key] = value
                    with self.assertRaises(ValueError):
                        a.validate_clients(run)
                    target[key] = old
            for row in run['rows'] + run['preparation']:
                row['pid'] = 10
            a.validate_clients(run)
            for row in run['rows'] + run['preparation']:
                row.pop('created_filetime')
            with self.assertRaises(ValueError):
                a.validate_clients(run)

    def test_driver_only_cannot_claim_client_delivery_or_latency_ratios(self):
        from unittest.mock import patch

        import adaptive as a
        with temporary() as tmp:
            root = Path(tmp)
            driver = [[i, {'session_key': a.SHEET['session'], 'kind': 'sheet', 'id': a.SHEET['id'],
                           'revision': str(i)}] for i in range(103, 203)]
            client = driver[-1:]
            burst = {'scenario': 'burst', 'notifications': driver, 'writes': driver, 'notification_source': 'driver-only'}
            run = {'conditions': {'host': 'windows', 'core_options': [], 'notification_source': 'driver-only'},
                   'revision': 'r', 'scope': {'legacy': 10, 'new': 0, 'total': 10}, 'preparation': [],
                   'rows': [burst], 'summary': {k: {'passed': True, 'p50_ms': 1, 'p95_ms': 2} for k in a.LOAD},
                   'workbench_get': {'reads': 4, 'notification_source': 'driver-only', 'notifications': driver}}
            with patch('adaptive.validated', side_effect=[run | {'run': 'a'}, run | {'run': 'b'}]):
                self.assertEqual(a.compare(root, root, root), 0)
            result = a.read(root / 'comparison.json')
            self.assertNotIn('burst', result['latency'])
            self.assertNotIn('update', result['latency'])
            self.assertIn('edit', result['latency'])
            self.assertEqual(result['burst'][0]['driver_notifications'], 100)
            self.assertIsNone(result['burst'][0]['notifications'])
            self.assertFalse(result['notification_load_verified'])
            self.assertFalse(result['passed'])
            self.assertEqual(len(a.notification_batch(driver, a.SHEET, 202, 100)), 100)
            with self.assertRaises(ValueError):
                a.notification_batch(client, a.SHEET, 202, 100)
            burst.update(notifications=client, notification_source='client')
            self.assertEqual(a.burst_counts(run | {'conditions': {'host': 'web'}})['notifications'], 1)
            burst.update(notifications=driver.copy())
            run['conditions'].update(host='web', notification_source='client')
            with patch('adaptive.validated', side_effect=[run | {'run': 'c'}, run | {'run': 'd'}]):
                self.assertEqual(a.compare(root, root, root), 0)
            result = a.read(root / 'comparison.json')
            self.assertTrue(result['notification_load_verified'])
            self.assertIn('burst', result['latency'])
            self.assertIn('update', result['latency'])

    def test_drag_timestamp_requires_actual_hit_and_tail_after_release(self):
        import adaptive as a
        native = {'scenario': 'drag', 'workspace': 'files', 'start_ms': 1, 'visible_ms': 5, 'move_ns': 3000000,
                  'captured_ns': 2000000, 'release': 6000000, 'position': 30, 'source': 15,
                  'target': 30, 'final_bounds': [29, 0, 2, 10],
                  'frames': [[500000, 15], [5000000, 30], [57000000, 30]]}
        a.validate_operation(native, None, 'windows')
        with self.assertRaises(ValueError):
            a.validate_operation(native | {'workspace': 'picker'}, None, 'windows')
        with self.assertRaises(ValueError):
            a.validate_operation(native | {'frames': native['frames'][:-1]}, None, 'windows')
        with temporary() as tmp:
            folder = Path(tmp)
            pairs = [[1000000]*3, [9000000]*3]
            evidence = {'seq': 1, 'clock_pairs': pairs, 'release_ns': 4000000,
                        'metadata': [[6000000, {'timestamp': .005}], [8500000, {'timestamp': .008}]]}
            a.save(folder / 'drag-clock-1.json', evidence)
            web = native | {'seq': 1, 'frames': [[5000000, 30], [8000000, 30]], 'clock_pairs': pairs,
                            'release_ns': 4000000, 'received_ns': 6000000, 'compositor_timestamp': .005}
            a.validate_operation(web, folder, 'web')
            with self.assertRaises(ValueError):
                a.validate_operation(web | {'received_ns': 7000000}, folder, 'web')
            a.save(folder / 'drag-clock-1.json', evidence | {'metadata': [[8900000, {'timestamp': .005}],
                                                                        [8500000, {'timestamp': .008}]]})
            with self.assertRaises(ValueError):
                a.validate_operation(web | {'received_ns': 8900000}, folder, 'web')
            a.save(folder / 'drag-clock-1.json', evidence)
            for change in [{'received_ns': 8500000, 'compositor_timestamp': .008},
                           {'frames': web['frames'][:1]}, {'frames': web['frames'][::-1]},
                           {'frames': [[5000000, 15], [8000000, 30]]}]:
                with self.subTest(change=change), self.assertRaises(ValueError):
                    a.validate_operation(web | change, folder, 'web')
            for records in [[(6000000, .005), (8500000, .005)],
                            [(6000000, .005), (8500000, .008), (8900000, .008)],
                            [(6000000, .005), (9500000, .008)], [(6000000, .005), (7500000, .008)],
                            [(6000000, .005)], [(6000000, .005), (8500000, .007)]]:
                metadata = [[arrival, {'timestamp': stamp}] for arrival, stamp in records]
                a.save(folder / 'drag-clock-1.json', evidence | {'metadata': metadata})
                with self.subTest(records=records), self.assertRaises(ValueError):
                    a.validate_operation(web, folder, 'web')
