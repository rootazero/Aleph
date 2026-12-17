"""Observe a serial B/P/P/B workload. Never combine probe timings with production trials."""
import argparse
from collections import Counter, defaultdict
import hashlib
import json
import os
from pathlib import Path
from statistics import median
import time
from unittest.mock import patch

from experiment import difference, usage
from live import TOPIC, data
from payload import expected_spill
from provenance import digest, live_executable
from run import (check_restore, check_terminal, control_instance, gateway, history_sends,
                 receive_change, rpc, sample_input, session, turn, verify_plan)
from stages import decode_spans, link_spans

ORDER = ('base', 'probe', 'probe', 'base')


def diagnostic_input(case, label):
    _, action, expected, _ = sample_input(case, 'first')
    if label == 'changed':
        action['items'][0]['status'] = expected['items'][0]['status'] = 'completed'
    return action, expected, hashlib.sha256(json.dumps(action, sort_keys=True).encode()).hexdigest()


def validate_stages(tx, rows):
    if diagnostic_input(tx['case'], tx['workload'])[2] != tx['input_sha256']:
        raise ValueError('Unexpected diagnostic input')
    counts = Counter(row['stage'] for row in rows if not row.get('unlinked'))
    required = ('commit write_hold decode_old resolve format decode_new progress bind to_value '
                'clean flatten ingress_tokens budget tokens latch history activity page read_committed '
                'read_hold recovery messages history_json plan_encode_diagnostic envelope_value history_wire').split()
    if tx['workload'] != 'identical':
        required.extend('encode_numbers live_write record replace'.split())
        if tx['case'] != '0':
            required.append('owners')
    if tx['workload'] == 'changed':
        required.append('backup')
    if tx['case'] == '1000':
        required.extend(('persist index index_text chunk_lines commit_tx begin_tx delete_source gate_tokens '
                         'hint hygiene index_hold index_wait limits offload parse_json prepare quota render '
                         'session_size source_size').split())
        if not counts['porter'] == counts['trigram'] == counts['chunk_title'] == 201:
            raise ValueError(f'Unmatched SQL writes {counts}')
    for stage in required:
        if counts[stage] != 1:
            raise ValueError(f'Unmatched {stage}: {counts}')


def schedule(count):
    for index in range(-2, count):
        for case in (('0', '4') if index % 2 == 0 else ('1000',)):
            for revision, label in [('1', 'first'), ('1', 'identical'), ('2', 'changed')]:
                yield dict(trial=index, case=case, workload=label, revision=revision)
                if case == '0':
                    break


def diagnostic_grid(count):
    return [dict(r, input_sha256=diagnostic_input(r['case'], r['workload'])[2]) for r in schedule(count)]


def validate_intent(intent):
    count = intent['count']
    if (type(count) is not int or count < 2 or count % 2 or intent['order'] != list(ORDER)
            or intent['schedule'] != diagnostic_grid(count)):
        raise ValueError('Unexpected diagnostic grid')


def validate_transactions(rows, count):
    sessions = {}
    for row, expected in zip(rows, schedule(count), strict=True):
        if any(row.get(k) != v for k, v in expected.items()):
            raise ValueError('Wrong diagnostic workload or order')
        cell = row['trial'], row['case']
        if sessions.setdefault(cell, row['session']) != row['session']:
            raise ValueError('Session changed during diagnostic')
    if len(set(sessions.values())) != len(sessions):
        raise ValueError('Session reused across cells')
    for field in ('run', 'tool'):
        if not all(r[field] for r in rows) or len({r[field] for r in rows}) != len(rows):
            raise ValueError(f'Invalid or duplicate {field}')


