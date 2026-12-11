#!/usr/bin/env python3
"""Exercise withdrawal of an in-progress TLS listener on a packaged Core."""

import argparse
import errno
import json
import os
from pathlib import Path
import socket
import tempfile
import time
from urllib.request import HTTPSHandler, ProxyHandler, build_opener

from gateway_authorization import tls_material
from gateway_network_access import (
    LIST, SET, assert_state, boot, desktop_rpc, edit, native_endpoint, setting, status,
)
from gateway_network_live import stop_core, wait_state
from standalone_desktop_ipc import CONFIG


def hold_certificate_reader(certificate):
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        try:
            return os.open(certificate, os.O_WRONLY | os.O_NONBLOCK)
        except OSError as error:
            if error.errno != errno.ENXIO:
                raise
        time.sleep(.05)
    raise AssertionError('TLS certificate FIFO never acquired a reader')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('core', type=Path)
    parser.add_argument('evidence', type=Path)
    args = parser.parse_args()
    args.evidence.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='al-bind-', dir='/tmp') as directory:
        home = Path(directory)
        with socket.socket() as port_reservation:
            port_reservation.bind(('127.0.0.1', 0))
            port = port_reservation.getsockname()[1]
        tls, tls_config = tls_material(home)
        certificate = home / 'cert.pem'
        pem = certificate.read_bytes()
        certificate.unlink()
        os.mkfifo(certificate)
        config = CONFIG.format(port=port).replace('[gateway]\n', '[gateway]\nnetwork_enabled = true\n')
        (home / 'config.toml').write_text(config + tls_config)
        options = ('--desktop-ipc-auto', '--desktop-local', '--desktop-shutdown-stdin')
        with boot(args.core.resolve(), home, args.evidence, 'withdraw-tls-bind', *options) as (process, _):
            endpoint = native_endpoint(args.core.resolve(), home, process)
            with desktop_rpc(endpoint) as rpc:
                initial = status(args.core.resolve(), home)
                assert not initial.get('url'), initial
                writer = hold_certificate_reader(certificate)
                try:
                    starting = assert_state(setting(rpc(LIST, {})), True, False, 'starting')
                    off = rpc(SET, edit(starting, False))
                    assert off['outcome'] == 'applied', off
                    assert_state(wait_state(rpc, 'disabled'), False, False, 'disabled')
                    assert rpc('health', {})
                    os.write(writer, pem)
                finally:
                    os.close(writer)
                certificate.unlink()
                certificate.write_bytes(pem)
                for _ in range(10):
                    observed = status(args.core.resolve(), home)
                    assert observed['desktop_ipc'] == initial['desktop_ipc'] and not observed.get('url'), observed
                    assert_state(setting(rpc(LIST, {})), False, False, 'disabled')
                assert_state(rpc(SET, edit(off['item'], True))['item'], True, True, 'ready')
                final = status(args.core.resolve(), home)
                assert final['pid'] == process.pid and final['desktop_ipc'] == initial['desktop_ipc'], final
                assert final['url'] == f'https://127.0.0.1:{port}', final
                http = build_opener(ProxyHandler({}), HTTPSHandler(context=tls))
                with http.open(final['url'] + '/health', timeout=5) as reply:
                    assert reply.status == 200
                assert rpc('health', {})
            stop_core(process)
            result = {'pid': process.pid, 'exit': process.returncode, 'port': port, 'canceled_tls_binding': True}
            (args.evidence / 'report.json').write_text(json.dumps(result) + '\n')
            print(json.dumps(result))


if __name__ == '__main__':
    main()
