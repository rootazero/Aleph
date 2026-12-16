"""Serial, order-balanced release experiments. Retain every failed run in a new directory."""
import argparse
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
import ctypes
import hashlib
from itertools import product
from statistics import median
import json
import os
from pathlib import Path
import struct
import sys
import time

from paired import SIDES, calibrate, estimate, grid, quantile, schedule_groups, validate
from paired import validate_batches
from provenance import digest, driver_hashes, live_executable, verify_build, verify_processes
from run import gateway, sample_input, snapshots, write_samples
from terminal_latency import audit_screen, interaction, screen_input
from search_live import POSITIONS, check_workload, expected_ranks, first_hit, inputs, validate_hit


RPC = ['write_receipt', 'reconnect_history']
PTY = ['launch_to_row', 'input_echo', 'submit_to_row', 'reconnect_to_row']
SEARCH = ['first_query', 'submit_to_hit']
VISIBLE = ['submit_to_row', 'reconnect_to_row']
ALLOC = ('alloc_calls', 'alloc_bytes')
USAGE = ('cpu_ns', 'rss_bytes', 'disk_read_bytes', 'disk_write_bytes', 'peak_footprint_bytes')
QUANTILES = [('p50', .5), ('p95', .95), ('p99', .99)]


def save(path, value):
    with path.open('x') as stream:
        json.dump(value, stream, indent=2, allow_nan=False)


def fingerprints(folder):
    return {str(p.relative_to(folder)): digest(p) for p in folder.rglob('*')
            if p.is_file() and p != folder / 'seal.json'}


def run_hashes(folder):
    return ''.join(f'{digest(p)}  {p.relative_to(folder)}\n' for p in sorted(folder.rglob('*'))
                   if p.is_file() and p != folder / 'batches.sha256')


def seal_run(folder):
    with (folder / 'batches.sha256').open('x') as output:
        output.write(run_hashes(folder))


def verify_run(folder):
    if (folder / 'batches.sha256').read_text() != run_hashes(folder):
        raise ValueError('Experiment seal mismatch')