def exercise(fixture, index, case, *, observer=None, frames=None, pid=None):
    url, root, script = fixture
    key = None
    for revision, label in [('1', 'first'), ('1', 'identical'), ('2', 'changed')]:
        action, expected, input_hash = diagnostic_input(case, label)
        identity = {}
        before_usage = usage(pid) if pid else {}
        start = time.monotonic_ns()
        actual, results = turn(url, script, [action], f'{case}_{index}_{label}', frames, key, meta=identity)
        if key and key != actual:
            raise ValueError('Unmatched session')
        key = actual
        receipt, elapsed, size = results[0]
        if not receipt.get('success'):
            raise ValueError('Write failed')
        visible = None if case == '0' else expected
        event_bytes = 0
        if observer is not None:
            stamp = dict(instance_id=script.instance, revision=revision)
            if case != '1000':
                verify_plan(expected, receipt['snapshot'])
                if receipt['plan_stamp'] != stamp:
                    raise ValueError('Receipt stamp mismatch')
            elif not receipt.get('output', '').startswith('[Full output persisted:'):
                raise ValueError('Expected spill')
            check_terminal(identity, expected, stamp, case == '1000')
            if label != 'identical':
                def record(frame):
                    event = data(frame)
                    if event is not None:
                        print(json.dumps(frame, ensure_ascii=False), file=frames, flush=True)
                    return event
                event_bytes = receive_change(observer, key, visible, stamp, record)
        sizes = []
        before = time.monotonic_ns()
        with session(url) as reader:
            history = rpc(reader, 'chat.history', dict(session_key=key), 2, sizes=sizes)
        verify_plan(visible, history['plan'])
        if history['plan_stamp']['revision'] != revision:
            raise ValueError('Version mismatch')
        if observer is not None:
            check_restore(visible, revision, script.instance, history, 0, 0)
        elapsed_read = time.monotonic_ns() - before
        end = time.monotonic_ns()
        after_usage = usage(pid) if pid else {}
        spill = b''
        if observer is not None and case == '1000':
            path = Path(receipt['output'].split(': ', 1)[1].split(' (', 1)[0]).resolve()
            if not path.is_relative_to(root.resolve()):
                raise ValueError('Unexpected spill location')
            spill = path.read_bytes()
            if spill != expected_spill(expected, stamp):
                raise ValueError('Stored bytes differ from expected rendering')
            if index == 1 and label == 'first':
                (Path(frames.name).parent / 'spill.txt').write_bytes(spill)
        files = {str(p.relative_to(root)): p.stat().st_size for p in root.rglob('index.db*')
                 if p.is_file()} if root else {}
        yield dict(run=identity['run_id'], session=key, tool=identity['tool_id'], revision=revision,
                   trial=index, case=case, workload=label, start=start, read_start=before, end=end,
                   instance=history['plan_stamp'].get('instance_id'), event_bytes=event_bytes,
                   input_sha256=input_hash, spill_bytes=len(spill), spill_lines=len(spill.splitlines()),
                   terminal_bytes=identity.get('terminal_bytes'), terminal_plan=identity.get('terminal_plan'),
                   spill_sha256=hashlib.sha256(spill).hexdigest(),
                   process_window=difference(before_usage, after_usage), index_files=files,
                   write_ns=elapsed, reconnect_ns=elapsed_read,
                   end_bytes=size, history_bytes=len(sizes[0].encode()))
        if case == '0':
            break


def capture(server, folder, count, enabled):
    folder.mkdir()
    env = {'PLAN_STAGE_FILE': str(folder / 'trace.txt'),
           'PLAN_CAPTURE_FILE': str(folder / 'capture.jsonl')} if enabled else {}
    with patch.dict(os.environ, env), gateway(server.resolve(), folder, measure_peak=True) as fixture, \
            (folder / 'transactions.jsonl').open('x') as stream, (folder / 'frames.jsonl').open('x') as frames:
        url, _, script = fixture
        pid = int((folder / 'pid').read_text())
        live_executable(pid, server)
        control_instance(url, script)
        with session(url) as observer, history_sends() as counts:
            rpc(observer, 'events.subscribe', {'topics': [TOPIC]}, 2)
            for index in range(-2, count):
                for case in (('0', '4') if index % 2 == 0 else ('1000',)):
                    for row in exercise(fixture, index, case, observer=observer, frames=frames, pid=pid):
                        row.update(pid=pid, history_calls=counts[row['session']])
                        print(json.dumps(row), file=stream, flush=True)
        live_executable(pid, server)


def check_captures(folder, transactions, pid):
    by_kind = defaultdict(list)
    for line in (folder / 'capture.jsonl').read_text().splitlines():
        actual_pid, at, kind, value = json.loads(line)
        if actual_pid != pid:
            raise ValueError('Cross-process capture')
        by_kind[kind].append((at, value))
    for kind in ('output', 'value', 'raw', 'budget', 'history'):
        if len(by_kind[kind]) != len(transactions) + int(kind == 'history'):
            raise ValueError(f'Unexpected {kind} count: {dict((k, len(v)) for k, v in by_kind.items())}')
    by_kind['history'].pop(0)  # Independent instance control, before any timed requests.
    for i, tx in enumerate(transactions):
        record = {}
        for k, captures in by_kind.items():
            at, record[k] = captures[i]
            if not tx['start'] <= at <= tx['end']:
                raise ValueError(f'{k} outside transaction {i}')
        value = record['value']
        call, raw = record['raw']
        budget_call, gate, original = record['budget']
        if (record['output'] != value or json.loads(raw) != value or call not in (None, tx['tool'])
                or budget_call != tx['tool'] or (original or gate) != raw):
            raise ValueError(f'Raw or budget receipt differs at {i}')
        stamp = dict(instance_id=tx['instance'], revision=tx['revision'])
        if value['plan_stamp'] != stamp:
            raise ValueError('Wrong captured version')
        wire = record['history']
        history = json.loads(wire)['result']
        if (history['session_key'] != tx['session'] or history['plan_stamp'] != stamp
                or len(wire.encode()) != tx['history_bytes']):
            raise ValueError('Wire response mismatch')
        verify_plan(None if tx['case'] == '0' else value['snapshot'], history['plan'])
        if tx['trial'] == 1 and tx['workload'] == 'first':
            (folder / 'receipt.json').write_text(raw)
            (folder / 'history.json').write_text(wire)


