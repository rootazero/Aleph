#!/usr/bin/env python3
"""Compare packaged Settings navigation against an isolated local Gateway."""

import argparse
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess
import sys
import tempfile
import time

from run import HERE, KEY_COMMA, capture, press, s2, stored_prefs, system_events


def read_pages():
    source = HERE.parent.parent / 'interfaces/panel/shell/settingsSections.ts'
    pages = re.findall(r'\["([a-z-]+)", "([^"]+)", "([^"]+)"\]', source.read_text(encoding='utf-8'))
    s2.require(len(pages) == 25, 'Settings catalog changed. Update the route census.')
    return pages


def labels(ax, pid):
    result = subprocess.run([str(ax), 'list', str(pid)], check=True, capture_output=True, text=True, timeout=5)
    return {label for row in json.loads(result.stdout) for label in row['labels']}


def wait_label(ax, pid, label, *, visible=True):
    options = {label} if isinstance(label, str) else set(label)
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        current = labels(ax, pid)
        if bool(options & current) == visible:
            return
        time.sleep(0.1)
    raise RuntimeError(f'Desktop control {label} wanted visible={visible}. Available: {sorted(current)}')


def elapsed_ms(started):
    return (time.perf_counter() - started) * 1000


def toggle_settings(pid):
    system_events(pid, f'  key code {KEY_COMMA} using command down')


