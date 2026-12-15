"""Replay the Settings restoration in the Windows NSH shell and packaged Web Panel."""

import argparse
import importlib.util
import json
import os
from pathlib import Path
import re
import socket
import sqlite3
import subprocess
import sys
import time
import tomllib
from urllib.parse import parse_qs, urlsplit


HERE = Path(__file__).resolve().parent
PAIRING_FIXTURE_HOST = 'pairing-fixture.example.invalid'
# The detector intentionally allowlists RFC 2606 email fixtures such as example.com.
PII_FIXTURE_ADDRESS = 'qa-privacy-probe@aleph-qa.internal'


def load_fixture(name, source):
    spec = importlib.util.spec_from_file_location(name, source)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


s2 = load_fixture('s2', HERE.parent / 'nsh_s2_shell' / 'run.py')
fixture_provider = load_fixture('fixture_provider', HERE.parent / 'nsh_s3_chat' / 'fixture_provider.py')

ROUTES = {
    'General': ('English', '常规', '英语'),
    'Appearance': ('Scheme dark', '外观', 'Scheme dark'),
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


def settings_scroll(window):
    from pywinauto.uia_defines import NoPatternInterfaceError
    panes = []
    for node in window.descendants(control_type='Pane'):
        try:
            scroll = node.iface_scroll
        except NoPatternInterfaceError:
            continue
        if scroll.CurrentVerticallyScrollable:
            panes.append((node.rectangle().width(), scroll))
    return max(panes, key=lambda pane: pane[0])[1] if panes else None


def uia_descendants(window, control_type=None):
    try:
        return window.descendants(control_type=control_type) if control_type else window.descendants()
    except KeyError as error:
        # UIA can invalidate a virtualized row while pywinauto wraps it.
        if error.args != (None,):
            raise
        return []


def pair_desktop(window, ticket, wait, click, find):
    window.set_focus()
    wait('Authorize this device')
    edit = until(lambda: next((field for field in uia_descendants(window, 'Edit')
                              if field.element_info.element.CurrentIsPassword), None), 'masked native pairing input')
    edit.set_focus()
    edit.iface_value.SetValue(ticket)
    click('Authorize')
    until(lambda: find('Connection: Connected') or find('连接：已连接') or find('Connected') or find('已连接') or find('正常'), 'paired Desktop chat')


def desktop_replay(child, out, baseline, ticket, restart, mcp_settings=False, policy_security=False, revision=None):
    from comtypes import COMError
    from pywinauto import Desktop, keyboard
    from pywinauto.controls.hwndwrapper import HwndWrapper
    from pywinauto.uia_defines import NoPatternInterfaceError
    import pywinauto.timings

    pywinauto.timings.Timings.fast()
    desktop = Desktop(backend='uia')

    def find_window():
        windows = desktop.windows(process=child.pid)
        return next((window for window in windows if window.window_text() == 'Aleph'), None)

    window = until(find_window, 'native Aleph window', timeout=45)
    window.set_focus()

    def find(name, actionable=False, enabled=False, control_type=None):
        for node in uia_descendants(window, control_type):
            if node.element_info.name != name and node.element_info.automation_id != name:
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
            if not policy_security:
                tree = [(node.element_info.control_type, node.element_info.name) for node in window.descendants()]
                (out / 'desktop-last-tree.json').write_text(json.dumps(tree, ensure_ascii=False), encoding='utf-8')
                image = window.capture_as_image()
                if image is not None:
                    image.save(out / 'desktop-last.png')
            raise

    def activate(control):
        if mcp_settings or policy_security:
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
    if policy_security:
        probes = {'Policies': 'Refresh standing grants', 'Security': 'Gateway access'}
        size = [wide.width(), wide.height()]
        config = out / 'profile' / 'aleph' / 'config.toml'
        samples = []
        for index in range(7):
            for page, probe in probes.items():
                click('Settings page: Overview')
                control = wait(f'Settings page: {page}', actionable=True, enabled=True)
                before = config.stat().st_ino
                started = time.perf_counter_ns()
                activate(control)
                wait(probe)
                samples.append({'revision': revision, 'surface': 'desktop', 'viewport': size,
                                'scenario': f'open-{page.lower()}', 'result': 'passed',
                                'observation': 'first' if index == 0 else 'warm',
                                'milliseconds': (time.perf_counter_ns() - started) / 1e6,
                                'actions': 1, 'observed_replacements': int(config.stat().st_ino != before)})
        (out / 'desktop-timings.json').write_text(json.dumps(samples, indent=2), encoding='utf-8')
        def detail_scroll():
            return settings_scroll(window)

        def set_detail_scroll(position, *, required=True):
            def scroll_at_position():
                try:
                    scroll = detail_scroll()
                    if scroll is None:
                        return not required
                    scroll.SetScrollPercent(-1, position)
                    return True
                except COMError as error:
                    # A route change can invalidate the UIA element during the call.
                    if error.hresult & 0xffffffff != 0x80040201:
                        raise
                    return False

            until(scroll_at_position, f'native Settings scroll position {position}', timeout=5)

        def find_visible(name, actionable=False, enabled=False, control_type=None):
            try:
                control = find(name, actionable, enabled, control_type)
                if control is not None and not control.element_info.element.CurrentIsOffscreen:
                    return control
            except COMError as error:
                if error.hresult & 0xffffffff != 0x80040201:
                    raise
            return None

        def visible_control(name, positions, *, actionable=False, enabled=False, control_type=None):
            for position in positions:
                set_detail_scroll(position)
                try:
                    return until(lambda: find_visible(name, actionable, enabled, control_type),
                                 f'visible native control {name!r}', timeout=1)
                except TimeoutError:
                    continue
            raise TimeoutError(f'visible native control {name!r}')

        def redirect_control():
            return visible_control('Maximum redirects', (0, 14, 28), control_type='Edit')

        def set_redirect_limit(value):
            redirect = redirect_control()
            redirect.iface_value.SetValue(value)
            until(lambda: redirect.get_value() == value, 'native redirect draft value')
            activate(visible_control('Save security settings', (100, 97), actionable=True, enabled=True))
            set_detail_scroll(0)

        def saved_redirect_limit():
            with config.open('rb') as handle:
                return tomllib.load(handle).get('ssrf', {}).get('max_redirects')

        effects = ['paired wide Policies and Security navigation']
        original = int(redirect_control().get_value())
        original_bytes = config.read_bytes()
        set_redirect_limit('256')
        wait('Maximum redirects must be a whole number from 0 to 255.' if baseline
             else 'Check the highlighted security fields.')
        assert config.read_bytes() == original_bytes
        changed = 6 if original == 5 else 5
        for value in (changed, original):
            set_redirect_limit(str(value))
            wait('Security settings saved. Restart the Gateway to apply all changes.')
            until(lambda: saved_redirect_limit() == value, 'native redirect change committed to the fixture')
        effects.append('native Security rejects the invalid limit, then saves and restores the fixture value')
        if not baseline:
            click('Settings page: Policies')
            wait('Execution tier')
            click('Tier Full access')
            wait('Apply the Full execution tier?')
            click('Cancel tier change')
            assert find('Confirm Full tier') is None
            effects.append('Full execution tier requires confirmation and can be cancelled')
            click('Settings page: Security')
            wait('Gateway access')
            scroll = until(detail_scroll, 'native Security scroll pane')
            scroll.SetScrollPercent(-1, 97)
            for name in ('Built-in PII detection', 'Save security settings'):
                until(lambda: (node := find(name)) is not None
                      and not node.element_info.element.CurrentIsOffscreen, f'visible native control {name!r}')
            scroll.SetScrollPercent(-1, 0)
            effects.append('scrolling exposes typed Security controls in the native accessibility tree')

            import zxingcpp

            principal = visible_control('Pairing user ID', (100, 97), control_type='Edit')
            principal.iface_value.SetValue('u-settings-member')
            activate(visible_control('Create pairing ticket', (100, 97), actionable=True, enabled=True))
            qr = visible_control('Pairing QR code', (100, 97, 90))
            barcode = zxingcpp.read_barcode(qr.capture_as_image())
            assert barcode is not None, 'Native pairing QR is decodable'
            link = urlsplit(barcode.text)
            assert link.hostname == PAIRING_FIXTURE_HOST and link.scheme == 'http'
            pairing_code = parse_qs(link.query).get('bt', [None])[0]
            assert pairing_code is not None
            until(lambda: find(pairing_code), 'matching native manual pairing code')
            activate(visible_control('Hide pairing ticket', (100, 97), actionable=True, enabled=True))
            until(lambda: find('Pairing QR code') is None, 'native pairing QR is hidden')
            effects.append('native QR decodes to the advertised fixture address and displayed pairing code')
        HwndWrapper(window.handle).move_window(x=20, y=20, width=460, height=820, repaint=True)

        def compact_click(name, positions):
            for position in positions:
                control = find_visible(name, actionable=True, enabled=True)
                if control is None:
                    set_detail_scroll(position, required=False)
                    try:
                        control = until(lambda: find_visible(name, actionable=True, enabled=True), name, timeout=1)
                    except TimeoutError:
                        continue
                activate(control)
                return
            raise TimeoutError(f'compact Settings control {name!r}')

        compact_click('Back to Settings', (0, 0, 0))
        compact_click('Settings page: Policies', (0, 25, 50, 75, 100))
        wait(probes['Policies'])
        compact_click('Back to Settings', (0, 0))
        compact_click('Settings page: Security', (0, 25, 50, 75, 100))
        wait(probes['Security'])
        effects.append('compact Policies and Security navigation uses the shared Back control')
        return {'window_px': size, 'effects': effects}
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
        click('Scheme dark')
        click('Dark theme orionNebula')
        wait('Reset appearance')
        window.capture_as_image().save(out / 'desktop-en-dark-appearance.png')
        click('Translucency clear')
        window.capture_as_image().save(out / 'desktop-en-clear-appearance.png')
        click('Scheme light')
        window.capture_as_image().save(out / 'desktop-en-light-appearance.png')
        click('Reset appearance')
        receipts.append('apply native themes and translucency and reset appearance')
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


def remote_argv(shell, port):
    if type(port) is not int or not 1 <= port <= 65535 or port == 18790:
        raise ValueError('expected a non-default local fixture port')
    return [shell, '--connect', f'http://127.0.0.1:{port}']


def remote_methods(home):
    methods = []
    for path in sorted((home / 'logs').glob('aleph-server.log*')):
        for line in path.read_text(encoding='utf-8', errors='replace').splitlines():
            if 'server::connection:' in line and 'RPC dispatch' in line:
                match = re.search(r'\bmethod=([\w.-]+)', line)
                if match:
                    methods.append(match[1])
    return methods


def desktop_preferences(legacy, native):
    prefs = {}
    if legacy.is_file():
        store = json.loads(legacy.read_text(encoding='utf-8'))
        prefs = json.loads(store.get('aleph.panel.prefs.v1', '{}')).get('appearance', {})
    if native.is_file():
        # Only the local axes remain authoritative in the Panel's own storage.
        for key in ('scheme', 'light', 'dark', 'fontFamily', 'fontScale', 'fontSize', 'fontScaleExplicit',
                    'translucency', 'roundness', 'density'):
            prefs.pop(key, None)
        prefs.update(json.loads(native.read_text(encoding='utf-8')))
    return prefs


def appearance_replay(args, out, env, benchmark, port):
    """Pair the Windows Remote client only with the isolated loopback Gateway."""
    from PIL import ImageStat
    from pywinauto.uia_defines import NoPatternInterfaceError
    from pywinauto import Desktop, keyboard, timings
    from pywinauto.controls.hwndwrapper import HwndWrapper

    timings.Timings.fast()
    desktop = Desktop(backend='uia')
    wait = benchmark.wait
    legacy = Path(env['APPDATA']) / 'com.aleph.panel/storage.json'
    native = Path(env['ALEPH_HOME']) / 'appearance' / 'desktop.json'
    terminal_path = native.with_name('tui.json')
    records = []
    argv = remote_argv(args.shell, port)
    report = dict(transport='Windows native Remote', endpoint=argv[-1], records=records)
    child = None

    def read():
        if native.is_file():
            return json.loads(native.read_text(encoding='utf-8'))
        store = json.loads(legacy.read_text(encoding='utf-8'))
        return json.loads(store['aleph.panel.prefs.v1'])['appearance']

    def saved(scheme):
        try:
            prefs = read()
            return prefs if prefs.get('scheme') == scheme else None
        except (OSError, ValueError, KeyError):
            return None

    def find(name, action=False):
        return next((item for item in uia_descendants(window) if name in (item.element_info.name, item.element_info.automation_id) and
                     (not action or item.element_info.control_type in benchmark.ACTIONS and item.is_enabled())), None)

    def activate(item):
        if item.element_info.control_type == 'RadioButton':
            try:
                item.iface_toggle.Toggle()
            except NoPatternInterfaceError:
                item.iface_selection_item.Select()
        else:
            item.iface_invoke.Invoke()

    def selected(item):
        try:
            return item.iface_toggle.CurrentToggleState == 1
        except NoPatternInterfaceError:
            return item.iface_selection_item.CurrentIsSelected

    def press(name):
        activate(wait(lambda: find(name, True), name))

    def launch():
        nonlocal child, window
        first = child is None
        if not first:
            stop(child)
        root = out / 'profile'
        if first:
            ticket = s2.pairing_ticket(args.server, root, env)
        child = subprocess.Popen(argv, env=env, cwd=root, stdout=log, stderr=subprocess.STDOUT)
        window = wait(lambda: next((w for w in desktop.windows(process=child.pid) if w.window_text() == 'Aleph'), None),
                      'Aleph Remote window', timeout=60)
        window.set_focus()
        HwndWrapper(window.handle).move_window(x=10, y=10, width=1180, height=800, repaint=True)
        if first:
            pair_desktop(window, ticket, lambda name: wait(lambda: find(name), name, timeout=60), press, find)
        wait(lambda: find('Connection: Connected') or find('Connected') or find('连接：已连接') or find('已连接'),
             'Windows Remote connected', timeout=60)

    def navigate(label):
        target = wait(lambda: find(label, True) or find('Chat tools and pages', True), label)
        if target.element_info.name == 'Chat tools and pages':
            activate(target)
            press('More: ' + label.removeprefix('Open '))
        else:
            activate(target)

    def open_appearance():
        if not find('Settings page: Appearance', True):
            navigate('Settings')
        press('Settings page: Appearance')
        wait(lambda: find('Scheme dark', True), 'Appearance controls')

    def luminance():
        return ImageStat.Stat(window.capture_as_image().convert('L')).mean[0]

    def run_verify(peer=None):
        home = Path(env['ALEPH_HOME'])
        family = 'Missing 字体 QA'

        def preferences(**expected):
            def matches():
                try:
                    current = desktop_preferences(legacy, native)
                    return current if expected.items() <= current.items() else None
                except (OSError, ValueError):
                    return None
            return wait(matches, f'saved preferences {expected}')

        def choose(name):
            press(name)
            wait(lambda: (item := find(name, True)) and selected(item), 'selected ' + name)

        def preview_height():
            item = find('Sample card')
            return item and item.rectangle().height()

        def command(text):
            field = wait(lambda: find('Message'), 'chat composer')
            field.set_focus()
            field.iface_value.SetValue(text)
            wait(lambda: field.iface_value.CurrentValue == text, 'composer input')
            keyboard.send_keys('{ENTER}', vk_packet=False)
            wait(lambda: not field.iface_value.CurrentValue, 'local command accepted')

        def scroll_to(percent, name):
            # The native accessibility tree only materializes visible settings.
            def reveal():
                pane = settings_scroll(window)
                if pane and abs(pane.CurrentVerticalScrollPercent - percent) > 1:
                    pane.SetScrollPercent(-1, percent)
                return find(name)
            wait(reveal, name)

        def check_restored():
            scroll_to(0, 'Scheme dark')
            wait(lambda: (item := find('Scheme dark', True)) and selected(item), 'dark scheme')
            scroll_to(65, 'Font size (pt)')
            for label, expected in [('Font family', family), ('Font size (pt)', '23')]:
                wait(lambda: (field := find(label)) and field.iface_value.CurrentValue == expected, label)
            scroll_to(0, 'Sample card')
            wait(lambda: preview_height() == report['custom_height'], 'restored preview height')

        open_appearance()
        report['default_height'] = wait(preview_height, 'preview text bounds')
        scroll_to(100, 'Corners round')
        choose('Corners round')
        scroll_to(40, 'Translucency solid')
        choose('Translucency solid')
        scroll_to(0, 'Light theme sunrise')
        choose('Light theme sunrise')
        choose('Dark theme orionNebula')
        choose('Scheme light')
        scroll_to(50, 'Text size large')
        choose('Text size large')
        scroll_to(0, 'Sample card')
        axes = dict(light='sunrise', dark='orionNebula', roundness='round', translucency='solid')
        preferences(**axes, scheme='light', size={'kind': 'scale', 'value': 'large'})
        wait(lambda: (preview_height() or 0) > report['default_height'], 'larger preview')
        report['preset_height'] = preview_height()
        wait(lambda: find('Sample input'), 'preview').iface_value.SetValue('Appearance 样例')
        press('Sample primary action')
        wait(lambda: find('Sample saved'), 'preview action')
        press('Back to Settings')
        wait(lambda: find('Search settings'), 'Settings list')
        keyboard.send_keys('^k', vk_packet=False)
        wait(lambda: (field := find('Search settings')) and field.has_keyboard_focus(), 'Settings filter focus')
        keyboard.send_keys('{ESC}', vk_packet=False)
        navigate('Open Chat')
        wait(lambda: remote_methods(home), 'Gateway Remote RPC dispatch trace')
        command('/config font desktop size 23')
        command(f'/config font desktop family "{family}"')
        command('/theme dark')
        command('/config theme tui jade')
        assert not terminal_path.exists() or json.loads(terminal_path.read_text(encoding='utf-8')).get('theme') in (None, 'amber')
        open_appearance()
        if peer:
            terminal, output = peer
            evidence = report['cross_surface']
            terminal.write('/config theme tui\r')
            wait(lambda: 'active theme amber' in ''.join(output), 'unmodified TUI theme')
            evidence['tui_saw_theme'] = 'amber'
            terminal.write('\x1b[200~/config font desktop size 19\x1b[201~\r')
            wait(lambda: 'verified local Gateway' in ''.join(output), 'TUI denies cross-client write')
            scroll_to(65, 'Font size (pt)')
            field = wait(lambda: find('Font size (pt)'), 'unchanged Panel size')
            evidence['desktop_saw_size'] = int(field.iface_value.CurrentValue)
        scroll_to(0, 'Sample card')
        report['saved'] = preferences(**axes, scheme='dark', family=family, size={'kind': 'points', 'value': 23})
        wait(lambda: (preview_height() or 0) > report['preset_height'], 'custom preview')
        report['custom_height'] = preview_height()
        check_restored()
        window.capture_as_image().save(out / 'desktop-en-wide.png')
        before_restart = len(remote_methods(home))
        launch()
        open_appearance()
        check_restored()
        wait(lambda: len(remote_methods(home)) > before_restart, 'Remote RPC dispatch after restart')
        report['restored'] = desktop_preferences(legacy, native)
        assert report['restored'] == report['saved']
        press('Back to Settings')
        press('Settings page: General')
        press('Chinese')
        press('返回设置')
        press('设置页：外观')
        wait(lambda: find('实时预览'), 'Chinese preview')
        HwndWrapper(window.handle).move_window(x=10, y=10, width=460, height=800, repaint=True)
        wait(lambda: find('返回设置'), 'compact Appearance')
        choose('Scheme light')
        preferences(**axes, scheme='light')
        window.capture_as_image().save(out / 'desktop-zh-narrow.png')
        HwndWrapper(window.handle).move_window(x=10, y=10, width=1180, height=800, repaint=True)
        press('返回设置')
        press('设置页：常规')
        press('英语')
        press('Back to Settings')
        press('Settings page: Appearance')
        wait(lambda: find('Scheme dark', True), 'Appearance after language change')
        navigate('Open Chat')
        command('/config font desktop reset')
        open_appearance()
        scroll_to(0, 'Sample card')
        preferences(**axes, scheme='light', family='', size={'kind': 'system'})
        assert not terminal_path.exists() or json.loads(terminal_path.read_text(encoding='utf-8')).get('theme') in (None, 'amber')
        wait(lambda: preview_height() == report['default_height'], 'reset preview height')
        window.capture_as_image().save(out / 'desktop-font-reset.png')
        methods = remote_methods(home)
        report['rpc_count'] = len(methods)
        report['chat_send_delta'] = methods.count('chat.send')
        assert report['chat_send_delta'] == 0
        return report

    def run_bench():
        press('Translucency solid')
        press('Scheme light')
        wait(lambda: saved('light'), 'initial preference')
        light = wait(lambda: (value := luminance()) > 128 and value, 'light frame')
        press('Scheme dark')
        wait(lambda: saved('dark'), 'dark preference')
        dark = wait(lambda: (value := luminance()) < 128 and value, 'dark frame')
        report['luminance'] = dict(light=light, dark=dark)
        for i in range(5 + args.samples):
            for op in ('preference_read', 'theme_switch', 'paint', 'durable_save'):
                row = dict(sample=i, warmup=i < 5, operation=op)
                start = time.perf_counter_ns()
                try:
                    if op == 'preference_read':
                        row['scheme'] = read()['scheme']
                    else:
                        scheme = 'dark' if read()['scheme'] == 'light' else 'light'
                        row['scheme'] = scheme
                        button = wait(lambda: find('Scheme ' + scheme, True), scheme)
                        start = time.perf_counter_ns()
                        activate(button)
                        if op == 'theme_switch':
                            wait(lambda: selected(button), 'selected ' + scheme)
                        elif op == 'paint':
                            wait(lambda: (luminance() > (light + dark) / 2) == (scheme == 'light'), 'paint ' + scheme)
                        else:
                            wait(lambda: saved(scheme), 'persist ' + scheme)
                except Exception as error:
                    row['error'] = str(error)
                row['milliseconds'] = (time.perf_counter_ns() - start) / 1e6
                if op in ('theme_switch', 'paint') and 'error' not in row:
                    try:
                        wait(lambda: saved(scheme), 'settle ' + scheme)
                    except TimeoutError as error:
                        row['error'] = str(error)
                records.append(row)
        return report

    window = None
    with (out / 'desktop.log').open('w', encoding='utf-8') as log:
        try:
            launch()
            if args.mode == 'verify':
                if args.tui:
                    from console_font import panel_peer
                    report['cross_surface'] = {}
                    with panel_peer(args.tui, env, out, report['cross_surface']) as peer:
                        return run_verify(peer)
                return run_verify()
            open_appearance()
            return run_bench()
        except Exception as error:
            report['error'] = str(error)
            if window and args.mode == 'verify' and report.get('default_height'):
                window.capture_as_image().save(out / 'desktop-failure.png')
            raise
        finally:
            if child is not None:
                stop(child)
            (out / 'desktop-report.json').write_text(json.dumps(report, indent=2), encoding='utf-8')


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
    parser.add_argument('--policy-security', action='store_true', help='replay Policies and Security against a paired Core')
    args = parser.parse_args()
    if args.policy_security and (args.mcp_settings or args.web_benchmark or args.session_count):
        parser.error('--policy-security selects a standalone Settings replay')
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
    replay_memory_export = bool(args.web and not args.web_benchmark and not args.baseline and not args.policy_security)
    s2.write_config(aleph, port, args.web, memory_enabled=replay_memory_export, tls_enabled=bool(args.web))
    if args.policy_security:
        config_path = aleph / 'config.toml'
        contents = config_path.read_text(encoding='utf-8')
        config_path.write_text(contents.replace('host = "127.0.0.1"', f'host = "{PAIRING_FIXTURE_HOST}"', 1),
                               encoding='utf-8')
    with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
        config.write('\n[general]\nlanguage = "en"\n')
        if args.web:
            # The browser route replay shares one origin bucket across all samples.
            for scope in ('auth', 'rpc_default', 'rpc_heavy', 'rpc_write'):
                config.write(f'\n[gateway.rate_limit.{scope}]\nmax_requests = 2000\n')
    report = {'baseline': args.baseline, 'platform': sys.platform, 'server_sha256': s2.sha256(args.server)}
    revision = ('4c86ef2a58' if args.baseline else subprocess.check_output(
        ['git', 'rev-parse', 'HEAD'], cwd=HERE, text=True).strip()) if args.policy_security else None
    if revision:
        report.update(revision=revision, result='failed')
    provider = None
    session_count = args.session_count or (100 if args.web and not args.baseline and not args.policy_security else None)
    if session_count is not None:
        report['session_fixture_sha256'] = s2.seed_panel_filter_sessions(aleph, session_count)
    pii_probe = None
    if args.web and args.policy_security:
        pii_probe = out / 'provider-pii-probe.jsonl'
        pii_probe.write_text('', encoding='utf-8')
        with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
            config.write('\n[privacy]\npii_filtering = true\nemail = "off"\n')

        def observe_pii_probe(messages):
            # The provider can append a synthetic user message after the chat input.
            for message in reversed(messages):
                if message['role'] != 'user':
                    continue
                content = json.dumps(message.get('content', ''))
                for phase in ('off', 'on'):
                    _, marker, payload = content.rpartition(f'QA PII probe {phase}: ')
                    if marker:
                        receipt = {'phase': phase, 'address_present': payload.startswith(PII_FIXTURE_ADDRESS),
                                   'email_placeholder': payload.startswith('[EMAIL]')}
                        with pii_probe.open('a', encoding='utf-8') as probe_log:
                            probe_log.write(json.dumps(receipt) + '\n')
                        return

        provider = fixture_provider.install(aleph, root / 'desktop-ready', root / 'desktop-release',
                                            root / 'web-release', out / 'provider.log',
                                            observe_messages=observe_pii_probe)
    elif args.web and not args.web_benchmark and not args.policy_security:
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
                if not args.baseline and not args.web_benchmark and (args.web or args.policy_security):
                    with sqlite3.connect(aleph / 'data' / 'security.db') as database:
                        database.execute("INSERT INTO users (user_id, display_name, role, status, created_at) "
                                         "VALUES ('u-settings-member', 'Settings QA', 'member', 'active', 1700000000)")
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
                            report['desktop'] = desktop_replay(
                                restart(), out, args.baseline, ticket, restart, mcp_settings=args.mcp_settings,
                                policy_security=args.policy_security, revision=revision)
                        finally:
                            if child is not None:
                                stop(child)
                if args.web:
                    fixture = {'origin': f'https://127.0.0.1:{port}', 'out': str(out), 'baseline': args.baseline,
                               'configPath': str(aleph / 'config.toml'),
                               'certificate': (aleph / 'data/tls/cert.pem').read_text(encoding='utf-8'),
                               'ticket': s2.pairing_ticket(args.server, root, env)}
                    if args.policy_security:
                        fixture.update(policySecurity=True, revision=revision, python=sys.executable,
                                       pairingHost=PAIRING_FIXTURE_HOST, config=str(aleph / 'config.toml'))
                        if pii_probe is not None:
                            fixture.update(piiProbe=str(pii_probe), piiAddress=PII_FIXTURE_ADDRESS,
                                           gatewayLog=str(out / 'gateway.log'))
                    if args.web_benchmark:
                        fixture.update(count=session_count, digest=report['session_fixture_sha256'],
                                       chrome=os.environ.get('ALEPH_BROWSER_LIVE_CHROME_PATH'))
                    elif not args.baseline:
                        fixture['memberTicket'] = s2.pairing_ticket(args.server, root, env, 'u-settings-member')
                    fixture_path = root / 'web-fixture.json'
                    fixture_path.write_text(json.dumps(fixture), encoding='utf-8')
                    node_env = {**os.environ, 'NODE_PATH': str(args.node_modules)}
                    report['web_index_sha256'] = s2.sha256(args.web / 'index.html')
                    driver = 'web-panel-benchmark.cjs' if args.web_benchmark else 'web-settings-restoration.cjs'
                    try:
                        subprocess.run(['node', str(HERE / driver), str(fixture_path)],
                                       env=node_env, check=True, timeout=420)
                        if args.policy_security and not args.baseline:
                            web_report = json.loads((out / 'web-report.json').read_text(encoding='utf-8'))
                            stop(core)
                            core = subprocess.Popen(core_argv, env=env, cwd=root, stdout=log,
                                                    stderr=subprocess.STDOUT)
                            until(lambda: core.poll() is not None or port_is_open(port),
                                  'restarted Gateway HTTPS listener', timeout=90)
                            if core.poll() is not None:
                                raise RuntimeError(f'Restarted Gateway exited with {core.returncode}, see gateway.log')
                            fixture.update(verifyRestart=web_report['restart'],
                                           ticket=s2.pairing_ticket(args.server, root, env),
                                           certificate=(aleph / 'data/tls/cert.pem').read_text(encoding='utf-8'))
                            fixture_path.write_text(json.dumps(fixture), encoding='utf-8')
                            subprocess.run(['node', str(HERE / driver), str(fixture_path)],
                                           env=node_env, check=True, timeout=120)
                    finally:
                        fixture_path.unlink()
            finally:
                stop(core)
        if args.policy_security:
            report['result'] = 'passed'
    finally:
        if provider is not None:
            provider.shutdown()
            provider.server_close()
        (out / 'product-report.json').write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding='utf-8')


if __name__ == '__main__':
    main()
