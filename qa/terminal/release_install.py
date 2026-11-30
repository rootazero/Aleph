"""Verify one extracted release archive or NSH-installed payload against its assets."""

import argparse
import hashlib
import json
from pathlib import Path


PLATFORMS = {
    'aarch64-apple-darwin': ('macos-aarch64', ''),
    'x86_64-unknown-linux-gnu': ('linux-x86_64', ''),
    'x86_64-pc-windows-msvc': ('windows-x86_64', '.exe'),
}


def sha256(path):
    with path.open('rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()


def verify(installation, assets, triple):
    platform, suffix = PLATFORMS[triple]
    server_root = installation
    provider_root = installation
    if triple == 'aarch64-apple-darwin' and installation.suffix == '.app':
        server_root = installation / 'Contents' / 'MacOS'
        provider_root = installation / 'Contents' / 'Resources'
    terminal = provider_root / 'aleph-providers' / 'terminal'
    revision = (terminal / 'default-revision').read_text(encoding='utf-8').strip()
    settings, server_entry, companion_entry = (assets / f'aleph-checksums-{triple}.txt').read_text(encoding='utf-8').splitlines()
    release_revision, protocol = settings.split()
    assert revision == release_revision, (revision, release_revision)
    manifest = json.loads((terminal / revision / 'manifest.json').read_text(encoding='utf-8'))
    for name, root, entry in (
        ('aleph-server', server_root, server_entry),
        ('aleph-terminal-provider', terminal / revision, companion_entry),
    ):
        digest, asset = entry.split()
        assert asset == f'{name}-{triple}{suffix}', asset
        assert sha256(assets / asset) == digest, asset
        installed = root / f'{name}{suffix}'
        assert sha256(installed) == digest, installed
        print(f'{digest}  {installed}')
    assert manifest == {
        'revision': revision, 'platform': platform, 'protocol': int(protocol), 'sha256': digest,
    }, manifest


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('installation', type=Path)
    parser.add_argument('assets', type=Path)
    parser.add_argument('triple', choices=PLATFORMS)
    args = parser.parse_args()
    verify(args.installation, args.assets, args.triple)
