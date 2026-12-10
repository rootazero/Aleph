#!/usr/bin/env python3
"""Exercise Tab layout and archived sessions through the native Desktop IPC."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from run import HERE, capture, press, s2
from settings_routes import toggle_settings, wait_label


SESSION_ID = 'agent:main:main:s100'
TRANSCRIPT = 'Synthetic archived transcript for the paired user.'


def wait_layout(path, predicate):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        try:
            data = json.loads(path.read_text(encoding='utf-8'))
            for key, value in data.items():
                if key.startswith('aleph.panel.layout.v1:') and predicate(entry := json.loads(value)):
                    return entry
        except (FileNotFoundError, json.JSONDecodeError):
            pass
        time.sleep(0.02)
    raise RuntimeError('Expected tab layout did not reach device storage')


def tab_keys(layout, field):
    return [f'{key["plugin_id"]}:{key["tab_id"]}' for key in layout[field]]


def exercise(args, desktop, gateway, report):
    ax = args.ax
    ipc = {'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint)}
    switcher = ('Chat tools and pages', '聊天工具与页面')
    overview = ('Settings page: Overview', '设置页：概览')
    layout = ('Settings page: Tab layout', '设置页：页签布局')
    history = ('Settings page: Session history', '设置页：会话历史')
    moved_tab = 'sessions' if args.baseline else 'chat'
    move_up = ('Move Sessions up', '上移 会话') if args.baseline else ('Move Chat up', '上移 对话')
    storage = desktop.storage if args.baseline else desktop.storage.with_name('tab-layouts.json')
    move_down = ('Move Sessions down', '下移 会话') if args.baseline else ('Move Chat down', '下移 对话')
    hide = ('Hide Capabilities', '隐藏 能力') if args.baseline else ('Hide Chat', '隐藏 对话')
    show = ('Show Capabilities', '显示 能力') if args.baseline else ('Show Chat', '显示 对话')
    hidden = ((lambda entry: 'aleph:capabilities' in tab_keys(entry, 'hidden')) if args.baseline
              else (lambda entry: 'aleph:chat' in tab_keys(entry, 'hidden')))
    initial_order = None
    moved_order = None

    def await_settings(pid):
        wait_label(ax, pid, switcher)
        toggle_settings(pid)
        wait_label(ax, pid, overview)

    def timed(action):
        started = time.perf_counter()
        action()
        return round((time.perf_counter() - started) * 1000, 2)

    def browse(pid):
        nonlocal initial_order, moved_order
        await_settings(pid)
        for _ in range(args.samples):
            press(ax, pid, *layout)

            def save_layout():
                press(ax, pid, *hide)
                wait_layout(storage, hidden)

            report['layoutSaveMs'].append(timed(save_layout))
            press(ax, pid, *show)
            wait_layout(storage, lambda entry: not hidden(entry))

            def first_page():
                press(ax, pid, *history)
                if args.baseline:
                    press(ax, pid, 'Open session history')
                wait_label(ax, pid, ('Preview archived session agent:main:main:s121',
                                     '预览归档会话 agent:main:main:s121',
                                     'Preview archived session agent:main:main:s120',
                                     '预览归档会话 agent:main:main:s120'))

            report['archiveEntryMs'].append(timed(first_page))
            press(ax, pid, 'Next session history page', '下一页会话历史')
            preview = (f'Preview archived session {SESSION_ID}', f'预览归档会话 {SESSION_ID}')
            wait_label(ax, pid, preview)

            def first_detail():
                press(ax, pid, *preview)
                wait_label(ax, pid, TRANSCRIPT)

            report['archiveDetailMs'].append(timed(first_detail))
            press(ax, pid, 'Tool outputs', '工具输出')
            wait_label(ax, pid, 'Synthetic archived tool output.')
        capture(desktop, pid, 'archive-tools')
        press(ax, pid, *layout)
        initial_order = tab_keys(wait_layout(storage, lambda entry: not hidden(entry)), 'order')
        preceding = initial_order.index(f'aleph:{moved_tab}') - 1
        if preceding < 0:
            raise RuntimeError(f'The fixture requires a tab before {moved_tab}')
        moved_order = initial_order.copy()
        moved_order[preceding:preceding + 2] = reversed(moved_order[preceding:preceding + 2])
        press(ax, pid, *move_up)
        wait_layout(storage, lambda entry: tab_keys(entry, 'order') == moved_order)
        press(ax, pid, *hide)
        wait_layout(storage, hidden)
        capture(desktop, pid, 'tab-layout')

    def restart(pid):
        await_settings(pid)
        press(ax, pid, *layout)
        wait_label(ax, pid, show)
        wait_layout(storage, lambda entry: hidden(entry) and tab_keys(entry, 'order') == moved_order)
        press(ax, pid, *show)
        wait_layout(storage, lambda entry: not hidden(entry))
        press(ax, pid, *move_down)
        wait_layout(storage, lambda entry: tab_keys(entry, 'order') == initial_order)

    desktop.run('panel-settings', ipc, 0, browse)
    desktop.run('panel-settings-restart', ipc, 0, restart)
    report['restartVerified'] = True


def run(args):
    args.out.mkdir(parents=True, exist_ok=False)
    report = {'baseline': args.baseline, 'gatewaySha256': s2.sha256(args.server),
              'shellSha256': s2.sha256(args.shell), 'layoutSaveMs': [], 'archiveEntryMs': [], 'archiveDetailMs': []}
    try:
        with tempfile.TemporaryDirectory(prefix='aleph-panel-archive-', dir='/tmp') as directory:
            root = Path(directory)
            home, aleph = root / 'home', root / 'aleph'
            home.mkdir(mode=0o700)
            aleph.mkdir(mode=0o700)
            port = s2.fixture_port()
            s2.write_config(aleph, port, None, memory_enabled=True)
            s2.seed_session_history(aleph, index=False)
            env = {'PATH': os.environ['PATH'], 'HOME': str(home), 'ALEPH_HOME': str(aleph),
                   'RUST_LOG': 'info', 'NO_PROXY': '127.0.0.1,localhost'}
            shell_env = {**env, 'ALEPH_SHELL_PANEL': 'tsx', 'ALEPH_SHELL_HOTKEY': 'disabled'}
            desktop = s2.Desktop(args.shell, args.winlist, root, shell_env, args.out)
            with (args.out / 'gateway.log').open('w', encoding='utf-8') as log:
                gateway = s2.Gateway(args.server, root, env, port, log)
                try:
                    gateway.start('platform.sock')
                    s2.seed_session_history(aleph, index=True, with_preview=True)
                    exercise(args, desktop, gateway, report)
                finally:
                    if gateway.child is not None:
                        report['gatewayExit'] = gateway.stop()
    finally:
        (args.out / 'panel-settings.json').write_text(json.dumps(report, indent=2) + '\n', encoding='utf-8')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('server', 'shell', 'winlist', 'ax', 'out'):
        parser.add_argument(f'--{name}', type=Path, required=True)
    parser.add_argument('--samples', type=int, default=10)
    parser.add_argument('--baseline', action='store_true')
    run(parser.parse_args())
