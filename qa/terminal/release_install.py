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
    if triple == 'aarch64-apple-darwin' and installation.suffix == '.app':
        server_root = installation / 'Contents' / 'MacOS'
    provider_root = server_root
    if triple == 'aarch64-apple-darwin' and server_root.parts[-2:] == ('Contents', 'MacOS'):
        provider_root = server_root.parent / 'Resources'

    settings, server_entry, terminal_entry, computer_use_entry, webhook_entry, graph_entry, *extra = (
        assets / f'aleph-checksums-{triple}.txt'
    ).read_text(encoding='utf-8').splitlines()
    revision, terminal_protocol, computer_use_protocol, webhook_protocol, graph_protocol = settings.split()
    assert len(extra) == int(triple == 'aarch64-apple-darwin'), extra

    def verify_binary(name, root, entry):
        digest, asset = entry.split()
        assert asset == f'{name}-{triple}{suffix}', asset
        assert sha256(assets / asset) == digest, asset
        installed = root / f'{name}{suffix}'
        assert sha256(installed) == digest, installed
        print(f'{digest}  {installed}')
        return digest

    verify_binary('aleph-server', server_root, server_entry)
    for kind, protocol, entry in (
        ('terminal', terminal_protocol, terminal_entry),
        ('computer-use', computer_use_protocol, computer_use_entry),
        ('webhook', webhook_protocol, webhook_entry),
        ('graph', graph_protocol, graph_entry),
    ):
        provider = provider_root / 'aleph-providers' / kind
        assert (provider / 'default-revision').read_text(encoding='utf-8').strip() == revision, provider
        root = provider / revision
        digest = verify_binary(f'aleph-{kind}-provider', root, entry)
        expected = {'revision': revision, 'platform': platform, 'protocol': int(protocol), 'sha256': digest}
        if kind == 'computer-use' and extra:
            helper_digest, helper_asset = extra[0].split()
            assert helper_asset == f'aleph-bridge-{triple}', helper_asset
            assert sha256(assets / helper_asset) == helper_digest, helper_asset
            helper = root / 'AlephBridge'
            assert sha256(helper) == helper_digest, helper
            print(f'{helper_digest}  {helper}')
            expected['helper_sha256'] = helper_digest
        manifest = json.loads((root / 'manifest.json').read_text(encoding='utf-8'))
        assert manifest == expected, manifest


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('installation', type=Path)
    parser.add_argument('assets', type=Path)
    parser.add_argument('triple', choices=PLATFORMS)
    args = parser.parse_args()
    verify(args.installation, args.assets, args.triple)
