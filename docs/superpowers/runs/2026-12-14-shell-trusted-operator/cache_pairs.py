"""Alternate the two libtest ingestion probes on the same synthetic files."""
import argparse
import json
import math
import os
from pathlib import Path
import runpy
import subprocess
import tempfile

PROBE = 'extension::manifest::bench::measure_ingestion'


def sample(binary, fixture):
    result = subprocess.run(
        [binary, '--exact', PROBE, '--ignored', '--nocapture'],
        env={**os.environ, 'ALEPH_PLUGIN_BENCH_ROOT': str(fixture)},
        text=True, capture_output=True, check=True, timeout=60,
    )
    row, = (json.loads(line.split('=', 1)[1]) for line in result.stdout.splitlines()
            if line.startswith('plugin_ingestion_sample='))
    if row['package_count'] != 32 or '1 passed; 0 failed' not in result.stdout:
        raise ValueError('incomplete ingestion probe')
    return row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('baseline', type=Path)
    parser.add_argument('candidate', type=Path)
    parser.add_argument('output', type=Path)
    args = parser.parse_args()
    bench = runpy.run_path('qa/plugins/bench_ingestion.py')
    probes = [('base', args.baseline.resolve(strict=True)), ('candidate', args.candidate.resolve(strict=True))]
    results = []
    with tempfile.TemporaryDirectory() as folder:
        fixture = Path(folder)
        bench['plant'](fixture, 4)
        digest = bench['digest'](fixture)
        for pair in range(35):
            for label, binary in probes[::1 if pair % 2 == 0 else -1]:
                row = sample(binary, fixture)
                if digest != bench['digest'](fixture):
                    raise ValueError('probe changed the fixture')
                results.append(dict(row, pair=pair, side=label))
    args.output.write_text(json.dumps(dict(sha256=digest, trials=results)) + '\n')
    for operation in ('cold', 'warm', 'fresh'):
        for side, _ in probes:
            times = sorted(row[operation]['elapsed_ns'] for row in results
                           if row['side'] == side and row['pair'] >= 5)
            print(operation, side, *(times[math.ceil(len(times) * p) - 1] for p in (.50, .95)))


if __name__ == '__main__':
    main()
