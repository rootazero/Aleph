#!/usr/bin/env python3
"""Verify the NSH Web entry against an isolated plaintext Core in Chromium."""

import argparse
from contextlib import closing
import hashlib
import http.client
from itertools import product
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


def check_entry_options(args):
    results = []
    for root_enabled, bookmarks_enabled in product((False, True), repeat=2):
        with tempfile.TemporaryDirectory(prefix='aleph-nsh-entry-') as tmp:
            root = Path(tmp)
            home, aleph = root / 'home', root / 'aleph'
            for directory in (home, aleph):
                directory.mkdir(mode=0o700)
            env = dict(os.environ, HOME=str(home), ALEPH_HOME=str(aleph), NO_PROXY='127.0.0.1')
            port = fixture_port()
            write_config(aleph, port, args.web.resolve(), preview_bookmarks=bookmarks_enabled)
            config = aleph / 'config.toml'
            source = config.read_text()
            if args.bundled:
                source = ''.join(line for line in source.splitlines(keepends=True)
                                 if not line.startswith('panel_web_dir = '))
            config.write_text(source.replace('[gateway.tls]\nenabled = true',
                                             '[gateway.tls]\nenabled = false', 1)
                                    .replace('[gateway]\n', '[gateway]\n' +
                                             f'panel_web_root = {str(root_enabled).lower()}\n', 1))
            with (args.out / f'options-{int(root_enabled)}-{int(bookmarks_enabled)}.log').open('w') as log:
                gateway = Gateway(args.server.resolve(), root, env, port, log)
                try:
                    gateway.start()
                    responses = {}
                    for path, enabled, target in (
                        ('/', root_enabled, '/v1/panel/'),
                        ('/chat/history', bookmarks_enabled, '/v1/panel/#/chat/history'),
                    ):
                        with closing(http.client.HTTPConnection('127.0.0.1', port, timeout=5)) as local:
                            local.request('GET', path)
                            response = local.getresponse()
                            payload = response.read()
                            expected = 307 if enabled else (404 if args.entry_options == 'retired' else 200)
                            assert response.status == expected, (root_enabled, bookmarks_enabled, path, response.status)
                            assert response.getheader('Location') == (target if enabled else None)
                            if expected == 200:
                                assert b'aleph_panel' in payload, path
                            responses[path] = response.status
                    with closing(http.client.HTTPConnection('127.0.0.1', port, timeout=5)) as local:
                        local.request('GET', '/v1/panel/')
                        canonical = local.getresponse()
                        assert canonical.status == 200 and b'nsh-start' in canonical.read()
                    if args.entry_options == 'retired':
                        for path in ('/aleph_panel_bg.wasm', '/panel_loader.js'):
                            with closing(http.client.HTTPConnection('127.0.0.1', port, timeout=5)) as local:
                                local.request('GET', path)
                                retired = local.getresponse()
                                assert retired.status == 404, (path, retired.status)
                                retired.read()
                finally:
                    code = gateway.stop() if gateway.child is not None else None
                    print(f'Core fixture exit: {code}', flush=True)
            assert code == 0, code
            results.append({'rootEnabled': root_enabled, 'bookmarksEnabled': bookmarks_enabled,
                            'responses': responses, 'canonical': 200, 'coreExit': code})
    (args.out / 'entry-options.json').write_text(json.dumps(results, indent=2) + '\n')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('web', type=Path, help='Web assets matching the Core build')
    parser.add_argument('out', type=Path)
    parser.add_argument('--bundled', action='store_true', help='Serve the Core embedded archive')
    parser.add_argument('--appearance', action='store_true', help='Verify imported and saved Chat companion preferences')
    parser.add_argument('--entry-options', choices=('coexisting', 'retired'),
                        help='Check all four independent root and bookmark opt-out combinations')
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    if args.entry_options:
        check_entry_options(args)
        return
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
                    input=json.dumps({'origin': f'http://127.0.0.1:{port}', 'wasmSha': digest,
                                      'appearance': args.appearance}),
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
