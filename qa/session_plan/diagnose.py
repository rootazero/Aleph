"""Run serial, instrumented transactions separately from unmodified timing runs."""
import argparse
from collections import defaultdict
import json
import os
from pathlib import Path
from statistics import median
import time
from unittest.mock import patch

from run import gateway, rpc, sample_input, session, turn, verify_plan
from stages import decode_spans


def exercise(fixture, index, case):
    url, _, script = fixture
    key = None
    for revision, label in [('1', 'first'), ('1', 'identical'), ('2', 'changed')]:
        _, action, expected, _ = sample_input(case, 'first')
        if label == 'changed':
            action['items'][0]['status'] = expected['items'][0]['status'] = 'completed'
        identity = {}
        start = time.time_ns()
        actual, results = turn(url, script, [action], f'{case}_{index}_{label}', None, key, meta=identity)
        if key and key != actual:
            raise ValueError('Unmatched session')
        key = actual
        receipt, elapsed, size = results[0]
        if not receipt.get('success'):
            raise ValueError('Write failed')
        sizes = []
        before = time.monotonic_ns()
        with session(url) as reader:
            history = rpc(reader, 'chat.history', dict(session_key=key), 2, sizes=sizes)
        verify_plan(None if case == '0' else expected, history['plan'])
        if history['plan_stamp']['revision'] != revision:
            raise ValueError('Version mismatch')
        yield dict(run=identity['run_id'], session=key, tool=identity['tool_id'], revision=revision,
                   trial=index, case=case, workload=label, start=start, end=time.time_ns(),
                   write_ns=elapsed, reconnect_ns=time.monotonic_ns()-before,
                   end_bytes=size, history_bytes=len(sizes[0].encode()))
        if case == '0':
            break


def capture(server, folder, count, enabled):
    folder.mkdir()
    trace = folder / 'trace.txt'
    env = {'PLAN_STAGE_FILE': str(trace)} if enabled else {}
    with patch.dict(os.environ, env), gateway(server.resolve(), folder) as fixture, \
            (folder / 'transactions.jsonl').open('x') as stream:
        for index in range(-2, count):
            for case in (('0', '4') if index % 2 == 0 else ('1000',)):
                for row in exercise(fixture, index, case):
                    print(json.dumps(row), file=stream, flush=True)


def report(parent):
    values = defaultdict(list)
    with (parent / 'spans.jsonl').open('x') as dest:
        for log in sorted(parent.glob('*/transactions.jsonl')):
            trace = log.with_name('trace.txt')
            lines = trace.read_text().splitlines() if trace.exists() else []
            if ('probe' in log.parent.name) != bool(lines):
                raise ValueError(f'Unexpected instrumentation status in {log}')
            intervals = [(int(s.split()[1]), int(s.split()[2]), s) for s in lines]
            for tx in map(json.loads, log.read_text().splitlines()):
                if tx['trial'] < 0:
                    continue
                group = ('probe' if lines else 'base', tx['case'], tx['workload'])
                for key in ('write_ns', 'reconnect_ns', 'end_bytes', 'history_bytes'):
                    values[(*group, key)].append(tx[key])
                if not lines:
                    continue
                # Restrict inferred associations to a serial transaction, never sum bus traffic into RPCs.
                rows = decode_spans([s for a, b, s in intervals if tx['start'] <= a <= b <= tx['end']],
                                    {k: tx[k] for k in ('run', 'session', 'tool', 'revision', 'case', 'workload')})
                for required in ('commit', 'write_hold', 'history', 'activity', 'read_committed'):
                    if sum(row['stage'] == required for row in rows) != 1:
                        raise ValueError(f'Unmatched {required} for {tx}')
                for row in rows:
                    print(json.dumps(row), file=dest)
                    for key in ('wall_ns', 'self_ns', 'alloc_count', 'alloc_bytes', 'bytes'):
                        values[(*group, row['stage'], key)].append(row[key])
    summary = {'/'.join(k): dict(n=len(v), median=median(v), total=sum(v)) for k, v in sorted(values.items())}
    (parent / 'summary.json').write_text(json.dumps(summary, indent=2))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ('base', 'probe', 'out'):
        parser.add_argument('--' + flag, type=Path, required=True)
    parser.add_argument('--count', type=int, default=10)
    args = parser.parse_args()
    if 'PLAN_STAGE_FILE' in os.environ or args.count < 2 or args.count % 2:
        parser.error('Unset PLAN_STAGE_FILE and choose a positive even transaction count')
    root = args.out.resolve()
    root.mkdir(parents=True)
    for pos, side in enumerate(('base', 'probe', 'probe', 'base')):
        capture(getattr(args, side), root / f'{pos}-{side}', args.count, side == 'probe')
    report(root)
