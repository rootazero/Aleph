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
                 n.endswith('::published_skill_shell_uses_each_exact_owners_data_directory')}
    return names


def check(log: str, required: set[str]) -> None:
    # A subprocess can print its own filtered libtest summary inside the library run.
    starts = list(re.finditer(r'^running (\d+) tests?$', log, re.M))
    summaries = list(re.finditer(r'^test result: (.*)$', log, re.M))
    if not starts or not summaries or starts[-1].start() > summaries[-1].start():
        raise ValueError('missing complete library result')
    result = re.fullmatch(r'ok\. (\d+) passed; 0 failed; (\d+) ignored; 0 measured; '
                          r'0 filtered out; finished in \d+(?:\.\d+)?s', summaries[-1][1])
    if not result or sum(map(int, result.groups())) != int(starts[0][1]):
        raise ValueError(f'incomplete or failing library: {summaries[-1][1]}')
    records = {name: [] for name in required}
    for name, outcome in re.findall(r'^test (\S+) \.\.\. (.*)$', log, re.M):
        if name in records:
            records[name].append(outcome)
    invalid = {n: outcomes for n, outcomes in records.items() if outcomes != ['ok']}
    if invalid:
        raise ValueError(f'expected exactly one pass per regression: {invalid}')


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
