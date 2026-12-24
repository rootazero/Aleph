#!/usr/bin/env python3
"""Run the two real worktree transports and validate their retained evidence."""
import argparse
import asyncio
import hashlib
import json
import math
from pathlib import Path
import re
import runpy
import shutil
import sys
import tempfile
from types import SimpleNamespace

from PIL import Image

import baseline
from baseline import ROOT, BASE, browser, run, samples
import panel

CASES = ('create', 'runs', 'pty', 'changes', 'preview', 'lifecycle')
TARGETS = {'desktop': 'macos', 'gateway': 'web'}
COMMON = ('wide narrow archive refused sent diff other-diff terminal approval error recovered browser '
          'other-browser restored-browser batch running-reconnected focused task-alert task-return cached reconnected reviews '
          'page confirm merged archived relocated frozen creation-retry remove-1 remove-2 ignored removed').split()
SHOTS = {'desktop': COMMON, 'gateway': COMMON + ['member', 'rejoined', 'cleared']}
DOCS = {
    'docs/reference/FEATURE_LOCATOR.md': ('interfaces/panel/modules/Chat.tsx',
        'interfaces/panel/modules/worktrees/Workbench.tsx', 'src/projects/worktrees/preview.rs',
        'src/projects/worktrees/sessions.rs', 'src/gateway/handlers/pty.rs', 'qa/worktrees/check.py'),
    'docs/reference/SUBSYSTEM_ROUTING.md': ('src/capability/worktrees.rs', 'shared/protocol/src/worktrees.rs',
        'src/gateway/handlers/worktrees.rs', 'qa/worktrees/check.py'),
    'docs/reference/DESKTOP_SHELL.md': ('interfaces/panel/modules/Projects.tsx',
        'interfaces/panel/modules/worktrees/Workbench.tsx', 'qa/worktrees/panel.py'),
    'docs/reference/TERMINAL_RUNTIME.md': ('src/gateway/handlers/pty.rs',
        'interfaces/panel/modules/Terminal.tsx', 'qa/worktrees/dual.py'),
}


def verify_docs():
    for name, paths in DOCS.items():
        content = (ROOT / name).read_text()
        for path in paths:
            if f'`{path}`' not in content or not (ROOT / path).is_file():
                raise ValueError(f'{name}: missing {path}')
        if '`interfaces/webchat/src/platform/wide/views/chat/`' in content:
            raise ValueError(f'{name}: obsolete Webchat workspace')


def positive(value):
    return type(value) in (float, int) and math.isfinite(value) and value > 0


def validate_series(series, n):
    measured = samples([series['cold_ms'], *series['warm_ms']], n)
    if any(series[key] != value or (key != 'warm_ms' and not positive(series[key])) for key, value in measured.items()):
        raise ValueError('Invalid timing summary')


def compare(old, new):
    def metrics(report):
        yield 'startup', {'cold_ms': report['startup_ms']}
        for channel in TARGETS:
            for key in ('project_reopen', 'pty_attach'):
                yield f'{channel}.{key}', report[channel][key]
        for key in ('browser_first_frame', 'patch_render'):
            yield key, report[key]

    before = dict(metrics(old))
    return {name: {key: before[name][key] / row[key] for key in ('cold_ms', 'p50', 'p95') if key in row}
            for name, row in metrics(new)}


def verify_machine(old, new, mode):
    if not new['hardware_model'] or not re.fullmatch('[0-9a-f]{64}', new['machine_id']):
        raise ValueError('Missing machine identity')
    if 'machine_id' not in old and 'hardware_model' not in old:
        if mode != 'manual':
            raise ValueError('Legacy baseline requires --confirm-legacy-same-machine')
    elif mode != 'automatic' or any(old.get(key) != new[key] for key in ('machine_id', 'hardware_model')):
        raise ValueError('Baseline machine mismatch')


