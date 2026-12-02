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
    settings, server_entry, terminal_entry, webhook_entry, graph_entry, browser_entry, skills_entry = (
        assets / f'aleph-checksums-{triple}.txt'
    ).read_text(encoding='utf-8').splitlines()
    revision, terminal_protocol, webhook_protocol, graph_protocol, browser_protocol, skills_protocol = settings.split()

    def verify_binary(name, root, entry):
        digest, asset = entry.split()
        assert asset == f'{name}-{triple}{suffix}', asset
        assert sha256(assets / asset) == digest, asset
        installed = root / f'{name}{suffix}'
        assert sha256(installed) == digest, installed
        print(f'{digest}  {installed}')
        return digest

    verify_binary('aleph-server', installation, server_entry)
    for kind, protocol, entry in (
        ('terminal', terminal_protocol, terminal_entry),
        ('webhook', webhook_protocol, webhook_entry),
        ('graph', graph_protocol, graph_entry),
        ('browser', browser_protocol, browser_entry),
        ('skills', skills_protocol, skills_entry),
    ):
        provider_root = installation
        if installation.name == 'MacOS' and installation.parent.name == 'Contents':
            provider_root = installation.parent / 'Resources'
        provider = provider_root / 'aleph-providers' / kind
        assert (provider / 'default-revision').read_text(encoding='utf-8').strip() == revision, provider
        root = provider / revision
        digest = verify_binary(f'aleph-{kind}-provider', root, entry)
        manifest = json.loads((root / 'manifest.json').read_text(encoding='utf-8'))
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
