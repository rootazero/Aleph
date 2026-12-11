#!/usr/bin/env python3
"""Observe Gateway publication and withdrawal with the native macOS DNS-SD client."""

import argparse
from contextlib import ExitStack, contextmanager
import os
from pathlib import Path
import pty
import re
import select
import socket
import subprocess
import tempfile
import time

from gateway_network_access import LIST, SET, boot, desktop_rpc, edit, native_endpoint, setting
from standalone_desktop_ipc import CONFIG


@contextmanager
def browse(mode):
    master, slave = pty.openpty()
    try:
        with subprocess.Popen(
            ['dns-sd', mode, '_aleph._tcp', 'local.'],
            stdin=subprocess.DEVNULL, stdout=slave, stderr=slave,
        ) as process:
            os.close(slave)
            slave = None
            try:
                yield master
            finally:
                if process.poll() is None:
                    process.terminate()
                    try:
                        process.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        process.kill()
    finally:
        if slave is not None:
            os.close(slave)
        os.close(master)


def sample(monitors, seconds):
    buffers = {fd: bytearray() for fd in monitors}
    deadline = time.monotonic() + seconds
    while (remaining := deadline - time.monotonic()) > 0:
        readers, _, _ = select.select(monitors, [], [], remaining)
        for fd in readers:
            buffers[fd].extend(os.read(fd, 65536))
    return [buffers[fd].decode(errors='replace') for fd in monitors]


def service_records(output, action):
    pattern = rf'\b{action}\s+\d+\s+(\d+)\s+local\.\s+_aleph\._tcp\.\s+(.+)'
    return {(interface, name.strip()) for interface, name in re.findall(pattern, output)}


def resolved_names(output, port):
    pattern = rf'^(\S+)\._aleph\._tcp\.?\s+SRV\s+\d+\s+\d+\s+{port}\s'
    escaped = re.findall(pattern, output, re.MULTILINE)
    return {re.sub(r'\\(\d{3})', lambda match: chr(int(match[1])), name) for name in escaped}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('evidence', type=Path)
    args = parser.parse_args()
    server = args.server.resolve(strict=True)
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='al-mdns-', dir='/tmp') as directory, ExitStack() as stack:
        home = Path(directory)
        with socket.socket() as listener:
            listener.bind(('127.0.0.1', 0))
            port = listener.getsockname()[1]
        config = CONFIG.format(port=port).replace('127.0.0.1', '0.0.0.0', 1)
        (home / 'config.toml').write_text(config + '\n[gateway.tls]\nenabled = true\n')
        monitors = [stack.enter_context(browse(mode)) for mode in ('-B', '-Z')]
        with boot(server, home, evidence, 'mdns-core', '--desktop-ipc-auto',
                  '--desktop-local', '--desktop-shutdown-stdin') as (process, _log):
            endpoint = native_endpoint(server, home, process)
            with desktop_rpc(endpoint) as rpc:
                before = sample(monitors, 2)
                receipt = rpc(SET, edit(setting(rpc(LIST, {})), True))
                enabled = sample(monitors, 5)
                disabled_receipt = rpc(SET, edit(receipt['item'], False))
                disabled = sample(monitors, 5)
                process.stdin.write(b'\n')
                process.stdin.flush()
                core_exit = process.wait(timeout=10)
        for stage, outputs in [('before', before), ('enabled', enabled), ('disabled', disabled)]:
            (evidence / f'mdns-{stage}.log').write_text('\n'.join(outputs))
        assert core_exit == 0, core_exit
        assert receipt['outcome'] == disabled_receipt['outcome'] == 'applied'
        assert not resolved_names(before[1], port), before[1]
        names = resolved_names(enabled[1], port)
        added = {record for record in service_records(enabled[0], 'Add') if record[1] in names}
        removed = service_records(disabled[0], 'Rmv')
        assert added and added <= removed, (port, names, added, removed)
        print(f'Core PID {process.pid}, exit {core_exit}, SRV port {port}, withdrawn {sorted(added)}')


if __name__ == '__main__':
    main()
