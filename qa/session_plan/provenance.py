"""Bind measured executables to the successful locked build that produced them."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys


FLAGS = ['--locked', '--release', '-p', 'alephcore', '--bin', 'aleph-server',
         '-p', 'aleph-tui', '--bin', 'aleph-tui']
BINS = ('aleph-server', 'aleph-tui')


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def verify_artifacts(folder, hashes):
    for name, expected in hashes.items():
        if digest(folder / name) != expected:
            raise ValueError(f'Binary changed since build: {name}')


def verify_processes(pids):
    if len(pids) != 2 or pids[0] == pids[1] or min(pids) <= 0:
        raise ValueError('Expected two distinct process IDs')


def source(root):
    def read(*args):
        return subprocess.check_output(args, cwd=root, text=True).strip()
    if read('git', 'status', '--porcelain'):
        raise ValueError(f'Uncommitted source: {root}')
    return dict(revision=read('git', 'rev-parse', 'HEAD'), lock=digest(root / 'Cargo.lock'),
                rust=read('rustc', '-vV'), cargo=read('cargo', '-V'), flags=FLAGS,
                options={k: v for k, v in os.environ.items() if k.startswith('CARGO_PROFILE_')
                         or k in ('RUSTFLAGS', 'CARGO_ENCODED_RUSTFLAGS', 'CARGO_BUILD_TARGET')})


def build(root):
    record = source(root)
    target = root / 'target'
    tmp = target / 'tmp'
    tmp.mkdir(exist_ok=True, parents=True)
    subprocess.run(['cargo', 'build', *FLAGS], cwd=root, check=True,
                   env=dict(os.environ, CARGO_TARGET_DIR=str(target), TMPDIR=str(tmp)))
    if source(root) != record:
        raise ValueError('Source changed during compilation')
    record['hashes'] = {name: digest(target / 'release' / name) for name in BINS}
    (target / 'plan-build.json').write_text(json.dumps(record, indent=2))


def verify_build(root):
    record = json.loads((root / 'target/plan-build.json').read_text())
    if set(record['hashes']) != set(BINS) or record != dict(source(root), hashes=record['hashes']):
        raise ValueError(f'Stale build: {root}')
    verify_artifacts(root / 'target/release', record['hashes'])
    return record


if __name__ == '__main__':
    build(Path(sys.argv[1]).resolve())
