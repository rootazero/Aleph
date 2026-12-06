#!/usr/bin/env python3
"""Drive Plugins through the native NSH Shell and a disposable Desktop Gateway."""

import argparse
from contextlib import contextmanager
import importlib.util
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import threading
import time

from plugin_settings import allow_repeated_trials, prepare
from run import Desktop, Gateway, fixture_port, require, sha256, write_config
from session_restart import desktop_rpc

PREFS = Path(__file__).resolve().parents[1] / 'nsh_prefs' / 'run.py'
spec = importlib.util.spec_from_file_location('prefs_harness', PREFS)
prefs = importlib.util.module_from_spec(spec)
spec.loader.exec_module(prefs)

NAME = 'qa-panel-plugin'
CATALOG = 'qa-panel-market'
OTHER = 'qa-panel-second'
CONFIRM = 'Confirm plugin change'


@contextmanager
def observe_ipc(path, target, methods, replies_seen, *,
                prefixes=('plugin.', 'plugins.', 'capabilities.settings.'), calls=None):
    """Forward unchanged Desktop frames and observe selected Panel RPCs."""
    listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    listener.bind(str(path))
    listener.listen()
    listener.settimeout(0.2)
    stopped = threading.Event()

    def forward(client):
        with client, socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as core:
            core.connect(str(target))
            pending = {}

            def replies():
                try:
                    with core.makefile('rb') as stream:
                        while header := stream.read(4):
                            payload = stream.read(int.from_bytes(header, 'big'))
                            response = json.loads(payload)
                            if 'id' in response:
                                observed = pending.pop(response['id'], None)
                                if observed is not None:
                                    observed['reply'] = response
                                    observed['reply_time'] = time.perf_counter()
                                    replies_seen.append(observed['method'])
                            client.sendall(header + payload)
                except OSError:
                    pass

            receiver = threading.Thread(target=replies, daemon=True)
            receiver.start()
            try:
                with client.makefile('rb') as stream:
                    while header := stream.read(4):
                        payload = stream.read(int.from_bytes(header, 'big'))
                        request = json.loads(payload)
                        method = request.get('method', '')
                        if method.startswith(prefixes):
                            methods.append(method)
                            observed = {'method': method, 'params': request.get('params'),
                                        'sent_time': time.perf_counter()}
                            if calls is not None:
                                calls.append(observed)
                            if 'id' in request:
                                pending[request['id']] = observed
                        core.sendall(header + payload)
            except OSError:
                pass
            finally:
                core.shutdown(socket.SHUT_RDWR)
                receiver.join(2)

    def accept():
        while not stopped.is_set():
            try:
                client, _ = listener.accept()
            except TimeoutError:
                continue
            threading.Thread(target=forward, args=(client,), daemon=True).start()

    thread = threading.Thread(target=accept, daemon=True)
    thread.start()
    try:
        yield
    finally:
        stopped.set()
        thread.join(2)
        listener.close()


