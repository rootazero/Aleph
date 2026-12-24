import copy
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from PIL import Image

from check import CASES, DOCS, SHOTS, TARGETS, check, compare, verify_docs
from baseline import BASE, ROOT, samples


class EvidenceTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        root = Path(folder.name)
        self.root = root
        self.enterContext(patch('check.ROOT', root))
        for doc, paths in DOCS.items():
            (root / doc).parent.mkdir(parents=True, exist_ok=True)
            (root / doc).write_text('\n'.join(f'`{path}`' for path in paths))
            for path in paths:
                (root / path).parent.mkdir(parents=True, exist_ok=True)
                (root / path).touch()
        series = samples([2.0] * 31, 30)
        old = dict(complete=True, revision=BASE + '0'*30, samples=30, startup_ms=1,
                   hardware_model='Mac15,10', machine_id='a'*64, host='host', cpu='arm',
                   rustc='rust', cargo='cargo', nsh='nsh', chrome='chrome',
                   flags={'RUSTFLAGS': None, 'CARGO_PROFILE_DEV_DEBUG': None}, parallel_projects=True,
                   production=dict(original_modules=100, added_lines=0, new_files=0, all_measured_files=100),
                   patch_render=dict(series, fixture_sha256='abc'), browser_first_frame=series)
        channels = {}
        for channel in SHOTS:
            old[channel] = dict(project_reopen=series, pty_attach=series)
            target = TARGETS[channel]
            (root / f'{target}-prepare.json').write_text(json.dumps({'ms': 2, 'target': target}))
            for suffix in ('prepare', 'defaults'):
                (root / f'{target}-{suffix}.log').write_text('1 passed, 0 failed')
            channels[channel] = dict(cases=list(CASES), sessions=5, review_pages=18, independent=True,
                                     defaults=dict(refresh=2, pages=4, patches=2),
                                     transport='ipc' if channel == 'desktop' else 'wss', preparation_ms=2,
                                     removal=dict(ignored_refused=True, checkout_absent=True, branch_retained=True, history_retained=True),
                                     calls={'worktrees.create': 2, 'worktrees.remove': 4, 'chat.send': 9, 'worktrees.diff': 2,
                                            'pty.spawn': 1, 'worktrees.merge': 1, 'worktrees.rename': 1,
                                            'worktrees.refresh': 2, 'worktrees.reviews': 22, 'worktrees.archive': 2,
                                            'worktrees.preview.start': 2},
                                     switch=series, diff=series, create=series, summary=series)
            (root / f'{channel}.log').write_text('TASK_TIMING 2 2\n' * 31 + 'Worktree Panel\n1 passed, 0 failed')
            for shot in SHOTS[channel]:
                Image.new('RGB', (2, 2)).save(root / f'{channel}-{shot}.png')
        current = copy.deepcopy(old)
        current['revision'] = 'b'*40
        current['production'].update(added_lines=10, new_files=7, all_measured_files=110, net_lines=10)
        self.record = dict(directory=str(root), baseline=old, current=current, channels=channels, mixed=list(CASES),
                           runs=[dict(id=str(i), start=i+1, finish=i+6, marker=f'run{i}',
                                      expected=f'run{i}') for i in range(5)],
                           speedup=compare(old, current), machine_verification='automatic',
                           idle_cpu_pct=0, peak_rss_kib=500, idle_samples=5)

    def test_incomplete_evidence_fails(self):
        self.assertEqual(check(self.record), 0)
        missing_gateway = copy.deepcopy(self.record)
        del missing_gateway['channels']['gateway']
        self.assertNotEqual(check(missing_gateway), 0)
        for mutate in [lambda e: e['runs'].pop(), lambda e: e['runs'][1].update(marker='run0'),
                       lambda e: e['runs'][0].update(finish=5), lambda e: e['runs'][1].update(id='0'),
                       lambda e: e['channels']['desktop']['cases'].pop(),
                       lambda e: e['channels']['desktop'].update(independent=False),
                       lambda e: e['channels']['gateway'].update(transport='ipc'),
                       lambda e: e['channels']['gateway']['removal'].update(history_retained=False),
                       lambda e: e['channels']['gateway']['calls'].pop('worktrees.preview.start'),
                       lambda e: e['channels']['desktop']['calls'].pop('pty.spawn'),
                       lambda e: e['channels']['desktop'].pop('defaults'),
                       lambda e: e['mixed'].pop(),
                       lambda e: e['current']['gateway']['project_reopen']['warm_ms'].pop(),
                       lambda e: e['channels']['gateway']['diff'].update(p95=0),
                       lambda e: e['current'].update(chrome='changed'), lambda e: e.pop('peak_rss_kib'),
                       lambda e: e.update(complete=False), lambda e: e['runs'][0].update(start=float('nan')),
                       lambda e: e['baseline'].update(complete=False)]:
            record = copy.deepcopy(self.record)
            mutate(record)
            self.assertNotEqual(check(record), 0)

    def test_only_existing_paths_have_speedup(self):
        old, new = self.record['baseline'], self.record['current']
        old['desktop']['project_reopen'] = samples([6.0] + [4.0] * 30, 30)
        ratios = compare(old, new)
        self.assertEqual(ratios['desktop.project_reopen'], {'cold_ms': 3, 'p50': 2, 'p95': 2})
        self.assertEqual(set(ratios), {'startup', 'desktop.project_reopen', 'desktop.pty_attach',
                                       'gateway.project_reopen', 'gateway.pty_attach',
                                       'browser_first_frame', 'patch_render'})

    def test_check_recomputes_speedup(self):
        for mutate in [lambda e: e.pop('speedup'),
                       lambda e: e['speedup']['desktop.project_reopen'].update(p95=12),
                       lambda e: e['speedup']['patch_render'].update(p95=True),
                       lambda e: e['speedup']['patch_render'].update(p50=float('inf')),
                       lambda e: e['speedup']['patch_render'].update(cold_ms=float('nan')),
                       lambda e: e['speedup'].update({'gateway.create': {'p50': 2}})]:
            record = copy.deepcopy(self.record)
            mutate(record)
            self.assertNotEqual(check(record), 0)

    def test_different_machines_cannot_be_confirmed_manually(self):
        for key, value in [('machine_id', 'b'*64), ('hardware_model', 'Mac14,2')]:
            record = copy.deepcopy(self.record)
            record['baseline'][key] = value
            self.assertNotEqual(check(record), 0)
            record['machine_verification'] = 'manual'
            self.assertNotEqual(check(record), 0)

    def test_legacy_baseline_requires_explicit_same_machine_confirmation(self):
        old = self.record['baseline']
        del old['machine_id'], old['hardware_model']
        self.assertNotEqual(check(self.record), 0)
        self.record['machine_verification'] = 'manual'
        self.assertEqual(check(self.record), 0)
        old['hardware_model'] = 'Mac15,10'
        self.assertNotEqual(check(self.record), 0)
        del old['hardware_model'], self.record['current']['machine_id']
        self.assertNotEqual(check(self.record), 0)

    def test_missing_artifacts_fail(self):
        log = self.root / 'gateway.log'
        contents = log.read_text()
        for bad in ('0 passed, 1 failed', contents.replace('2 2', '2 4', 1)):
            log.write_text(bad)
            self.assertNotEqual(check(self.record), 0)
        log.write_text(contents)
        for name in ['desktop-wide.png', 'gateway.log', 'web-prepare.log', 'macos-defaults.log']:
            file = self.root / name
            saved = file.read_bytes()
            file.unlink()
            self.assertNotEqual(check(self.record), 0)
            file.write_bytes(saved)

    def test_stale_doc_link_fails(self):
        doc = self.root / 'docs/reference/FEATURE_LOCATOR.md'
        doc.write_text(doc.read_text() + '\n`interfaces/webchat/src/platform/wide/views/chat/`')
        self.assertNotEqual(check(self.record), 0)
        doc.write_text('obsolete')
        self.assertNotEqual(check(self.record), 0)


class WorktreeReferenceTests(unittest.TestCase):
    def test_worktree_entry_points_and_anchors(self):
        verify_docs()
        for doc, anchor in [('DESKTOP_SHELL.md', '开发任务与双端验证'), ('TERMINAL_RUNTIME.md', '工作树终端')]:
            target = ROOT / 'docs/reference' / doc
            self.assertIn(f'## {anchor}\n', target.read_text())
            locator = (target.parent / 'FEATURE_LOCATOR.md').read_text()
            self.assertIn(f']({doc}#{anchor})', locator)
