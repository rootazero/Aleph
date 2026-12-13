"""Preflight distinct server builds before invoking the frozen candidate experiment."""
import argparse
from pathlib import Path
import sys

from provenance import verify_build


def distinct(left, right, base, candidate):
    if (left.resolve() == right.resolve() or base['revision'] == candidate['revision']
            or base['hashes']['aleph-server'] == candidate['hashes']['aleph-server']):
        raise ValueError('Expected distinct checkouts, revisions and server binaries')


if __name__ == '__main__':
    import experiment
    parser = argparse.ArgumentParser(add_help=False, allow_abbrev=False)
    parser.add_argument('--base', type=Path, required=True)
    parser.add_argument('--candidate', type=Path, required=True)
    args, rest = parser.parse_known_args()
    distinct(args.base, args.candidate, verify_build(args.base), verify_build(args.candidate))
    sys.argv[1:] = [*rest, '--mode', 'candidate', '--base', str(args.base),
                    '--candidate', str(args.candidate)]
    experiment.main()
