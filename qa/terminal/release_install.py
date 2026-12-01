"""Verify one extracted release archive or NSH-installed payload against its assets."""

import argparse
import hashlib
import json
import re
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
    settings, server_entry, *provider_entries = (
        assets / f'aleph-checksums-{triple}.txt'
    ).read_text(encoding='utf-8').splitlines()
    revision, *protocols = settings.split()
    if not re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+', revision) or len(revision) > 128:
        raise ValueError('Invalid release revision')
    if not 2 <= len(protocols) <= 4 or len(protocols) != len(provider_entries):
        raise ValueError('Missing or unexpected provider metadata')
    for protocol in protocols:
        if not re.fullmatch(r'[1-9][0-9]{0,4}', protocol) or int(protocol) > 65535:
            raise ValueError('Invalid provider protocol')

    def verify_binary(name, root, entry):
        digest, asset = entry.split()
        if asset != f'{name}-{triple}{suffix}' or sha256(assets / asset) != digest:
            raise ValueError(f'Invalid release asset or digest for {name}')
        installed = root / f'{name}{suffix}'
        if sha256(installed) != digest:
            raise ValueError(f'Installed binary digest mismatch for {installed}')
        print(f'{digest}  {installed}')
        return digest

    verify_binary('aleph-server', installation, server_entry)
    for kind, protocol, entry in zip(('terminal', 'webhook', 'graph', 'feishu'), protocols, provider_entries):
        provider_root = installation
        if installation.name == 'MacOS' and installation.parent.name == 'Contents':
            provider_root = installation.parent / 'Resources'
        provider = provider_root / 'aleph-providers' / kind
        if (provider / 'default-revision').read_text(encoding='utf-8').strip() != revision:
            raise ValueError(f'Invalid default provider revision for {provider}')
        root = provider / revision
        digest = verify_binary(f'aleph-{kind}-provider', root, entry)
        manifest = json.loads((root / 'manifest.json').read_text(encoding='utf-8'))
        if manifest != {
            'revision': revision, 'platform': platform, 'protocol': int(protocol), 'sha256': digest,
        }:
            raise ValueError(f'Invalid provider manifest for {provider}')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('installation', type=Path)
    parser.add_argument('assets', type=Path)
    parser.add_argument('triple', choices=PLATFORMS)
    args = parser.parse_args()
    verify(args.installation, args.assets, args.triple)
