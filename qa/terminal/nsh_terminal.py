#!/usr/bin/env python3
"""Exercise the NSH Terminal with an installed provider and a disposable Core."""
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
import sys
import tempfile

from provider_lifecycle import installed

repo = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(repo / 'qa' / 'nsh_s2_shell'))
from run import Gateway, fixture_port, pairing_ticket, start_reverse_proxy, stop, write_config


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('web', type=Path)
    parser.add_argument('provider', type=Path)
    parser.add_argument('out', type=Path)
    parser.add_argument('--transport', choices=('loopback', 'native', 'proxy'), default='loopback')
    parser.add_argument('--width', type=int, choices=(390, 1100), default=1100)
    parser.add_argument('--bookmark', action='store_true')
    parser.add_argument('--bundled', action='store_true', help='Serve assets embedded in the packaged Core')
    args = parser.parse_args()
    server, web, provider, out = (path.resolve() for path in (args.server, args.web, args.provider, args.out))
    out.mkdir(mode=0o700, parents=True, exist_ok=False)
    proxy_exit = 0
    with tempfile.TemporaryDirectory(prefix='aleph-nsh-terminal-') as temporary:
        root = Path(temporary)
        server, _ = installed(root, server, provider, (repo / 'VERSION').read_text().strip())
        home = root / 'home'
        aleph = home / '.aleph'
        aleph.mkdir(mode=0o700, parents=True)
        env = dict(os.environ, HOME=str(home), ALEPH_HOME=str(aleph), NO_PROXY='localhost,127.0.0.1')
        port = fixture_port()
        write_config(aleph, port, web, reverse_proxy=args.transport == 'proxy', preview_bookmarks=args.bookmark)
        config = aleph / 'config.toml'
        text = config.read_text()
        if args.bundled:
            text = ''.join(line for line in text.splitlines(keepends=True)
                           if not line.startswith('panel_web_dir = '))
        if args.transport == 'loopback':
            text = text.replace('[gateway.tls]\nenabled = true', '[gateway.tls]\nenabled = false')
        config.write_text(text + '\n[policies.terminal]\nenabled = true\n')
        with (out / 'gateway.log').open('w') as gateway_log:
            gateway = Gateway(server, root, env, port, gateway_log)
            proxy = None
            fixture = {'origin': f'http://127.0.0.1:{port}', 'width': args.width, 'bookmark': args.bookmark}
            if args.bundled:
                wasm, = web.glob('nsh.*.wasm')
                with wasm.open('rb') as payload:
                    fixture['expectedWasm'] = {'path': '/v1/panel/' + wasm.name,
                                               'sha256': hashlib.file_digest(payload, 'sha256').hexdigest()}
            browser_env = os.environ.copy()
            try:
                gateway.start()
                if args.transport != 'loopback':
                    if args.transport == 'proxy':
                        with (out / 'proxy.log').open('w') as proxy_log:
                            proxy, browser_port, cert = start_reverse_proxy(root, port, proxy_log)
                    else:
                        browser_port, cert = port, next(aleph.rglob('cert.pem'))
                    member = 'u-terminal-member-fixture'
                    with closing(sqlite3.connect(aleph / 'data/security.db')) as db, db:
                        db.execute('INSERT INTO users (user_id, display_name, role, status, created_at) VALUES (?, ?, ?, ?, ?)',
                                   (member, 'Terminal member fixture', 'member', 'active', 1700000000))
                    public_key = subprocess.check_output(['openssl', 'x509', '-in', cert, '-pubkey', '-noout'])
                    der = subprocess.check_output(['openssl', 'pkey', '-pubin', '-outform', 'DER'], input=public_key)
                    fixture.update(origin=f'https://127.0.0.1:{browser_port}',
                                   spki=base64.b64encode(hashlib.sha256(der).digest()).decode(),
                                   operator=pairing_ticket(server, root, env),
                                   member=pairing_ticket(server, root, env, member),
                                   admin=pairing_ticket(server, root, env))
                    browser_env['NODE_EXTRA_CA_CERTS'] = str(cert)
                with (out / 'browser.json').open('w') as browser_log:
                    subprocess.run(['node', str(Path(__file__).with_suffix('.cjs'))], check=True,
                                   input=json.dumps(fixture), stdout=browser_log, text=True, timeout=150,
                                   env=browser_env)
            finally:
                if proxy is not None:
                    proxy_exit = stop(proxy)
                core_exit = gateway.stop() if gateway.child is not None else None
                (out / 'core.exit').write_text(f'{core_exit}\n')
    return 0 if core_exit == 0 and proxy_exit in (0, -signal.SIGTERM) else 1


if __name__ == '__main__':
    raise SystemExit(main())
