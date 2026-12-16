"""Check Gateway trial identity and retain only timing samples and build digests."""

import argparse
import json
import math
from pathlib import Path


METRICS = ('launch_ack_ms', 'first_output_ms', 'incremental_read_ms')
LOADS = ('short', 'staged')
MODES = ('default_whole_output', 'streaming_synthetic')


def require(ok, label):
    if not ok:
        raise ValueError(label)


def extract(root):
    runs = [json.loads((root / group / 'baseline.json').read_text())
            for group in ('whole', 'streaming')]
    inputs = json.loads((root / 'live-gateway' / 'gateway.json').read_text())
    require(all(r['status'] == 'complete' for r in [*runs, inputs]), 'incomplete capture')
    keys = ('server_sha256', 'sandbox_provider_sha256', 'sandbox_manifest_sha256')
    build = {k: inputs['build'][k] for k in keys}
    require(inputs['paired'] and inputs['measure_input'], 'unpaired input')
    result = {'build': build, 'input_ns': inputs['write_stdin_roundtrip_ns']}
    for run, mode in zip(runs, MODES):
        require(all(run['build'][k] == build[k] for k in keys), 'different artifacts')
        require(run['publication'] == mode and run['warmups_per_workload'] == 5
                and run['count_per_workload'] == 30, 'different workload')
        require(len(run['samples']) == 70, 'incomplete trial set')
        rows = []
        for i, row in enumerate(run['samples']):
            load, index = LOADS[i % 2], i // 2
            require(row['trial'] == f'shell-qa-{index:04d}-{load}' and row['workload'] == load
                    and row['warmup'] is (index < 5), 'trial mismatch')
            rows.append([row[k] for k in METRICS])
        result[mode] = {'ready_ms': run['gateway_cold_ready_ms'], 'rows': rows}
    return result


def distribution(samples):
    require(len(samples) == 30 and all(math.isfinite(x) and x > 0 for x in samples), 'bad samples')
    ordered = sorted(samples)
    return [ordered[14], ordered[28]]


def summarize(data):
    result = {'input_ns': distribution(data['input_ns'])}
    for mode in MODES:
        rows = data[mode]['rows']
        require(len(rows) == 70 and all(len(r) == 3 for r in rows), 'missing measurements')
        for i, load in enumerate(LOADS):
            result[f'{mode}/{load}'] = {k: distribution([r[j] for r in rows[10 + i::2]])
                                       for j, k in enumerate(METRICS)}
    return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--capture-root', type=Path)
    args = parser.parse_args()
    path = Path(__file__).with_name('gateway-timings.json')
    data = extract(args.capture_root) if args.capture_root else json.loads(path.read_text())
    print(json.dumps(summarize(data), indent=2))
    if args.capture_root:
        with path.open('x') as out:
            json.dump(data, out, allow_nan=False, separators=(',', ':'))
            out.write('\n')
