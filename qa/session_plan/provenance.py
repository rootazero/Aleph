"""Bind measured executables to the successful locked build that produced them."""
import argparse
import ast
import shutil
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


def driver_hashes(qa: Path, entries: list[Path]) -> dict[str, str]:
    """Include lazy local imports even if this host skips a platform branch."""
    pending, hashes = set(entries), {}
    while pending:
        path = pending.pop()
        key = str(path.relative_to(qa))
        if key in hashes:
            continue
        hashes[key] = digest(path)
        if path.suffix != '.py':
            continue
        for node in ast.walk(ast.parse(path.read_bytes())):
            if isinstance(node, ast.ImportFrom) and node.module:
                names = [node.module]
            elif isinstance(node, ast.Import):
                names = [alias.name for alias in node.names]
            else:
                continue
            for name in names:
                for root in (path.parent, qa):
                    module = root / (name.replace('.', '/') + '.py')
                    if module.is_file():
                        pending.add(module)
    return dict(sorted(hashes.items()))


def verify_artifacts(folder, hashes):
    for name, expected in hashes.items():
        if digest(folder / name) != expected:
            raise ValueError(f'Binary changed since build: {name}')


def verify_processes(pids):
    if len(pids) != 2 or pids[0] == pids[1] or min(pids) <= 0:
        raise ValueError('Expected two distinct process IDs')


def live_executable(pid: int, expected: Path) -> str:
    if pid <= 0:
        raise ValueError('Invalid process ID')
    if sys.platform == 'darwin':
        import ctypes
        buffer = ctypes.create_string_buffer(4096)
        lib = ctypes.CDLL('/usr/lib/libproc.dylib', use_errno=True)
        if lib.proc_pidpath(pid, buffer, len(buffer)) <= 0:
            raise ValueError(f'Cannot identify process {pid}')
        path = Path(os.fsdecode(buffer.value))
    elif sys.platform.startswith('linux'):
        path = Path(f'/proc/{pid}/exe')
    else:
        raise ValueError('Live executable identity unavailable on this platform')
    if not path.samefile(expected):
        raise ValueError(f'Unexpected executable for {pid}')
    return str(path.resolve(strict=True))


ALLOCATION = Path(__file__).resolve().with_name('allocation.patch')


def source(root, allocation=False):
    def read(*args):
        return subprocess.check_output(args, cwd=root, text=True).strip()
    status = read('git', 'status', '--porcelain', '--untracked-files=all')
    extra = {}
    if allocation:
        actual = subprocess.check_output(['git', '-c', 'diff.suppressBlankEmpty=true', 'diff',
                                          '--no-ext-diff', '--no-color', '--abbrev=12', 'HEAD'], cwd=root)
        if status != 'M src/bin/aleph-server/main.rs' or actual != ALLOCATION.read_bytes():
            raise ValueError('Unexpected allocation source diff')
        extra = dict(allocation_patch=digest(ALLOCATION), diff=hashlib.sha256(actual).hexdigest())
    elif status:
        raise ValueError(f'Uncommitted source: {root}')
    return dict(**extra, revision=read('git', 'rev-parse', 'HEAD'), lock=digest(root / 'Cargo.lock'),
                rust=read('rustc', '-vV'), cargo=read('cargo', '-V'), flags=FLAGS,
                options={k: v for k, v in os.environ.items() if k.startswith('CARGO_PROFILE_')
                         or k in ('RUSTFLAGS', 'CARGO_ENCODED_RUSTFLAGS', 'CARGO_BUILD_TARGET')})


def build(root, allocation=False):
    record = source(root, allocation)
    target = root / 'target'
    tmp = target / 'tmp'
    tmp.mkdir(exist_ok=True, parents=True)
    subprocess.run(['cargo', 'build', *FLAGS], cwd=root, check=True,
                   env=dict(os.environ, CARGO_TARGET_DIR=str(target), TMPDIR=str(tmp)))
    if source(root, allocation) != record:
        raise ValueError('Source changed during compilation')
    record['hashes'] = {name: digest(target / 'release' / name) for name in BINS}
    (target / 'plan-build.json').write_text(json.dumps(record, indent=2))


def verify_build(root, allocation=False):
    record = json.loads((root / 'target/plan-build.json').read_text())
    if set(record['hashes']) != set(BINS) or record != dict(source(root, allocation), hashes=record['hashes']):
        raise ValueError(f'Stale build: {root}')
    verify_artifacts(root / 'target/release', record['hashes'])
    return record


def allocation_build(root, twin, patch):
    parent = Path(__file__).resolve().parents[3]
    if (parent.name != '.worktrees' or root.parent != parent or twin.is_symlink()
            or twin.resolve().parent != parent or not twin.name.startswith('session-plan-spill-count.')
            or not twin.is_dir() or any(twin.iterdir()) or patch.resolve() != ALLOCATION):
        raise ValueError('Expected a new private allocation tree and canonical patch')
    record = source(root)
    twin = twin.resolve()
    subprocess.run(['git', 'worktree', 'add', '--detach', str(twin), record['revision']], cwd=root, check=True)
    subprocess.run(['git', 'apply', '--check', str(ALLOCATION)], cwd=twin, check=True)
    subprocess.run(['git', 'apply', str(ALLOCATION)], cwd=twin, check=True)
    source(twin, True)
    cache = twin / 'target/cargo-home'
    for name in ('registry', 'git'):
        old = root / 'target/cargo-home' / name
        if old.is_dir():
            shutil.copytree(old, cache / name, symlinks=True)
    os.environ['CARGO_HOME'] = str(cache)
    build(twin, True)
    print(json.dumps(dict(tree=str(twin), identity=verify_build(twin, True))))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('root', type=Path, nargs='?')
    parser.add_argument('--allocation-source', type=Path)
    parser.add_argument('--allocation-tree', type=Path)
    parser.add_argument('--patch', type=Path)
    args = parser.parse_args()
    if args.root and not any((args.allocation_source, args.allocation_tree, args.patch)):
        build(args.root.resolve())
    elif not args.root and all((args.allocation_source, args.allocation_tree, args.patch)):
        allocation_build(args.allocation_source.resolve(), args.allocation_tree, args.patch)
    else:
        parser.error('Specify ROOT or all three allocation options')
