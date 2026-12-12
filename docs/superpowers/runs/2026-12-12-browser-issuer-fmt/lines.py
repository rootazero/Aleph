"""Count physical lines from git blobs at two revisions, including vendor and tests."""
from pathlib import PurePosixPath
import subprocess
import sys


def rust_tree(rev):
    records = subprocess.check_output(['git', 'ls-tree', '-rz', rev]).split(b'\0')
    paths = {}
    for record in records:
        if not record.endswith(b'.rs'):
            continue
        meta, path = record.split(b'\t', 1)
        mode, kind, blob = meta.split()
        if kind == b'blob' and mode.startswith(b'100'):
            paths[path.decode()] = blob
    return paths


def browser(path):
    return (path.startswith(('src/browser/live/', 'crates/aleph-browser-provider/src/browser/live/'))
            or PurePosixPath(path).match('src/gateway/server/browser*viewer*.rs'))


def main(base, candidate):
    trees = [rust_tree(rev) for rev in (base, candidate)]
    paths = set(trees[0]) | set(trees[1])
    sizes = {}
    with subprocess.Popen(['git', 'cat-file', '--batch'], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE) as process:
        for blob in set(trees[0].values()) | set(trees[1].values()):
            process.stdin.write(blob + b'\n')
            process.stdin.flush()
            key, kind, size = process.stdout.readline().split()
            if key != blob or kind != b'blob':
                raise ValueError(blob)
            data = process.stdout.read(int(size))
            if len(data) != int(size) or process.stdout.read(1) != b'\n':
                raise ValueError('Incomplete git blob')
            sizes[key] = data.count(b'\n') + int(bool(data) and not data.endswith(b'\n'))
        process.stdin.close()
        if process.wait():
            raise RuntimeError('git cat-file failed')
    for name, scope in [('workspace', paths), ('browser', set(filter(browser, paths)))]:
        before, after = [sum(sizes[tree[p]] for p in scope if p in tree) for tree in trees]
        print(f'{name} paths={len(scope)} base={before} new={after} delta={after - before:+d}')


if __name__ == '__main__':
    main(*sys.argv[1:])
