"""Qualify a clean candidate. Use a new output directory outside the checkout.

python3 qa/nsh_s3_chat/handoff_checks.py --build --variant A --strategy "$RUST_TEST" --out "$RUN/A-1"
python3 qa/nsh_s3_chat/handoff_checks.py --reuse "$RUN/A-1/build.json" --variant A --strategy "$RUST_TEST" --out "$RUN/A-2"
"""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time

from handoff_bench import ROOT
from handoff_matrix import CHECKS, VARIANTS, checksum, save
from handoff_trace import require


CARGO_ARGS = ['--locked', '-p', 'alephcore', '--bin', 'aleph-server', '--features', 'handoff-bench',
              '--message-format=json-render-diagnostics']
BUILD = ['cargo', 'build', '--release', *CARGO_ARGS]
TEST = ['cargo', 'test', '--no-run', '--lib', *CARGO_ARGS]
RUST = {
    'projection': ('gateway::handoff::tests::transfer_', 'session::projection::'),
    'binding': ('gateway::session_store::handoff_cas::', 'gateway::session_store::directory_cas::'),
    'admission': ('handoff_admission', 'gateway::method_visibility::', 'gateway::method_census::'),
    'channel_isolation': ('routing::session_key::',),
}
REQUEST_TESTS = (
    'context::compact::request::tests::handoff_history_isolated_through_render_and_retry',
    'context::compact::request::tests::handoff_preflight_condenses_only_the_screened_middle_and_screens_the_summary',
    'context::compact::request::tests::handoff_window_fits_exactly_at_required_prompt_cost',
)
LIVE = '''ordinary_control long_history_control long_history_handoff handoff legacy_origin_cannot_switch
    stale_writer_and_reconnect permission_control permission_revoked_on_handoff clear_before_late_result
    clear_discards_queued_message send_after_clear_while_old_model_is_held clear_after_handoff'''.split()


def output(command):
    return subprocess.check_output(command, cwd=ROOT, text=True)


def head():
    require(not output(['git', 'status', '--porcelain']), 'expected a clean candidate checkout')
    return output(['git', 'rev-parse', 'HEAD']).strip()


def build():
    binaries = {}
    for command in (BUILD, TEST):
        for line in output(command).splitlines():
            row = json.loads(line)
            if row['reason'] == 'compiler-artifact' and row['executable']:
                name = row['target']['name'] if row['profile']['test'] else 'server'
                binaries[name] = dict(command=command, path=row['executable'], sha256=checksum(Path(row['executable'])))
    return binaries


def verify(record, identity):
    require(all(record[key] == value for key, value in identity.items()) and head() == identity['commit'],
            'candidate revision, variant or strategy mismatch')
    for name, command in [('server', BUILD), ('alephcore', TEST), ('aleph-server', TEST)]:
        binary = record['binaries'][name]
        require(binary.get('command') == command and checksum(Path(binary['path'])) == binary['sha256'],
                f'changed build or binary: {name}')


