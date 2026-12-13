"""Compare matched release builds. The selection probe excludes rendering and IPC."""

import argparse
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from itertools import chain
import json
import math
import os
from pathlib import Path
import subprocess
import tempfile

from paired import SIDES, quantile
from run import gateway, snapshots, write_samples

HERE = Path(__file__).resolve().parent
WORK = HERE.parents[1] / 'target/investigation/session-plan'


def p95(values):
    ordered = sorted(values)
    return ordered[math.ceil(.95 * len(ordered)) - 1] if ordered else None


def summarize(rows):
    if not rows:
        raise ValueError('No observations')
    ns = sorted(row['elapsed_ns'] for row in rows if not row['error'])
    errors = len(rows) - len(ns)
    return dict(attempts=len(rows), errors=errors, error_rate=errors / len(rows),
                wire_bytes=sum(row['wire_bytes'] for row in rows),
                p50_ns=ns[(len(ns) - 1) // 2] if ns else None, p95_ns=p95(ns),
                p99_ns=quantile(ns, .99) if ns else None,
                min_ns=min(ns, default=None), max_ns=max(ns, default=None))


def order(pair):
    return SIDES if pair % 2 == 0 else SIDES[::-1]


def schedule(pairs):
    for pair in range(pairs):
        for side in order(pair):
            yield pair, side


def compare(samples, trials):
    grouped = defaultdict(dict)
    for side, rows in samples.items():
        for row in rows:
            grouped[row['case'], row['phase']].setdefault(side, []).append(row)
    if not grouped:
        raise ValueError('No samples')
    result = {}
    for (case, phase), sides in grouped.items():
        if phase not in ('build_rows', 'build_and_select') and set(sides) != set(SIDES):
            raise ValueError(f'Missing comparison for {case} {phase}')
        count = len(next(iter(sides.values())))
        if count % trials or any(sorted(r['trial'] for r in rows) != list(range(count)) for rows in sides.values()):
            raise ValueError(f'Incomplete trials for {case} {phase}')
        for rows in sides.values():
            rows.sort(key=lambda r: r['trial'])
        summary = {side: summarize(rows) for side, rows in sides.items()}
        if len(sides) == 2:
            pairs = []
            by_order = {side + '_first': dict(wins=0, valid_pairs=0) for side in SIDES}
            for index, start in enumerate(range(0, count, trials)):
                pair = {side: summarize(rows[start:start + trials]) for side, rows in sides.items()}
                if all(stats['errors'] == 0 for stats in pair.values()):
                    pairs.append(pair)
                    group = by_order[order(index)[0] + '_first']
                    group['valid_pairs'] += 1
                    group['wins'] += int(pair['candidate']['p95_ns'] < pair['base']['p95_ns'])
            summary['candidate_p95_by_order'] = by_order
            summary['valid_pairs'] = len(pairs)
            for metric in ('p50', 'p95'):
                key = metric + '_ns'
                summary[f'candidate_{metric}_wins'] = sum(p['candidate'][key] < p['base'][key] for p in pairs)
        result.setdefault(case, {})[phase] = summary
    return result


def build_probe(root, revision, out):
    WORK.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=WORK) as tmp:
        with subprocess.Popen(['git', 'archive', revision], cwd=root, stdout=subprocess.PIPE) as archive:
            subprocess.run(['tar', '-xf', '-', '-C', tmp], stdin=archive.stdout, check=True)
            if archive.wait():
                raise RuntimeError(f'Cannot export {revision}')
        widget = Path(tmp) / 'interfaces/tui/src/tui/widgets/tasks_panel.rs'
        baseline = 'fn row_window(' in widget.read_text()
        source = (HERE / 'selection_probe.rs').read_text()
        source = source.replace('cfg(probe_baseline)', f'cfg({"all" if baseline else "any"}())')
        source = source.replace('cfg(probe_candidate)', f'cfg({"any" if baseline else "all"}())')
        with widget.open('a') as f:
            f.write('\n#[cfg(test)]\nmod session_plan_probe {\n' + source + '\n}\n')
        command = ['cargo', 'test', '--locked', '--release', '--lib', '-p', 'aleph-tui', '-j', '2',
                   '--no-run', '--message-format=json-render-diagnostics', '--target-dir', str(WORK / revision)]
        with (out / f'build-{revision}.log').open('w') as log:
            output = subprocess.check_output(command, cwd=tmp, stderr=log, text=True)
        binary, = [msg['executable'] for msg in map(json.loads, output.splitlines())
                   if msg.get('executable') and msg['target']['name'] == 'aleph_tui']
        return binary, baseline


