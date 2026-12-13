"""Check Cargo provenance, libtest coverage, reasons and focused runs on macOS."""
import re
import subprocess as sp
import os
import argparse
from pathlib import Path
import json
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[4] / 'scripts'))
from check_core_regressions import check, required_names


def binary(root, package):
    evidence = root / 'target/evidence'
    src = root if package == 'alephcore' else root / 'crates' / package
    with (evidence / f'{package}.jsonl').open() as stream:
        messages = list(map(json.loads, stream))
    if messages[-1] != {'reason': 'build-finished', 'success': True}:
        raise ValueError(f'incomplete Cargo log for {package}')
    candidates = [Path(row['executable']) for row in messages
                  if row.get('reason') == 'compiler-artifact' and row.get('executable')
                  and row['profile']['test'] and row['target']['kind'] in (['lib'], ['rlib'])
                  and row['target']['src_path'] == str(src / 'src/lib.rs')]
    if len(candidates) != 1:
        raise ValueError(f'expected one test library in {src}, got {candidates}')
    exe = candidates[0].resolve(strict=True)
    if exe.parent != root / 'target/verification/debug/deps':
        raise ValueError(f'wrong target for {root}: {exe}')
    return exe



def compare(old, new):
    lost = sorted(set(old.items()) - set(new.items()))
    added = sorted(new.keys() - old.keys())
    if lost or any(new[n] != 'ok' for n in added):
        raise ValueError((lost, added))
    return added


def names(root, package):
    exe = binary(root, package)
    rows = sp.check_output([exe, '--list'], text=True, cwd=root).splitlines()
    tests = {s.removesuffix(': test') for s in rows if s.endswith(': test')}
    if rows[-1] != f'{len(tests)} tests, 0 benchmarks':
        raise ValueError(rows[-1])
    return tests


def records(root, pkg, mode):
    package = 'alephcore' if pkg == 'core' else 'aleph-browser-provider'
    log = (root / f'target/evidence/{pkg}-{mode}.log').read_text()
    # Only count the parent's ignored reasons. The CI checker validates child runs.
    tests = dict.fromkeys(names(root, package), 'ok')
    ignored = re.findall(r'^test (\S+)(?: - should panic)? \.\.\. (ignored(?:, .*)?)$', log, re.M)
    if set(dict(ignored)) - tests.keys() or len(tests) != int(re.findall(r'^running (\d+) tests$', log, re.M)[0]):
        raise ValueError('list mismatch')
    tests.update(ignored)
    check(log, required_names(pkg, 'macOS') | (tests.keys() - dict(ignored).keys()))
    return tests


def focused(root, pkg):
    package = 'alephcore' if pkg == 'core' else 'aleph-browser-provider'
    tests = required_names(pkg, 'macOS')
    cwd = root if pkg == 'core' else root / 'crates' / package
    stack = 134217728 if pkg == 'core' else 33554432
    path = root / f'target/evidence/{pkg}-exact.log'
    with path.open('w') as log:
        sp.run([binary(root, package), '--exact', '--test-threads=1', *sorted(tests)], cwd=cwd,
               env=dict(os.environ, RUST_MIN_STACK=str(stack)), stdout=log, check=True)
    output = path.read_text()
    if set(re.findall(r'^test (\S+)(?: - should panic)? \.\.\. ok$', output, re.M)) != tests:
        raise ValueError(path)
    print(pkg, output.strip().splitlines()[-1], flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('roots', nargs='+', type=Path)
    parser.add_argument('--focused', action='store_true')
    args = parser.parse_args()
    original = {}
    for path in args.roots:
        root = path.resolve()
        for pkg in ['core', 'provider']:
            if args.focused:
                focused(root, pkg)
                continue
            modes = ['default', 'serial'] if pkg == 'core' else ['provider']
            current = records(root, pkg, modes[0])
            if len(modes) > 1 and current != records(root, pkg, modes[1]):
                raise ValueError('thread modes disagree')
            added = compare(original.setdefault(pkg, current), current)
            print(root.name, pkg, len(current), sum(v != 'ok' for v in current.values()), added)


if __name__ == '__main__':
    main()
