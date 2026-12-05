"""Measure packaged Windows Panel with the reproducible two-Agent session fixture."""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

from pywinauto import Desktop, timings
from pywinauto.controls.hwndwrapper import HwndWrapper
from comtypes import COMError

spec = importlib.util.spec_from_file_location('settings_fixture', Path(__file__).with_name('windows-settings.py'))
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)
qa = fixture.s2

TIMEOUT = 15
ACTIONS = {'Button', 'ListItem', 'TabItem', 'RadioButton'}


def wait(find, label, timeout=TIMEOUT):
    def available():
        try:
            return find()
        except (COMError, KeyError):
            # UI Automation may enumerate a control while the route is disposing it.
            return None

    return fixture.until(available, label, timeout)


def emit(record):
    print(json.dumps(record, ensure_ascii=True), flush=True)


def measure(operation, sample, warmup, action):
    start = time.perf_counter_ns()
    try:
        result = action()
        emit(dict(operation=operation, sample=sample, warmup=warmup,
                  milliseconds=(time.perf_counter_ns() - start) / 1e6, result=result))
        return True
    except Exception as error:
        emit(dict(operation=operation, sample=sample, warmup=warmup,
                  milliseconds=(time.perf_counter_ns() - start) / 1e6, error=str(error)))
        return False


def configure(root, aleph):
    profile = root / 'home'
    roaming = profile / 'AppData/Roaming'
    local = profile / 'AppData/Local'
    for path in (roaming, local):
        path.mkdir(parents=True, exist_ok=True)
    return {**os.environ, 'HOME': str(profile), 'USERPROFILE': str(profile), 'APPDATA': str(roaming),
            'LOCALAPPDATA': str(local), 'ALEPH_HOME': str(aleph), 'NO_PROXY': '127.0.0.1,localhost',
            'ALEPH_SHELL_PANEL': 'tsx', 'ALEPH_SHELL_HOTKEY': 'disabled'}