def run(out, name, command, server, pattern):
    result = subprocess.run(command, cwd=ROOT, env=dict(os.environ, ALEPH_TEST_SERVER=server),
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    tests = re.findall(pattern, result.stdout, re.MULTILINE)
    log = out / f'{name}.json'
    failures = re.findall(r'^(?:test |test_)([\w:]+).*? \.\.\. (FAILED|FAIL|ERROR|ignored|skipped)\b',
                          result.stdout, re.MULTILINE)
    save(log, dict(command=command, returncode=result.returncode, passed=tests, unsuccessful=failures))
    require(result.returncode == 0 and tests and not failures, f'{name}: failed or no passing tests')
    return result.stdout, dict(command=command, log=log.name, sha256=checksum(log)), tests


def rust_groups(name, inventory, strategies):
    if name == 'aleph-server':
        require(any('handoff_admission_real_send' in t for t in inventory), 'missing real send test')
        return {'admission': inventory}
    require('gateway::handoff::tests::transfer_is_ordered_and_scoped' in inventory, 'missing transfer test')
    groups = {}
    for key, patterns in RUST.items():
        for pattern in patterns:
            matches = [t for t in inventory if pattern in t]
            require(matches, f'missing Rust tests: {pattern}')
            groups.setdefault(key, []).extend(matches)
    for test in REQUEST_TESTS:
        require(test in inventory, f'missing Rust test: {test}')
        groups['projection'].append(test)
    for path in strategies:
        matches = [t for t in inventory if t == path or t.startswith(path + '::')]
        require('::' in path and matches, f'missing strategy tests: {path}')
        groups.setdefault('strategy', []).extend(matches)
    return groups


def qualify(out, record):
    binaries = record['binaries']
    server = binaries['server']['path']
    evidence = {key: [] for key in CHECKS}
    for name in ('alephcore', 'aleph-server'):
        exe = binaries[name]['path']
        inventory = re.findall(r'^(.+): test$', output([exe, '--list']), re.MULTILINE)
        groups = rust_groups(name, inventory, record['strategy'])
        expected = sorted(set().union(*groups.values()))
        text, receipt, tests = run(out, name, [exe, '--exact', *expected], server, r'^test (\S+) \.\.\. ok$')
        require(sorted(tests) == expected and f'test result: ok. {len(expected)} passed; 0 failed; 0 ignored;' in text,
                f'{name}: incomplete Rust test run')
        for key, names in groups.items():
            evidence[key].append(dict(receipt, tests=sorted(set(names))))
    for key in ('live', 'lifecycle'):
        module = f'test_handoff_{key}'
        command = [sys.executable, '-m', 'unittest', 'discover', '-s', 'qa/nsh_s3_chat', '-p', module + '.py', '-v']
        text, receipt, tests = run(out, key, command, server, r'^test_\w+ \(([\w.]+)\) \.\.\. ok$')
        require(text.rstrip().endswith('\nOK') and f'Ran {len(tests)} test' in text, f'{key}: incomplete Python run')
        if key == 'live':
            require(all(f'{module}.LiveTests.test_{test}' in tests for test in LIVE), 'missing live tests')
        else:
            local = [t for t in tests if t.startswith(module + '.')]
            channels = [t for t in local if '.test_channel_isolation' in t or t.endswith('.test_lifecycle_and_channel_isolation')]
            require(channels and any('.test_lifecycle' in t for t in local), 'missing lifecycle or channel tests')
            evidence['channel_isolation'].append(dict(receipt, tests=channels))
        evidence[key].append(dict(receipt, tests=tests))
    return evidence


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--build', action='store_true')
    mode.add_argument('--reuse', type=Path, metavar='BUILD_JSON')
    parser.add_argument('--variant', required=True, choices=VARIANTS)
    parser.add_argument('--strategy', action='append', required=True, help='full Rust test name or module path, repeatable')
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    identity = dict(commit=head(), root=str(ROOT), variant=args.variant, strategy=args.strategy)
    require(Path(__file__).with_name('test_handoff_lifecycle.py').is_file(), 'missing lifecycle suite')
    args.out.mkdir(parents=True, exist_ok=False)
    record = json.loads(args.reuse.read_text()) if args.reuse else dict(identity, binaries=build())
    verify(record, identity)
    save(args.out / 'build.json', record)
    evidence = qualify(args.out, record)
    verify(record, identity)
    passed = {key: bool(rows) and all(checksum(args.out / row['log']) == row['sha256'] for row in rows)
              for key, rows in evidence.items()}
    require(all(passed.values()), 'missing or changed test evidence')
    save(args.out / 'checks.json', dict(record, server_sha256=record['binaries']['server']['sha256'],
                                      finished_ns=time.time_ns(), evidence=evidence, passed=passed))


if __name__ == '__main__':
    main()
