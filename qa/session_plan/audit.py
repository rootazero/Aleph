"""Recompute ordinary and allocation-only experiments from sealed source rows."""
import argparse
import json
from pathlib import Path

import experiment as ex
from paired import SIDES, grid
from provenance import ALLOCATION, digest, driver_hashes

REQUIRED = ('search', 'persistence', 'authorization', 'history', 'activity', 'ui_native',
            'ui_web', 'ui_tui', 'regressions', 'tests', 'review')
LEGACY = '1000-first-legacy'
FIRST = '1000-first-first_read'
UI = '1000-terminal-ui'


def name(cell):
    return '-'.join(cell[k] for k in ('case', 'workload', 'recovery'))


def targets(allocation):
    expected = {}
    for cell in ex.expected_cells(True, None):
        if allocation:
            units = dict.fromkeys(ex.ALLOC, True)
        else:
            units = {key: not key.startswith('disk_') for key in ex.USAGE}
            units['peak_rss_bytes'] = True
            for phase in cell['phases']:
                for label, _ in ex.QUANTILES:
                    units[f'{phase}.{label}'] = True
                if phase in ex.VISIBLE:
                    units[f'{phase}.bound95'] = True
        expected[name(cell)] = units
    return expected


def decide(result, decisions, resources, evidence):
    problems = []
    for allocation, records in ((False, decisions), (True, resources)):
        units = targets(allocation)
        if records.keys() != units.keys():
            problems.append('scenario coverage')
        for cell, expected in units.items():
            metrics = records.get(cell, {})
            if metrics.keys() != expected.keys():
                problems.append(f'{cell} coverage')
            for key, relative in expected.items():
                row = metrics.get(key, {})
                if (row.get('relative') is not relative or row.get('regression') is not False
                        or row.get('resolved') is not True):
                    problems.append(f'{cell} {key} regression or unit')
    if any(evidence.get(k) is not True for k in REQUIRED):
        problems.append('functional evidence')
    if (result.get('primary_pass') is not True or result.get('qualified_timing') is not True
            or any(result.get(k) != [] for k in ('failed', 'indicative', 'regressions'))):
        problems.append('timing verdict')

    def gain(cell, metric):
        item = decisions.get(cell, {}).get(metric, {})
        return item.get('gain') is True and item.get('resolved') is True

    primary = result.get('primary')
    paths = ex.RPC if primary == 'both' else [primary]
    if any(p not in ex.RPC or not gain(LEGACY, p + '.p95') for p in paths):
        problems.append('declared primary')
    progress = not problems
    if primary != 'both' or not gain(FIRST, 'reconnect_history.p95'):
        problems.append('true first read and both legacy gains required')
    for phase in ex.VISIBLE:
        if not all(gain(UI, phase + q) for q in ('.p95', '.bound95')):
            problems.append(phase + ' gain not resolved')
    return dict(retain=not problems, eligible_for_combination=progress, problems=problems)


def read(path):
    return json.loads(path.read_bytes())


def lines(path):
    with path.open() as stream:
        return [json.loads(line) for line in stream]


def require(actual, expected, path):
    if actual != expected:
        raise ValueError(f'Mismatched {path}')


def recompute(folder, manifest, intent):
    require(read(folder / 'manifest.json'), manifest, folder)
    require(read(folder / 'grid.json'), list(grid(manifest)), folder / 'grid.json')
    require(digest(folder / 'grid.json'), ex.schedule_intent(manifest)['grid_sha256'], 'grid hash')
    rows = lines(folder / 'observations.jsonl')
    ex.audit_launches(folder, manifest, rows)
    ex.audit_histories(folder, manifest, rows)
    allocation = manifest['allocation']
    counters = lines(folder / 'resources.jsonl')
    peaks = []
    launches = [read(folder / f'launch-{g}.json') for g in range(4)]
    for group, launch in enumerate(launches):
        peak = {}
        for side in SIDES:
            binary = Path(intent[side]) / 'target/release/aleph-server'
            require(launch['binaries'][side], str(binary), 'launched binary')
            if not allocation:
                data = read(folder / f'{group}-{side}/peak.json')
                require(data['pid'], launch['pids'][side], 'peak pid')
                peak[side] = data['peak_rss_bytes']
                if not peak[side] > 0:
                    raise ValueError('Invalid peak')
        peaks.append(peak)
    resources = ex.audit_costs(counters, launches, allocation)
    summary = ex.stats(rows, resources, allocation)
    if not allocation:
        summary['metrics']['peak_rss_bytes'] = ex.peak_estimate(peaks)
    require(read(folder / 'summary.json'), summary, folder / 'summary.json')
    return summary['metrics']


