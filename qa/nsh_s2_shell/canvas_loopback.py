#!/usr/bin/env python3
"""Exercise persistent NSH Canvas edits against an isolated Core."""
import argparse
import base64
import json
import os
import re
from pathlib import Path
import struct
import subprocess
import sys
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


def generation_turn(messages, tools):
    if 'canvas' not in tools or 'qa_canvas_insert' in json.dumps(messages):
        return None
    for message in reversed(messages):
        if message.get('role') != 'user':
            continue
        content = message.get('content', '')
        texts = [content] if isinstance(content, str) else [
            block.get('text', '') for block in content if block.get('type') == 'text'
        ]
        for text in texts:
            match = re.search(r'\[canvas\] Generate an image for frame ([\w-]+) on canvas (cv-[\w-]+)\.\n'
                              r'Prompt: Fixture green square\n', text)
            if match:
                frame_id, canvas_id = match.groups()
                placement = {'frame_id': frame_id}
            else:
                match = re.search(r'\[canvas\] Regenerate the image sample-asset on canvas (cv-[\w-]+) ', text)
                if not match:
                    continue
                canvas_id = match.group(1)
                placement = {'x': 120, 'y': 16, 'w': 64, 'h': 64}
            data = base64.b64encode(sample_png()).decode('ascii')
            return ('qa_canvas_insert', 'canvas', {
                'action': 'insert_image', 'canvas_id': canvas_id, **placement,
                'location': f'data:image/png;base64,{data}',
            })
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('server', 'assets', 'evidence'):
        parser.add_argument(name, type=Path)
    scenario = parser.add_mutually_exclusive_group()
    scenario.add_argument('--image', action='store_true')
    scenario.add_argument('--image-upload', action='store_true')
    scenario.add_argument('--html', action='store_true')
    scenario.add_argument('--realtime', action='store_true')
    scenario.add_argument('--generate', action='store_true')
    scenario.add_argument('--annotate', action='store_true')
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
        provider = None
        if args.generate or args.annotate:
            sys.path.insert(0, str(scratch.parent / 'nsh_s3_chat'))
            from fixture_provider import install

            provider = install(aleph, root / 'desktop.ready', root / 'desktop.release', root / 'web.release',
                               evidence / 'provider.log', tool_turn=generation_turn)
        with (evidence / 'gateway.log').open('w') as log:
            gateway = Gateway(server, root, env, port, log)
            try:
                gateway.start()
                fixture = {
                    'origin': f'http://127.0.0.1:{port}',
                    'html': args.html,
                    'realtime': args.realtime,
                    'generate': args.generate,
                    'annotate': args.annotate,
                }
                if args.image or args.image_upload or args.annotate:
                    fixture['image'] = base64.b64encode(sample_png()).decode('ascii')
                    fixture['upload'] = args.image_upload
                subprocess.run(['node', str(scratch / 'canvas_loopback.cjs')], check=True, text=True,
                               input=json.dumps(fixture), timeout=90)
            finally:
                code = gateway.stop() if gateway.child is not None else None
                (evidence / 'core.exit').write_text(f'{code}\n')
                if provider is not None:
                    provider.shutdown()
                    provider.server_close()
        assert code == 0, code


if __name__ == '__main__':
    main()
