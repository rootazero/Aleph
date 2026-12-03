#!/usr/bin/env python3
"""Verify native NSH cross-window updates after restarting an isolated Gateway."""

import argparse
from contextlib import ExitStack, contextmanager
import hashlib
import json
import os
from pathlib import Path
import platform
import plistlib
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import uuid

from run import Gateway, fixture_port, require, write_config


TITLE = 'Cold restart session'
RENAMED_TITLE = 'Renamed native session'
MESSAGE = 'Persisted chat message before restart'
NOTICE = 'This conversation was deleted in another window.'
BACKENDS = ('file', 'sqlite')
SCENARIOS = ('rename', 'subagents-rename', 'cold-delete')
SUBAGENT_PROMPT = 'Start the native rename fixture subagent'
SUBAGENT_TASK = 'Native rename fixture child'
SUBAGENT_CALL = 'toolu_native_rename_subagent'


class NoAccessibilityTree(TimeoutError):
    """The process never exposed a macOS accessibility window."""


def write_json(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')


@contextmanager
def desktop_rpc(endpoint):
    # Framed JSON-RPC, the same local transport as the Shell.
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.settimeout(8)
        connection.connect(str(endpoint))
        with connection.makefile('rwb') as stream:
            request_id = 0

            def call(method, params):
                nonlocal request_id
                request_id += 1
                payload = json.dumps({'jsonrpc': '2.0', 'id': request_id,
                                      'method': method, 'params': params}).encode()
                stream.write(len(payload).to_bytes(4, 'big') + payload)
                stream.flush()
                deadline = time.monotonic() + 8
                while time.monotonic() < deadline:
                    size = int.from_bytes(stream.read(4), 'big')
                    require(0 < size <= 1_048_576, f'invalid Desktop IPC frame for {method}')
                    frame = json.loads(stream.read(size))
                    if frame.get('id') == request_id:
                        require('result' in frame, f'{method} failed: {frame.get("error")}')
                        return frame['result']
                raise RuntimeError(f'no Desktop IPC response to {method}')

            call('system.hello', {
                'protocol': {'major': 1, 'minor': 1},
                'client': {'name': 'session-restart-qa', 'version': '1',
                           'platform': 'macos', 'ui_runtime': 'test'},
                'features': ['live_events', 'chat_transcript'],
            })
            yield call


def seed_session(endpoint, *, mode='chat'):
    with desktop_rpc(endpoint) as call:
        key = call('chat.send', {'message': MESSAGE, 'mode': mode})['session_key']
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            sessions = call('sessions.list', {})['sessions']
            if any(row['key'] == key for row in sessions):
                history = call('chat.history', {'session_key': key})
                saved = any(row.get('role') == 'user' and row.get('content') == MESSAGE
                            for row in history['messages'])
                if saved and not history['active_run'] and not history['pending']:
                    call('sessions.set_topic', {'session_key': key, 'topic': TITLE})
                    return key
            time.sleep(0.2)
    raise RuntimeError('fixture chat did not settle before Gateway restart')


def subagent_turn(messages, tools):
    if 'subagent' not in tools:
        return None
    if not any(message.get('role') == 'user' and SUBAGENT_PROMPT in json.dumps(message.get('content'))
               for message in messages):
        return None
    if SUBAGENT_CALL in json.dumps(messages):
        return None
    return SUBAGENT_CALL, 'subagent', {
        'action': 'run', 'agent_type': 'explore', 'task': SUBAGENT_TASK,
        'run_in_background': True,
    }


def stage_subagent_fixture(server, companion, root, aleph, out, cleanup):
    sys.path.insert(0, str(Path(__file__).resolve().parent.parent / 'nsh_s3_chat'))
    import fixture_provider

    model = fixture_provider.install(
        aleph, root / 'desktop-ready', root / 'desktop-release', root / 'web-release',
        out / 'provider.log', tool_turn=subagent_turn,
    )
    cleanup.callback(model.server_close)
    cleanup.callback(model.shutdown)
    install = root / 'install'
    revision = 'qa-native-rename'
    providers = install / 'aleph-providers' / 'subagents'
    release = providers / revision
    release.mkdir(parents=True)
    binary = release / 'aleph-subagents-provider'
    shutil.copy2(companion, binary)
    with binary.open('rb') as stream:
        digest = hashlib.file_digest(stream, 'sha256').hexdigest()
    machine = platform.machine().lower()
    arch = 'aarch64' if machine == 'arm64' else machine
    write_json(release / 'manifest.json', {
        'revision': revision, 'platform': f'macos-{arch}', 'protocol': 1, 'sha256': digest,
    })
    (providers / 'default-revision').write_text(revision + '\n', encoding='utf-8')
    with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
        config.write(f'\n[execution]\nsubagents_enabled = true\nsubagents_provider_revision = "{revision}"\n')
    return Path(shutil.copy2(server, install / server.name))


def start_subagent(endpoint, key):
    # Wait for the node to settle so its lifecycle events cannot refresh B after the rename.
    with desktop_rpc(endpoint) as call:
        call('chat.send', {'session_key': key, 'message': SUBAGENT_PROMPT, 'mode': 'work'})
        deadline = time.monotonic() + 25
        while time.monotonic() < deadline:
            tree = call('subagent.tree', {'root_session': key})
            for node in tree['nodes']:
                if node['task'] == SUBAGENT_TASK and node['lifecycle'] != 'running':
                    return node
            time.sleep(1.5)
    raise RuntimeError(f'fixture child did not settle: {tree}')


def native(helper, *args):
    result = subprocess.run([helper, *map(str, args)], capture_output=True, text=True, timeout=20)
    require(result.returncode == 0, f'{args[0]}: {result.stderr.strip()}')
    return result.stdout


def stop_shell(pid):
    try:
        os.kill(pid, signal.SIGTERM)
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            os.kill(pid, 0)
            time.sleep(0.1)
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        pass


def launch_shell(helper, shell, name, root, env, endpoint):
    home = root / f'home-{name}'
    home.mkdir(mode=0o700)
    contents = root / f'{name}.app' / 'Contents'
    executable = contents / 'MacOS' / 'aleph-nsh-shell'
    executable.parent.mkdir(parents=True)
    shutil.copy2(shell, executable)
    with (contents / 'Info.plist').open('wb') as plist:
        plistlib.dump({
            'CFBundleExecutable': executable.name,
            'CFBundleIdentifier': f'ai.aleph.desktop.qa.session-restart.{uuid.uuid4().hex}',
            'CFBundleName': 'Aleph',
            'CFBundlePackageType': 'APPL',
            'CFBundleVersion': '1',
        }, plist)
    shell_env = dict(env, HOME=str(home), ALEPH_SHELL_PANEL='tsx',
                     ALEPH_SHELL_PANEL_IPC=str(endpoint), ALEPH_SHELL_HOTKEY='disabled')
    return int(native(helper, 'launch', contents.parent, json.dumps(shell_env)).strip())


def wait_for(helper, pid, evidence, predicate, timeout=20):
    deadline = time.monotonic() + timeout
    last_visible = []
    while True:
        rows = json.loads(native(helper, 'list', pid))
        if rows:
            last_visible = rows
        labels = {label for row in rows for label in row['labels']}
        if predicate(labels):
            write_json(evidence, rows)
            return labels
        if time.monotonic() >= deadline:
            write_json(evidence, last_visible)
            problem = f'{evidence.stem}: expected UI state was not reached; see {evidence}'
            if not last_visible:
                raise NoAccessibilityTree(problem)
            raise TimeoutError(problem)
        time.sleep(0.2)


def open_native_panel(helper, shell, name, root, env, endpoint, out, report, sidebar):
    evidence = out / f'{name}-overview.json'
    for attempt in ('first', 'retry'):
        bundle = name if attempt == 'first' else f'{name}-retry'
        pid = launch_shell(helper, shell, bundle, root, env, endpoint)
        try:
            overview = wait_for(helper, pid, evidence,
                                lambda labels: 'desktop-ipc' in labels and any(x in labels for x in sidebar))
        except NoAccessibilityTree:
            stop_shell(pid)
            if attempt == 'retry':
                raise
            # Retry only if macOS never exposed a window, before sending any UI action.
            evidence.rename(out / f'{name}-overview-first-launch.json')
            report.setdefault('startup_retries', {})[name] = pid
            print(f'Retrying {name} after NSH PID {pid} exposed no accessibility window', flush=True)
        except BaseException:
            stop_shell(pid)
            raise
        else:
            return pid, overview


def rename_in_window_a(helper, a, out):
    native(helper, 'press', a, f'Rename {TITLE}')
    wait_for(helper, a, out / 'a-rename-form.json', lambda labels: 'Conversation title' in labels)
    native(helper, 'replace-text', a, TITLE, RENAMED_TITLE)
    wait_for(helper, a, out / 'a-title-edited.json', lambda labels: RENAMED_TITLE in labels)
    started = time.monotonic()
    native(helper, 'press', a, 'Save conversation title')
    wait_for(helper, a, out / 'a-sessions-renamed.json',
             lambda labels: f'Open chat {RENAMED_TITLE}' in labels)
    return started


def verify_rename(helper, a, b, key, out):
    started = rename_in_window_a(helper, a, out)
    # B has stayed on Sessions the entire time. Observe the title in place before clicking it.
    wait_for(helper, b, out / 'b-sessions-renamed.json', lambda labels: (
        f'Open chat {RENAMED_TITLE}' in labels and f'Open chat {TITLE}' not in labels
    ))
    elapsed_ms = round((time.monotonic() - started) * 1000)
    native(helper, 'press', b, f'Open chat {RENAMED_TITLE}')
    wait_for(helper, b, out / 'b-renamed-chat.json', lambda labels: key in labels and MESSAGE in labels)
    return elapsed_ms


def verify_subagents_rename(helper, a, b, key, out):
    old_group = f'Show {TITLE} in Sessions'
    new_group = f'Show {RENAMED_TITLE} in Sessions'
    native(helper, 'press', b, 'Open subagents')
    wait_for(helper, b, out / 'b-subagents-before.json',
             lambda labels: {old_group, SUBAGENT_TASK} <= labels)
    started = rename_in_window_a(helper, a, out)
    wait_for(helper, b, out / 'b-subagents-renamed.json',
             lambda labels: {new_group, SUBAGENT_TASK} <= labels and old_group not in labels)
    elapsed_ms = round((time.monotonic() - started) * 1000)
    native(helper, 'press', b, new_group)
    wait_for(helper, b, out / 'b-subagents-linked-session.json',
             lambda labels: f'Open chat {RENAMED_TITLE}' in labels)
    native(helper, 'press', b, f'Open chat {RENAMED_TITLE}')
    wait_for(helper, b, out / 'b-subagents-linked-chat.json',
             lambda labels: {key, MESSAGE, SUBAGENT_PROMPT} <= labels)
    return elapsed_ms


def verify_cold_delete(helper, a, b, key, out):
    native(helper, 'press', b, f'Open chat {TITLE}')
    wait_for(helper, b, out / 'b-chat-before.json',
             lambda labels: key in labels and MESSAGE in labels)
    native(helper, 'press', a, f'Delete {TITLE}')
    wait_for(helper, a, out / 'a-delete-confirmation.json',
             lambda labels: 'Delete conversation' in labels)
    started = time.monotonic()
    native(helper, 'press', a, 'Delete conversation')
    wait_for(helper, a, out / 'a-sessions-deleted.json',
             lambda labels: 'No sessions yet' in labels)
    wait_for(helper, b, out / 'b-chat-deleted.json', lambda labels: (
        {NOTICE, 'New conversation', 'No sessions yet'} <= labels and key not in labels
        and all(MESSAGE not in label and TITLE not in label for label in labels)
    ))
    return round((time.monotonic() - started) * 1000)


def verify_windows(helper, shell, root, env, endpoint, key, out, report):
    with ExitStack() as cleanup:
        pids = {}
        report['windows'] = pids
        scenario = report['scenario']
        sidebar = ('Open Sessions', '打开会话')
        for name in ('a', 'b'):
            pid, overview = open_native_panel(helper, shell, name, root, env, endpoint, out, report, sidebar)
            cleanup.callback(stop_shell, pid)
            require(pid not in pids.values(), 'expected two distinct native NSH processes')
            pids[name] = pid
            if name == 'b' and scenario == 'subagents-rename':
                continue
            native(helper, 'press', pid, next(x for x in sidebar if x in overview))
            wait_for(helper, pid, out / f'{name}-sessions-before.json',
                     lambda labels: f'Open chat {TITLE}' in labels)

        a, b = pids['a'], pids['b']
        if scenario == 'rename':
            report['rename_ms'] = verify_rename(helper, a, b, key, out)
        elif scenario == 'subagents-rename':
            report['rename_ms'] = verify_subagents_rename(helper, a, b, key, out)
        else:
            report['delete_ms'] = verify_cold_delete(helper, a, b, key, out)


def run_case(args, helper, scenario, backend):
    out = args.out / scenario / backend
    out.mkdir(parents=True)
    report = {'status': 'FAIL', 'scenario': scenario, 'backend': backend,
              'runtime': 'Native NSH / Desktop IPC'}
    try:
        # Keep the Unix socket paths short, independent of the checkout and evidence paths.
        with tempfile.TemporaryDirectory(prefix='aleph-restart-', dir='/tmp') as directory, ExitStack() as cleanup:
            root = Path(directory)
            aleph, home = root / 'aleph', root / 'home'
            aleph.mkdir(mode=0o700)
            home.mkdir(mode=0o700)
            port = fixture_port()
            write_config(aleph, port, None)
            with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
                config.write(f'\n[general]\nsession_store_backend = "{backend}"\n')
            env = {'PATH': os.environ['PATH'], 'LANG': 'en_US.UTF-8', 'HOME': str(home),
                   'ALEPH_HOME': str(aleph), 'TMPDIR': str(root)}
            server = args.server
            if scenario == 'subagents-rename':
                server = stage_subagent_fixture(server, args.subagents_provider, root, aleph, out, cleanup)
            with (out / 'gateway.log').open('w', encoding='utf-8') as log:
                gateway = Gateway(server, root, env, port, log)
                try:
                    gateway.start('seed.sock')
                    report['seed_gateway_pid'] = gateway.child.pid
                    key = seed_session(gateway.endpoint, mode='work' if scenario == 'subagents-rename' else 'chat')
                    report['session_key'] = key
                    gateway.stop()
                    gateway.start('restart.sock')
                    report['restarted_gateway_pid'] = gateway.child.pid
                    require(report['seed_gateway_pid'] != gateway.child.pid,
                            'expected a new Gateway process after restart')
                    if scenario == 'subagents-rename':
                        report['subagent'] = start_subagent(gateway.endpoint, key)
                    verify_windows(helper, args.shell, root, env, gateway.endpoint, key, out, report)
                    report['status'] = 'PASS'
                finally:
                    if gateway.child is not None:
                        gateway.stop()
    except Exception as failure:
        report['failure'] = str(failure)
    finally:
        write_json(out / 'report.json', report)
    print(f'{report["status"]} {scenario}/{backend}: {out / "report.json"}', flush=True)
    if 'failure' in report:
        print(report['failure'], file=sys.stderr, flush=True)
    return report['status'] == 'PASS'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', type=Path, required=True, help='path to aleph-server')
    parser.add_argument('--shell', type=Path, required=True, help='path to aleph-nsh-shell built with tsx-panel')
    parser.add_argument('--out', type=Path, required=True, help='new directory for evidence')
    parser.add_argument('--backend', choices=BACKENDS, help='run one backend (default: both)')
    parser.add_argument('--scenario', choices=SCENARIOS, help='run one scenario (default: all)')
    parser.add_argument('--subagents-provider', type=Path,
                        help='companion executable (default: next to aleph-server)')
    args = parser.parse_args()
    if sys.platform != 'darwin':
        parser.error('requires a logged-in macOS desktop')
    for name in ('server', 'shell'):
        path = getattr(args, name).resolve()
        if not path.is_file() or not os.access(path, os.X_OK):
            parser.error(f'--{name} is not an executable: {path}')
        setattr(args, name, path)
    if args.scenario in (None, 'subagents-rename'):
        companion = args.subagents_provider or args.server.with_name('aleph-subagents-provider')
        args.subagents_provider = companion.resolve()
        if not companion.is_file() or not os.access(companion, os.X_OK):
            parser.error(f'--subagents-provider is not an executable: {companion}')
    args.out = args.out.resolve()
    args.out.mkdir(parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory(prefix='aleph-restart-ax-') as tools_dir:
        helper = Path(tools_dir) / 'session-restart-ax'
        subprocess.run(['swiftc', Path(__file__).with_name('session_restart_ax.swift'), '-o', helper],
                       check=True, timeout=60)
        native(helper, 'check')
        backends = (args.backend,) if args.backend else BACKENDS
        scenarios = (args.scenario,) if args.scenario else SCENARIOS
        results = [run_case(args, helper, scenario, backend)
                   for scenario in scenarios for backend in backends]
    return 0 if all(results) else 1


if __name__ == '__main__':
    sys.exit(main())
