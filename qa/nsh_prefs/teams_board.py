#!/usr/bin/env python3
"""Replay a scoped Teams board drag in the native macOS Panel."""

import argparse
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile

from settings_routes import capture, labels, press, s2, wait_label


def verify_board(args, desktop, coord, pid):
    press(args.ax, pid, 'Chat tools and pages', '聊天工具与页面')
    press(args.ax, pid, 'More: Teams', '更多：团队')
    press(args.ax, pid, 'Open team S4 Release')
    wait_label(args.ax, pid, ('pending · 1', '待处理 · 1'))
    s2.require('Open task S4 private task' not in labels(args.ax, pid), 'Foreign task appeared on the board')
    dimensions = subprocess.check_output([str(args.ax), 'size', str(pid), '1580', '820'], text=True).split()
    s2.require(float(dimensions[0]) >= 1280, 'The native board replay needs a window at least 1280 points wide')
    capture(desktop, pid, 'board')

    def drag_task(horizontal_offset):
        visible = labels(args.ax, pid)
        grip = next(label for label in ('Drag task S4 publish notes', '拖动任务 S4 publish notes') if label in visible)
        subprocess.run([str(args.ax), 'drag', str(pid), grip, str(horizontal_offset), '-11'], check=True, timeout=12)

    def check_status(expected):
        with sqlite3.connect(coord) as db:
            row = db.execute("SELECT status FROM coord_tasks WHERE id = 's4-visible-task'").fetchone()
        s2.require(row == (expected,), f'Expected persisted task status {expected}, got {row}')

    # Each NSH status column and its gap occupy 200 points. Land inside the
    # visible portion of the destination even when macOS limits window width.
    drag_task(305)
    wait_label(args.ax, pid, ('in progress · 1', '进行中 · 1'))
    check_status('in_progress')
    drag_task(450)
    wait_label(args.ax, pid, ('Review task move', '检查任务移动'))
    capture(desktop, pid, 'confirmation')
    press(args.ax, pid, 'Cancel task move', '取消移动任务')
    wait_label(args.ax, pid, ('Review task move', '检查任务移动'), visible=False)
    check_status('in_progress')
    drag_task(450)
    press(args.ax, pid, 'Confirm task move', '确认移动任务')
    wait_label(args.ax, pid, ('completed · 1', '已完成 · 1'))
    check_status('completed')
    capture(desktop, pid, 'board-transition')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('server', 'shell', 'web', 'winlist', 'ax', 'out'):
        parser.add_argument(f'--{name}', required=True, type=lambda arg: Path(arg).resolve())
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    with tempfile.TemporaryDirectory(prefix='aleph-board-', dir='/tmp') as directory:
        scratch = Path(directory)
        home, aleph = scratch / 'home', scratch / 'aleph'
        home.mkdir(mode=0o700)
        aleph.mkdir(mode=0o700)
        port = s2.fixture_port()
        s2.write_config(aleph, port, args.web)
        env = {'PATH': os.environ['PATH'], 'HOME': str(home), 'ALEPH_HOME': str(aleph),
               'RUST_LOG': 'info', 'NO_PROXY': '127.0.0.1,localhost'}
        desktop = s2.Desktop(args.shell, args.winlist, scratch,
                             {**env, 'ALEPH_SHELL_PANEL': 'tsx', 'ALEPH_SHELL_HOTKEY': 'disabled'}, args.out)
        with (args.out / 'gateway.log').open('w') as log:
            gateway = s2.Gateway(args.server, scratch, env, port, log)
            try:
                gateway.start('board.sock')
                coord = s2.seed_observation(aleph)
                desktop.run('team-board', {'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint)}, 0,
                            lambda pid: verify_board(args, desktop, coord, pid))
            finally:
                gateway.stop()
    report = {'ok': True, 'transitions': ['in_progress', 'completed'], 'cancelledWithoutMutation': True,
              'foreignTaskVisible': False, 'server_sha256': s2.sha256(args.server),
              'shell_sha256': s2.sha256(args.shell)}
    (args.out / 'report.json').write_text(json.dumps(report, indent=2) + '\n')


if __name__ == '__main__':
    main()