def check(evidence: dict) -> int:
    try:
        if not __debug__:
            raise ValueError('Assertions must be enabled')
        assert evidence.get('complete', True) is True, 'failed run'
        verify_docs()
        directory = Path(evidence['directory'])
        old, new = evidence['baseline'], evidence['current']
        n = new['samples']
        assert type(n) is int and n >= 30 and old['samples'] == n, 'cold/warm count'
        assert old['revision'].startswith(BASE) and old['revision'] != new['revision'], 'revisions'
        verify_machine(old, new, evidence['machine_verification'])
        for key in ('host', 'cpu', 'rustc', 'cargo', 'nsh', 'chrome'):
            assert old[key] == new[key] and new[key], key
        for flag in ('RUSTFLAGS', 'CARGO_PROFILE_DEV_DEBUG'):
            assert old['flags'][flag] == new['flags'][flag], flag
        assert old['patch_render']['fixture_sha256'] == new['patch_render']['fixture_sha256'], 'fixture'
        for report in (old, new):
            assert report['complete'] is True and report['parallel_projects'] is True, 'benchmark'
            assert positive(report['startup_ms']), 'startup'
            assert report['production']['original_modules'] > 0, 'scope'
            for key in ('browser_first_frame', 'patch_render'):
                validate_series(report[key], n)
            for channel in TARGETS:
                for key in ('project_reopen', 'pty_attach'):
                    validate_series(report[channel][key], n)
        speedup = evidence['speedup']
        assert speedup == compare(old, new) and all(positive(value) for row in speedup.values()
                                                   for value in row.values()), 'speedup'
        lines = new['production']
        assert lines['all_measured_files'] > 0 and lines['added_lines'] >= lines['new_files'] > 0, 'lines'
        assert type(lines['net_lines']) is int and lines['net_lines'] <= lines['added_lines'], 'net'
        runs = evidence['runs']
        assert len(runs) == len({r['id'] for r in runs}) == len({r['marker'] for r in runs}) == 5, 'five runs'
        assert all(r['id'] and r['expected'] and r['marker'] == r['expected'] for r in runs), 'cross-tree marker'
        assert all(0 < r['start'] < r['finish'] < math.inf for r in runs), 'interval'
        assert max(r['start'] for r in runs) < min(r['finish'] for r in runs), 'no overlap'
        assert 0 <= evidence['idle_cpu_pct'] < math.inf and evidence['idle_samples'] >= 5, 'idle CPU'
        assert 0 < evidence['peak_rss_kib'] < math.inf, 'peak RSS'
        assert evidence['mixed'] == list(CASES), 'mixed coverage'
        for channel, names in SHOTS.items():
            data = evidence['channels'][channel]
            assert data['cases'] == list(CASES) and data['independent'] is True, channel
            target = TARGETS[channel]
            assert data['transport'] == ('ipc' if channel == 'desktop' else 'wss'), channel
            prepared = json.loads((directory / f'{target}-prepare.json').read_text())
            assert prepared == {'ms': data['preparation_ms'], 'target': target} and positive(data['preparation_ms'])
            assert all(data['removal'][key] is True for key in ('ignored_refused', 'checkout_absent', 'branch_retained', 'history_retained'))
            defaults = data['defaults']
            assert defaults['refresh'] >= 2 and defaults['pages'] >= 4 and defaults['patches'] >= 2, 'default quota'
            assert data['sessions'] == 5 and data['review_pages'] > 2, 'Panel coverage'
            calls = data['calls']
            assert calls['worktrees.create'] == 2 and calls['worktrees.remove'] == 4 and calls['chat.send'] == 9 and calls['worktrees.diff'] >= 2, 'RPC'
            assert calls['pty.spawn'] == calls['worktrees.merge'] == calls['worktrees.rename'] == 1, channel
            assert calls['worktrees.preview.start'] >= 2 and calls['worktrees.archive'] == 2, channel
            assert calls['worktrees.refresh'] > 1 and calls['worktrees.reviews'] >= data['review_pages'] + 4, channel
            for suffix in ('prepare', 'defaults'):
                log = (directory / f'{target}-{suffix}.log').read_bytes()
                assert b'1 passed, 0 failed' in log, (channel, suffix)
            for key in ('create', 'summary'):
                validate_series(data[key], n)
            log = (directory / f'{channel}.log').read_bytes()
            for key, actual in panel.measurements(log, n).items():
                assert data[key] == actual, f'{channel} {key} log mismatch'
            for name in names:
                with Image.open(directory / f'{channel}-{name}.png') as image:
                    assert image.format == 'PNG', name
                    image.verify()
    except (AssertionError, ValueError, KeyError, TypeError, OSError, AttributeError, SyntaxError) as error:
        print(f'Incomplete worktree evidence: {error}', file=sys.stderr)
        return 1
    return 0


