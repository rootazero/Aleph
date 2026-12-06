#!/usr/bin/env python3
"""Verify the native Skills settings with a disposable Core over Desktop IPC."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import tomllib
import uuid

from run import HERE, capture, press, s2, stored_prefs
from settings_routes import labels, toggle_settings, wait_label

sys.path.insert(0, str(HERE.parent / 'nsh_s2_shell'))
from desktop_ipc import count_settings_requests, desktop_rpc


SKILL = 's5-persona-check'
FIXTURE_ENV = 'ALEPH_QA_SKILL_KEY'
OVERVIEW = ('Settings page: Overview', '设置页：概览')
SKILLS = ('Settings page: Skills', '设置页：技能')
APPEARANCE = ('Settings page: Appearance', '设置页：外观')
GENERAL = ('Settings page: General', '设置页：常规')
BACK = ('Back to Settings', '返回设置')
OPEN_SKILL = (f'Open skill {SKILL}', f'打开技能 {SKILL}')
DORMANT = ('The Skills provider is dormant. Refresh to start it.', '技能提供者尚未启动。请刷新以启动。',
           '技能提供程序处于休眠状态。刷新即可启动。')
REFRESH = ('Refresh skill status', 'Refresh skills', 'Refresh', '刷新技能状态', '刷新技能', '刷新')
SCOPE = {'tool': ('Scope: tool', '作用域：工具'), 'standalone': ('Scope: standalone', '作用域：独立')}


def expect_scope(call, scope):
    snapshot = call('skills.refresh', {'idempotency_key': str(uuid.uuid4())})
    row = next((skill for skill in snapshot['skills'] if skill['id'] == SKILL), None)
    s2.require(row and row['scope'] == scope, f'Core did not publish scope {scope}: {row}')


def activation(call):
    items = call('capabilities.settings.list', {})['items']
    return next((row for row in items if row['id'] == f'skill:{SKILL}'), None)


def save_fixture_credential(ax, pid, call):
    row = next(row for row in call('skills.status', {})['skills'] if row['id'] == SKILL)
    s2.require(row['primary_env'] == FIXTURE_ENV and not row['api_key_set'] and FIXTURE_ENV in row['missing']['env'],
               'The fixture did not report a missing credential')
    secret = f'fixture-{uuid.uuid4()}'
    field = ('Skill API key', '技能 API 密钥')
    wait_label(ax, pid, field)
    field_label = next(label for label in field if label in labels(ax, pid))
    typed = subprocess.run([str(ax), 'replace-text', str(pid), field_label, secret],
                           capture_output=True, timeout=15)
    s2.require(typed.returncode == 0, 'Could not enter the fixture credential in the native field')
    s2.require(all(secret not in label for label in labels(ax, pid)), 'Native accessibility exposed the fixture credential')
    press(ax, pid, 'Save API key', '保存 API 密钥')
    wait_label(ax, pid, ('Key saved in Vault.', '密钥已保存到 Vault。'))
    snapshot = call('skills.status', {})
    current = next(row for row in snapshot['skills'] if row['id'] == SKILL)
    s2.require(current['api_key_set'] and FIXTURE_ENV not in current['missing']['env'],
               'The Vault write did not satisfy the declared credential requirement')
    s2.require(secret not in json.dumps(snapshot), 'Gateway disclosed the fixture credential')


def exercise(args, desktop, gateway, report):
    ax = args.ax
    ipc = {'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint)}

    def click(pid, choices):
        press(ax, pid, *choices)

    def ready(pid):
        wait_label(ax, pid, ('Chat tools and pages', '聊天工具与页面'))
        toggle_settings(pid)
        wait_label(ax, pid, OVERVIEW)

    def open_settings(pid):
        click(pid, SKILLS)
        if args.baseline:
            press(ax, pid, 'Open skill settings')

    def timed(action):
        start = time.perf_counter()
        action()
        return round((time.perf_counter() - start) * 1000, 2)

    def open_detail(pid):
        wait_label(ax, pid, OPEN_SKILL)
        click(pid, OPEN_SKILL)

    def appearances(pid):
        captures = report['appearance'] = []
        click(pid, GENERAL)
        press(ax, pid, 'English', '英语')
        wait_label(ax, pid, 'Settings page: Skills')
        for mode in ('system', 'light', 'dark', 'glass'):
            click(pid, APPEARANCE)
            press(ax, pid, f'Mode {mode}')
            if mode == 'glass':
                press(ax, pid, 'Text size large')
            settings = stored_prefs(desktop)['appearance']
            s2.require(settings['mode'] == mode, f'Appearance did not persist {mode}')
            if mode == 'glass':
                s2.require(settings['fontScale'] == 'large', 'Appearance did not persist large text')
            open_settings(pid)
            wait_label(ax, pid, 'Refresh skill status')
            captures.append(capture(desktop, pid, f'{mode}-wide-en'))

        click(pid, GENERAL)
        press(ax, pid, 'Chinese', '简体中文')
        wait_label(ax, pid, '设置页：技能')
        open_settings(pid)
        wait_label(ax, pid, ('刷新技能状态', '刷新技能', '刷新'))
        captures.append(capture(desktop, pid, 'glass-wide-zh'))
        size = subprocess.run([str(ax), 'size', str(pid), '460', '760'], check=True,
                              capture_output=True, text=True, timeout=5)
        report['narrowWindow'] = size.stdout.strip()
        wait_label(ax, pid, BACK)
        captures.append(capture(desktop, pid, 'glass-narrow-zh'))
        click(pid, BACK)
        wait_label(ax, pid, ('Settings overview', '设置概览'))
        open_settings(pid)
        wait_label(ax, pid, BACK)

    def visit(pid, requests=None):
        ready(pid)
        with desktop_rpc(gateway.endpoint, name='skills-qa') as call:
            initial = call('skills.status', {})
            s2.require(initial['catalog'] == 'dormant' and initial['provider']['state'] == 'Cold',
                       'Provider started before opening Skills')
            before_entry = requests() if requests is not None else None
            opening_started = time.perf_counter()
            open_settings(pid)
            wait_label(ax, pid, DORMANT + OPEN_SKILL)
            report['catalogEntryMs'] = round((time.perf_counter() - opening_started) * 1000, 2)
            ready_on_entry = bool(set(OPEN_SKILL) & labels(ax, pid))
            if requests is not None:
                report['settingsBeforeSkillsRequests'] = dict(before_entry)
                report['catalogEntryRequests'] = dict(requests() - before_entry)
            if not args.baseline:
                state = call('skills.status', {})
                s2.require(not ready_on_entry and state['catalog'] == 'dormant' and state['provider']['state'] == 'Cold',
                           'Opening Skills started the provider')
            if not ready_on_entry:
                click(pid, REFRESH)
                wait_label(ax, pid, OPEN_SKILL)
            report['readyOpenMs'] = round((time.perf_counter() - opening_started) * 1000, 2)
            if requests is not None:
                report['readyOpenRequests'] = dict(requests() - before_entry)
            s2.require(call('skills.status', {})['catalog'] == 'ready', 'Refresh did not load the catalog')
            report['refreshCatalog'] = 'ready'
            if args.baseline:
                # The former page clears its rows when the startup watcher invalidates the catalog.
                time.sleep(0.4)
                if not set(OPEN_SKILL) & labels(ax, pid):
                    click(pid, REFRESH)
                    wait_label(ax, pid, OPEN_SKILL)
            if args.appearance:
                capture(desktop, pid, 'catalog')
            open_detail(pid)

            for index in range(args.warmup + args.samples):
                if requests is not None and index == args.warmup:
                    time.sleep(0.4)
                    before_scope = requests()
                scope = 'tool' if index % 2 else 'standalone'

                def save_scope():
                    press(ax, pid, f'Set skill scope {scope}', f'设置技能作用域：{SCOPE[scope][1].split("：")[1]}')
                    wait_label(ax, pid, SCOPE[scope])

                elapsed = timed(save_scope)
                if index >= args.warmup:
                    report['scopeSaveMs'].append(elapsed)
            if requests is not None:
                time.sleep(0.4)
                report['scopeSaveRequests'] = dict(requests() - before_scope)
            report['savedScope'] = scope
            expect_scope(call, scope)
            if args.appearance:
                capture(desktop, pid, 'detail')

            if not args.baseline and (not args.count_rpc or args.appearance):
                disabled = ('Disable skill', '禁用技能')
                enabled = ('Enable skill', '启用技能')
                start = activation(call)
                s2.require(start and start['configured_enabled'] is True, 'Expected available editable activation')
                click(pid, disabled)
                wait_label(ax, pid, enabled)
                changed = activation(call)
                s2.require(changed and changed['configured_enabled'] is False and changed['revision'] != start['revision'],
                           'Activation did not persist with a new revision')
                try:
                    call('capabilities.settings.set', {'id': start['id'], 'enabled': True, 'revision': start['revision']})
                except RuntimeError as error:
                    s2.require('revision_conflict' in str(error), str(error))
                else:
                    raise RuntimeError('Core accepted a stale activation revision')
                report['staleRevisionRejected'] = True

    def reopen(pid):
        ready(pid)
        open_settings(pid)
        open_detail(pid)
        wait_label(ax, pid, SCOPE[report['savedScope']])
        if not args.baseline:
            wait_label(ax, pid, ('Enable skill', '启用技能'))
        if args.appearance:
            capture(desktop, pid, 'reopened')
            with desktop_rpc(gateway.endpoint, name='native-skills-qa') as call:
                save_fixture_credential(ax, pid, call)
            report['credentialWriteObservedWithoutDisclosure'] = True
            appearances(pid)

    if args.count_rpc:
        with count_settings_requests(gateway.endpoint) as (endpoint, requests):
            desktop.run('skills', {'ALEPH_SHELL_PANEL_IPC': str(endpoint)}, 0.2, lambda pid: visit(pid, requests),
                        capture_screen=args.appearance)
    else:
        desktop.run('skills', ipc, 0.2, visit)
    if not args.count_rpc or args.appearance:
        desktop.run('skills-reopen', ipc, 0.2, reopen)


def run(args):
    args.out = args.out.resolve()
    args.out.mkdir(parents=True, exist_ok=False)
    report = {'baseline': args.baseline, 'sourceSha': args.source_sha, 'warmup': args.warmup,
              'serverSha256': s2.sha256(args.server), 'providerSha256': s2.sha256(args.skills_provider),
              'shellSha256': s2.sha256(args.shell), 'scopeSaveMs': []}
    try:
        with tempfile.TemporaryDirectory(prefix='aleph-skills-ui-', dir='/tmp') as directory:
            root = Path(directory)
            home, aleph = root / 'home', root / 'aleph'
            home.mkdir(mode=0o700)
            aleph.mkdir(mode=0o700)
            server = s2.stage_skill_gateway(root, args.server, args.skills_provider)
            port = s2.fixture_port()
            s2.write_config(aleph, port, None, skills_enabled=True)
            s2.seed_skill(aleph, primary_env=FIXTURE_ENV if args.appearance else None)
            env = {'PATH': os.environ['PATH'], 'HOME': str(home), 'ALEPH_HOME': str(aleph),
                   'RUST_LOG': 'info', 'NO_PROXY': '127.0.0.1,localhost'}
            shell_env = {**env, 'ALEPH_SHELL_PANEL': 'tsx', 'ALEPH_SHELL_HOTKEY': 'disabled'}
            desktop = s2.Desktop(args.shell.resolve(), args.winlist.resolve(), root, shell_env, args.out)
            with (args.out / 'gateway.log').open('w', encoding='utf-8') as log:
                gateway = s2.Gateway(server, root, env, port, log)
                try:
                    gateway.start('gateway.sock')
                    exercise(args, desktop, gateway, report)
                    with (aleph / 'data' / 'skills.toml').open('rb') as file:
                        report['persisted'] = saved = tomllib.load(file)['entries'][SKILL]
                    s2.require(saved['scope_override'] == report['savedScope'], f'Wrong persisted scope: {saved}')
                    if 'staleRevisionRejected' in report:
                        s2.require(saved['enabled'] is False, f'Wrong persisted activation: {saved}')
                finally:
                    if gateway.child is not None:
                        report['gatewayExit'] = gateway.stop()
    finally:
        (args.out / 'skills.json').write_text(json.dumps(report, indent=2) + '\n', encoding='utf-8')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('server', 'skills-provider', 'shell', 'winlist', 'ax', 'out'):
        parser.add_argument(f'--{name}', type=Path, required=True)
    parser.add_argument('--source-sha', required=True)
    parser.add_argument('--samples', type=int, default=10)
    parser.add_argument('--warmup', type=int, default=2)
    parser.add_argument('--baseline', action='store_true')
    parser.add_argument('--appearance', action='store_true', help='capture restored themes, locales, and window widths')
    parser.add_argument('--count-rpc', action='store_true', help='count Skills requests through a local IPC relay')
    args = parser.parse_args()
    if args.baseline and args.appearance:
        parser.error('--appearance requires the restored Skills page')
    if args.samples < 1 or args.warmup < 0:
        parser.error('samples must be positive and warmup must be nonnegative')
    run(args)
