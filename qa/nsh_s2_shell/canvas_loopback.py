#!/usr/bin/env python3
"""Exercise persistent NSH Canvas edits against an isolated Core."""
import argparse
import base64
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile
import zlib

scratch = Path(__file__).resolve().parent
from run import Gateway, fixture_port, write_config


def sample_png():
    def chunk(kind, data):
        body = kind + data
        return struct.pack('!I', len(data)) + body + struct.pack('!I', zlib.crc32(body))

    return b'\x89PNG\r\n\x1a\n' + b''.join([
        chunk(b'IHDR', struct.pack('!IIBBBBB', 4, 4, 8, 2, 0, 0, 0)),
        chunk(b'tEXt', b'Comment\0' + b'P' * (50 * 1024)),
        chunk(b'IDAT', zlib.compress((b'\0' + bytes([7, 185, 74]) * 4) * 4)),
        chunk(b'IEND', b''),
    ])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('server', 'assets', 'evidence'):
        parser.add_argument(name, type=Path)
    scenario = parser.add_mutually_exclusive_group()
    scenario.add_argument('--image', action='store_true')
    scenario.add_argument('--image-upload', action='store_true')
    args = parser.parse_args()
    server, assets, evidence = (path.resolve() for path in (args.server, args.assets, args.evidence))
    evidence.mkdir(mode=0o700, parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory(prefix='aleph-nsh-canvas-') as temp:
        root = Path(temp)
        home = root / 'home'
        aleph = home / '.aleph'
        aleph.mkdir(mode=0o700, parents=True)
        env = os.environ | {'HOME': str(home), 'ALEPH_HOME': str(aleph), 'NO_PROXY': '127.0.0.1'}
        port = fixture_port()
        write_config(aleph, port, assets)
        config = aleph / 'config.toml'
        config.write_text(config.read_text().replace('[gateway.tls]\nenabled = true', '[gateway.tls]\nenabled = false'))
        with (evidence / 'gateway.log').open('w') as log:
            gateway = Gateway(server, root, env, port, log)
            try:
                gateway.start()
                fixture = {'origin': f'http://127.0.0.1:{port}'}
                if args.image or args.image_upload:
                    fixture['image'] = base64.b64encode(sample_png()).decode('ascii')
                    fixture['upload'] = args.image_upload
                subprocess.run(['node', str(scratch / 'canvas_loopback.cjs')], check=True, text=True,
                               input=json.dumps(fixture), timeout=90)
            finally:
                code = gateway.stop() if gateway.child is not None else None
                (evidence / 'core.exit').write_text(f'{code}\n')
        assert code == 0, code


if __name__ == '__main__':
    main()