def exercise(args, desktop, pid, gateway, market, second, methods, replies_seen):
    def ax(operation, *parameters):
        result = subprocess.run([str(args.ax), operation, str(pid), *parameters], check=True,
                                capture_output=True, text=True, timeout=10)
        return result.stdout

    def tree():
        return json.loads(ax('list'))

    def await_rows(predicate, description):
        deadline = time.monotonic() + 12
        while time.monotonic() < deadline:
            rows = tree()
            if predicate(rows):
                return rows
            time.sleep(0.035)
        raise AssertionError(f'{description}: {rows}')

    def wait(*labels, visible=True, focused=False):
        return await_rows(lambda rows: any(
            set(labels).intersection(row['labels']) and (not focused or row.get('focused')) for row in rows
        ) == visible, labels)

    def press(*labels):
        rows = wait(*labels)
        available = {label for row in rows for label in row['labels']}
        ax('press', next(label for label in labels if label in available))

    def route(english, chinese):
        press(f'Settings page: {english}', f'设置页：{chinese}')

    def snap(name):
        (desktop.out / f'ax-{name}.json').write_text(json.dumps(tree(), ensure_ascii=False, indent=2))
        prefs.capture(desktop, pid, name)

    def installed(identity):
        with desktop_rpc(gateway.endpoint) as call:
            return next((row for row in call('plugins.list', {})['plugins']
                         if row.get('selector') == f'g:{identity}'), None)

    baseline = args.mode == 'baseline'
    if not baseline and args.mode == 'verify':
        wait('Chat tools and pages', '聊天工具与页面')
    prefs.system_events(pid, f'key code {prefs.KEY_COMMA} using command down')
    route('General', '常规')
    press('English', '英语')
    wait('System language')
    route('Plugins', '插件')
    wait(f'Sync marketplace {CATALOG}')

    def open_catalog():
        if not baseline:
            press('Install Plugin')
            wait('Plugin install source')

    def remove(identity):
        press('Remove' if baseline else f'Remove plugin {identity}')
        press(CONFIRM)
        wait(f'Update plugin {identity}', visible=False)
        require(installed(identity) is None, f'{identity} still installed')

    if args.mode != 'verify':
        timings = {name: [] for name in ('route', 'browse', 'install')}

        def sample(trial, name, trigger, ready):
            offset = len(methods)
            start = time.perf_counter()
            trigger()
            wait(ready)
            if trial >= 5:
                timings[name].append({'ms': (time.perf_counter() - start) * 1000, 'rpc': methods[offset:]})

        for trial in range(35):
            route('General', '常规')
            wait('System language')
            sample(trial, 'route', lambda: ax('press', 'Settings page: Plugins'), f'Sync marketplace {CATALOG}')
            open_catalog()
            if not baseline:
                wait(f'Install plugin {NAME} from {CATALOG}')
            ax('replace-text', 'Search marketplace plugins', NAME)

            def search():
                offset = len(replies_seen)
                ax('press', 'Search marketplaces')
                deadline = time.monotonic() + 5
                while 'plugin.marketplace.browse' not in replies_seen[offset:]:
                    require(time.monotonic() < deadline, 'Core did not answer the search')
                    time.sleep(0.01)

            sample(trial, 'browse', search, f'Install plugin {NAME} from {CATALOG}')
            press(f'Install plugin {NAME} from {CATALOG}')
            wait(CONFIRM)
            sample(trial, 'install', lambda: ax('press', CONFIRM), f'Update plugin {NAME}')
            require(installed(NAME)['version'] == '1.0.0', 'unexpected installed version')
            remove(NAME)
        return {'mode': args.mode, 'warmups': 5, 'query': NAME, 'offers': 2, 'timings': timings}

    route('Appearance', '外观')
    press('Mode light')
    route('Plugins', '插件')
    snap('plugins-light-en')
    open_catalog()
    wait('Plugin install source', focused=True)
    snap('plugins-catalog-en')
    prefs.system_events(pid, f'key code {prefs.KEY_ESCAPE}')
    wait('Plugin install source', visible=False)
    wait('Install Plugin', focused=True)
    def submit_source(value):
        open_catalog()
        wait('Plugin install source', focused=True)
        ax('replace-text', 'Plugin install source', value)
        wait(value, focused=True)
        prefs.system_events(pid, f'key code {prefs.KEY_RETURN}')
        press(CONFIRM)

    submit_source('qa-panel-missing')
    wait('Confirm plugin change', visible=False)
    await_rows(lambda rows: any('qa-panel-missing' in str(row) for row in rows), 'retained source')
    press('Cancel')
    wait('Plugin install source', visible=False)
    with desktop_rpc(gateway.endpoint) as call:
        require(call('plugin.marketplace.remove', {'name': OTHER})['ok'], 'could not isolate source install')
    submit_source(NAME)
    wait(f'Update plugin {NAME}')
    require(installed(NAME)['version'] == '1.0.0', 'source install failed')
    remove(NAME)
    with desktop_rpc(gateway.endpoint) as call:
        require(call('plugin.marketplace.add', {'source': str(second)})['ok'], 'registration failed')
        require(call('plugin.marketplace.update', {'name': OTHER})['ok'], 'sync failed')
    open_catalog()
    press(f'Install plugin {NAME} from {CATALOG}')
    press(CONFIRM)
    wait(f'Update plugin {NAME}')
    with desktop_rpc(gateway.endpoint) as call:
        activation = next(row for row in call('capabilities.settings.list', {})['items']
                          if row['id'] == f'plugin:g:{NAME}')
    for enabled in (not activation['configured_enabled'], activation['configured_enabled']):
        press(activation['label'])
        deadline = time.monotonic() + 8
        while installed(NAME)['enabled'] != enabled:
            require(time.monotonic() < deadline, 'activation did not reach Core')
            time.sleep(0.08)
    manifest = market / 'plugin' / 'aleph.plugin.toml'
    manifest.write_text(manifest.read_text().replace('1.0.0', '2.0.0'))
    index = market / '.claude-plugin' / 'marketplace.json'
    index.write_text(index.read_text().replace('1.0.0', '2.0.0'))
    press(f'Sync marketplace {CATALOG}')
    wait('Marketplace synced.')
    press(f'Update plugin {NAME}')
    wait(CONFIRM)
    before = len(methods)
    prefs.system_events(pid, f'key code {prefs.KEY_ESCAPE}')
    wait(CONFIRM, visible=False)
    require('plugin.update' not in methods[before:], 'cancelled update reached Core')
    press(f'Update plugin {NAME}')
    press(CONFIRM)
    wait('Plugin updated.')
    require(installed(NAME)['version'] == '2.0.0', 'upgrade did not reach Core')
    snap('plugins-installed-en')
    remove(NAME)
    open_catalog()
    press(f'Install plugin {NAME} from {OTHER}')
    press(CONFIRM)
    wait('Update plugin qa-panel-other')
    require(installed('qa-panel-other') is not None, 'wrong offer selector')
    route('Appearance', '外观')
    press('Mode dark')
    route('General', '常规')
    press('Chinese')
    wait('系统语言')
    route('Plugins', '插件')
    wait('安装插件')
    snap('plugins-dark-zh')
    width = float(ax('size', '590', '700').split()[0])
    snap('plugins-narrow-zh')
    return {'source': f'g:{NAME}', 'upgraded': '2.0.0', 'activated': True, 'removed': True,
            'offer': 'g:qa-panel-other', 'focus_return': True, 'narrow_width': width}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('server', 'shell', 'web', 'winlist', 'ax', 'out'):
        parser.add_argument(f'--{name}', required=True, type=lambda value: Path(value).resolve())
    parser.add_argument('--mode', choices=('verify', 'baseline', 'candidate'), default='verify')
    args = parser.parse_args()
    args.out.mkdir(mode=0o700, parents=True, exist_ok=False)
    report = {'mode': args.mode, 'server_sha256': sha256(args.server), 'shell_sha256': sha256(args.shell)}
    try:
        with tempfile.TemporaryDirectory(prefix='aleph-pqa-', dir='/tmp') as temporary:
            root = Path(temporary)
            home, aleph = root / 'home', root / 'aleph'
            home.mkdir(mode=0o700)
            aleph.mkdir(mode=0o700)
            env = {'PATH': os.environ['PATH'], 'HOME': str(home), 'ALEPH_HOME': str(aleph),
                   'RUST_LOG': 'info', 'NO_PROXY': 'localhost,127.0.0.1'}
            port = fixture_port()
            write_config(aleph, port, args.web)
            allow_repeated_trials(aleph)
            market, second = prepare(root)
            with (args.out / 'gateway.log').open('w') as log:
                gateway = Gateway(args.server, root, env, port, log)
                try:
                    gateway.start('core.sock')
                    with desktop_rpc(gateway.endpoint) as call:
                        for folder in (market, second):
                            require(call('plugin.marketplace.add', {'source': str(folder)})['ok'], 'registration failed')
                            require(call('plugin.marketplace.update', {'name': folder.name})['ok'], 'sync failed')
                    desktop = Desktop(args.shell, args.winlist, root, env, args.out)
                    methods, replies_seen = [], []
                    inspect = root / 'inspect.sock'
                    with observe_ipc(inspect, gateway.endpoint, methods, replies_seen):
                        report['window'] = desktop.run(args.mode, {
                            'ALEPH_SHELL_PANEL': 'tsx', 'ALEPH_SHELL_HOTKEY': 'disabled',
                            'ALEPH_SHELL_PANEL_IPC': str(inspect),
                        }, 0, lambda pid: report.update(result=exercise(
                            args, desktop, pid, gateway, market, second, methods, replies_seen)))
                    report['methods'] = methods
                finally:
                    if gateway.child is not None:
                        report['gateway_exit'] = gateway.stop()
    finally:
        (args.out / 'desktop.json').write_text(json.dumps(report, ensure_ascii=False, indent=2) + '\n')


if __name__ == '__main__':
    main()