def report(parent):
    intent = json.loads((parent / 'intent.json').read_text())
    validate_intent(intent)
    values, pids, unmatched = defaultdict(list), set(), Counter()
    with (parent / 'spans.jsonl').open('x') as dest, (parent / 'unlinked.jsonl').open('x') as other:
        for pos, side in enumerate(ORDER):
            folder = parent / f'{pos}-{side}'
            pid = int((folder / 'pid').read_text())
            if pid in pids or pid <= 0:
                raise ValueError('Duplicate diagnostic PID')
            pids.add(pid)
            transactions = list(map(json.loads, (folder / 'transactions.jsonl').read_text().splitlines()))
            validate_transactions(transactions, intent['count'])
            trace = folder / 'trace.txt'
            lines = trace.read_text().splitlines() if trace.exists() else []
            if (side == 'probe') != bool(lines):
                raise ValueError(f'Unexpected instrumentation status in {folder}')
            if lines:
                check_captures(folder, transactions, pid)
            intervals = [dict(start=int(s.split()[1]), end=int(s.split()[2]), line=s) for s in lines]
            buckets = defaultdict(list)
            for span in link_spans(intervals, [dict(t, request=t['run']) for t in transactions]):
                if 'unlinked' in span:
                    unmatched[span['unlinked']] += 1
                    print(json.dumps(dict(span, pid=pid)), file=other)
                else:
                    buckets[span['request']].append(span['line'])
            for tx in transactions:
                calls = ('first', 'identical', 'changed').index(tx['workload']) + 1
                if tx['history_calls'] != calls or tx['pid'] != pid:
                    raise ValueError('Wrong process or history count')
                warm = tx['trial'] < 0
                group = (side, tx['case'], tx['workload'])
                if not warm:
                    for key in ('write_ns', 'reconnect_ns', 'end_bytes', 'history_bytes', 'event_bytes'):
                        values[(*group, key)].append(tx[key])
                if not lines:
                    if tx['input_sha256'] != diagnostic_input(tx['case'], tx['workload'])[2]:
                        raise ValueError('Unexpected baseline input')
                    continue
                meta = {k: tx[k] for k in ('pid', 'run', 'session', 'tool', 'revision', 'instance',
                                           'trial', 'case', 'workload')}
                rows = decode_spans(buckets[tx['run']], meta)
                validate_stages(tx, rows)
                totals = Counter()
                for index, row in enumerate(rows):
                    row['phase'] = ('write' if row['end'] <= tx['read_start'] else
                                    'restore' if row['start'] >= tx['read_start'] else 'overlap')
                    print(json.dumps(dict(row, index=index)), file=dest)
                    if row.get('unlinked'):
                        unmatched['parent_' + row['unlinked']] += 1
                        continue
                    if not warm:
                        for key in ('wall_ns', 'self_ns', 'alloc_count', 'alloc_bytes', 'bytes', 'count'):
                            totals[(*group, row['phase'], row['stage'], key)] += row[key]
                for key, total in totals.items():
                    values[key].append(total)
    summary = {'/'.join(k): dict(n=len(v), median=median(v), total=sum(v)) for k, v in sorted(values.items())}
    (parent / 'summary.json').write_text(json.dumps(summary, indent=2))
    (parent / 'unlinked.json').write_text(json.dumps(unmatched, indent=2))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ('base', 'probe', 'out'):
        parser.add_argument('--' + flag, type=Path, required=True)
    parser.add_argument('--count', type=int, default=10)
    args = parser.parse_args()
    if {'PLAN_STAGE_FILE', 'PLAN_CAPTURE_FILE'}.intersection(os.environ) or args.count < 2 or args.count % 2:
        parser.error('Unset PLAN_STAGE_FILE and choose a positive even transaction count')
    root = args.out.resolve()
    root.mkdir(parents=True)
    builds = {k: digest(getattr(args, k)) for k in set(ORDER)}
    if len(set(builds.values())) != 2:
        parser.error('Base and probe must be distinct')
    scripts = {p.name: digest(p) for p in Path(__file__).parent.glob('*.py')}
    grid = diagnostic_grid(args.count)
    intent = dict(order=ORDER, count=args.count, schedule=grid,
                  clock='monotonic_ns', allocation_scope='process', builds=builds, scripts=scripts,
                  patch=digest(Path(__file__).with_name('probe.patch')))
    (root / 'intent.json').write_text(json.dumps(intent, indent=2))
    for pos, side in enumerate(ORDER):
        capture(getattr(args, side), root / f'{pos}-{side}', args.count, side == 'probe')
        if digest(getattr(args, side)) != builds[side]:
            raise ValueError('Diagnostic binary changed')
    report(root)