def run(args, count):
    with tempfile.TemporaryDirectory(prefix='profile-', dir=args.out) as path:
        root = Path(path)
        aleph = root / 'aleph'
        aleph.mkdir()
        warm = root / 'warm'
        warm_env = configure(warm, aleph)
        pairing_store = Path(warm_env['APPDATA']) / 'com.aleph.panel' / 'storage.json'

        def persisted_pairing():
            try:
                saved = json.loads(pairing_store.read_text(encoding='utf-8'))
                token = saved.get('aleph_device_token')
                return isinstance(token, str) and bool(token)
            except (OSError, ValueError):
                return False

        port = qa.fixture_port()
        qa.write_config(aleph, port, None, tls_enabled=False)
        with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
            config.write('\n[general]\nlanguage = "en"\n')
            for bucket in ('auth', 'rpc_default', 'rpc_heavy', 'rpc_write'):
                config.write(f'\n[gateway.rate_limit.{bucket}]\nmax_requests = 2000\n')
        digest = qa.seed_panel_filter_sessions(aleph, count)
        desktop = Desktop(backend='uia')
        timings.Timings.fast()
        with (args.out / f'{count}-gateway.log').open('w', encoding='utf-8') as gateway_log, \
             (args.out / f'{count}-desktop.log').open('w', encoding='utf-8') as desktop_log:
            core_args = [str(args.server), '--bind', '127.0.0.1', '--port', str(port), '--bundled-content-only', 'start']

            def launch(env):
                argv = [str(args.shell), '--connect', f'http://127.0.0.1:{port}']
                return subprocess.Popen(argv, env=env, cwd=root, stdout=desktop_log, stderr=subprocess.STDOUT)

            def window_for(child):
                return wait(lambda: next((window for window in desktop.windows(process=child.pid)
                                          if window.window_text() == 'Aleph'), None), 'Aleph window')

            def search(window, names, types=None):
                if isinstance(names, str):
                    names = (names,)
                return next((node for node in window.descendants()
                             if node.element_info.name in names and
                             (types is None or node.element_info.control_type in types)), None)

            def control(window, name, types=None):
                return wait(lambda: search(window, name, types), name)

            def press(window, name):
                def enabled():
                    target = search(window, name, ACTIONS)
                    return target if target and target.is_enabled() else None

                wait(enabled, name).iface_invoke.Invoke()

            def nav(window, label):
                localized = {'Overview': '概览', 'Sessions': '会话', 'Chat': '对话'}[label]
                direct = wait(lambda: search(window, (f'Open {label}', f'打开{localized}'), ACTIONS)
                              or search(window, ('Chat tools and pages', '聊天工具与页面'), ACTIONS),
                              f'navigation to {label}')
                if direct.element_info.name in (f'Open {label}', f'打开{localized}'):
                    direct.iface_invoke.Invoke()
                else:
                    press(window, ('Chat tools and pages', '聊天工具与页面'))
                    press(window, (f'More: {label}', f'更多：{localized}'))

            filter_labels = ('Search conversations', '搜索对话')
            composer_labels = ('Message', '消息')

            def visible_rows(window):
                return [node.element_info.name for node in window.descendants()
                        if node.element_info.name.startswith('Open chat ') and node.is_visible()]

            def conversations(window):
                control(window, filter_labels, {'Edit'})

                def loaded():
                    count = len(visible_rows(window))
                    return count if count >= 3 else None

                return wait(loaded, 'three visible conversation results')

            def personal_conversations(window):
                control(window, filter_labels, {'Edit'})

                def personal_ready():
                    switch = search(window, ('Conversations', '会话'), {'Button'})
                    if switch is not None and switch.is_enabled():
                        switch.iface_invoke.Invoke()
                        return None
                    return len(visible_rows(window)) >= 3

                return wait(personal_ready, 'three visible personal conversations')

            def connected(window):
                return wait(lambda: search(window, 'Connected') or search(window, '正常'), 'connected Panel')

            core = subprocess.Popen(core_args, env=warm_env, cwd=root, stdout=gateway_log, stderr=subprocess.STDOUT)
            try:
                wait(lambda: core.poll() is not None or fixture.port_is_open(port), 'Core listener', timeout=90)
                if core.poll() is not None:
                    raise RuntimeError(f'Core exited with {core.returncode}')
                ticket = qa.pairing_ticket(args.server, root, warm_env)
                child = launch(warm_env)
                try:
                    window = window_for(child)
                    control(window, 'Authorize this device')
                    field = wait(lambda: next((item for item in window.descendants(control_type='Edit')
                                               if item.element_info.element.CurrentIsPassword), None),
                                 'masked native pairing input')
                    field.iface_value.SetValue(ticket)
                    press(window, 'Authorize')
                    connected(window)
                    if not args.warm_only:
                        wait(persisted_pairing, 'persisted Panel credential')
                    HwndWrapper(window.handle).move_window(x=40, y=40, width=1100, height=760, repaint=True)
                    emit(dict(host='Windows Desktop', count=count, fixture=digest, timeout=TIMEOUT,
                              shell=qa.sha256(args.shell), server=qa.sha256(args.server), viewport=[1100, 760],
                              transport='paired loopback HTTP'))
                    if not args.cold_only:
                        nav(window, 'Sessions')
                        personal_conversations(window)
                        successful_tabs = successful_filters = 0
                        for sample in range(1, args.warmups + args.samples + 11):
                            warmed = sample <= args.warmups
                            nav(window, 'Overview')
                            control(window, 'Gateway: healthy')

                            def open_chat():
                                nav(window, 'Chat')
                                return bool(control(window, composer_labels, {'Edit'}))

                            if warmed or successful_tabs < args.samples:
                                tab_ok = measure('tab-to-chat', sample, warmed, open_chat)
                                successful_tabs += tab_ok and not warmed
                            nav(window, 'Sessions')
                            personal_conversations(window)
                            edit = control(window, filter_labels, {'Edit'})
                            edit.iface_value.SetValue('Panel')
                            conversations(window)

                            def filter_conversations():
                                edit.iface_value.SetValue('校准')

                                def filtered():
                                    rows = visible_rows(window)
                                    return {'visible': len(rows)} if rows and all(row == 'Open chat 校准中文' for row in rows) else None

                                return wait(filtered, 'Chinese conversation matches')

                            if warmed or successful_filters < args.samples:
                                filter_ok = measure('input-to-results', sample, warmed, filter_conversations)
                                successful_filters += filter_ok and not warmed
                            if successful_tabs >= args.samples and successful_filters >= args.samples:
                                break
                        if min(successful_tabs, successful_filters) < args.samples:
                            raise RuntimeError(f'Collected {successful_tabs} tab and {successful_filters} filter samples')
                    nav(window, 'Overview')
                    control(window, 'Gateway: healthy')
                except Exception:
                    if 'window' in locals():
                        try:
                            nodes = [(node.element_info.control_type, node.element_info.name) for node in window.descendants()]
                            (args.out / f'{count}-last-tree.json').write_text(json.dumps(nodes, ensure_ascii=True), encoding='utf-8')
                        except (COMError, KeyError):
                            pass
                    raise
                finally:
                    fixture.stop(child)
                if args.warm_only:
                    return
                base = root / 'initial-home'
                shutil.copytree(warm / 'home', base)
                successful_starts = 0
                for sample in range(1, args.samples + 11):
                    shutil.rmtree(warm / 'home')
                    shutil.copytree(base, warm / 'home')
                    if not persisted_pairing():
                        raise RuntimeError('Restored profile has no saved Panel credential')
                    started = None

                    def cold_start():
                        nonlocal started
                        started = launch(warm_env)
                        window = window_for(started)
                        try:
                            control(window, 'Gateway: healthy')
                            control(window, ('Open Chat', '打开对话'), ACTIONS)
                        except TimeoutError:
                            labels = ('Authorize this device', 'Connected', '正常', 'Enter a Gateway token to connect')
                            states = wait(lambda: {
                                label: search(window, label) is not None for label in labels
                            }, 'startup diagnostic')
                            emit(dict(operation='new-process-diagnostic', sample=sample, visible=states))
                            raise

                    try:
                        successful_starts += measure('new-process-to-panel', sample, False, cold_start)
                    finally:
                        if started is not None:
                            fixture.stop(started)
                    if successful_starts == args.samples:
                        break
                if successful_starts < args.samples:
                    raise RuntimeError(f'Collected {successful_starts} startup samples')
            finally:
                fixture.stop(core)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--shell', type=Path, required=True)
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--count', type=int, choices=(100, 1000), action='append')
    parser.add_argument('--samples', type=int, default=30)
    parser.add_argument('--warmups', type=int, default=5)
    paths = parser.add_mutually_exclusive_group()
    paths.add_argument('--warm-only', action='store_true')
    paths.add_argument('--cold-only', action='store_true')
    args = parser.parse_args()
    args.shell = args.shell.resolve(strict=True)
    args.server = args.server.resolve(strict=True)
    args.out = args.out.resolve()
    args.out.mkdir(parents=True, exist_ok=True)
    for count in args.count or (100, 1000):
        run(args, count)


if __name__ == '__main__':
    main()
