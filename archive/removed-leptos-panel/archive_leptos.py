#!/usr/bin/env python3
"""Create and verify source archives from an explicit selection of Git trees."""

import argparse
from contextlib import ExitStack
import gzip
import hashlib
import io
import json
from pathlib import Path
import re
import stat
import subprocess
import tarfile
import tempfile


ARCHIVES = {
    'source': 'aleph-leptos-panel-pre-removal.tar.gz',
}
# Tracked dist files are build output, not original source. They stay in the
# manifest for Git provenance but are never packed into an archive; their bytes
# remain recoverable from the recorded source commit, tree and blob id.
DIST_PREFIX = 'interfaces/webchat/dist/'
GIT_MODES = {'100644': 0o644, '100755': 0o755}


def git(*args):
    return subprocess.check_output(['git', *args])


def sha256(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def check_path(path):
    if any(part in ('', '.', '..', '.git') for part in path.split('/')) or any(
        character in '\\:' or ord(character) < 32 for character in path
    ):
        raise ValueError(f'Invalid archive path {path!r}')


def record_selection(selection):
    entries = {}
    for group in selection:
        revision = group['revision']
        if re.fullmatch(r'(?:[0-9a-f]{40}|[0-9a-f]{64})', revision) is None:
            raise ValueError(f'Expected a full Git commit ID, got {revision!r}')
        disposition = group.get('disposition', 'deleted')
        if disposition not in ('deleted', 'preimage'):
            raise ValueError(f'Unknown archive disposition {disposition!r}')
        commit = git('rev-parse', '--verify', '--end-of-options', f'{revision}^{{commit}}').decode().strip()
        if commit != revision:
            raise ValueError(f'Archive revision must identify a commit: {revision!r}')
        tree = git('rev-parse', '--verify', f'{commit}^{{tree}}').decode().strip()
        for scope in group['paths']:
            check_path(scope)
            raw = git('--literal-pathspecs', 'ls-tree', '-r', '-l', '-z', '--full-tree', commit, '--', scope)
            rows = raw.rstrip(b'\0').split(b'\0') if raw else []
            if not rows:
                raise ValueError(f'No files for {scope!r} in {commit}')
            for row in rows:
                metadata, raw_path = row.decode().split('\t', 1)
                check_path(raw_path)
                if raw_path in entries:
                    raise ValueError(f'Duplicate archive path {raw_path!r}')
                mode, kind, blob, size = metadata.split()
                if kind != 'blob' or mode not in GIT_MODES:
                    raise ValueError(f'Unsupported Git entry {raw_path!r} ({mode} {kind})')
                tracked_dist = raw_path.startswith(DIST_PREFIX)
                entries[raw_path] = {
                    'path': raw_path, 'source_commit': commit, 'source_tree': tree,
                    'git_mode': mode, 'git_blob': blob, 'size': int(size),
                    'removal_slice': group['removal_slice'], 'disposition': disposition,
                    'archive': None if tracked_dist else ARCHIVES['source'],
                }
                if tracked_dist:
                    entries[raw_path]['provenance'] = 'git-blob'
                if 'replacement' in group:
                    entries[raw_path]['replacement'] = group['replacement']
    return [entries[path] for path in sorted(entries)]


def git_blob(batch, entry):
    expected = f"{entry['git_blob']} blob {entry['size']}\n".encode()
    batch.stdin.write((entry['git_blob'] + '\n').encode())
    batch.stdin.flush()
    header = batch.stdout.readline()
    if header != expected:
        raise ValueError(f"Unexpected Git object header for {entry['path']!r}: {header!r}")
    data = batch.stdout.read(entry['size'])
    if len(data) != entry['size'] or batch.stdout.read(1) != b'\n':
        raise ValueError(f"Truncated Git object for {entry['path']!r}")
    return data


def create_archive(entries, output):
    output.mkdir()
    with ExitStack() as stack:
        batch = stack.enter_context(subprocess.Popen(
            ['git', 'cat-file', '--batch'], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        ))
        writers = {}
        for archive in sorted({entry['archive'] for entry in entries if entry['archive']}):
            target = stack.enter_context((output / archive).open('xb'))
            zipped = stack.enter_context(gzip.GzipFile(filename='', fileobj=target, mode='wb', mtime=0))
            writers[archive] = stack.enter_context(tarfile.open(format=tarfile.PAX_FORMAT, fileobj=zipped, mode='w|'))
        for entry in entries:
            data = git_blob(batch, entry)
            entry['sha256'] = hashlib.sha256(data).hexdigest()
            if entry['archive'] is None:
                continue
            member = tarfile.TarInfo(entry['path'])
            member.size = entry['size']
            member.mode = GIT_MODES[entry['git_mode']]
            writers[entry['archive']].addfile(member, io.BytesIO(data))
        batch.stdin.close()
        if batch.wait() != 0:
            raise RuntimeError('git cat-file failed')
    manifest_path = output / 'MANIFEST.json'
    manifest_path.write_text(json.dumps({'manifest_version': 1, 'files': entries}, indent=2) + '\n', encoding='utf-8')
    names = sorted({'MANIFEST.json', *writers})
    (output / 'SHA256SUMS').write_text(''.join(f'{sha256(output / name)}  {name}\n' for name in names), encoding='ascii')


def verify(entries, output):
    manifest = json.loads((output / 'MANIFEST.json').read_text(encoding='utf-8'))
    if manifest['manifest_version'] != 1:
        raise ValueError('Unknown manifest format')
    listed = manifest['files']
    if [{key: value for key, value in entry.items() if key != 'sha256'} for entry in listed] != entries:
        raise ValueError('Manifest does not match the selected Git objects')
    names = sorted({'MANIFEST.json', *(entry['archive'] for entry in listed if entry['archive'])})
    expected_sums = ''.join(f'{sha256(output / name)}  {name}\n' for name in names)
    if (output / 'SHA256SUMS').read_text(encoding='ascii') != expected_sums:
        raise ValueError('Archive checksum mismatch')
    with tempfile.TemporaryDirectory(prefix='aleph-leptos-archive-') as directory, subprocess.Popen(
        ['git', 'cat-file', '--batch'], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
    ) as batch:
        for archive in sorted({entry['archive'] for entry in listed if entry['archive']}):
            members = [entry for entry in listed if entry['archive'] == archive]
            with tarfile.open(output / archive, 'r|gz') as reader:
                for member, entry in zip(reader, members, strict=True):
                    check_path(member.name)
                    expected_metadata = (entry['path'], entry['size'], GIT_MODES[entry['git_mode']])
                    if not member.isfile() or (member.name, member.size, member.mode) != expected_metadata:
                        raise ValueError(f'Unexpected tar member {member.name!r}')
                    if any((member.uid, member.gid, member.uname, member.gname, member.mtime)):
                        raise ValueError(f'Non-normalized tar metadata for {member.name!r}')
                    extracted = Path(directory) / member.name
                    extracted.parent.mkdir(parents=True, exist_ok=True)
                    archived = reader.extractfile(member).read()
                    with extracted.open('xb') as stream:
                        stream.write(archived)
                    extracted.chmod(member.mode)
                    data = git_blob(batch, entry)
                    if archived != data or sha256(extracted) != entry['sha256'] or stat.S_IMODE(extracted.stat().st_mode) != member.mode:
                        raise ValueError(f'Extracted file differs from Git source: {member.name!r}')
        for entry in listed:
            if entry['archive'] is not None:
                continue
            if hashlib.sha256(git_blob(batch, entry)).hexdigest() != entry['sha256']:
                raise ValueError(f"Git blob differs from manifest digest: {entry['path']!r}")
        batch.stdin.close()
        if batch.wait() != 0:
            raise RuntimeError('git cat-file failed')


def verify_staged_removal(entries, before, require_all_preimages=False):
    changes = git('diff', '--cached', '--raw', '--no-abbrev', '-z', '--no-renames', before, '--')
    fields = changes[:-1].decode().split('\0') if changes else []
    staged = {}
    for metadata, path in zip(fields[::2], fields[1::2], strict=True):
        old_mode, _, old_blob, _, status = metadata.removeprefix(':').split()
        staged[path] = (status, old_mode, old_blob)
    retired = {entry['path'] for entry in entries if entry['disposition'] == 'deleted'}
    removed = {path for path, (status, _, _) in staged.items() if status == 'D'}
    if retired != removed:
        raise ValueError(
            f'Archive and staged deletions differ. Missing from archive: {sorted(removed - retired)}. '
            f'Not staged for deletion: {sorted(retired - removed)}.'
        )
    if require_all_preimages:
        preimages = {entry['path'] for entry in entries if entry['disposition'] == 'preimage'}
        modified = {path for path, (status, _, _) in staged.items() if status in ('M', 'T')}
        if missing := modified - preimages:
            raise ValueError(f'Staged modifications lack archive preimages: {sorted(missing)}')

    stale = []
    for entry in entries:
        expected_status = ('D',) if entry['disposition'] == 'deleted' else ('M', 'T')
        status, mode, blob = staged.get(entry['path'], (None, None, None))
        if status not in expected_status or (mode, blob) != (entry['git_mode'], entry['git_blob']):
            stale.append(entry['path'])
    if stale:
        raise ValueError(f'Archive sources differ from the index comparison preimages: {sorted(stale)}')
    print(f'Checked {len(removed)} staged deletions and {len(entries) - len(removed)} modified preimages')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('operation', choices=['create', 'verify'])
    parser.add_argument('selection', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--against', metavar='COMMIT', help='Compare the index with the commit before removal')
    parser.add_argument('--require-all-preimages', action='store_true',
                        help='Require a preimage for every staged modification when comparing the index')
    args = parser.parse_args()
    if args.against and args.operation != 'verify':
        parser.error('--against requires verify')
    if args.require_all_preimages and not args.against:
        parser.error('--require-all-preimages requires --against')
    entries = record_selection(json.loads(args.selection.read_text(encoding='utf-8')))
    if not entries:
        raise ValueError('Empty Git selection')
    if args.operation == 'create':
        create_archive(entries, args.output)
    else:
        verify(entries, args.output)
        if args.against:
            before = git('rev-parse', '--verify', '--end-of-options', f'{args.against}^{{commit}}').decode().strip()
            verify_staged_removal(entries, before, args.require_all_preimages)
    print(f'{args.operation}: {len(entries)} files, {sum(entry["size"] for entry in entries)} bytes')


if __name__ == '__main__':
    main()
