"""Measure real unbound Shell fixtures. Times exclude setup and human interaction."""

import argparse
from contextlib import ExitStack, contextmanager
import json
import math
import os
from pathlib import Path
import platform
import queue
import shutil
import subprocess
import threading

from shell_interaction import distribution, fixture_directory, gateway_memory, pair_sides, sha256


ROOT = Path(__file__).resolve().parents[2]
ARTIFACTS = ROOT / 'target/guided-consent'
TARGETS = ('ipc', 'gateway')
METRICS = {'fast_path', 'unbound_schema', 'pending_100', 'reconnect', 'event_delivery'}


def summarize(transport, samples, reason):
    if not samples or not samples[0] or any(row.keys() != samples[0].keys() for row in samples):
        raise ValueError('empty or incomplete samples')
    report = {'transport': transport, 'platform': platform.platform(), 'rounds': len(samples),
              'failures': 0, 'human_wait_ms': None}
    for key in samples[0]:
        values = [row[key] for row in samples]
        if any(not math.isfinite(value) or value < 0 for value in values):
            raise ValueError(f'invalid {key} sample')
        stats = distribution(values)
        report[key] = {'count': len(values), 'p50_ms': stats['p50'], 'p95_ms': stats['p95'],
                       'throughput_per_s': 1000 * len(values) / sum(values) if sum(values) else None}
    report['unavailable'] = {'count': 0, 'reason': reason, 'p50_ms': None, 'p95_ms': None,
                             'throughput_per_s': None}
    return report


def compare(before: dict, after: dict) -> dict:
    if 'transports' in before:
        return {name: compare(before['transports'][name], after['transports'][name]) for name in TARGETS}
    for field in ('transport', 'platform', 'rounds'):
        if before[field] != after[field]:
            raise ValueError(f'mismatched {field}')
    if before['failures'] or after['failures']:
        raise ValueError('failed measurements cannot be compared')
    result = {}
    for key, metric in before.items():
        if isinstance(metric, dict) and 'p95_ms' in metric:
            current = after[key]
            result[key] = {'before_ms': metric['p95_ms'], 'after_ms': current['p95_ms'],
                           'p95_speedup': metric['p95_ms'] / current['p95_ms']
                           if current['p95_ms'] and metric['p95_ms'] is not None else None}
    return result


BASE = 'da1862e1cb3af067a6529384dc21da568b98d01d'
DRIVER_FILES = ('qa/sandbox/guided_consent.py', 'qa/sandbox/test_guided_consent.py',
                'tests/paired_shell_gateway.rs', 'tests/gateway_chat_common/guided_ipc.rs',
                'src/gateway/server/connection/local_ipc/tests.rs',
                'src/gateway/server/connection/local_ipc/tests/peer.rs')


def source_version(head):
    exclusions = [f':(exclude){name}' for name in (*DRIVER_FILES, 'docs/superpowers')]
    diff = subprocess.run(['git', 'diff', '--quiet', BASE, '--', '.', *exclusions], cwd=ROOT)
    if diff.returncode not in (0, 1):
        diff.check_returncode()
    return head if diff.returncode else BASE


def build(transport):
    if transport not in TARGETS:
        raise ValueError('unknown transport')
    command = ['cargo', 'test', '--locked', '-p', 'alephcore', '--features', 'test-helpers',
               '--test', 'paired_shell_gateway', '--no-run', '--message-format=json-render-diagnostics']
    output = subprocess.check_output(command, cwd=ROOT, text=True, encoding='utf-8')
    executable, = (Path(item['executable']) for item in map(json.loads, output.splitlines())
                   if item.get('executable') and item['profile']['test'] and
                   item['target']['name'] == 'paired_shell_gateway' and 'test' in item['target']['kind'])
    version = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip()
    return {'path': str(executable), 'version': source_version(version), 'driver_revision': version,
            'sha256': sha256(executable)}


def prebuilt(path, digest, revision):
    if not digest or not revision:
        raise ValueError('prebuilt candidate requires SHA-256 and revision')
    path = path.resolve(strict=True)
    if sha256(path) != digest.lower():
        raise ValueError('candidate executable changed')
    commit = subprocess.check_output(
        ['git', 'rev-parse', '--verify', '--end-of-options', revision + '^{commit}'],
        cwd=ROOT, text=True).strip()
    return {'path': str(path), 'version': commit, 'driver_revision': commit,
            'sha256': digest.lower()}


def freeze(directory, entries):
    directory.mkdir(parents=True, exist_ok=False)
    manifest = {}
    for transport, entry in entries.items():
        source = Path(entry['path'])
        target = directory / (transport + source.suffix)
        shutil.copy2(source, target)
        if sha256(target) != entry['sha256']:
            raise ValueError('driver changed while copying')
        manifest[transport] = {**entry, 'path': target.name}
    write(directory / 'manifest.json', manifest)


def frozen(directory, transport):
    manifest = json.loads((directory / 'manifest.json').read_text(encoding='utf-8'))
    entry = manifest[transport]
    path = directory / entry['path']
    if sha256(path) != entry['sha256']:
        raise ValueError('reference executable changed')
    return {**entry, 'path': str(path.resolve())}