def verify_original(folder, signature, builds):
    verify_run(folder)
    prior = json.loads((folder / 'intent.json').read_text())
    if (prior != signature or json.loads((folder / 'builds.json').read_text()) != builds
            or json.loads((folder / 'result.json').read_text())['failed']
            or prior['mode'] not in ('control', 'candidate')
            or [b['batch'] for b in prior['expected']] != [0, 1] * (len(prior['expected']) // 2)
            or not prior['expected']):
        raise ValueError('Expected two successful sealed batches with identical inputs')


def seal(folder, identity, limits):
    save(folder / 'margins.json', dict(identity=identity, limits=limits))
    save(folder / 'seal.json', fingerprints(folder))


def check_control(folder, identity):
    if json.loads((folder / 'seal.json').read_text()) != fingerprints(folder):
        raise ValueError('Control evidence changed')
    frozen = json.loads((folder / 'margins.json').read_text())
    if frozen['identity'] != identity:
        raise ValueError('Control mismatch')
    return frozen['limits']


def check_turns(rows, recovery):
    sessions, runs, tools, instances = set(), set(), set(), set()
    for write, read in zip(rows[::2], rows[1::2], strict=True):
        for k in ('session', 'run_id', 'tool_id', 'spill'):
            if write[k] != read[k] or (k != 'spill' and not write[k]):
                raise ValueError(f'Unmatched {k}')
        if write['session'] in sessions or write['run_id'] in runs or write['tool_id'] in tools:
            raise ValueError('Session or run reused')
        sessions.add(write['session'])
        runs.add(write['run_id'])
        tools.add(write['tool_id'])
        instances.add(read['stamp']['instance_id'])
        prior = int(recovery == 'legacy' and write['spill'])
        if (write['history_calls'], read['history_calls']) != (prior, prior + 1):
            raise ValueError('Unexpected pre-read')
        if min(write['wire_bytes'], read['wire_bytes']) <= 0 or len(instances) != 1:
            raise ValueError('Missing payload or process restart')


def counts(root, pid):
    data = (root / 'home' / f'alloc-{pid}').read_bytes()
    return dict(zip(ALLOC, struct.unpack('=QQ', data), strict=True))


def usage(pid):
    if sys.platform != 'darwin':
        return {}
    # macOS SDK sys/resource.h, rusage_info_v4 after its 16-byte UUID.
    lib = ctypes.CDLL('/usr/lib/libSystem.B.dylib', use_errno=True)
    buf = (ctypes.c_uint64 * 64)()
    scale = (ctypes.c_uint32 * 2)()
    if lib.proc_pid_rusage(pid, 4, ctypes.byref(buf)) or lib.mach_timebase_info(ctypes.byref(scale)):
        raise OSError(ctypes.get_errno(), 'proc_pid_rusage')
    return dict(cpu_ns=(buf[2] + buf[3]) * scale[0] // scale[1], rss_bytes=buf[8],
                disk_read_bytes=buf[18], disk_write_bytes=buf[19], peak_footprint_bytes=buf[30])


def difference(before, after):
    return {k: v if k in ('peak_footprint_bytes', 'rss_bytes') else v - before[k]
            for k, v in after.items()}


def peak_estimate(peaks):
    if len(peaks) != 4:
        raise ValueError('Expected four independent peak RSS pairs')
    values = [(p['candidate'] - p['base']) / p['base'] for p in peaks]
    # Enumerate all resamples within the two launch orders.
    draws = [median(sample) for sample in product(values[:2], values[:2], values[2:], values[2:])]
    return dict(relative=True, pairs=peaks, median=median(values), consistent=max(values) < 0,
                interval=[min(draws), max(draws)])


def stats(rows, resources, allocation=False):
    pooled = defaultdict(lambda: defaultdict(list))
    grouped = defaultdict(list)
    lower = defaultdict(list)
    for row in rows:
        pooled[row['phase']][row['side']].append(row['elapsed_ns'])
        if row['phase'] in VISIBLE:
            lower[row['pair'], row['side'], row['phase']].append(row['lower_ns'])
        grouped[row['pair'], row['side'], row['phase']].append(row['elapsed_ns'])
    pairs = []
    for pair, (group, launch, first) in enumerate(schedule_groups()):
        record = dict(group=group, launch=launch, first=first)
        for side in SIDES:
            record[side] = {f'{phase}.{name}': quantile(grouped[pair, side, phase], q)
                            for phase in pooled for name, q in QUANTILES}
            for phase in VISIBLE:
                if phase in pooled:
                    record[side][phase + '.bound95'] = (quantile(lower[pair, side, phase], .95)
                        if side == 'base' else record[side][phase + '.p95'])
            record[side].update(resources[pair, side])
        pairs.append(record)
    totals = {phase: {side: {name: quantile(values, q) for name, q in QUANTILES}
                      for side, values in sides.items()} for phase, sides in pooled.items()}
    metrics = {metric: estimate(pairs, metric) for metric in (ALLOC if allocation else pairs[0]['base'])}
    return dict(attempts=len(rows), errors=0, pooled_ns=totals, pairs=pairs, metrics=metrics)


def sample(root, fixture, manifest, trial, folder, pool):
    case = manifest['case']
    if manifest['phases'] == SEARCH:
        workload = manifest['workload'].removeprefix('search_')
        request = dict(workload=workload, position=manifest['recovery'], marker=marker(trial))
        trace = dict(stage='setup', frames=[])
        try:
            hit = first_hit(fixture, request | dict(trace=trace))
        except Exception as error:
            frames = trace.pop('frames')
            (folder / 'search-failure.jsonl').write_bytes(b'\n'.join(frames))
            save(folder / 'search-failure.json', dict(request, **trace, trial=trial,
                 frames=len(frames), error=repr(error), group_side=folder.name))
            raise
        for phase in SEARCH:
            yield dict(case=case, phase=phase, trial=trial, elapsed_ns=hit[phase], error=None, hit=hit,
                       workload=manifest['workload'], recovery=request['position'], digest=manifest['digest'])
    elif manifest['workload'] == 'terminal':
        for row in interaction(fixture, root / 'target/release/aleph-tui', int(case), trial, folder, pool):
            yield dict(row, workload='terminal', recovery='ui', digest=manifest['digest'])
    else:
        yield from write_samples(fixture, 1, only=case, restore=True,
                                 workload=manifest['workload'], recovery=manifest['recovery'], offset=trial)


def marker(index):
    return f'search{index + 1:08d}'


def audit_commit(commit, tool_id, case, changed=True):
    spill = case in ('1000', 'all_done')
    if (commit['tool_id'] != tool_id or not commit['run_id'] or commit['spill'] is not spill
            or commit['terminal_plan'] is not (not spill) or commit['terminal_bytes'] <= 0
            or (commit.get('event_bytes', 0) > 0) != changed):
        raise ValueError('Wrong tool, budget path, terminal or publication evidence')


def audit_history(folder, manifest, history):
    if manifest['phases'] == RPC:
        check_turns(history, manifest['recovery'])
        workload, case = manifest['workload'], manifest['case']
        revision = '2' if workload in ('matched_first', 'changed', 'matched_changed') else '1'
        clocks = {'connect_ns', 'receive_ns', 'decode_ns', 'close_ns', 'validate_ns'}
        for trial, (write, read) in enumerate(zip(history[::2], history[1::2], strict=True), -1):
            for row in (write, read):
                audit_commit(row, f'qa_{case}_{trial}_0', case, not workload.endswith('identical'))
            timing = read['history_timing']
            if (not read['stamp']['instance_id'] or read['stamp']['revision'] != revision
                    or timing.keys() != clocks or min(timing.values()) < 0
                    or sum(timing.values()) > read['elapsed_ns']):
                raise ValueError('Invalid history timing or stamp')
        if manifest['workload'].startswith('matched_'):
            for index, row in enumerate(history[::2]):
                if (row['binding_count'] != index + 1 or not row['retired'] or
                        history[index * 2 + 1]['prefix_shape'] != dict(messages=4, bytes=970, content_bytes=128)):
                    raise ValueError('Unequal prefix, binding growth or missing reset')
    elif manifest['phases'] == SEARCH:
        runs = set()
        for index, (a, b) in enumerate(zip(history[::2], history[1::2], strict=True), -1):
            h = a['hit']
            key = marker(index)
            validate_hit(h, 'agent:main:qa-' + key, h['run'], 'scratchpad:' + key[-8:])
            check_workload(h)
            labels = [h['source']]
            if h['workload'] != 'first':
                labels.insert(0, 'scratchpad:' + (key + '_p_0')[-8:])
            term = POSITIONS[manifest['recovery']][1]
            ranks = expected_ranks(h['workload'], term, labels)
            if (not h['run'] or h['run'] in runs or h != b['hit'] or h['position'] != manifest['recovery']
                    or 'search_' + h['workload'] != manifest['workload']
                    or h['ranks'] != {term: [list(pair) for pair in ranks]}
                    or h['hits'] != sum(label == h['source'] for label, _ in ranks)
                    or a['elapsed_ns'] != h['hit_ns'] - h['receipt_ns']
                    or b['elapsed_ns'] != h['hit_ns'] - h['submit_ns']):
                raise ValueError('Search query, clock or run mismatch')
            runs.add(h['run'])
    else:
        sessions, runs, instances = set(), set(), set()
        for index, row in enumerate(history):
            phase = row['phase']
            if phase in ('launch_to_row', 'submit_to_row'):
                commit = row['commit']
                tag, revision = ('load', '1') if phase == 'launch_to_row' else ('push', '2')
                audit_commit(commit, f'qa_{tag}{index // len(PTY) - 1}_0', manifest['case'])
                instances.add(commit['stamp']['instance_id'])
                if (len(instances) != 1 or not commit['stamp']['instance_id']
                        or commit['stamp']['revision'] != revision or commit['run_id'] in runs):
                    raise ValueError('Unexpected terminal run or version')
                runs.add(commit['run_id'])
            if phase == 'reconnect_to_row' and row['recovery_kind'] != 'new_tui':
                raise ValueError('Wrong recovery path')
            audit_screen(folder, row)
            if index % len(PTY) == 0:
                key = row['session']
                if key in sessions:
                    raise ValueError('Repeated TUI session')
                sessions.add(key)
            if row['session'] != key:
                raise ValueError('Unexpected TUI session change')


def audit_launches(folder, manifest, rows):
    validate(rows, manifest)
    pids = {}
    for group in range(4):
        log = json.loads((folder / f'launch-{group}.json').read_text())
        if log['order'] != list(SIDES if group < 2 else SIDES[::-1]):
            raise ValueError('Wrong launch order')
        verify_processes(list(log['pids'].values()))
        for side in SIDES:
            path = folder / f'{group}-{side}'
            pid = int((path / 'pid').read_text())
            if log['pids'][side] != pid:
                raise ValueError('Launch PID mismatch')
            pids[group, side] = pid
            warm = json.loads((path / 'warmup.json').read_text())
            validate_warmup(warm, manifest)
    for row in rows:
        expected = row['pair'] % 5 * manifest['trials'] + row['trial']
        if row['pid'] != pids[row['group'], row['side']] or row['process_trial'] != expected:
            raise ValueError('Trial does not match launch record')


def audit_histories(folder, manifest, rows):
    for group in range(4):
        for side in SIDES:
            path = folder / f'{group}-{side}'
            warm = json.loads((path / 'warmup.json').read_text())
            audit_history(path, manifest, warm + [r for r in rows if r['group'] == group and r['side'] == side])


def checked_sample(rows, index):
    for row in rows:
        if row['trial'] != index:
            raise ValueError(f"Expected trial {index}, got {row['trial']}")
        yield row


def batch(roots, out, manifest):
    out.mkdir()
    save(out / 'manifest.json', manifest)
    save(out / 'grid.json', list(grid(manifest)))
    rows, resources, peak_pairs = [], {}, []
    with (out / 'observations.jsonl').open('x') as stream, (out / 'resources.jsonl').open('x') as costs:
        for group in range(4):
            with ExitStack() as stack:
                fixtures, pids = {}, {}
                pool = stack.enter_context(ThreadPoolExecutor(max_workers=1))
                launch = SIDES if group < 2 else SIDES[::-1]
                for side in launch:
                    folder = out / f'{group}-{side}'
                    folder.mkdir()
                    fixtures[side] = stack.enter_context(gateway(roots[side] / 'target/release/aleph-server', folder, measure_peak=True))
                    pids[side] = int((folder / 'pid').read_text())
                verify_processes(list(pids.values()))
                binaries = {s: live_executable(pids[s], roots[s] / 'target/release/aleph-server')
                            for s in SIDES}
                save(out / f'launch-{group}.json', dict(order=list(fixtures), pids=pids, binaries=binaries,
                                                       load=os.getloadavg(), at=time.time()))
                for side, fixture in fixtures.items():
                    folder = out / f'{group}-{side}'
                    warm = list(sample(roots[side], fixture, manifest, -1, folder, pool))
                    save(folder / 'warmup.json', warm)
                    validate_warmup(warm, manifest)

                for offset in range(5):
                    pair = group * 5 + offset
                    order = SIDES if (offset + group) % 2 == 0 else SIDES[::-1]
                    for side in order:
                        folder = out / f'{group}-{side}'
                        pid = pids[side]
                        def snapshot():
                            return counts(fixtures[side][1], pid) if manifest['allocation'] else usage(pid)
                        start = snapshot()
                        for trial in range(manifest['trials']):
                            index = offset * manifest['trials'] + trial
                            stream_rows = sample(roots[side], fixtures[side], manifest, index, folder, pool)
                            for row in checked_sample(stream_rows, index):
                                row.update(batch=manifest['batch'], group=group, pair=pair, side=side,
                                           pid=pid, launch=next(iter(fixtures)), first=order[0],
                                           process_trial=index, trial=trial)
                                print(json.dumps(row), file=stream, flush=True)
                                rows.append(row)
                                if row['error']:
                                    raise ValueError(f'Failed observation {len(rows)} in {out}')
                        end = snapshot()
                        cost = difference(start, end)
                        check_cost(cost, manifest['allocation'])
                        resources[pair, side] = cost
                        print(json.dumps(dict(pair=pair, side=side, pid=pid, start=start, end=end, cost=cost,
                                              load=os.getloadavg(), at=time.time())), file=costs, flush=True)
                for side in SIDES:
                    live_executable(pids[side], Path(binaries[side]))
            if not manifest['allocation'] and hasattr(os, 'wait4'):
                peaks = {side: json.loads((out / f'{group}-{side}/peak.json').read_text()) for side in SIDES}
                if any(peak['pid'] != pids[side] or peak['peak_rss_bytes'] <= 0 for side, peak in peaks.items()):
                    raise ValueError('Invalid group RSS')
                peak_pairs.append({s: value['peak_rss_bytes'] for s, value in peaks.items()})
    with (out / 'observations.jsonl').open() as stream:
        recorded = [json.loads(line) for line in stream]
    if recorded != rows:
        raise ValueError('Observation log differs from captured samples')
    audit_launches(out, manifest, recorded)
    audit_histories(out, manifest, recorded)
    launches = [json.loads((out / f'launch-{g}.json').read_bytes()) for g in range(4)]
    counters = list(map(json.loads, (out / 'resources.jsonl').read_bytes().splitlines()))
    if audit_costs(counters, launches, manifest['allocation']) != resources:
        raise ValueError('Resource log differs from captured samples')
    summary = stats(rows, resources, manifest['allocation'])
    if peak_pairs:
        summary['metrics']['peak_rss_bytes'] = peak_estimate(peak_pairs)
    save(out / 'summary.json', summary)
    return summary['metrics']


def audit_costs(counters, launches, allocation):
    order = [(pair, side, launches[g]['pids'][side])
             for pair, (g, _, first) in enumerate(schedule_groups())
             for side in (SIDES if first == 'base' else SIDES[::-1])]
    resources = {}
    for counter, identity in zip(counters, order, strict=True):
        if (counter['pair'], counter['side'], counter['pid']) != identity:
            raise ValueError('Counter order or PID mismatch')
        cost = counter['cost']
        for snapshot in ('start', 'end'):
            check_cost(counter[snapshot], allocation)
        if difference(counter['start'], counter['end']) != cost:
            raise ValueError('Counter window mismatch')
        check_cost(cost, allocation)
        resources[identity[:2]] = cost
    return resources


def check_cost(cost, allocation):
    expected = ALLOC if allocation else USAGE
    if (cost.keys() != set(expected) or any(type(n) is not int or n < int(not k.startswith('disk_'))
                                           for k, n in cost.items())):
        raise ValueError('Invalid or missing process counters')


def scenarios():
    yield '1000', 'first', 'legacy', 30
    yield '1000', 'first', 'first_read', 3
    for workload in ('identical', 'changed'):
        yield '1000', workload, 'first_read', 2
    for kind in ('first', 'identical', 'changed'):
        yield '1000', 'matched_' + kind, 'first_read', 2
        for position in POSITIONS:
            yield '1000', 'search_' + kind, position, 2
    for case in snapshots():
        if case != '1000':
            yield case, 'first', 'legacy', 2
    for case in ('6', '1000'):
        yield case, 'terminal', 'ui', 1


def expected_cells(full: bool, scenario: str | None) -> list[dict]:
    cells = []
    for case, workload, recovery, trials in scenarios():
        if scenario and scenario != '-'.join((case, workload, recovery)):
            continue
        ui = workload == 'terminal'
        search = workload.startswith('search_')
        if search:
            data = [inputs(workload.removeprefix('search_')), POSITIONS[recovery], 5]
            identity = hashlib.sha256(json.dumps(data, sort_keys=True).encode()).hexdigest()
        else:
            identity = screen_input(int(case))[-1] if ui else sample_input(case, workload)[-1]
        cells.append(dict(case=case, workload=workload, recovery=recovery, trials=30 if full else trials,
                          phases=SEARCH if search else PTY if ui else RPC, digest=identity))
    if not cells:
        raise ValueError('Empty experiment selection')
    return cells


def schedule_intent(cell):
    pairs = [dict(pair=i, group=g, launch=launch, first=first)
             for i, (g, launch, first) in enumerate(schedule_groups())]
    rows = list(grid({'batch': 0, **cell}))
    encoded = json.dumps(rows, indent=2, allow_nan=False).encode()
    return dict(pairs=pairs, observations=len(rows), warmup_trial=-1,
                warmup_observations=4 * len(SIDES) * len(cell['phases']),
                grid_sha256=hashlib.sha256(encoded).hexdigest())


def validate_warmup(rows, manifest):
    if [r['phase'] for r in rows] != manifest['phases']:
        raise ValueError('Missing or reordered warmup')
    for row in rows:
        if (row['error'] is not None or row['trial'] != -1
                or not 0 < row['elapsed_ns'] < float('inf')
                or any(row[k] != manifest[k] for k in ('digest', 'case', 'workload', 'recovery'))):
            raise ValueError('Invalid warmup')


def distinct(left, right, base, candidate):
    if (left.resolve() == right.resolve() or base['revision'] == candidate['revision']
            or base['hashes']['aleph-server'] == candidate['hashes']['aleph-server']):
        raise ValueError('Expected distinct checkouts, revisions and server binaries')


def require_control(roots, builds):
    if roots['base'] != roots['candidate'] or builds['base'] != builds['candidate']:
        raise ValueError('B/B requires one checkout and binary, launched in separate processes')


def freeze(metrics):
    if len(metrics) != 2 or not metrics[0] or metrics[0].keys() != metrics[1].keys():
        raise ValueError('Expected two complete controls')
    missing = {key for m in metrics for key, value in m.items() if not value.get('resolved', True)}
    if any(not key.endswith('.bound95') for key in missing):
        raise ValueError('Missing control interval')
    complete = [{k: v['interval'] for k, v in m.items() if k not in missing} for m in metrics]
    limits = calibrate(complete) if complete[0] else {}
    limits.update(dict.fromkeys(sorted(missing)))
    if any(metrics[0][k]['relative'] != metrics[1][k]['relative'] for k in limits):
        raise ValueError('Control units differ')
    return {k: dict(margin=v, relative=metrics[0][k]['relative'],
                    calibrated=all(m[k].get('resolved', True) for m in metrics)) for k, v in limits.items()}


def compare(limits, metrics):
    if len(metrics) != 2 or any(m.keys() != limits.keys() for m in metrics):
        raise ValueError('Unmatched candidate metrics')
    results = {}
    for key, frozen in limits.items():
        if any(m[key]['relative'] != frozen['relative'] for m in metrics):
            raise ValueError(f'Different metric units: {key}')
        limit = frozen['margin']
        resolved = frozen['calibrated'] and limit is not None and all(m[key].get('resolved', True) for m in metrics)
        results[key] = dict(**frozen, resolved=resolved,
                            gain=resolved and all(m[key]['consistent'] and m[key]['interval'][1] < -limit
                                                  for m in metrics),
                            regression=resolved and
                            all(m[key]['interval'][0] > limit for m in metrics))
    return results


def verdict(metrics, primary):
    paths = RPC if primary == 'both' else [primary]
    return (all(metrics[p + '.p95']['gain'] for p in paths)
            and not any(item['regression'] for item in metrics.values()))


def attempt(roots, out, manifest, run=batch):
    try:
        return run(roots, out, manifest)
    except Exception as error:
        out.mkdir(exist_ok=True)
        log = out / 'observations.jsonl'
        rows = [json.loads(x) for x in log.read_text().splitlines()] if log.exists() else []
        import traceback
        row_errors = sum(bool(row.get('error')) for row in rows)
        save(out / 'failure.json', dict(reason=repr(error), recorded=len(rows),
             traceback=traceback.format_exc(), row_errors=row_errors, errors=max(1, row_errors),
             expected=len(schedule_groups()) * len(SIDES) * manifest['trials'] * len(manifest['phases'])))
        print(out, repr(error), file=sys.stderr, flush=True)
        return None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for side in (*SIDES, 'out'):
        parser.add_argument('--' + side, type=Path, required=True)
    parser.add_argument('--mode', required=True, choices=['control', 'candidate', 'smoke'])
    parser.add_argument('--control', type=Path)
    parser.add_argument('--primary', choices=['both', *RPC], default='both')
    parser.add_argument('--full-guards', action='store_true', help='30 trials per pair on guard paths too')
    parser.add_argument('--allocation-only', action='store_true')
    parser.add_argument('--replicate', type=Path)
    parser.add_argument('--scenario', choices=['-'.join(s[:3]) for s in scenarios()])
    args = parser.parse_args()
    roots = {s: getattr(args, s).resolve() for s in SIDES}
    builds = {s: verify_build(root, args.allocation_only) for s, root in roots.items()}
    if args.mode == 'control':
        require_control(roots, builds)
    elif args.mode == 'candidate':
        distinct(roots['base'], roots['candidate'], builds['base'], builds['candidate'])
    for key in ('rust', 'cargo', 'lock', 'flags', 'options'):
        if builds['base'][key] != builds['candidate'][key]:
            raise ValueError(f'Different build settings: {key}')
    qa = Path(__file__).resolve().parents[1]
    entries = [Path(__file__).resolve(), qa / 'session_plan/panel.cjs']
    scripts = driver_hashes(qa, entries)
    if args.mode == 'candidate':
        if not args.control:
            parser.error('candidate requires --control')
        verify_run(args.control)
    failed, indicative, regressions = [], [], []
    primary_pass = False
    cells = expected_cells(args.full_guards, args.scenario)
    batches = range(1 if args.mode == 'smoke' else 2)
    if args.mode == 'smoke':
        for cell in cells:
            cell['trials'] = 1
    for cell in cells:
        cell.update(allocation=args.allocation_only, counters=list(ALLOC if args.allocation_only else USAGE))
    completed = []
    args_record = {k: str(v.resolve()) if isinstance(v, Path) else v for k, v in vars(args).items()}
    def declare(indices):
        items = [dict(cell, batch=n) for cell in cells for n in indices]
        return dict(args_record, scripts=scripts, expected=items, schedules=[schedule_intent(i) for i in items])
    if args.replicate:
        original = dict(declare(range(2)), out=str(args.replicate.resolve()), replicate=None)
        verify_original(args.replicate, original, builds)
        batches = [2]
    intent = declare(batches)
    schedules, expected = intent['schedules'], intent['expected']
    args.out.mkdir(parents=True)
    save(args.out / 'builds.json', builds)
    save(args.out / 'intent.json', intent)
    for cell_index, cell in enumerate(cells):
        name = '-'.join(cell[k] for k in ('case', 'workload', 'recovery'))
        if cell['trials'] < 30:
            indicative.append(name)
        identity = dict(cell, scripts=scripts, base=builds['base'])
        if args.mode == 'candidate':
            limits = check_control(args.control / name, identity)
        folder = args.out / name
        folder.mkdir()
        metrics = []
        for slot, n in enumerate(batches):
            manifest = dict(identity, batch=n, mode=args.mode, builds=builds)
            result = attempt(roots, folder / str(n), manifest)
            if any(verify_build(roots[s], args.allocation_only) != builds[s] for s in SIDES):
                raise ValueError('Build changed during run')
            if result is None:
                failed.append([name, n])
            else:
                if digest(folder / str(n) / 'grid.json') != schedules[cell_index * len(batches) + slot]['grid_sha256']:
                    raise ValueError('Grid changed since preregistration')
                recorded = json.loads((folder / str(n) / 'manifest.json').read_text())
                completed.append({k: recorded[k] for k in (*cell, 'batch')})
                metrics.append(result)
        if args.replicate and metrics:
            save(folder / 'replication.json', dict(batch=2, metrics=metrics[0],
                 original=digest(args.replicate / 'batches.sha256')))
        if len(metrics) != 2:
            continue
        if args.mode == 'control':
            seal(folder, identity, freeze(metrics))
        if args.mode == 'candidate':
            decision = compare(limits, metrics)
            save(folder / 'decision.json', decision)
            if name == '1000-first-legacy' and not args.allocation_only:
                primary_pass = verdict(decision, args.primary)
            if name not in indicative:
                regressions.extend([name, key] for key, item in decision.items() if item['regression'])
    if not failed:
        validate_batches(expected, completed)
    if scripts != driver_hashes(qa, entries):
        raise ValueError('Measurement driver changed during experiment')
    qualified = primary_pass and not (args.scenario or indicative or regressions or failed)
    if args.replicate:
        verify_original(args.replicate, original, builds)
    save(args.out / 'result.json', dict(primary=args.primary, primary_pass=primary_pass,
         indicative=indicative, failed=failed, regressions=regressions, qualified_timing=qualified))
    seal_run(args.out)
    if failed:
        raise SystemExit('Incomplete experiments, see result.json')


if __name__ == '__main__':
    main()