def execute(args, evidence, out):
    chrome = Path('/Applications/Google Chrome.app/Contents/MacOS/Google Chrome')
    revision = run('git', 'rev-parse', 'HEAD')
    old = run('git', 'rev-parse', BASE)
    reports = ROOT / '.superpowers/worktree-baselines'
    reports.mkdir(parents=True, exist_ok=True)
    evidence['machine_verification'] = 'manual' if args.confirm_legacy_same_machine else 'automatic'
    if args.baseline:
        evidence['baseline'] = json.loads(args.baseline.read_text())
        if evidence['baseline']['revision'] != old or not evidence['baseline']['complete']:
            raise ValueError('Expected a complete baseline for ' + old)
        verify_machine(evidence['baseline'], baseline.machine_identity(), evidence['machine_verification'])
    else:
        print('Measuring', old, flush=True)
        with tempfile.TemporaryDirectory() as scratch:
            baseline.benchmark(old, args.samples, chrome, Path(scratch), evidence['baseline'])
    with tempfile.TemporaryDirectory() as scratch:
        root = Path(scratch).resolve()
        print('Measuring', revision, flush=True)
        binary, provider = baseline.benchmark(revision, args.samples, chrome, root, evidence['current'],
                                               server=args.server, with_subagents=True)
        evidence['speedup'] = compare(evidence['baseline'], evidence['current'])
        driver = runpy.run_path(str(Path(__file__).with_name('dual.py')))
        for case in ('timings', *CASES):
            print('Testing', case, flush=True)
            folder = root / case
            folder.mkdir()
            if case == 'timings':
                evidence['channels'] = asyncio.run(driver['timings'](binary, folder, args.samples))
                evidence['mixed'] = []
                continue
            fn = driver['review_changes' if case == 'changes' else case]
            result = asyncio.run(fn(binary, folder, provider) if case == 'preview' else fn(binary, folder))
            if case == 'runs':
                evidence.update(result)
            evidence['mixed'].append(case)
            print('Passed', case, flush=True)
        print('Testing NSH Panel', flush=True)
        staged = root / 'panel'
        staged.mkdir()
        server = browser.stage(staged, SimpleNamespace(server=binary, provider=provider, require_epochs=False))
        shutil.copytree(binary.parent / 'aleph-providers', staged / 'aleph-providers', dirs_exist_ok=True)
        results = panel.exercise(server, root, out, list(TARGETS.values()), args.samples)
        for channel, target in TARGETS.items():
            evidence['channels'][channel].update(results[target])
            (out / f'{target}.log').rename(out / f'{channel}.log')
            for name in SHOTS[channel]:
                (out / f'{target}-{name}.png').rename(out / f'{channel}-{name}.png')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--both', required=True, action='store_true')
    parser.add_argument('--samples', type=int, default=30)
    parser.add_argument('--baseline', type=Path, help='Reuse a complete report from this machine')
    parser.add_argument('--confirm-legacy-same-machine', action='store_true',
                        help='Manually confirm that a baseline without machine identity was collected here')
    parser.add_argument('--server', type=Path, help='Reuse the verified HEAD debug binary with sibling Providers')
    parser.add_argument('--evidence', type=Path, help='New evidence directory')
    args = parser.parse_args()
    if not __debug__ or sys.platform != 'darwin' or args.samples < 30:
        parser.error('Use macOS for native NSH and Web, without -O, with at least 30 warm samples')
    if args.confirm_legacy_same_machine and not args.baseline:
        parser.error('--confirm-legacy-same-machine requires --baseline')
    if args.server:
        args.server = args.server.resolve(strict=True)
    tempfile.tempdir = '/private/tmp'
    if args.evidence:
        out = args.evidence.resolve()
        out.mkdir(parents=True)
    else:
        parent = ROOT / '.superpowers/worktree-checks'
        parent.mkdir(parents=True, exist_ok=True)
        out = Path(tempfile.mkdtemp(dir=parent))
    print('Evidence', out, flush=True)
    evidence = dict(directory=str(out), baseline={}, current={})
    try:
        execute(args, evidence, out)
        evidence['complete'] = check(evidence) == 0
        return int(not evidence['complete'])
    finally:
        evidence.setdefault('complete', False)
        # Only the allowlisted summary is published by CI. Raw NSH logs and screenshots stay local.
        (out / 'evidence.json').write_text(json.dumps(evidence, indent=2))
        summary = {key: evidence[key] for key in ('complete', 'channels', 'mixed', 'speedup', 'idle_cpu_pct',
                   'peak_rss_kib', 'idle_samples', 'runs', 'machine_verification') if key in evidence}
        for name in ('baseline', 'current'):
            summary[name] = {k: v for k, v in evidence[name].items() if k not in ('flags', 'build', 'machine_id')}
        summary['screenshots'] = {p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in out.glob('*.png')}
        (out / 'summary.json').write_text(json.dumps(summary, indent=2))
        print('Worktree check', 'passed' if evidence['complete'] else 'incomplete', flush=True)


if __name__ == '__main__':
    sys.exit(main())
