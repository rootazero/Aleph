import argparse
import base64
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import signal
import tomllib
import sqlite3
import subprocess
import tempfile

from run import Gateway, fixture_port, pairing_ticket, start_reverse_proxy, stop, write_config


def main():
    parser = argparse.ArgumentParser(description='Verify an old TLS bookmark against the bundled NSH Panel.')
    parser.add_argument('server', type=Path)
    parser.add_argument('web', type=Path)
    parser.add_argument('out', type=Path)
    parser.add_argument('transport', choices=('native', 'proxy'))
    parser.add_argument('width', type=int, choices=(390, 1100))
    parser.add_argument('--external-assets', action='store_true',
                        help='use the supplied NSH Web package in place of the embedded package')
    scenarios = parser.add_mutually_exclusive_group()
    scenarios.add_argument('--dashboard-bookmarks', action='store_true')
    scenarios.add_argument('--phone-alerts', action='store_true')
    scenarios.add_argument('--general-settings', action='store_true')
    scenarios.add_argument('--network-settings', action='store_true')
    scenarios.add_argument('--browser-settings', action='store_true')
    scenarios.add_argument('--workspace-settings', action='store_true')
    scenarios.add_argument('--mcp-settings', action='store_true')
    scenarios.add_argument('--primary-bookmark',
                           choices=('/agents/', '/chat/', '/dashboard/', '/projects/', '/settings/', '/teams/'))
    args = parser.parse_args()
    server, web, out = (path.resolve() for path in (args.server, args.web, args.out))
    out.mkdir(parents=True)
    proxy_exit = 0
    with tempfile.TemporaryDirectory(prefix='aleph-bookmark-handoff-') as temporary:
        root = Path(temporary)
        home, aleph = root / 'home', root / 'aleph'
        for path in (home, aleph):
            path.mkdir(mode=0o700)
        env = dict(os.environ, HOME=str(home), ALEPH_HOME=str(aleph), NO_PROXY='localhost,127.0.0.1')
        port = fixture_port()
        write_config(aleph, port, web, reverse_proxy=args.transport == 'proxy',
                     preview_bookmarks=bool(args.dashboard_bookmarks or args.phone_alerts
                                            or args.primary_bookmark or args.general_settings
                                            or args.network_settings or args.browser_settings
                                            or args.workspace_settings or args.mcp_settings))
        config = aleph / 'config.toml'
        if not args.external_assets:
            config.write_text(''.join(line for line in config.read_text().splitlines(keepends=True)
                                      if not line.startswith('panel_web_dir =')))
        if args.general_settings:
            config.write_text(config.read_text() + '\n[general]\nlanguage = "en"\n')
        with (out / 'gateway.log').open('w') as log:
            gateway = Gateway(server, root, env, port, log)
            proxy = None
            try:
                gateway.start()
                if args.transport == 'proxy':
                    with (out / 'proxy.log').open('w') as proxy_log:
                        proxy, browser_port, cert = start_reverse_proxy(root, port, proxy_log)
                else:
                    browser_port, cert = port, next(aleph.rglob('cert.pem'))
                operator = pairing_ticket(server, root, env)
                member = 'u-legacy-bookmark-fixture'
                with closing(sqlite3.connect(aleph / 'data/security.db')) as db, db:
                    db.execute('INSERT INTO users (user_id, display_name, role, status, created_at) VALUES (?, ?, ?, ?, ?)',
                               (member, 'Bookmark fixture', 'member', 'active', 1700000000))
                legacy = pairing_ticket(server, root, env, member)
                public_key = subprocess.check_output(['openssl', 'x509', '-in', cert, '-pubkey', '-noout'])
                der = subprocess.check_output(['openssl', 'pkey', '-pubin', '-outform', 'DER'], input=public_key)
                fixture = {
                    'origin': f'https://127.0.0.1:{browser_port}',
                    'spki': base64.b64encode(hashlib.sha256(der).digest()).decode(),
                    'legacy': legacy,
                    'operator': operator,
                    'out': str(out),
                    'width': args.width,
                    'transport': args.transport,
                    'dashboardBookmarks': args.dashboard_bookmarks,
                    'phoneAlerts': args.phone_alerts,
                    'generalSettings': args.general_settings,
                    'networkSettings': args.network_settings,
                    'browserSettings': args.browser_settings,
                    'workspaceSettings': args.workspace_settings,
                    'mcpSettings': args.mcp_settings,
                    'primaryBookmark': args.primary_bookmark,
                }
                subprocess.run(['node', str(Path(__file__).with_suffix('.cjs'))], input=json.dumps(fixture),
                               text=True, check=True, timeout=100)
                if args.general_settings or args.browser_settings:
                    with config.open('rb') as saved:
                        general = tomllib.load(saved)['general']
                    if args.general_settings:
                        assert general['language'] == 'zh'
                    else:
                        assert general['browser']['playwright_cli']['nav_timeout_secs'] == 43
            finally:
                if proxy is not None:
                    proxy_exit = stop(proxy)
                    print(f'Proxy fixture exit: {proxy_exit}', flush=True)
                core_exit = gateway.stop() if gateway.child is not None else None
                print(f'Core fixture exit: {core_exit}', flush=True)
    return 0 if core_exit == 0 and proxy_exit in (0, -signal.SIGTERM) else 1


if __name__ == '__main__':
    raise SystemExit(main())
