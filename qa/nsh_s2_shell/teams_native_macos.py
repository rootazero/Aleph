"""Exercise the native macOS Teams workspace against an isolated Gateway."""

import argparse
import asyncio
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from run import seed_observation
from session_restart import launch_shell, native, stop_shell
from verify_loop_wakeups import configure, desktop_peer, gateway, socket_port, wait_until


async def verify(args, helper, endpoint, app_dir, hashes):
    port = socket_port()
    config, env = configure(args.out, port, 9)
    config.write_text(
        config.read_text().replace('[general]\n', '[general]\nlanguage = "en"\n', 1)
        .replace('[memory]\nenabled = true', '[memory]\nenabled = false')
        .replace('[skills]\nenabled = false\n', '')
    )
    shell_env = os.environ | env
    records = []
    async with gateway(args.server, args.out, env, port, 'gateway-native', desktop_endpoint=endpoint):
        seed_observation(Path(env['ALEPH_HOME']), task_activity=True)
        async with desktop_peer(endpoint) as (call, _):
            pid = await asyncio.to_thread(launch_shell, helper, args.shell, 'teams', app_dir, shell_env, endpoint)

            async def find(*labels):
                for _ in range(75):
                    rows = json.loads(await asyncio.to_thread(native, helper, 'list', pid))
                    row = next((item for item in rows if set(labels).intersection(item['labels'])), None)
                    if row:
                        records.append(row)
                        return row
                    (args.out / 'last-ax.json').write_text(json.dumps(rows, indent=2) + '\n')
                    await asyncio.sleep(0.2)
                raise AssertionError(f'AX labels unavailable: {labels}')

            async def press(label):
                await find(label)
                await asyncio.to_thread(native, helper, 'press', pid, label)

            async def task_status():
                tasks = (await call('teams.list_tasks', {'team_id': 's4-owned'}))['tasks']
                return next(task['status'] for task in tasks if task['id'] == 's4-visible-task')

            async def open_page(label):
                navigation = await find('Team pages', label)
                if 'Team pages' in navigation['labels']:
                    await press('Team pages')
                await press(label)

            try:
                launcher = await find('Open Teams', 'Chat tools and pages')
                if 'Open Teams' in launcher['labels']:
                    await press('Open Teams')
                else:
                    await press('Chat tools and pages')
                    await press('More: Teams')
                await press('Details for S4 Release')
                await find('1 member')
                await find('S4 publish notes')
                await press('Open team S4 Release')
                await press('Open task S4 publish notes')
                await find('Duration · 1 s')
                for action, status in [('Pause task', 'paused'), ('Resume task', 'pending')]:
                    await press(action)
                    await wait_until(task_status, lambda observed: observed == status, action)
                await press('Back to tasks')
                await open_page('Plan')
                await find('Open plan task S4 publish notes')
                await open_page('Replay')
                await press('Replay task S4 publish notes')
                await find('Pending · s5-reviewer')
                await find('Recorded the release decision')
                await find('Confidence 80%')
                await open_page('ACP Workers')
                await find('Refresh ACP workers')
                report = {
                    'transport': 'Desktop IPC over Unix socket', **hashes,
                    'pages': ['Overview', 'Kanban', 'Plan', 'Replay', 'ACP Workers'],
                    'transitions_read_from_core': ['paused', 'pending'], 'ax': records,
                }
                (args.out / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
            finally:
                await asyncio.to_thread(stop_shell, pid)


def sha256(path):
    with path.open('rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', type=Path, required=True, help='path to aleph-server')
    parser.add_argument('--shell', type=Path, required=True, help='path to aleph-nsh-shell built with tsx-panel')
    parser.add_argument('--bundle', type=Path, required=True, help='bundle.nshc embedded in this shell')
    parser.add_argument('--out', type=Path, required=True, help='new evidence directory')
    args = parser.parse_args()
    if sys.platform != 'darwin':
        parser.error('requires a logged-in macOS desktop')
    for name in ('server', 'shell', 'bundle'):
        path = getattr(args, name).resolve()
        if not path.is_file() or (name != 'bundle' and not os.access(path, os.X_OK)):
            parser.error(f'invalid --{name} path: {path}')
        setattr(args, name, path)
    args.out = args.out.resolve()
    args.out.mkdir(parents=True, exist_ok=False)
    hashes = {f'{name}_sha256': sha256(getattr(args, name)) for name in ('server', 'shell', 'bundle')}
    with tempfile.TemporaryDirectory(prefix='aleph-team-native-') as directory:
        root = Path(directory)
        helper = root / 'ax'
        subprocess.run(['swiftc', Path(__file__).with_name('session_restart_ax.swift'), '-o', helper],
                       check=True, timeout=60)
        native(helper, 'check')
        asyncio.run(verify(args, helper, root / 'gw.sock', root, hashes))
    print('PASS macOS NSH Teams and task writes over Desktop IPC')


if __name__ == '__main__':
    main()