def native(args, desktop, gateway, pages, report):
    ax = args.ax
    general = ('System language', '系统语言')
    opening = general if args.baseline else ('Settings overview', '设置概览')
    overview = ('Settings page: Overview', '设置页：概览')
    chat = ('Chat tools and pages', '聊天工具与页面')
    sidebar = lambda english, chinese: (f'Settings page: {english}', f'设置页：{chinese}')
    ipc = {'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint)}
    report.update(warm=[], cold=[], routes=[])

    def sample(pid, action, ready, *, visible=True):
        started = time.perf_counter()
        action()
        wait_label(ax, pid, ready, visible=visible)
        return elapsed_ms(started)

    def exercise(pid):
        wait_label(ax, pid, chat)
        for _ in range(20):
            settings = sample(pid, lambda: toggle_settings(pid), opening)
            general_time = sample(pid, lambda: press(ax, pid, *sidebar('General', '常规')), general)
            appearance = sample(pid, lambda: press(ax, pid, *sidebar('Appearance', '外观')), 'Mode dark')
            back = (lambda: press(ax, pid, *sidebar('General', '常规'))) if args.baseline else (lambda: press(ax, pid, *overview))
            return_settings = sample(pid, back, opening)
            return_chat = sample(pid, lambda: toggle_settings(pid), opening, visible=False)
            report['warm'].append(dict(settings=settings, general=general_time, appearance=appearance,
                                       returnSettings=return_settings, returnChat=return_chat))
        toggle_settings(pid)
        wait_label(ax, pid, opening)
        capture(desktop, pid, 'settings')
        for slug, title, chinese in pages:
            duration = sample(pid, lambda: press(ax, pid, *sidebar(title, chinese)), (title, chinese))
            report['routes'].append(dict(section=slug, milliseconds=duration))
            if slug in ('general', 'policies'):
                capture(desktop, pid, slug)

    desktop.run('settings-warm', ipc, 0, exercise)
    for number in range(5):
        started = time.perf_counter()

        def cold(pid):
            wait_label(ax, pid, chat)
            toggle_settings(pid)
            wait_label(ax, pid, opening)
            report['cold'].append(dict(launchToSettings=elapsed_ms(started)))

        desktop.run(f'settings-cold-{number + 1}', ipc, 0, cold)
    print(f"PASS Desktop {len(report['warm'])} warm cycles, {len(report['cold'])} cold launches and {len(report['routes'])} page routes", flush=True)


def native_effects(args, desktop, gateway, report):
    settings = ('Settings overview', '设置概览')
    appearance = ('Settings page: Appearance', '设置页：外观')
    general = ('Settings page: General', '设置页：常规')
    switcher = ('Chat tools and pages', '聊天工具与页面')
    ipc = {'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint)}
    report['effects'] = []

    def edit(pid):
        wait_label(args.ax, pid, switcher)
        press(args.ax, pid, *switcher)
        press(args.ax, pid, 'More: Settings', '更多：设置')
        wait_label(args.ax, pid, settings)
        press(args.ax, pid, *general)
        wait_label(args.ax, pid, ('Launch at login requires an installed Aleph app.', '开机启动需要已安装的 Aleph 应用。'))
        report['effects'].append('unbundled native shell reports launch-at-login unavailable')
        press(args.ax, pid, *appearance)
        press(args.ax, pid, 'Mode glass')
        press(args.ax, pid, 'Material liquid')
        capture(desktop, pid, 'settings-glass-liquid')
        saved = stored_prefs(desktop)['appearance']
        s2.require(saved['mode'] == 'glass' and saved['material'] == 'liquid', 'Desktop did not save both appearance axes')
        toggle_settings(pid)
        wait_label(args.ax, pid, 'Material liquid', visible=False)
        wait_label(args.ax, pid, switcher)
        report['effects'].append('bottom switcher enters Settings and returns to Chat after saving Glass and Liquid')

    def reopen(pid):
        wait_label(args.ax, pid, switcher)
        toggle_settings(pid)
        wait_label(args.ax, pid, settings)
        press(args.ax, pid, *appearance)
        wait_label(args.ax, pid, 'Material liquid')
        capture(desktop, pid, 'settings-glass-liquid-restored')
        saved = stored_prefs(desktop)['appearance']
        s2.require(saved['mode'] == 'glass' and saved['material'] == 'liquid', 'Desktop changed persisted appearance on reopen')
        report['effects'].append('Desktop reload preserves Glass and Liquid')

    desktop.run('settings-effects-edit', ipc, 1, edit)
    desktop.run('settings-effects-reopen', ipc, 1, reopen)
    print('PASS Desktop Settings switcher, native status and preference reload', flush=True)


def run(args):
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    pages = read_pages()
    report = {'platform': sys.platform, 'baseline': args.baseline, 'server_sha256': s2.sha256(args.server),
              'shell_sha256': s2.sha256(args.shell), 'web_index_sha256': s2.sha256(args.web / 'index.html')}
    try:
        with tempfile.TemporaryDirectory(prefix='aleph-settings-', dir='/tmp') as directory:
            root = Path(directory)
            home, aleph = root / 'home', root / 'aleph'
            home.mkdir(mode=0o700)
            aleph.mkdir(mode=0o700)
            port = s2.fixture_port()
            s2.write_config(aleph, port, args.web)
            grants_path = aleph / 'approval-grants.json'
            if args.effects:
                grants_path.write_text(json.dumps({'version': 1, 'grants': [{
                    'fingerprint': 'fixture-settings-grant', 'tool': 'fixture-settings-tool',
                    'summary': 'Settings QA standing grant', 'scope': 'always',
                    'granted_at_ms': 1700000000000,
                }]}), encoding='utf-8')
            with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
                # Repeated route transitions can also consume the Web v1 unsupported-method bucket.
                for scope in ('auth', 'rpc_default', 'rpc_heavy', 'rpc_write'):
                    config.write(f'\n[gateway.rate_limit.{scope}]\nmax_requests = 2000\n')
            env = {'PATH': os.environ['PATH'], 'HOME': str(home), 'ALEPH_HOME': str(aleph),
                   'RUST_LOG': 'info', 'NO_PROXY': '127.0.0.1,localhost'}
            shell_env = {**env, 'ALEPH_SHELL_PANEL': 'tsx', 'ALEPH_SHELL_HOTKEY': 'disabled'}
            desktop = s2.Desktop(args.shell, args.winlist, root, shell_env, out)
            with (out / 'gateway.log').open('w', encoding='utf-8') as log:
                gateway = s2.Gateway(args.server, root, env, port, log)
                try:
                    gateway.start('platform.sock')
                    if not args.desktop_only and not args.desktop_effects:
                        fixture = {
                            'baseline': args.baseline, 'pages': pages, 'origin': f'https://127.0.0.1:{port}',
                            'certificate': (aleph / 'data/tls/cert.pem').read_text(encoding='utf-8'),
                            'ticket': s2.pairing_ticket(args.server, root, env), 'out': str(out),
                        }
                        if args.effects:
                            with sqlite3.connect(aleph / 'data' / 'security.db') as db:
                                db.execute("INSERT INTO users (user_id, display_name, role, status, created_at) "
                                           "VALUES ('u-settings-member', 'Settings QA', 'member', 'active', 1700000000)")
                            fixture['memberTicket'] = s2.pairing_ticket(args.server, root, env, 'u-settings-member')
                        fixture_path = root / 'settings.json'
                        fixture_path.write_text(json.dumps(fixture), encoding='utf-8')
                        subprocess.run(['node', str(HERE / 'web-settings.cjs'), str(fixture_path)],
                                       env={**os.environ, 'NODE_PATH': str(args.node_modules)}, check=True, timeout=240)
                        if args.effects:
                            grants = json.loads(grants_path.read_text(encoding='utf-8'))
                            s2.require(grants['grants'] == [], 'Core did not persist the grant revocation')
                    if args.desktop_effects:
                        report['desktop'] = {}
                        native_effects(args, desktop, gateway, report['desktop'])
                    elif not args.web_only and not args.effects:
                        report['desktop'] = {}
                        native(args, desktop, gateway, pages, report['desktop'])
                finally:
                    if gateway.child is not None:
                        report['gateway_exit'] = gateway.stop()
    finally:
        (out / 'settings-routes.json').write_text(json.dumps(report, indent=2), encoding='utf-8')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('server', 'shell', 'web', 'winlist', 'ax', 'node-modules', 'out'):
        parser.add_argument(f'--{name}', type=Path, required=True)
    parser.add_argument('--baseline', action='store_true')
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--desktop-only', action='store_true')
    mode.add_argument('--web-only', action='store_true')
    mode.add_argument('--effects', action='store_true', help='run the candidate Web mutation and role checks')
    mode.add_argument('--desktop-effects', action='store_true', help='run candidate Desktop settings effects')
    options = parser.parse_args()
    if options.baseline and (options.effects or options.desktop_effects):
        parser.error('effect checks require the candidate build')
    for name in ('server', 'shell', 'web', 'winlist', 'ax', 'node_modules'):
        setattr(options, name, getattr(options, name).resolve(strict=True))
    run(options)
