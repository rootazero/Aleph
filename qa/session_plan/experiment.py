"""Serial, order-balanced release experiments. Retain every failed run in a new directory."""
import argparse
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
import ctypes
from itertools import product
from statistics import median
import json
import os
from pathlib import Path
import sys
import time

from paired import SIDES, calibrate, estimate, grid, quantile, schedule_groups, validate
from provenance import digest, verify_build, verify_processes
from run import gateway, sample_input, snapshots, write_samples
from terminal_latency import interaction, screen_input


RPC = ['write_receipt', 'reconnect_history']
PTY = ['launch_to_row', 'input_echo', 'submit_to_row', 'reconnect_to_row']
QUANTILES = [('p50', .5), ('p95', .95), ('p99', .99)]


def save(path, value):
    with path.open('x') as stream:
        json.dump(value, stream, indent=2, allow_nan=False)


def fingerprints(folder):
    return {str(p.relative_to(folder)): digest(p) for p in folder.rglob('*')
            if p.is_file() and p != folder / 'seal.json'}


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


def stats(rows, resources):
    pooled = defaultdict(lambda: defaultdict(list))
    grouped = defaultdict(list)
    for row in rows:
        pooled[row['phase']][row['side']].append(row['elapsed_ns'])
        grouped[row['pair'], row['side'], row['phase']].append(row['elapsed_ns'])
    pairs = []
    for pair, (group, launch, first) in enumerate(schedule_groups()):
        record = dict(group=group, launch=launch, first=first)
        for side in SIDES:
            record[side] = {f'{phase}.{name}': quantile(grouped[pair, side, phase], q)
                            for phase in pooled for name, q in QUANTILES}
            record[side].update(resources[pair, side])
        pairs.append(record)
    totals = {phase: {side: {name: quantile(values, q) for name, q in QUANTILES}
                      for side, values in sides.items()} for phase, sides in pooled.items()}
    metrics = {metric: estimate(pairs, metric) for metric in pairs[0]['base']}
    return dict(attempts=len(rows), errors=0, pooled_ns=totals, pairs=pairs, metrics=metrics)


def sample(root, fixture, manifest, trial, folder, pool):
    case = manifest['case']
    if manifest['workload'] == 'terminal':
        for row in interaction(fixture, root / 'target/release/aleph-tui', int(case), trial, folder, pool):
            yield dict(row, workload='terminal', recovery='ui', digest=manifest['digest'])
    else:
        yield from write_samples(fixture, 1, only=case, restore=True,
                                 workload=manifest['workload'], recovery=manifest['recovery'], offset=trial)


def batch(roots, out, manifest):
    out.mkdir()
    save(out / 'manifest.json', manifest)
    save(out / 'grid.json', list(grid(manifest)))
    rows, resources, peak_pairs = [], {}, []
    with (out / 'observations.jsonl').open('x') as stream, (out / 'resources.jsonl').open('x') as costs:
        for group in range(4):
            with ExitStack() as stack:
                fixtures, pids, histories = {}, {}, defaultdict(list)
                pool = stack.enter_context(ThreadPoolExecutor(max_workers=1))
                launch = SIDES if group < 2 else SIDES[::-1]
                for side in launch:
                    folder = out / f'{group}-{side}'
                    folder.mkdir()
                    fixtures[side] = stack.enter_context(gateway(roots[side] / 'target/release/aleph-server', folder, measure_peak=True))
                    pids[side] = int((folder / 'pid').read_text())
                verify_processes(list(pids.values()))
                save(out / f'launch-{group}.json', dict(order=list(fixtures), pids=pids,
                                                       load=os.getloadavg(), at=time.time()))
                for side, fixture in fixtures.items():
                    folder = out / f'{group}-{side}'
                    warm = list(sample(roots[side], fixture, manifest, -1, folder, pool))
                    save(folder / 'warmup.json', warm)
                    if [r['phase'] for r in warm] != manifest['phases'] or any(r['error'] for r in warm):
                        raise ValueError(f'Warmup failed in {folder}')
                    histories[side].extend(warm)
                for offset in range(5):
                    pair = group * 5 + offset
                    order = SIDES if (offset + group) % 2 == 0 else SIDES[::-1]
                    for side in order:
                        folder = out / f'{group}-{side}'
                        pid = pids[side]
                        start = usage(pid)
                        for trial in range(manifest['trials']):
                            index = offset * manifest['trials'] + trial
                            for row in sample(roots[side], fixtures[side], manifest, index, folder, pool):
                                row.update(batch=manifest['batch'], group=group, pair=pair, side=side,
                                           pid=pid, launch=next(iter(fixtures)), first=order[0], trial=trial)
                                print(json.dumps(row), file=stream, flush=True)
                                rows.append(row)
                                histories[side].append(row)
                                if row['error']:
                                    raise ValueError(f'Failed observation {len(rows)} in {out}')
                        cost = difference(start, usage(pid))
                        resources[pair, side] = cost
                        print(json.dumps(dict(pair=pair, side=side, pid=pid, cost=cost,
                                              load=os.getloadavg(), at=time.time())), file=costs, flush=True)
                if manifest['phases'] == RPC:
                    for history in histories.values():
                        check_turns(history, manifest['recovery'])
            if hasattr(os, 'wait4'):
                peaks = {side: json.loads((out / f'{group}-{side}/peak.json').read_text()) for side in SIDES}
                if any(peak['pid'] != pids[side] or peak['peak_rss_bytes'] <= 0 for side, peak in peaks.items()):
                    raise ValueError('Invalid group RSS')
                peak_pairs.append({s: value['peak_rss_bytes'] for s, value in peaks.items()})
    validate(rows, manifest)
    summary = stats(rows, resources)
    if peak_pairs:
        summary['metrics']['peak_rss_bytes'] = peak_estimate(peak_pairs)
    save(out / 'summary.json', summary)
    return summary['metrics']


