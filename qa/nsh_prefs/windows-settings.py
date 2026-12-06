"""Replay the Settings restoration in the Windows NSH shell and packaged Web Panel."""

import argparse
import importlib.util
import json
import os
from pathlib import Path
import socket
import sqlite3
import subprocess
import sys
import time


HERE = Path(__file__).resolve().parent


def load_fixture(name, source):
    spec = importlib.util.spec_from_file_location(name, source)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


s2 = load_fixture('s2', HERE.parent / 'nsh_s2_shell' / 'run.py')
fixture_provider = load_fixture('fixture_provider', HERE.parent / 'nsh_s3_chat' / 'fixture_provider.py')

ROUTES = {
    'General': ('English', '常规', '英语'),
    'Appearance': ('Mode dark', '外观', '模式 dark'),
    'Behavior': ('Configure reply delivery', '行为', '设置回复方式'),
    'Shortcuts': ('Shortcut for Focus filter', '快捷键', '聚焦过滤框 的快捷键'),
}


def until(action, description, timeout=20):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = action()
        if result:
            return result
        time.sleep(0.05)
    raise TimeoutError(description)


def stop(child):
    if child.poll() is None:
        child.terminate()
        try:
            child.wait(8)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait(5)


def port_is_open(port):
    try:
        with socket.create_connection(('127.0.0.1', port), timeout=0.25):
            return True
    except OSError:
        return False


def pair_desktop(window, ticket, wait, click, find):
    from pywinauto import keyboard

    window.set_focus()
    wait('Authorize this device')
    edit = until(lambda: next((field for field in window.descendants(control_type='Edit')
                              if field.element_info.element.CurrentIsPassword), None), 'masked native pairing input')
    edit.click_input()
    keyboard.send_keys(ticket)
    click('Authorize')
    until(lambda: find('Connected') or find('正常'), 'paired Desktop chat')


