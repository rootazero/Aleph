#!/usr/bin/env python3
"""Run isolated Aleph host checks or measure one committed revision."""
import argparse
import json
import os
from pathlib import Path
import platform
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
OUT = ROOT / 'target/model-policy'


def command(*args, cwd=ROOT):
    return subprocess.check_output(args, cwd=cwd, text=True).strip()


def benchmark(revision):
    if os.name != 'posix':
        raise RuntimeError('Peak RSS measurement requires wait4 on Linux or macOS')
    sha = command('git', 'rev-parse', '--verify', '--end-of-options', f'{revision}^{{commit}}')
    build = OUT / sha
    build.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=build) as directory:
        tree = build / 'checkout'
        command('git', 'worktree', 'add', '--detach', '--quiet', tree, sha)
        try:
            tests = tree / 'src/providers/failover/tests.rs'
            with tests.open('ab') as output:
                output.write(b'\n' + (HERE / 'benchmark.rs').read_bytes())
            flags = dict(CARGO_PROFILE_TEST_DEBUG='0', CARGO_BUILD_JOBS='3', CARGO_INCREMENTAL='1',
                         SCCACHE_ALLOW_INCREMENTAL='1')
            env = dict(os.environ, **flags, CARGO_TARGET_DIR=str(build))
            log = build / 'build.log'
            with log.open('w') as output:
                subprocess.run(['cargo', 'test', '--locked', '-p', 'alephcore', '--lib', '--no-run',
                                '--message-format=json-render-diagnostics'], cwd=tree, env=env,
                               stdout=output, check=True)
            with log.open() as source:
                binary, = (m['executable'] for m in map(json.loads, source)
                           if m.get('executable') and m['target']['name'] == 'alephcore')
            result = dict(revision=sha, rust=command('rustc', '-V', cwd=tree), flags=flags,
                          platform=platform.platform(), cores=os.cpu_count(), load=os.getloadavg(),
                          warmup=10, samples=100, rounds=[])
            home = Path(directory) / 'home'
            home.mkdir()
            env.update(HOME=str(home), ALEPH_HOME=str(home), TMPDIR=str(home))
            for trial in range(3):
                for n in (1, 10, 100):
                    for case in ('success', 'exhausted', 'catalog', 'refresh'):
                        run = measure(binary, tree, env, case, n)
                        result['rounds'].append(dict(trial=trial+1, candidates=n, case=case, **run))
            return result
        finally:
            command('git', 'worktree', 'remove', '--force', tree)


def measure(binary, tree, env, case, n):
    with tempfile.TemporaryFile(dir=tree) as output:
        with subprocess.Popen([binary, '::model_policy_measure', '--nocapture'], cwd=tree,
                              env=dict(env, PROBE_CASE=case, PROBE_COUNT=str(n)), stdout=output) as proc:
            _, status, usage = os.wait4(proc.pid, 0)
            proc.returncode = os.waitstatus_to_exitcode(status)
        output.seek(0)
        text = output.read().decode()
        if proc.returncode:
            raise RuntimeError(f'{case} {n}: {text}')
        row, = (json.loads(line.split('MEASURE ', 1)[1]) for line in text.splitlines()
                if 'MEASURE ' in line)
        row['peak_bytes'] = usage.ru_maxrss * (1 if sys.platform == 'darwin' else 1024)
        return row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--benchmark', action='store_true')
    mode.add_argument('--transport', choices=['both'])
    parser.add_argument('--revision')
    parser.add_argument('--server', type=Path, default=ROOT / 'target/debug/aleph-server')
    args = parser.parse_args()
    if args.benchmark != bool(args.revision):
        parser.error('--benchmark and --revision must be used together')
    OUT.mkdir(parents=True, exist_ok=True)
    if args.benchmark:
        print(json.dumps(benchmark(args.revision), indent=2))
    else:
        from transport import test_transport_parity
        test_transport_parity(args.server.resolve(), OUT)


if __name__ == '__main__':
    main()
