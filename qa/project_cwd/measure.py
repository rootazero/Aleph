#!/usr/bin/env python3
# /// script
# requires-python = ">=3.11"
# dependencies = ["websockets>=15", "tree-sitter==0.25.2", "tree-sitter-rust==0.24.2"]
# ///
"""Compare release servers. Run with uv run qa/project_cwd/measure.py --help."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import re
import subprocess
import sys
import tomllib
import traceback

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
BASE = '73d303f437'
MIN_PAIRS = 5


def summary(samples: list[float]) -> dict:
    values = sorted(samples)
    if not values:
        return {'count': 0, 'min': None, 'p50': None, 'p95': None, 'max': None}
    return {'count': len(values), 'min': values[0], 'max': values[-1],
            'p50': values[math.ceil(.5 * len(values)) - 1],
            'p95': values[math.ceil(.95 * len(values)) - 1]}


def is_complete(runs, target_pairs):
    return (target_pairs >= MIN_PAIRS and len(runs['base']) == len(runs['candidate']) == target_pairs
            and not any(row['errors'] for rows in runs.values() for row in rows)
            and not any(row.get('unsupported') for row in runs['candidate']))


def compare(runs, target_pairs=MIN_PAIRS):
    complete = is_complete(runs, target_pairs)
    metrics = sorted({k for rows in runs.values() for row in rows for k in row['samples']})
    result = {}
    for key in metrics:
        sides = {side: summary([r['samples'][key] for r in rows if key in r['samples']])
                 for side, rows in runs.items()}
        base, candidate = sides['base'], sides['candidate']
        comparable = complete and key.endswith('_ms') and base['count'] == candidate['count'] == target_pairs
        speedup = base['p50'] / candidate['p50'] if comparable and candidate['p50'] else None
        result[key] = {**sides, 'speedup': speedup,
                       'reached_100x': speedup >= 100 if speedup is not None else None}
    return result


def scope(frozen, changed):
    groups = {'production': [], 'tests': [], 'generated': []}
    for name in sorted(frozen | changed):
        path = Path(name)
        if path.suffix not in {'.rs', '.tsx', '.ts', '.js', '.jsx', '.py', '.swift', '.css'}:
            continue
        if 'generated' in path.parts or '.generated.' in name:
            group = 'generated'
        elif (set(path.parts) & {'qa', 'tests', 'fixtures', 'test_support', 'benches'} or
              re.search(r'(^|[_.])tests?($|[_.])', path.stem)):
            group = 'tests'
        else:
            group = 'production'
        groups[group].append(name)
    return groups


def git(*args):
    return subprocess.check_output(['git', *args], cwd=ROOT)


def size(base, candidate):
    sys.path.insert(0, str(HERE.parent))
    from mode_profiles_size import ITEMS, PARSER, QueryCursor, TEST, production_lines

    changed = git('diff', '--name-only', '--no-renames', '-z', base, candidate).decode().split('\0')
    groups = scope(set((HERE / 'paths.txt').read_text().splitlines()), set(changed))
    result = {'paths': groups, 'unit': 'nonblank lines, excluding Rust comments and inline tests'}
    for label, rev in [('base', base), ('candidate', candidate)]:
        files = set(git('ls-tree', '-r', '--name-only', '-z', rev).decode().split('\0'))
        totals = {'production': 0, 'tests': 0, 'generated': 0}
        counts = {}
        for group, paths in groups.items():
            for name in paths:
                if name not in files:
                    continue
                source = git('show', f'{rev}:{name}')
                lines = sum(bool(line.strip()) for line in source.splitlines())
                if group == 'production' and name.endswith('.rs'):
                    lines = production_lines(source)
                    tree = PARSER.parse(source).root_node
                    # Count inline tests separately without charging comments to tests.
                    ranges = set()
                    for node in QueryCursor(ITEMS).captures(tree).get('item', []):
                        if node.type != 'attribute_item' or not TEST.fullmatch(b''.join(node.text.split())):
                            continue
                        end = node.next_named_sibling
                        while end and end.type in ('attribute_item', 'line_comment', 'block_comment'):
                            end = end.next_named_sibling
                        if end:
                            ranges.update(range(node.start_point.row, end.end_point.row + 1))
                    totals['tests'] += sum(i in ranges and bool(line.strip())
                                           for i, line in enumerate(source.splitlines()))
                totals[group] += lines
                counts[name] = lines
        manifest = tomllib.loads(git('show', f'{rev}:Cargo.toml').decode())
        result[label] = {**totals, 'files': counts, 'revision': git('rev-parse', rev).decode().strip(),
                         'release_profile': manifest['profile']['release']}
    result['halved'] = result['candidate']['production'] * 2 <= result['base']['production']
    return result


def save(path, report):
    pending = path.with_suffix('.json.tmp')
    pending.write_text(json.dumps(report, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')
    pending.replace(path)


def trial(binary, out, run):
    out.mkdir(parents=True, exist_ok=True)
    receipt = {'binary': str(binary), 'samples': {}, 'errors': [], 'unsupported': []}
    try:
        run(binary, out, receipt)
    except Exception as error:
        receipt['errors'].append(f'{type(error).__name__}: {error}')
        (out / 'failure.log').write_text(traceback.format_exc())
    save(out / 'run.json', receipt)
    return receipt


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--base', type=Path, required=True)
    parser.add_argument('--candidate', type=Path, required=True)
    parser.add_argument('--base-rev', default=BASE)
    parser.add_argument('--candidate-rev', default='HEAD')
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--pairs', type=int, default=MIN_PAIRS)
    args = parser.parse_args()
    if args.pairs < MIN_PAIRS:
        parser.error(f'--pairs must be at least {MIN_PAIRS}')
    from dual import run

    args.out.mkdir(parents=True, exist_ok=True)
    binaries = {'base': args.base.resolve(), 'candidate': args.candidate.resolve()}
    runs = {side: [] for side in binaries}
    summary_path = args.out / 'summary.json'
    report = {'target_pairs': args.pairs, 'completed_pairs': 0, 'complete': False, 'runs': runs, 'metrics': {}}
    save(summary_path, report)
    report.update({
        'host': platform.platform(), 'cpus': os.cpu_count(),
        'load': os.getloadavg() if hasattr(os, 'getloadavg') else None,
        'source': size(args.base_rev, args.candidate_rev),
        'build': {'expected': 'cargo build --release --bin aleph-server', 'verified': False,
                  'environment': {k: v for k, v in os.environ.items() if k.startswith('CARGO_PROFILE_RELEASE_')}},
        'sha256': {},
    })
    for side, binary in binaries.items():
        with binary.open('rb') as stream:
            report['sha256'][side] = hashlib.file_digest(stream, 'sha256').hexdigest()
    for pair in range(args.pairs):
        for side, binary in binaries.items():
            folder = args.out / f'{pair + 1:02d}-{side}'
            row = trial(binary, folder, run)
            runs[side].append(row)
            print(folder, row['errors'] or row['unsupported'] or 'ok', flush=True)
            report['completed_pairs'] = min(map(len, runs.values()))
            report['complete'] = is_complete(runs, args.pairs)
            report['metrics'] = compare(runs, args.pairs)
            report['errors'] = {key: sum(len(r['errors']) for r in rows) for key, rows in runs.items()}
            save(summary_path, report)
    return int(not report['complete'])


if __name__ == '__main__':
    sys.exit(main())