@contextmanager
def driver(entry, transport, side):
    ARTIFACTS.mkdir(parents=True, exist_ok=True)
    with fixture_directory(prefix=f'guided-{transport}-') as home:
        env = dict(os.environ, ALEPH_GUIDED_DRIVER='1', HOME=home, USERPROFILE=home,
                   APPDATA=home, LOCALAPPDATA=home, ALEPH_HOME=home, RUSTUP_AUTO_INSTALL='0')
        command = [entry['path'], f'{transport}_shell_guided_unbound', '--nocapture', '--test-threads=1']
        with (ARTIFACTS / f"{transport}-{side}-{entry['sha256'][:12]}.log").open('w', encoding='utf-8') as log:
            with subprocess.Popen(command, cwd=home, env=env, stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                  encoding='utf-8', errors='replace') as process:
                replies = queue.Queue()

                def collect():
                    for line in process.stdout:
                        log.write(line)
                        if 'GUIDED ' in line:
                            replies.put(line.split('GUIDED ', 1)[1])
                    replies.put(None)

                def sample():
                    process.stdin.write('sample\n')
                    process.stdin.flush()
                    line = replies.get(timeout=60)
                    if line is None:
                        raise RuntimeError(f'{transport} exited without a sample, see {log.name}')
                    row = json.loads(line)
                    if set(row) != METRICS | {'idle_registry_delta'}:
                        raise ValueError('missing driver metrics')
                    return row

                reader = threading.Thread(target=collect)
                reader.start()
                try:
                    sample()  # Discard one warmup per instance.
                    yield sample, process.pid
                    process.stdin.close()
                    if process.wait(timeout=30):
                        raise RuntimeError(f'{transport} failed, see {log.name}')
                finally:
                    if process.poll() is None:
                        process.kill()
                    reader.join()


def run(transport, rounds, reference=None, candidate=None):
    if rounds < 1:
        raise ValueError('rounds must be positive')
    entries = {'candidate': candidate if candidate is not None else build(transport)}
    if reference:
        entries['base'] = frozen(reference, transport)
    reports = {}
    with ExitStack() as stack:
        instances = {side: stack.enter_context(driver(entry, transport, side)) for side, entry in entries.items()}
        rows = {side: [] for side in entries}
        for index in range(rounds):
            for side in pair_sides(index, 0) if reference else entries:
                rows[side].append(instances[side][0]())
        for side, samples in rows.items():
            idle = sum(row.pop('idle_registry_delta') for row in samples)
            report = summarize(transport, samples, 'No bound native target or trusted executor')
            report.update(version=entries[side]['version'], driver_revision=entries[side]['driver_revision'],
                          driver_sha256=entries[side]['sha256'],
                          memory=gateway_memory(instances[side][1]), idle_registry_delta=idle,
                          idle_window_ms=50 * rounds, samples=samples)
            reports[side] = report
    return reports


def measure(transport: str, rounds: int) -> dict:
    return run(transport, rounds)['candidate']


def write(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, indent=2, allow_nan=False) + '\n', encoding='utf-8')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest='command', required=True)
    snapshot = commands.add_parser('freeze', help='Copy both test executables to a new directory')
    snapshot.add_argument('--output', type=Path, required=True)
    baseline = commands.add_parser('baseline')
    baseline.add_argument('--rounds', type=int, default=30)
    baseline.add_argument('--output', type=Path, required=True)
    baseline.add_argument('--reference', type=Path)
    baseline.add_argument('--candidate', type=Path, help='Prebuilt paired_shell_gateway test executable')
    baseline.add_argument('--candidate-sha256')
    baseline.add_argument('--candidate-revision', help='Git commit used to build the supplied executable')
    comparison = commands.add_parser('compare')
    comparison.add_argument('--before', type=Path, required=True)
    comparison.add_argument('--after', type=Path, required=True)
    comparison.add_argument('--output', type=Path)
    args = parser.parse_args()
    if args.command == 'freeze':
        freeze(args.output, {name: build(name) for name in TARGETS})
        return
    if args.command == 'compare':
        result = compare(json.loads(args.before.read_text(encoding='utf-8')),
                         json.loads(args.after.read_text(encoding='utf-8')))
        if args.output:
            write(args.output, result)
        else:
            print(json.dumps(result, indent=2))
        return
    inputs = args.candidate, args.candidate_sha256, args.candidate_revision
    if any(value is not None for value in inputs) and not all(inputs):
        parser.error('supply --candidate, --candidate-sha256 and --candidate-revision together')
    candidate = prebuilt(*inputs) if args.candidate else None
    reports = {name: run(name, args.rounds, args.reference, candidate) for name in TARGETS}
    after = {'transports': {name: data['candidate'] for name, data in reports.items()}}
    if args.reference:
        before = {'transports': {name: data['base'] for name, data in reports.items()}}
        write(args.output.with_name('before.json'), before)
        write(args.output.with_name('after.json'), after)
        if args.output.name not in ('before.json', 'after.json'):
            write(args.output, compare(before, after))
    else:
        write(args.output, after)


if __name__ == '__main__':
    main()
