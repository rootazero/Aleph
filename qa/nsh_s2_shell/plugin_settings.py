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


def git_source(root, market):
    repository = root / 'qa-panel-git'
    repository.mkdir()
    template = market / 'plugin' / 'aleph.plugin.toml'
    (repository / template.name).write_text(template.read_text().replace('qa-panel-plugin', repository.name))
    (repository / 'index.mjs').write_text('export {};\n')
    git = ['git', '-C', str(repository), '-c', 'core.hooksPath=/dev/null', '-c', 'commit.gpgsign=false']
    subprocess.run([*git, 'init', '--quiet', '--template='], check=True)
    subprocess.run([*git, 'add', template.name, 'index.mjs'], check=True)
    subprocess.run([*git, '-c', 'user.name=Panel QA', '-c', 'user.email=panel-qa@example.invalid',
                    'commit', '--quiet', '-m', 'Panel plugin fixture'], check=True)
    return repository.as_uri()


def prepare(root):
    market = root / 'qa-panel-market'
    second = root / 'qa-panel-second'
    for folder, identity in ((market, 'qa-panel-plugin'), (second, 'qa-panel-other')):
        index = folder / '.claude-plugin' / 'marketplace.json'
        manifest = folder / 'plugin' / 'aleph.plugin.toml'
        index.parent.mkdir(parents=True)
        manifest.parent.mkdir()
        index.write_text(json.dumps({
            'name': folder.name,
            'owner': {'name': 'QA'},
            'plugins': [{'name': 'qa-panel-plugin', 'description': 'Local fixture plugin',
                         'version': '1.0.0', 'source': './plugin'}],
        }))
        manifest.write_text(f'''[plugin]
id = "{identity}"
name = "QA Panel plugin"
version = "1.0.0"
kind = "static"
entry = "index.mjs"
''')
        (manifest.parent / 'index.mjs').write_text('export {};\n')
    return market, second


def allow_repeated_trials(aleph):
    with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
        for bucket in ('auth', 'rpc_default', 'rpc_heavy', 'rpc_write'):
            config.write(f'\n[gateway.rate_limit.{bucket}]\nmax_requests = 3000\n')


def main():
    from run import Gateway, fixture_port, pairing_ticket, write_config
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
        mode = os.environ.get('ALEPH_PLUGIN_QA_MODE', 'verify')
        allow_repeated_trials(aleph)
        market, second_market = prepare(root)
        index = market / '.claude-plugin' / 'marketplace.json'
        plugin = market / 'plugin' / 'aleph.plugin.toml'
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
                    'market': str(market), 'secondMarket': str(second_market), 'index': str(index),
                    'manifest': str(plugin), 'mode': mode, 'out': str(evidence),
                    'gitSource': git_source(root, market) if mode == 'verify' else None,
                }
                subprocess.run(['node', str(Path(__file__).with_suffix('.cjs'))], check=True,
                               input=json.dumps(fixture), text=True, stdout=report, timeout=360)
            finally:
                stopped = gateway.stop() if gateway.child else None
                (evidence / 'core.exit').write_text(f'{stopped}\n')
        assert stopped == 0, stopped


if __name__ == '__main__':
    main()
