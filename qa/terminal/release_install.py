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
    server_root = installation
    if triple == 'aarch64-apple-darwin' and installation.suffix == '.app':
        server_root = installation / 'Contents' / 'MacOS'
    provider_root = server_root
    if triple == 'aarch64-apple-darwin' and server_root.parts[-2:] == ('Contents', 'MacOS'):
        provider_root = server_root.parent / 'Resources'


    settings, server_entry, *provider_entries = (
        assets / f'aleph-checksums-{triple}.txt'
    ).read_text(encoding='utf-8').splitlines()
    revision, *protocols = settings.split()
    if not re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+', revision) or len(revision) > 128:
        raise ValueError('Invalid release revision')
    kinds = (
        'terminal', 'computer-use', 'webhook', 'graph', 'a2a', 'feishu',
        'browser', 'skills', 'subagents', 'sandbox', 'voice', 'mcp',
    )
    helper_entry = provider_entries.pop() if triple == 'aarch64-apple-darwin' and provider_entries else None
    if (triple == 'aarch64-apple-darwin' and helper_entry is None
            or not 4 <= len(protocols) <= len(kinds) or len(protocols) != len(provider_entries)):
        raise ValueError('Missing or unexpected provider metadata')
    for protocol in protocols:
        if not re.fullmatch(r'[1-9][0-9]{0,4}', protocol) or int(protocol) > 65535:
            raise ValueError('Invalid provider protocol')


    def verify_binary(name, root, entry):
        digest, asset = entry.split()
        asset_path = assets / asset
        if asset != f'{name}-{triple}{suffix}' or not asset_path.is_file() or sha256(asset_path) != digest:
            raise ValueError(f'Invalid release asset or digest for {name}')
        installed = root / f'{name}{suffix}'
        if sha256(installed) != digest:
            raise ValueError(f'Installed binary digest mismatch for {installed}')
        print(f'{digest}  {installed}')
        return digest

    provider_assets = {f'aleph-{kind}-provider-{triple}{suffix}': kind for kind in kinds}
    declared_kinds = tuple(
        provider_assets.get(asset) for _, asset in (entry.split() for entry in provider_entries)
    )
    declared_set = set(declared_kinds)
    if (declared_kinds[:4] != kinds[:4]
            or declared_kinds != tuple(kind for kind in kinds if kind in declared_set)):
        raise ValueError('Missing or unexpected provider metadata')

    verify_binary('aleph-server', server_root, server_entry)
    for kind, protocol, entry in zip(declared_kinds, protocols, provider_entries, strict=True):
        provider = provider_root / 'aleph-providers' / kind
        if kind != 'a2a' and (provider / 'default-revision').read_text(encoding='utf-8').strip() != revision:
            raise ValueError(f'Invalid default provider revision for {provider}')
        root = provider / revision
        digest = verify_binary(f'aleph-{kind}-provider', root, entry)
        expected = {'revision': revision, 'platform': platform, 'protocol': int(protocol), 'sha256': digest}
        if kind == 'computer-use' and helper_entry:
            helper_digest, helper_asset = helper_entry.split()
            if helper_asset != f'aleph-bridge-{triple}' or sha256(assets / helper_asset) != helper_digest:
                raise ValueError('Invalid release asset or digest for AlephBridge')
            helper = root / 'AlephBridge'
            if sha256(helper) != helper_digest:
                raise ValueError(f'Installed binary digest mismatch for {helper}')
            print(f'{helper_digest}  {helper}')
            expected['helper_sha256'] = helper_digest
        manifest = json.loads((root / 'manifest.json').read_text(encoding='utf-8'))
        if manifest != expected:
            raise ValueError(f'Invalid provider manifest for {provider}')




if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('installation', type=Path)
    parser.add_argument('assets', type=Path)
    parser.add_argument('triple', choices=PLATFORMS)
    args = parser.parse_args()
    verify(args.installation, args.assets, args.triple)
