"""Check the history introduced since the supplied base, including merged branches."""
import os
import subprocess
import sys

LIMIT = 5 * 1024**2
ARTIFACTS = (b'.wasm', b'.br', b'.dylib', b'.dylib.new', b'.exe', b'.dll', b'.so',
             b'.o', b'.a', b'.rlib', b'.pyc', b'.class', b'.jar', b'.zip', b'.7z',
             b'.rar', b'.tgz', b'.bin', b'.pdb')


def git(*args, data=None, allowed=(0,)):
    result = subprocess.run(['git', *args], input=data, stdout=subprocess.PIPE)
    if result.returncode not in allowed:
        raise SystemExit(f'git {args[0]} failed ({result.returncode})')
    return result.stdout


def main(base):
    if git('rev-parse', '--is-shallow-repository').strip() != b'false':
        raise SystemExit('Full history required')
    base = git('rev-parse', '--verify', '--end-of-options', base + '^{commit}').strip().decode()
    # Compare merges to their first parent, but traverse every parent.
    records = git('log', '--raw', '--no-abbrev', '--no-renames', '--root', '-z',
                  '--diff-merges=first-parent', '--format=', base + '..HEAD', '--').split(b'\0')
    paths = set()
    blobs = {}
    for meta, path in zip(records[::2], records[1::2]):
        _, mode, _, oid, status = meta.split()
        if status == b'D' or mode == b'160000':
            continue
        paths.add(path)
        blobs.setdefault(oid, path)

    # Also catch tracked files hidden by a newly added ignore rule.
    ignored = set(git('ls-files', '-ci', '-z', '--exclude-per-directory=.gitignore').split(b'\0'))
    if paths:
        ignored.update(git('check-ignore', '--no-index', '-z', '--stdin',
                           data=b'\0'.join(paths) + b'\0', allowed=(0, 1)).split(b'\0'))
    issues = {('ignored', path) for path in ignored if path}
    for path in paths:
        if path.lower().endswith(ARTIFACTS) or b'dist' in path.split(b'/')[:-1]:
            issues.add(('build artifact', path))
    if blobs:
        sizes = git('cat-file', '--batch-check=%(objectsize)', data=b'\n'.join(blobs) + b'\n')
        for path, size in zip(blobs.values(), sizes.splitlines(), strict=True):
            if int(size) > LIMIT:
                issues.add(('over 5 MiB', path))
    for reason, path in sorted(issues)[:30]:
        print(f'{reason}: {os.fsdecode(path)!r}', file=sys.stderr)
    if issues:
        raise SystemExit(1)


if __name__ == '__main__':
    main(sys.argv[1])
