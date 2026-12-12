"""Require the original Core regressions and mapped Browser Provider checks in libtest output."""

import argparse
import json
import os
from pathlib import Path
import re


MANIFEST = (Path(__file__).resolve().parents[1] / 'docs/superpowers/runs'
            / '2026-12-12-browser-provider-verification/core.json')


def required_names(package: str, platform: str) -> set[str]:
    names = set(json.loads(MANIFEST.read_text(encoding='utf-8'))['still_failed'])
    if len(names) != 70:
        raise ValueError('expected the 70 original regression names')
    if package == 'provider':
        return {n for n in names if n.startswith('browser::')}
    if platform != 'macOS':
        names = {n for n in names if '::seatbelt_live_tests::' not in n}
    if platform == 'Windows':
        names = {n for n in names if '::skill_inline_tests::' not in n and not
                 n.endswith(('::published_skill_shell_uses_each_exact_owners_data_directory',
                             '::graph_provider_rejects_invalid_response_and_recovers'))}
    return names


def check(log: str, required: set[str]) -> None:
    # Remove only a complete filtered child run. Its passes never count for the parent.
    log = re.sub(r'(?m)^running 1 test\n(?:test [^\n]+\n)\n'
                 r'test result: ok\. 1 passed; 0 failed; 0 ignored; 0 measured; '
                 r'[1-9]\d* filtered out; finished in [\d.]+s\n\n', '', log)
    # The process-reaping fixtures may interleave kill(1) stderr in combined logs.
    log = re.sub(r' \.\.\. (?:kill: \d+: No such process)?\n(?=ok\n)', ' ... ', log)
    starts = list(re.finditer(r'^running (\d+) tests?$', log, re.M))
    summaries = list(re.finditer(r'^test result: (.*)$', log, re.M))
    if len(starts) != 1 or len(summaries) != 1 or starts[0].start() >= summaries[0].start():
        raise ValueError('missing or ambiguous library result')
    start, summary = starts[0], summaries[0]
    result = re.fullmatch(r'ok\. (\d+) passed; 0 failed; (\d+) ignored; 0 measured; '
                          r'0 filtered out; finished in \d+(?:\.\d+)?s', summary[1])
    if not result or sum(map(int, result.groups())) != int(start[1]):
        raise ValueError(f'incomplete or failing library: {summary[1]}')
    rows = list(re.finditer(r'^test (\S+)(?: - should panic)? \.\.\. (.*)$', log, re.M))
    records = {row[1]: row[2] for row in rows}
    passed = {name for name, outcome in records.items() if outcome == 'ok'}
    ignored = sum(value == 'ignored' or value.startswith('ignored, ') for value in records.values())
    if (len(rows) != len(records) or len(rows) != int(start[1]) or
            any(not start.end() < row.start() < summary.start() for row in rows) or
            (len(passed), ignored) != tuple(map(int, result.groups()))):
        raise ValueError('library test records disagree with summary')
    if required - passed:
        raise ValueError(f'expected exactly one pass per regression: {sorted(required - passed)}')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('package', choices=['core', 'provider'])
    parser.add_argument('log', type=Path)
    parser.add_argument('--platform', choices=['macOS', 'Windows', 'Linux'],
                        default=os.environ.get('RUNNER_OS'), required='RUNNER_OS' not in os.environ)
    args = parser.parse_args()
    required = required_names(args.package, args.platform)
    check(args.log.read_text(encoding='utf-8', errors='replace'), required)
    print(f'{args.package} on {args.platform}: {len(required)} regressions passed')