def selection(probe, inputs, trials, log):
    binary, baseline = probe
    result = subprocess.run([binary, 'session_plan_probe::measure_session_plan_rows', '--nocapture'],
                            env=dict(os.environ, PLAN_INPUT=str(inputs), PLAN_TRIALS=str(trials)),
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    log.write_text(result.stdout)
    result.check_returncode()
    phases = {'collapsed_selection'} if baseline else {'collapsed_selection', 'build_rows', 'build_and_select'}
    missing = {(case, phase, trial) for case in snapshots() for phase in phases for trial in range(trials)}
    for line in result.stdout.splitlines():
        if line.startswith('PLAN_SAMPLE '):
            _, case, phase, trial, elapsed = line.split()
            missing.remove((case, phase, int(trial)))
            yield dict(case=case, phase=phase, trial=int(trial), elapsed_ns=int(elapsed), wire_bytes=0, error=None)
    if missing:
        raise ValueError(f'{len(missing)} missing selection samples in {log}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for side in SIDES:
        parser.add_argument('--' + side, required=True, type=Path)
    parser.add_argument('--out', required=True, type=Path)
    parser.add_argument('--pairs', type=int, default=10)
    parser.add_argument('--trials', type=int, default=30)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--probe-only', action='store_true')
    mode.add_argument('--gateway-case', choices=tuple(snapshots()),
                      help='Run one Gateway workload alone, without selection probes.')
    args = parser.parse_args()
    if min(args.pairs, args.trials) < 1:
        parser.error('pairs and trials must be positive')
    out = args.out.resolve()
    out.mkdir(exist_ok=True, parents=True)
    inputs = out / 'snapshots.json'
    plans = snapshots()
    cases = [args.gateway_case] if args.gateway_case else list(plans)
    inputs.write_text(json.dumps({case: plans[case] for case in cases}))
    roots = {side: getattr(args, side).resolve() for side in SIDES}
    revisions = {s: subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=root, text=True).strip()
                 for s, root in roots.items()}
    probes = {}
    samples = {side: [] for side in SIDES}
    for side in (() if args.gateway_case else SIDES):
        rev = revisions[side]
        if rev not in probes:
            probes[rev] = build_probe(roots[side], rev, out)
        list(selection(probes[rev], inputs, 1, out / f'{side}-warmup.log'))
    def timed_writes(entry):
        case, fixture = entry
        return list(write_samples(fixture, args.trials, only=case, restore=True))

    with ExitStack() as stack:
        pool = stack.enter_context(ThreadPoolExecutor(max_workers=len(cases)))
        servers = {}
        if not args.probe_only:
            for side, root in roots.items():
                logs = out / side
                logs.mkdir(exist_ok=True)
                servers[side] = {}
                warmup = []
                for case in cases:
                    folder = logs / case
                    folder.mkdir(exist_ok=True)
                    fixture = stack.enter_context(gateway(root / 'target/release/aleph-server', folder))
                    servers[side][case] = fixture
                    warmup.extend(write_samples(fixture, 1, only=case, restore=True))
                (logs / 'warmup.json').write_text(json.dumps(warmup, indent=2))
                if any(row['error'] for row in warmup):
                    raise RuntimeError(f'Warmup failed, see {logs}')
        for pair, side in schedule(args.pairs):
            rev = revisions[side]
            probe = list(selection(probes[rev], inputs, args.trials, out / f'{side}-{pair}.log')) if probes else ()
            writes = chain.from_iterable(pool.map(timed_writes, servers[side].items())) if servers else ()
            with (out / f'{side}.jsonl').open('a' if pair else 'w') as stream:
                for row in chain(probe, writes):
                    row.update(revision=rev, trial=pair * args.trials + row['trial'])
                    samples[side].append(row)
                    print(json.dumps(row), file=stream, flush=True)
    unsupported = ['submit_to_visible_row', 'reconnect_to_restored_row']
    if args.probe_only:
        unsupported.extend(['write_receipt', 'reconnect_history'])
    if not probes:
        unsupported.append('collapsed_selection')
    report = dict(selection_unit='ns per iteration, batch mean', revisions=revisions, pairs=args.pairs, trials=args.trials,
                  write_receipt='Gateway stream.tool_start to matching stream.tool_end, bytes of end payload',
                  reconnect_history='New WebSocket, connect, history, decode and verify. No rendering.',
                  concurrent_cases=len(cases) if servers else 0, unsupported=unsupported,
                  selection={s: 'legacy window up to eight' if probes[r][1] else 'cached active index or empty'
                             for s, r in revisions.items() if r in probes}, results=compare(samples, args.trials))
    (out / 'summary.json').write_text(json.dumps(report, indent=2) + '\n')


if __name__ == '__main__':
    main()