def scenarios():
    yield '1000', 'first', 'legacy', 30
    yield '1000', 'first', 'first_read', 3
    for workload in ('identical', 'changed'):
        yield '1000', workload, 'first_read', 2
    for case in snapshots():
        if case != '1000':
            yield case, 'first', 'legacy', 2
    for case in ('6', '1000'):
        yield case, 'terminal', 'ui', 1


def distinct(left, right, base, candidate):
    if (left.resolve() == right.resolve() or base['revision'] == candidate['revision']
            or base['hashes']['aleph-server'] == candidate['hashes']['aleph-server']):
        raise ValueError('Expected distinct checkouts, revisions and server binaries')


def require_control(roots, builds):
    if roots['base'] != roots['candidate'] or builds['base'] != builds['candidate']:
        raise ValueError('B/B requires one checkout and binary, launched in separate processes')


def freeze(metrics):
    limits = calibrate([{k: v['interval'] for k, v in m.items()} for m in metrics])
    if any(metrics[0][k]['relative'] != metrics[1][k]['relative'] for k in limits):
        raise ValueError('Control units differ')
    return {k: dict(margin=v, relative=metrics[0][k]['relative']) for k, v in limits.items()}


def compare(limits, metrics):
    if len(metrics) != 2 or any(m.keys() != limits.keys() for m in metrics):
        raise ValueError('Unmatched candidate metrics')
    results = {}
    for key, frozen in limits.items():
        if any(m[key]['relative'] != frozen['relative'] for m in metrics):
            raise ValueError(f'Different metric units: {key}')
        limit = frozen['margin']
        results[key] = dict(**frozen,
                            gain=all(m[key]['consistent'] and m[key]['interval'][1] < -limit for m in metrics),
                            regression=all(m[key]['interval'][0] > limit for m in metrics))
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
        save(out / 'failure.json', dict(reason=repr(error), recorded=len(rows),
             errors=sum(bool(row.get('error')) for row in rows),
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
    parser.add_argument('--scenario', choices=['-'.join(s[:3]) for s in scenarios()])
    args = parser.parse_args()
    roots = {s: getattr(args, s).resolve() for s in SIDES}
    builds = {s: verify_build(root) for s, root in roots.items()}
    if args.mode == 'control':
        require_control(roots, builds)
    elif args.mode == 'candidate':
        distinct(roots['base'], roots['candidate'], builds['base'], builds['candidate'])
    for key in ('rust', 'cargo', 'lock', 'flags', 'options'):
        if builds['base'][key] != builds['candidate'][key]:
            raise ValueError(f'Different build settings: {key}')
    qa = Path(__file__).resolve().parents[1]
    files = ['session_plan/' + name + '.py' for name in
             ('experiment', 'measure', 'paired', 'provenance', 'run', 'terminal_latency', 'views')]
    files.extend(['gateway_network_access.py', 'ipc_profile.py', 'standalone_desktop_ipc.py',
                  'nsh_s2_shell/run.py', 'nsh_s2_shell/desktop_ipc.py', 'nsh_s3_chat/fixture_provider.py',
                  'channels/webhook_provider_lifecycle.py'])
    scripts = {path: digest(qa / path) for path in files}
    args.out.mkdir(parents=True)
    save(args.out / 'builds.json', builds)
    failed, indicative, regressions = [], [], []
    primary_pass = False
    save(args.out / 'intent.json', vars(args) | {k: str(v) for k, v in vars(args).items() if isinstance(v, Path)})
    for case, workload, recovery, trials in scenarios():
        name = '-'.join((case, workload, recovery))
        if args.scenario and name != args.scenario:
            continue
        if args.full_guards:
            trials = 30
        if trials < 30:
            indicative.append(name)
        ui = workload == 'terminal'
        identity = dict(case=case, workload=workload, recovery=recovery, trials=trials,
                        phases=PTY if ui else RPC, scripts=scripts, base=builds['base'],
                        digest=screen_input(int(case))[-1] if ui
                        else sample_input(case, workload)[-1])
        if args.mode == 'candidate':
            if not args.control:
                parser.error('candidate requires --control')
            limits = check_control(args.control / name, identity)
        folder = args.out / name
        folder.mkdir()
        metrics = []
        for n in range(1 if args.mode == 'smoke' else 2):
            manifest = dict(identity, batch=n, mode=args.mode, builds=builds)
            if args.mode == 'smoke':
                manifest['trials'] = 1
            result = attempt(roots, folder / str(n), manifest)
            if any(verify_build(roots[s]) != builds[s] for s in SIDES):
                raise ValueError('Build changed during run')
            if result is None:
                failed.append([name, n])
            else:
                metrics.append(result)
        if len(metrics) != 2:
            continue
        if args.mode == 'control':
            seal(folder, identity, freeze(metrics))
        if args.mode == 'candidate':
            decision = compare(limits, metrics)
            save(folder / 'decision.json', decision)
            if name == '1000-first-legacy':
                primary_pass = verdict(decision, args.primary)
            if name not in indicative:
                regressions.extend([name, key] for key, item in decision.items() if item['regression'])
    qualified = primary_pass and not (args.scenario or indicative or regressions or failed)
    save(args.out / 'result.json', dict(primary=args.primary, primary_pass=primary_pass,
         indicative=indicative, failed=failed, regressions=regressions, qualified_timing=qualified))
    if failed:
        raise SystemExit('Incomplete experiments, see result.json')


if __name__ == '__main__':
    main()
