#!/usr/bin/env python3
"""Verify NSH marketplace operations against a disposable local catalog and Core."""
import base64
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from run import Gateway, fixture_port, pairing_ticket, write_config


def main():
    server, assets, evidence = (Path(value).resolve() for value in sys.argv[1:])
    evidence.mkdir(mode=0o700, parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory(prefix='aleph-nsh-plugin-settings-') as temp:
        root = Path(temp).resolve()
        home = root / 'home'
        aleph = home / '.aleph'
        aleph.mkdir(mode=0o700, parents=True)
        env = os.environ | {'HOME': str(home), 'ALEPH_HOME': str(aleph), 'NO_PROXY': '127.0.0.1'}
        port = fixture_port()
        write_config(aleph, port, assets, preview_bookmarks=True)
        market = root / 'qa-panel-market'
        index = market / '.claude-plugin' / 'marketplace.json'
        plugin = market / 'plugin' / 'aleph.plugin.toml'
        index.parent.mkdir(parents=True)
        plugin.parent.mkdir()
        index.write_text(json.dumps({
            'name': market.name,
            'owner': {'name': 'QA'},
            'plugins': [{'name': 'qa-panel-plugin', 'description': 'Local fixture plugin', 'version': '1.0.0', 'source': './plugin'}],
        }))
        plugin.write_text('''[plugin]
id = "qa-panel-plugin"
name = "QA Panel plugin"
version = "1.0.0"
kind = "static"
entry = "index.mjs"
''')
        (plugin.parent / 'index.mjs').write_text('export {};\n')
        with (evidence / 'gateway.log').open('w') as core_log, (evidence / 'browser.json').open('w') as report:
            gateway = Gateway(server, root, env, port, core_log)
            try:
                gateway.start()
                cert = next(aleph.rglob('cert.pem'))
                key = subprocess.check_output(['openssl', 'x509', '-in', cert, '-pubkey', '-noout'])
                der = subprocess.check_output(['openssl', 'pkey', '-pubin', '-outform', 'DER'], input=key)
                fixture = {
                    'origin': f'https://127.0.0.1:{port}', 'ticket': pairing_ticket(server, root, env),
                    'spki': base64.b64encode(hashlib.sha256(der).digest()).decode('ascii'),
                    'market': str(market), 'index': str(index), 'manifest': str(plugin),
                }
                subprocess.run(['node', str(Path(__file__).with_suffix('.cjs'))], check=True,
                               input=json.dumps(fixture), text=True, stdout=report, timeout=180)
            finally:
                stopped = gateway.stop() if gateway.child else None
                (evidence / 'core.exit').write_text(f'{stopped}\n')
        assert stopped == 0, stopped


if __name__ == '__main__':
    main()
