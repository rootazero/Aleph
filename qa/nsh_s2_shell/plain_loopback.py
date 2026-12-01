#!/usr/bin/env python3
"""Verify the NSH Web entry against an isolated plaintext Core in Chromium."""

import argparse
from contextlib import closing
import hashlib
import http.client
import json
import os
from pathlib import Path
import subprocess
import tempfile

from run import Gateway, fixture_port, write_config


def check_local_policy(port):
    authority = f'127.0.0.1:{port}'
    for headers in (
        {'Host': f'localhost:{port}'},
        {'Host': authority, 'Origin': 'https://other.invalid'},
        {'Host': authority, 'X-Forwarded-For': '127.0.0.1'},
        {'Host': authority, 'Forwarded': 'for=127.0.0.1;proto=https'},
        {'Host': authority, 'Authorization': 'Bearer fixture'},
        {'Host': authority, 'Cookie': '__Host-aleph-v1=fixture'},
    ):
        with closing(http.client.HTTPConnection('127.0.0.1', port, timeout=5)) as local:
            local.request('GET', '/v1/panel/', headers=headers)
            response = local.getresponse()
            response.read()
            assert response.status == 403, (tuple(headers), response.status)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('web', type=Path, help='Web assets matching the Core build')
    parser.add_argument('out', type=Path)
    parser.add_argument('--bundled', action='store_true', help='Serve the Core embedded archive')
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    wasm, = args.web.resolve().glob('nsh.*.wasm')
    with wasm.open('rb') as payload:
        digest = hashlib.file_digest(payload, 'sha256').hexdigest()
    with tempfile.TemporaryDirectory(prefix='aleph-nsh-loopback-') as tmp:
        root = Path(tmp)
        home = root / 'home'
        aleph = root / 'aleph'
        for path in (home, aleph):
            path.mkdir(mode=0o700)
        env = dict(os.environ, HOME=str(home), ALEPH_HOME=str(aleph), NO_PROXY='127.0.0.1')
        port = fixture_port()
        write_config(aleph, port, args.web.resolve())
        config = aleph / 'config.toml'
        lines = config.read_text().splitlines(keepends=True)
        filtered = (line for line in lines if not (args.bundled and line.startswith('panel_web_dir = ')))
        config.write_text(''.join(filtered).replace('[gateway.tls]\nenabled = true',
                                                    '[gateway.tls]\nenabled = false', 1)
                          .replace('[gateway]\n', '[gateway]\npanel_web_root = true\n', 1))
        with (args.out / 'gateway.log').open('w') as log:
            gateway = Gateway(args.server.resolve(), root, env, port, log)
            try:
                gateway.start()
                check_local_policy(port)
                report = subprocess.run(
                    ['node', str(Path(__file__).with_suffix('.cjs'))], check=True,
                    input=json.dumps({'origin': f'http://127.0.0.1:{port}', 'wasmSha': digest}),
                    capture_output=True, text=True, timeout=90,
                )
            except subprocess.CalledProcessError as error:
                print(error.stderr, end='')
                raise
            finally:
                code = gateway.stop() if gateway.child is not None else None
                print(f'Core fixture exit: {code}', flush=True)
        assert code == 0, code
    (args.out / 'report.json').write_text(report.stdout)


if __name__ == '__main__':
    main()
