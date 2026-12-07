#!/usr/bin/env python3
"""Replay inline project chat in the native macOS Panel."""

import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from settings_routes import capture, labels, press, s2, wait_label

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / 'nsh_s3_chat'))
import fixture_provider


def verify_room(args, desktop, pid):
    wait_label(args.ax, pid, ('Open Projects', 'Chat tools and pages', '打开项目', '聊天工具与页面'))
    if 'Open Projects' in labels(args.ax, pid):
        press(args.ax, pid, 'Open Projects')
    else:
        press(args.ax, pid, 'Chat tools and pages', '聊天工具与页面')
        press(args.ax, pid, 'More: Projects', '更多：项目')
    try:
        press(args.ax, pid, 'Open project S5 shared project room', '打开项目 S5 shared project room')
    except RuntimeError as error:
        capture(desktop, pid, 'project-navigation-failure')
        raise RuntimeError(f'{error}. Visible controls: {sorted(labels(args.ax, pid))}') from error
    press(args.ax, pid, 'Open project chat')
    wait_label(args.ax, pid, ('No messages yet',))
    s2.require('Start new conversation' not in labels(args.ax, pid), 'Global conversation action appeared inside the room')

    def type_message(action, text):
        subprocess.run([str(args.ax), action, str(pid), 'Message', text], check=True, timeout=12)

    prompt = 'S5 first project message'
    type_message('submit-text', prompt)
    wait_label(args.ax, pid, (fixture_provider.REPLY,))
    capture(desktop, pid, 'project-room')
    draft = 'An unsent native project follow-up'
    type_message('replace-text', draft)
    press(args.ax, pid, 'Back to project')
    wait_label(args.ax, pid, ('Message',), visible=False)
    press(args.ax, pid, 'Open project chat')
    wait_label(args.ax, pid, (fixture_provider.REPLY,))
    rows = json.loads(subprocess.check_output([str(args.ax), 'list', str(pid)], text=True, timeout=5))
    s2.require(any(draft in row['labels'] for row in rows), 'The native room draft was not restored')
    capture(desktop, pid, 'project-room-reopened')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('server', 'shell', 'web', 'winlist', 'ax', 'out'):
        parser.add_argument(f'--{name}', required=True, type=lambda arg: Path(arg).resolve())
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    with ExitStack() as stack:
        scratch = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix='aleph-room-', dir='/tmp')))
        home, aleph = scratch / 'home', scratch / 'aleph'
        home.mkdir(mode=0o700)
        aleph.mkdir(mode=0o700)
        port = s2.fixture_port()
        s2.write_config(aleph, port, args.web)
        with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
            config.write('\n[general]\nlanguage = "en"\n')
        provider = fixture_provider.install(aleph, scratch / 'desktop-ready', scratch / 'desktop-release',
                                            scratch / 'web-release', args.out / 'provider.log')
        stack.callback(provider.server_close)
        stack.callback(provider.shutdown)
        env = {'PATH': os.environ['PATH'], 'HOME': str(home), 'ALEPH_HOME': str(aleph),
               'RUST_LOG': 'info', 'NO_PROXY': '127.0.0.1,localhost'}
        desktop = s2.Desktop(args.shell, args.winlist, scratch,
                             {**env, 'ALEPH_SHELL_PANEL': 'tsx', 'ALEPH_SHELL_HOTKEY': 'disabled'}, args.out)
        log = stack.enter_context((args.out / 'gateway.log').open('w'))
        gateway = s2.Gateway(args.server, scratch, env, port, log)
        stack.callback(gateway.stop)
        gateway.start('room-seed.sock')
        gateway.stop()
        s2.seed_project_directory(aleph, False)
        gateway.start('room.sock')
        desktop.run('project-room', {'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint)}, 0,
                    lambda pid: verify_room(args, desktop, pid), capture_screen=False)
    report = {'ok': True, 'inline': True, 'replyRestored': True, 'draftRestored': True,
              'server_sha256': s2.sha256(args.server), 'shell_sha256': s2.sha256(args.shell)}
    (args.out / 'report.json').write_text(json.dumps(report, indent=2) + '\n')


if __name__ == '__main__':
    main()