def desktop_replay(child, out, baseline, ticket, restart, mcp_settings=False):
    from pywinauto import Desktop, keyboard
    from pywinauto.uia_defines import NoPatternInterfaceError
    import pywinauto.timings

    pywinauto.timings.Timings.fast()
    desktop = Desktop(backend='uia')

    def find_window():
        windows = desktop.windows(process=child.pid)
        return next((window for window in windows if window.window_text() == 'Aleph'), None)

    window = until(find_window, 'native Aleph window', timeout=45)
    window.set_focus()

    def find(name, actionable=False, enabled=False):
        for node in window.descendants():
            if node.element_info.name != name:
                continue
            if actionable and node.element_info.control_type not in {'Button', 'ListItem', 'TabItem', 'RadioButton'}:
                continue
            if enabled and not node.is_enabled():
                continue
            return node
        return None

    def wait(name, *, actionable=False, enabled=False):
        try:
            return until(lambda: find(name, actionable, enabled), f'UI Automation control {name!r}')
        except TimeoutError:
            tree = [(node.element_info.control_type, node.element_info.name) for node in window.descendants()]
            (out / 'desktop-last-tree.json').write_text(json.dumps(tree, ensure_ascii=False), encoding='utf-8')
            image = window.capture_as_image()
            if image is not None:
                image.save(out / 'desktop-last.png')
            raise

    def activate(control):
        if mcp_settings:
            try:
                control.invoke()
                return
            except NoPatternInterfaceError:
                pass
        control.click_input()

    def click(name):
        activate(wait(name, actionable=True, enabled=True))

    def enter_mcp_value(label, value):
        fields = until(lambda: [node for node in window.descendants(control_type='Edit')
                                if node.element_info.name == label and node.is_enabled()],
                       f'MCP editor field {label!r}')
        for field in fields:
            try:
                field.iface_value.SetValue(value)
            except NoPatternInterfaceError:
                continue
            until(lambda: field.get_value() == value, f'MCP editor value {label!r}')
            return
        fields[0].click_input()
        keyboard.send_keys('^a', vk_packet=False)
        keyboard.send_keys(value, with_spaces=True, pause=0.10, vk_packet=False)

    def replay_mcp():
        server_id = 'windows-fixture'
        definitions = out / 'profile' / 'aleph' / 'mcp_config.json'

        def saved_servers():
            return json.loads(definitions.read_text(encoding='utf-8'))['servers']

        click('Settings page: MCP')
        wait('No MCP servers.')
        click('New MCP server')
        wait('Create MCP server')
        enter_mcp_value('Server name', server_id)
        enter_mcp_value('Command', 'fixture')
        discovery = until(lambda: next((node for node in window.descendants(control_type='CheckBox')
                                        if node.element_info.name == 'Discover automatically'), None),
                          'automatic discovery checkbox')
        discovery.toggle()
        until(lambda: discovery.get_toggle_state() == 0, 'automatic discovery disabled')
        click('Save MCP server')
        wait('On-demand discovery')
        wait(server_id)
        wait('fixture')
        created = saved_servers()[server_id]
        assert created['command'] == 'fixture' and not created['auto_start'], created
        window.capture_as_image().save(out / 'desktop-mcp-en.png')
        click(f'Open MCP server {server_id}')
        wait(f'Edit {server_id}')
        window.capture_as_image().save(out / 'desktop-mcp-editor.png')
        window.set_focus()
        close_button = wait('Close editor', actionable=True, enabled=True)
        close_button.set_focus()
        until(close_button.has_keyboard_focus, 'native MCP dialog focus')
        keyboard.send_keys('{ESC}', vk_packet=False)
        until(lambda: find(f'Edit {server_id}') is None, 'Escape closes the MCP editor')
        click(f'Open MCP server {server_id}')
        enter_mcp_value('Arguments', '--native-round-trip')
        click('Save MCP server')
        wait('fixture --native-round-trip')
        assert saved_servers()[server_id]['args'] == ['--native-round-trip']
        click(f'Remove MCP server {server_id}')
        wait(f'Remove {server_id}?')
        click('Cancel removal')
        wait(f'Open MCP server {server_id}', actionable=True, enabled=True)
        assert server_id in saved_servers()
        click(f'Remove MCP server {server_id}')
        click('Confirm removal')
        wait('No MCP servers.')
        assert server_id not in saved_servers()
        click('Settings page: General')
        click('Chinese')
        click('设置页：MCP')
        wait('暂无 MCP 服务。')
        window.capture_as_image().save(out / 'desktop-mcp-zh.png')
        wide = window.rectangle()
        return {'window_px': [wide.width(), wide.height()], 'effects': [
            'paired native MCP route', 'create, read and update a definition', 'Escape closes editor',
            'cancel and confirm removal', 'Chinese route and empty state',
        ]}

    def check_filter_shortcut():
        field = wait('Search settings')
        keyboard.send_keys('^+j', vk_packet=False)
        until(field.has_keyboard_focus, 'shortcut focuses the Settings filter', timeout=5)

    routes = ROUTES if not baseline else {**ROUTES, 'Shortcuts': ('Shortcut for Command palette', '快捷键', '命令面板 的快捷键')}

    pair_desktop(window, ticket, wait, click, find)
    click('Settings' if find('Settings', actionable=True) else '外观与设置')
    general = until(lambda: find('Settings page: General', actionable=True)
                    or find('设置页：常规', actionable=True), 'open Settings navigation')
    activate(general)
    wait('Settings page: General', actionable=True)
    wait('English')
    print('Paired Desktop and opened Settings', flush=True)
    if mcp_settings:
        return replay_mcp()
    wide = window.rectangle()
    timings = {page: [] for page in routes}
    for _ in range(7):
        for page, (probe, _, _) in routes.items():
            click('Settings page: Overview')
            button = wait(f'Settings page: {page}', actionable=True, enabled=True)
            start = time.perf_counter_ns()
            button.click_input()
            wait(probe)
            timings[page].append((time.perf_counter_ns() - start) / 1e6)

    (out / 'desktop-timings.json').write_text(json.dumps(timings, indent=2), encoding='utf-8')
    print('Measured seven paired visits to each Desktop page', flush=True)
    for page, (probe, _, _) in routes.items():
        click(f'Settings page: {page}')
        wait(probe)
        window.capture_as_image().save(out / f'desktop-en-wide-{page.lower()}.png')
    receipts = []
    if not baseline:
        click('Record shortcut for Focus filter')
        wait('Press the keys to record')
        capture = wait('Shortcut recording for Focus filter')
        until(capture.has_keyboard_focus, 'automatic focus on the native shortcut recorder', timeout=5)
        keyboard.send_keys('^+j', vk_packet=False)
        wait('Save shortcut for Focus filter', enabled=True)
        click('Save shortcut for Focus filter')
        check_filter_shortcut()
        click('Reset shortcut for Focus filter')
        receipts.append('record, invoke and reset the native Panel command')
        click('Settings page: Appearance')
        click('Mode dark')
        click('Accent ocean')
        wait('Reset appearance')
        window.capture_as_image().save(out / 'desktop-en-dark-appearance.png')
        click('Mode glass')
        window.capture_as_image().save(out / 'desktop-en-glass-appearance.png')
        click('Mode light')
        window.capture_as_image().save(out / 'desktop-en-light-appearance.png')
        click('Reset appearance')
        receipts.append('apply native theme and accent and reset the six axes')
        click('Settings page: Behavior')
        click('Configure reply delivery')
        click('Complete reply')
        wait('Current mode: Complete reply')
        click('Progressive')
        wait('Current mode: Progressive')
        wait('100 characters/s')
        receipts.append('Core reply delivery read-back and device speed control in the native shell')
        click('Settings page: General')
        click('Chinese')
        wait('设置页：常规')
        window.capture_as_image().save(out / 'desktop-zh-wide-general.png')
        click('聊天工具与页面')
        wait('更多：设置')
        window.capture_as_image().save(out / 'desktop-zh-wide-more.png')
        keyboard.send_keys('{ESC}', vk_packet=False)
        until(lambda: find('更多：设置') is None, 'native menu closes on Escape')
        click('英语')
        wait('Settings page: General')
        click('Chat tools and pages')
        click('More: Settings')
        wait('Settings page: General')
        receipts.append('native anchored menu opens in both languages, dismisses and preserves the Settings route')
        click('Reload configuration')
        reload = until(lambda: find('Configuration reloaded')
                       or find('Subsystems that failed to reload policies.terminal'),
                       'native Gateway reload result')
        receipts.append(f'Gateway language read-back and reload result: {reload.element_info.name}')
        click('Settings page: Shortcuts')
        click('Record shortcut for Focus filter')
        capture = wait('Shortcut recording for Focus filter')
        until(capture.has_keyboard_focus, 'automatic focus before restart', timeout=5)
        keyboard.send_keys('^+j', vk_packet=False)
        click('Save shortcut for Focus filter')
        check_filter_shortcut()
        child = restart()
        window = until(find_window, 'native Aleph window after restart', timeout=45)
        window.set_focus()
        wait('Connected')
        if not find('Search settings'):
            click('Settings')
        check_filter_shortcut()
        receipts.append('restore the paired connection and dispatch the saved shortcut after a native restart')
    return {'window_px': [wide.width(), wide.height()], 'timings_ms': timings, 'effects': receipts}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--shell', type=Path)
    parser.add_argument('--web', type=Path)
    parser.add_argument('--node-modules', type=Path)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--baseline', action='store_true')
    parser.add_argument('--session-count', type=int, choices=(100, 1000))
    parser.add_argument('--web-benchmark', action='store_true', help='measure one paired Web workload')
    parser.add_argument('--mcp-settings', action='store_true', help='replay MCP settings in the paired Windows shell')
    args = parser.parse_args()
    if args.web_benchmark and (not args.web or not args.session_count):
        parser.error('--web-benchmark needs --web and --session-count')
    if args.mcp_settings and (not args.shell or args.baseline):
        parser.error('--mcp-settings requires the restored Windows shell')
    if bool(args.shell) == bool(args.web):
        parser.error('provide one product surface per isolated profile')
    if args.web and not args.node_modules:
        parser.error('--web needs --node-modules containing Playwright')
    for item in ('server', 'shell', 'web', 'node_modules'):
        value = getattr(args, item)
        if value:
            setattr(args, item, value.resolve(strict=True))
    out = args.out.resolve()
    out.mkdir(parents=True)
    root = out / 'profile'
    home = root / 'home'
    aleph = root / 'aleph'
    roaming = home / 'AppData' / 'Roaming'
    local = home / 'AppData' / 'Local'
    for directory in (aleph, roaming, local):
        directory.mkdir(parents=True)
    port = s2.fixture_port()
    env = {**os.environ, 'HOME': str(home), 'USERPROFILE': str(home), 'APPDATA': str(roaming),
           'LOCALAPPDATA': str(local), 'ALEPH_HOME': str(aleph), 'NO_PROXY': '127.0.0.1,localhost'}
    replay_memory_export = bool(args.web and not args.web_benchmark and not args.baseline)
    s2.write_config(aleph, port, args.web, memory_enabled=replay_memory_export, tls_enabled=bool(args.web))
    with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
        config.write('\n[general]\nlanguage = "en"\n')
        if args.web:
            # The browser route replay shares one origin bucket across all samples.
            for scope in ('auth', 'rpc_default', 'rpc_heavy', 'rpc_write'):
                config.write(f'\n[gateway.rate_limit.{scope}]\nmax_requests = 2000\n')
    report = {'baseline': args.baseline, 'platform': sys.platform, 'server_sha256': s2.sha256(args.server)}
    provider = None
    session_count = args.session_count or (100 if args.web and not args.baseline else None)
    if session_count is not None:
        report['session_fixture_sha256'] = s2.seed_panel_filter_sessions(aleph, session_count)
    if args.web and not args.web_benchmark:
        provider = fixture_provider.install(aleph, root / 'desktop-ready', root / 'desktop-release',
                                            root / 'web-release', out / 'provider.log')
    core_argv = [str(args.server), '--bind', '127.0.0.1', '--port', str(port), '--bundled-content-only', 'start']
    try:
        with (out / 'gateway.log').open('w', encoding='utf-8') as log:
            core = subprocess.Popen(core_argv, env=env, cwd=root, stdout=log, stderr=subprocess.STDOUT)
            try:
                until(lambda: core.poll() is not None or port_is_open(port), 'Gateway HTTPS listener', timeout=90)
                if core.poll() is not None:
                    raise RuntimeError(f'Gateway exited with {core.returncode}, see gateway.log')
                if args.shell:
                    shell_env = {**env, 'ALEPH_SHELL_PANEL': 'tsx', 'ALEPH_SHELL_HOTKEY': 'disabled'}
                    ticket = s2.pairing_ticket(args.server, root, env)
                    report['shell_sha256'] = s2.sha256(args.shell)
                    with (out / 'desktop.log').open('w', encoding='utf-8') as shell_log:
                        child = None

                        def restart():
                            nonlocal child
                            if child is not None:
                                stop(child)
                            child = subprocess.Popen([str(args.shell), '--connect', f'http://127.0.0.1:{port}'],
                                                     env=shell_env, cwd=root, stdout=shell_log, stderr=subprocess.STDOUT)
                            return child

                        try:
                            report['desktop'] = desktop_replay(restart(), out, args.baseline, ticket, restart,
                                                               mcp_settings=args.mcp_settings)
                        finally:
                            if child is not None:
                                stop(child)
                if args.web:
                    fixture = {'origin': f'https://127.0.0.1:{port}', 'out': str(out), 'baseline': args.baseline,
                               'configPath': str(aleph / 'config.toml'),
                               'certificate': (aleph / 'data/tls/cert.pem').read_text(encoding='utf-8'),
                               'ticket': s2.pairing_ticket(args.server, root, env)}
                    if args.web_benchmark:
                        fixture.update(count=session_count, digest=report['session_fixture_sha256'],
                                       chrome=os.environ.get('ALEPH_BROWSER_LIVE_CHROME_PATH'))
                    elif not args.baseline:
                        with sqlite3.connect(aleph / 'data' / 'security.db') as database:
                            database.execute("INSERT INTO users (user_id, display_name, role, status, created_at) "
                                             "VALUES ('u-settings-member', 'Settings QA', 'member', 'active', 1700000000)")
                        fixture['memberTicket'] = s2.pairing_ticket(args.server, root, env, 'u-settings-member')
                    fixture_path = root / 'web-fixture.json'
                    fixture_path.write_text(json.dumps(fixture), encoding='utf-8')
                    node_env = {**os.environ, 'NODE_PATH': str(args.node_modules)}
                    report['web_index_sha256'] = s2.sha256(args.web / 'index.html')
                    driver = 'web-panel-benchmark.cjs' if args.web_benchmark else 'web-settings-restoration.cjs'
                    try:
                        subprocess.run(['node', str(HERE / driver), str(fixture_path)],
                                       env=node_env, check=True, timeout=420)
                    finally:
                        fixture_path.unlink()
            finally:
                stop(core)
    finally:
        if provider is not None:
            provider.shutdown()
            provider.server_close()
        (out / 'product-report.json').write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding='utf-8')


if __name__ == '__main__':
    main()
