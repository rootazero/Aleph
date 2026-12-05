#!/usr/bin/env python3
"""Exercise a published community module on an isolated Gateway with real Chromium."""
import argparse
import base64
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import signal
import sqlite3
import subprocess
import tempfile

from run import Gateway, fixture_port, pairing_ticket, start_reverse_proxy, stop, write_config

MODULE = b'''export function describe() {
  return {
    key: { plugin_id: 'community-live', tab_id: 'fixture' },
    label: 'Community fixture', icon: 'layout', order: 0,
    entry: './tabs/community-live/1.0.0/ui/panel.mjs', api_major: 1,
    trust: 'trusted', permissions: ['sessions.list'], status: 'enabled',
  };
}
export function mount(sidebar, content, sdk) {
  console.info('fixture mounted');
  sidebar.textContent = 'Community sidebar';
  const ready = document.createElement('p');
  ready.textContent = 'Verified community render';
  content.append(ready);
  const theme = document.createElement('output');
  theme.setAttribute('aria-label', 'Community appearance');
  content.append(theme);
  const renderTheme = () => {
    const current = sdk.theme();
    const root = getComputedStyle(document.documentElement);
    theme.textContent = [current.mode, current.scheme, current.fontScale,
      root.getPropertyValue('--foreground'), root.getPropertyValue('--background')].join(' ').trim();
  };
  renderTheme();
  window.addEventListener('panelthemechange', renderTheme);
  const input = document.createElement('input');
  input.setAttribute('aria-label', 'Community input');
  content.append(input);
  const outcome = document.createElement('p');
  content.append(outcome);
  void Promise.all([
    sdk.invoke('sessions.list', {}),
    sdk.invoke('health', {}).then(() => false, () => true),
  ]).then(([_rows, denied]) => { outcome.textContent = denied ? 'Scoped bridge verified' : 'Unexpected method'; })
    .catch(() => { outcome.textContent = 'Bridge call failed'; });
  return { unmount() {
    window.removeEventListener('panelthemechange', renderTheme);
    console.info('fixture unmounted');
    content.replaceChildren();
  } };
}
''' + b'\n/*' + b'x' * (270 * 1024) + b'*/\n'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('assets', type=Path)
    parser.add_argument('evidence', type=Path)
    parser.add_argument('transport', choices=('loopback', 'native', 'proxy'))
    parser.add_argument('width', type=int, choices=(390, 1100))
    parser.add_argument('--lifecycle', action='store_true')
    parser.add_argument('--member', action='store_true')
    parser.add_argument('--theme', action='store_true', help='also verify live appearance at wide width')
    args = parser.parse_args()
    if args.member and args.transport == 'loopback':
        parser.error('--member requires a TLS transport')
    server, assets, evidence = (path.resolve() for path in (args.server, args.assets, args.evidence))
    evidence.mkdir(mode=0o700, parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory(prefix='aleph-nsh-community-') as temp:
        root = Path(temp).resolve()
        home = root / 'home'
        aleph = home / '.aleph'
        plugin = aleph / 'plugins' / 'installed' / 'community-live'
        (plugin / 'ui').mkdir(mode=0o700, parents=True)
        integrity = base64.b64encode(hashlib.sha256(MODULE).digest()).decode('ascii')
        (plugin / 'aleph.plugin.toml').write_text(f'''[plugin]
id = "community-live"
name = "Community fixture"
version = "1.0.0"
kind = "static"
entry = "generic.mjs"

[panel]
tab_id = "fixture"
label = "Community fixture"
icon = "layout"
order = 0
entry = "ui/panel.mjs"
api_major = 1
permissions = ["sessions.list"]
asset_integrity = "sha256-{integrity}"
''')
        (plugin / 'generic.mjs').write_text('export {};\n')
        (plugin / 'ui' / 'panel.mjs').write_bytes(MODULE)
        env = os.environ | {'HOME': str(home), 'ALEPH_HOME': str(aleph), 'NO_PROXY': '127.0.0.1'}
        port = fixture_port()
        write_config(aleph, port, assets, reverse_proxy=args.transport == 'proxy', preview_bookmarks=True)
        if args.transport == 'loopback':
            config = aleph / 'config.toml'
            config.write_text(config.read_text().replace('[gateway.tls]\nenabled = true', '[gateway.tls]\nenabled = false'))
        proxy = None
        proxy_exit = 0
        with (evidence / 'gateway.log').open('w') as log, (evidence / 'browser.log').open('w') as browser:
            gateway = Gateway(server, root, env, port, log)
            try:
                gateway.start()
                fixture = {'origin': f'http://127.0.0.1:{port}', 'width': args.width, 'lifecycle': args.lifecycle, 'theme': args.theme, 'themeScreenshot': str(evidence / 'community-theme.png')}
                if args.transport != 'loopback':
                    if args.transport == 'proxy':
                        with (evidence / 'proxy.log').open('w') as proxy_log:
                            proxy, port, cert = start_reverse_proxy(root, port, proxy_log)
                    else:
                        cert = next(aleph.rglob('cert.pem'))
                    public_key = subprocess.check_output(['openssl', 'x509', '-in', cert, '-pubkey', '-noout'])
                    der = subprocess.check_output(['openssl', 'pkey', '-pubin', '-outform', 'DER'], input=public_key)
                    fixture.update(origin=f'https://127.0.0.1:{port}', ticket=pairing_ticket(server, root, env),
                                   spki=base64.b64encode(hashlib.sha256(der).digest()).decode())
                    if args.member:
                        member = 'u-community-member-fixture'
                        with closing(sqlite3.connect(aleph / 'data/security.db')) as db, db:
                            db.execute('INSERT INTO users (user_id, display_name, role, status, created_at) '
                                       'VALUES (?, ?, ?, ?, ?)',
                                       (member, 'Community member fixture', 'member', 'active', 1700000000))
                        fixture['memberTicket'] = pairing_ticket(server, root, env, member)
                subprocess.run(['node', str(Path(__file__).with_suffix('.cjs'))], check=True, text=True,
                               input=json.dumps(fixture), stdout=browser, stderr=subprocess.STDOUT, timeout=140)
            finally:
                if proxy is not None:
                    proxy_exit = stop(proxy)
                code = gateway.stop() if gateway.child is not None else None
                (evidence / 'core.exit').write_text(f'{code}\n')
        assert code == 0 and proxy_exit in (0, -signal.SIGTERM), (code, proxy_exit)


if __name__ == '__main__':
    main()
