#!/usr/bin/env python3
"""Drive the packaged macOS settings UI against a disposable Core over Desktop IPC."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shlex
import subprocess
import tempfile
import time
import tomllib

from desktop_ipc import desktop_rpc
from run import Desktop, Gateway, fixture_port, require, stop, write_config


def exercise(pid, desktop, gateway, ax, evidence, baseline):
    def call(*args):
        return subprocess.check_output([ax, args[0], str(pid), *args[1:]], text=True, timeout=20)

    def rows():
        return json.loads(call('list'))

    def wait(label):
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            observed = rows()
            for row in observed:
                if label in row['labels']:
                    return row
            time.sleep(0.2)
        (desktop.out / 'accessibility-failure.json').write_text(json.dumps(observed, indent=2))
        raise RuntimeError(f'Native settings did not show {label!r}')

    def press(label):
        wait(label)
        call('press', label)

    def save_snapshot(name):
        window = desktop.main_window(pid)
        subprocess.run(['screencapture', '-x', '-o', f'-l{window["id"]}', desktop.out / f'{name}.png'],
                       check=True, timeout=20)
        (desktop.out / f'{name}.json').write_text(json.dumps(rows(), indent=2, ensure_ascii=False))

    evidence['wide_window'] = call('size', '1280', '830').strip()
    press('Settings')
    press('Settings page: Execution')
    evidence['execution_extra_actions'] = int(baseline)
    if baseline:
        press('Configure execution limits')
    wait('Timeout in seconds')
    save_snapshot('execution-wide')
    call('replace-text', 'Timeout in seconds', '125')
    press('Save execution limits')
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        if any(label.startswith('Execution limits saved') for row in rows() for label in row['labels']):
            break
        time.sleep(0.2)
    else:
        raise RuntimeError('Execution did not acknowledge the save')
    with (gateway.root / 'aleph/config.toml').open('rb') as config:
        require(tomllib.load(config)['execution']['default_timeout_secs'] == 125, 'Core did not persist the timeout')
    evidence['execution_saved'] = True

    workspace_id = 'nsh-native-settings'
    press('Settings page: Workspaces')
    press('New workspace')
    call('replace-text', 'Workspace ID', workspace_id)
    call('replace-text', 'Workspace name', 'Native workspace')
    press('Save workspace')
    wait(f'Open workspace {workspace_id}')
    wait('Workspace name')
    with desktop_rpc(gateway.endpoint, name='nsh-settings-second-client') as rpc:
        workspace = rpc('workspace.get', {'id': workspace_id})['workspace']
        require(workspace['name'] == 'Native workspace', 'Core did not persist the workspace')
        if not baseline:
            call('replace-text', 'Workspace description', 'Local draft')
            rpc('workspace.update', {'id': workspace_id, 'description': 'Remote edit'})
            wait('Keep draft for Workspace description')
            press('Use current value for Workspace description')
            wait('Remote edit')
            rpc('workspace.archive', {'id': workspace_id})
            wait('Restore workspace')
            press('Restore workspace')
            wait('Archive workspace')
            require(not rpc('workspace.get', {'id': workspace_id})['workspace']['is_archived'],
                    'Core did not restore the externally archived workspace')
            evidence['workspace_external_edit_and_archive'] = True
    evidence['workspace_layout'] = 'stacked' if baseline else 'split'
    save_snapshot('workspace-wide')
    evidence['narrow_window'] = call('size', '520', '830').strip()
    if not baseline:
        wait('Back to workspaces')
        require(all('Open workspace nsh-native-settings' not in row['labels'] for row in rows()), 'Roster is still visible in compact detail')
    wait('Workspace name')
    save_snapshot('workspace-narrow')
    call('size', '1280', '830')

    press('Settings page: Network' if baseline else 'Settings page: Network & Cluster')
    wait('Gateway connection: connected')
    evidence['network_extra_actions'] = int(baseline)
    if baseline:
        press('Load nodes')
    wait('No cluster nodes')
    node_name = "nsh GPU '研发'"
    offline = f'{node_name} · offline'
    call('replace-text', 'Node name', node_name)
    press('Enroll node')
    wait(offline)
    with desktop_rpc(gateway.endpoint, name='nsh-settings-second-client') as rpc:
        roster = rpc('environments.list', {})['environments']
        require([(node['name'], node['status']) for node in roster] == [(node_name, 'offline')],
                'Core did not persist the offline registration')
    if not baseline:
        center = f'ws://127.0.0.1:{gateway.port}'
        call('replace-text', 'Cluster center address', center)
        command = f"aleph-server node --center='{center}' --name='nsh GPU '\\''研发'\\'''"
        worker_args = shlex.split(next(label for label in wait(command)['labels'] if label == command))
        require(worker_args == ['aleph-server', 'node', f'--center={center}', f'--name={node_name}'],
                'The generated command did not reconstruct the expected worker arguments')
        worker_home = gateway.root / 'worker'
        worker_home.mkdir(mode=0o700)
        with (desktop.out / 'worker.log').open('w', encoding='utf-8') as log:
            worker = subprocess.Popen(
                [gateway.server, *worker_args[1:]],
                env={**gateway.env, 'HOME': str(worker_home), 'ALEPH_HOME': str(worker_home)},
                stdout=log, stderr=subprocess.STDOUT, start_new_session=True,
            )
            try:
                wait(f'{node_name} · online')
            finally:
                stop(worker)
        wait(offline)
        evidence['generated_command_joined_worker'] = True
        wait('Local · Desktop IPC')
        call('replace-text', 'Cluster center address', 'wss://worker.example.test/cluster')
        wait("aleph-server node --center='wss://worker.example.test/cluster' --name='nsh GPU '\\''研发'\\'''")
        press('Command format powershell')
        wait("aleph-server node --center='wss://worker.example.test/cluster' --name='nsh GPU ''研发'''")
        press('Command format posix')
    save_snapshot('network-wide')
    call('size', '520', '830')
    wait('Gateway connection: connected')
    evidence['network_narrow_nodes'] = any(offline in row['labels'] for row in rows())
    require(evidence['network_narrow_nodes'] != baseline, 'Unexpected cluster visibility in compact settings')
    save_snapshot('network-narrow')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('server', 'shell', 'winlist', 'ax'):
        parser.add_argument(f'--{name}', required=True, type=lambda path: Path(path).resolve(strict=True))
    parser.add_argument('--out', required=True, type=Path)
    parser.add_argument('--baseline', action='store_true')
    args = parser.parse_args()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    subprocess.run([args.ax, 'check'], check=True)
    evidence = {f'{name}_sha256': hashlib.file_digest(getattr(args, name).open('rb'), 'sha256').hexdigest()
                for name in ('server', 'shell')}
    evidence['baseline'] = args.baseline
    with tempfile.TemporaryDirectory(prefix='nsh-settings-', dir='/tmp') as temporary:
        root = Path(temporary)
        home, aleph = root / 'home', root / 'aleph'
        for folder in (home, aleph):
            folder.mkdir(mode=0o700)
        port = fixture_port()
        write_config(aleph, port, None, tls_enabled=False)
        with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
            config.write('\n[general]\nlanguage = "en"\n')
        env = {**os.environ, 'HOME': str(home), 'ALEPH_HOME': str(aleph), 'RUST_LOG': 'info'}
        desktop = Desktop(args.shell, args.winlist, root,
                          {**env, 'ALEPH_SHELL_PANEL': 'tsx', 'ALEPH_SHELL_HOTKEY': 'disabled'}, out)
        with (out / 'gateway.log').open('w', encoding='utf-8') as log:
            gateway = Gateway(args.server, root, env, port, log)
            try:
                gateway.start('settings.sock')
                evidence['desktop'] = desktop.run('settings', {'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint)}, settle=0,
                                                  action=lambda pid: exercise(pid, desktop, gateway, args.ax, evidence, args.baseline))
            finally:
                if gateway.child is not None:
                    evidence['gateway_exit'] = gateway.stop()
    (out / 'report.json').write_text(json.dumps(evidence, indent=2) + '\n', encoding='utf-8')
    print(json.dumps(evidence), flush=True)


if __name__ == '__main__':
    main()