def compare_runs(control, trial, allocation):
    qa = Path(__file__).resolve().parents[1]
    scripts = driver_hashes(qa, [Path(ex.__file__).resolve(), qa / 'session_plan/panel.cjs'])
    cells = [dict(cell, allocation=allocation, counters=list(ex.ALLOC if allocation else ex.USAGE))
             for cell in ex.expected_cells(True, None)]
    expected = [dict(cell, batch=n) for cell in cells for n in (0, 1)]
    builds, intents = {}, {}
    for folder, mode in ((control, 'control'), (trial, 'candidate')):
        ex.verify_run(folder)
        builds[mode] = read(folder / 'builds.json')
        intent = intents[mode] = read(folder / 'intent.json')
        for key, value in dict(scripts=scripts, mode=mode, full_guards=True, scenario=None,
                replicate=None, allocation_only=allocation, expected=expected,
                schedules=[ex.schedule_intent(i) for i in expected], out=str(folder.resolve())).items():
            require(intent[key], value, key)
        for side in SIDES:
            build = builds[mode][side]
            if allocation:
                for key in ('allocation_patch', 'diff'):
                    require(build[key], digest(ALLOCATION), key)
            elif 'allocation_patch' in build or 'diff' in build:
                raise ValueError('Instrumented build')
            for key in ('lock', 'rust', 'cargo', 'flags', 'options'):
                require(build[key], builds['control']['base'][key], key)
    require(intents['candidate']['control'], str(control.resolve()), 'control directory')
    ex.require_control(intents['control'], builds['control'])
    require(builds['control']['base'], builds['candidate']['base'], 'base')
    ex.distinct(*(Path(intents['candidate'][s]) for s in SIDES), *(builds['candidate'][s] for s in SIDES))
    decisions, regressions = {}, []
    for cell in cells:
        label = name(cell)
        identity = dict(cell, scripts=scripts, base=builds['control']['base'])
        for folder, mode in ((control, 'control'), (trial, 'candidate')):
            metrics = [recompute(folder / label / str(n), dict(identity, batch=n, mode=mode,
                        builds=builds[mode]), intents[mode]) for n in (0, 1)]
            if mode == 'control':
                limits = ex.freeze(metrics)
                require(ex.check_control(folder / label, identity), limits, 'frozen margins')
            else:
                decision = decisions[label] = ex.compare(limits, metrics)
                require(read(folder / label / 'decision.json'), decision, 'decision')
                regressions.extend([label, k] for k, v in decision.items() if v['regression'])
    primary = intents['candidate']['primary']
    passed = not allocation and ex.verdict(decisions[LEGACY], primary)
    result = dict(primary=primary, primary_pass=passed, qualified_timing=passed and not regressions,
                  failed=[], indicative=[], regressions=regressions)
    require(read(trial / 'result.json'), result, 'trial result')
    require(read(control / 'result.json'), dict(primary=intents['control']['primary'], primary_pass=False,
            qualified_timing=False, failed=[], indicative=[], regressions=[]), 'control result')
    return decisions, result, builds['candidate']


def checked_log(folder, row):
    path = (folder / row['log']).resolve(strict=True)
    if not path.is_relative_to(folder.resolve()) or not path.is_file() or not path.stat().st_size:
        raise ValueError('Missing local evidence')
    require(digest(path), row['sha256'], path)
    return path


def activity_checks(folder, row, seen):
    attempts = row.get('runs', [])
    if len(attempts) < 5 or len(attempts) != row['attempts']:
        return False
    for attempt in attempts:
        stat = checked_log(folder, attempt).stat()
        identity = stat.st_dev, stat.st_ino
        if identity in seen or attempt.get('passed') is not True:
            return False
        raw = checked_log(folder, attempt).read_text().splitlines()
        try:
            result = json.loads(raw[-1])
        except (IndexError, ValueError):
            return False
        if not result.get('direct_command', {}).get('result', {}).get('run_id') or result.get('baseline') is not False:
            return False
        seen.add(identity)
    return True


def panel_checks(client, records):
    from statistics import median
    from terminal_latency import audit_polls, screen_input
    phases = ['empty_first', 'input_echo', 'submit_to_row', 'relaunch_to_row']
    base, trial = records
    if not base or len(base) != len(trial) or len(base) % 4:
        return False
    samples = {}
    inputs = {case: screen_input(case)[2] for case in (6, 1000)}
    for side in records:
        for i, row in enumerate(side):
            case = row['case']
            if (row['client'] != client or case not in inputs or row['input_sha256'] != inputs[case]
                    or row['phase'] != phases[i % 4] or row.get('delay_seconds', 0) != 0
                    or not row['session'] or row['session'] != side[i - i % 4]['session']
                    or case != side[i - i % 4]['case'] or case != base[i]['case']
                    or audit_polls(row['start_ns'], row['captures']) != (row['lower_ns'], row['upper_ns'])):
                return False
    for b, c in zip(base, trial, strict=True):
        samples.setdefault((b['case'], b['phase']), []).append(c['lower_ns'] - b['upper_ns'])
    # A contrary direction needs investigation. Overlap cannot establish a gain.
    return len(samples) == len(phases) * len(inputs) and all(median(v) <= 0 for v in samples.values())


def raw_checks(suite, revision, expected, rows):
    if not expected or len(expected) != len(set(expected)) or len(rows) != len(expected):
        return False
    return all(item.get('suite') == suite and item.get('revision') == revision
               and item.get('case') == key and item.get('exit_code') == 0
               and item.get('passed') is True and item.get('errors') == 0
               for key, item in zip(expected, rows, strict=True))


def accept_search_identity(row, build, runs):
    run = row.get('run')
    if (not run or run in runs or row.get('pid', 0) <= 0
            or row.get('revision') != build['revision']
            or row.get('server_sha256') != build['hashes']['aleph-server']):
        return False
    runs.add(run)
    return True


def search_checks(cases, rows, build, runs):
    from search_live import POSITIONS, check_workload, expected_ranks, validate_hit, search_cases
    if cases != search_cases() or len(cases) != len(rows):
        return False
    for case, row in zip(cases, rows, strict=True):
        marker = case['marker']
        source = 'scratchpad:' + marker[-8:]
        if (not accept_search_identity(row, build, runs) or row['position'] != case['position']
                or row['workload'] != case['workload'] or row.get('error')):
            return False
        labels = [source]
        if case['workload'] != 'first':
            labels.insert(0, 'scratchpad:' + (marker + '_p_0')[-8:])
        terms = case.get('query', {}).get('queries', [POSITIONS[case['position']][1]])
        ranks = {term: [list(hit) for hit in expected_ranks(case['workload'], term, labels)]
                 for term in terms}
        if row['ranks'] != ranks or row['hits'] != sum(
                label == source for group in ranks.values() for label, _ in group):
            return False
        validate_hit(row, 'agent:main:qa-' + marker, row['run'], source)
        check_workload(row)
    return True


def evidence_checks(folder, builds):
    # Each independent suite owns its manifest and the corresponding raw log.
    checks, seen, runs = {}, set(), set()
    intent = read(folder / 'intent.json')
    for suite in REQUIRED:
        record = read(folder / (suite + '.json'))
        panels = []
        checks[suite] = True
        for side in SIDES:
            row = record[side]
            require(row['revision'], builds[side]['revision'], suite)
            path = checked_log(folder, row)
            checks[suite] &= row['attempts'] > 0 and row['passed'] == row['attempts'] and row['errors'] == 0
            stat = path.stat()
            identity = stat.st_dev, stat.st_ino
            if identity in seen:
                raise ValueError('Reused suite evidence')
            seen.add(identity)
            if suite == 'activity':
                checks[suite] &= activity_checks(folder, row, seen)
            elif suite in ('ui_native', 'ui_web'):
                panels.append(lines(path))
                checks[suite] &= len(panels[-1]) == row['attempts'] * 4
            else:
                rows = lines(path)
                expected = intent['suites'][suite]
                checks[suite] &= len(rows) == row['attempts']
                checks[suite] &= (search_checks(expected, rows, builds[side], runs) if suite == 'search'
                                  else raw_checks(suite, row['revision'], expected, rows))
        if panels:
            checks[suite] &= panel_checks(suite.removeprefix('ui_'), panels)
    return checks


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for argument in ('control', 'trial', 'alloc-control', 'alloc-trial', 'evidence', 'out'):
        parser.add_argument('--' + argument, type=Path, required=True)
    args = parser.parse_args()
    timing, result, normal = compare_runs(args.control, args.trial, False)
    resources, _, counted = compare_runs(args.alloc_control, args.alloc_trial, True)
    for side in SIDES:
        for key in ('revision', 'lock', 'rust', 'cargo', 'flags', 'options'):
            require(counted[side][key], normal[side][key], key)
    checks = evidence_checks(args.evidence, normal)
    decision = decide(result, timing, resources, checks)
    args.out.mkdir(parents=True)
    ex.save(args.out / 'audit.json', dict(**decision, timing=timing, resources=resources,
                                          evidence=checks, builds=normal, counted=counted))
    if not decision['retain']:
        raise SystemExit('Not qualified, see audit.json')


if __name__ == '__main__':
    main()
