"""Schedule and replay a serial, rotating release comparison."""

import hashlib
import json
import math
from pathlib import Path
import re
import shlex
import sys
import statistics
import tempfile
import time
import traceback

from handoff_bench import BASE, COUNT_METHOD, exclusive, machine
from handoff_sampling import CASES, HISTORY_WINDOW, MODEL_WINDOW, SEED, B, answer, build_snapshot, digest, sample
from handoff_trace import InvalidMeasurement, measure_core, require

VARIANTS = 'ABCDE'
BACKENDS = ('file', 'sqlite')
CACHES = ('warm', 'cold')
CHECKS = ('projection', 'binding', 'admission', 'live', 'strategy', 'lifecycle', 'channel_isolation')
ROUNDS, WARMUPS, SAMPLES = 5, 5, 30


def checksum(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def save(path, data):
    tmp = path.with_suffix('.tmp')
    tmp.write_text(json.dumps(data, indent=2, allow_nan=False) + '\n')
    tmp.replace(path)


def order(names, index):
    versions = [v for v in VARIANTS if v in names]
    offset = index % len(versions) if versions else 0
    return versions[offset:] + versions[:offset] + (['base'] if 'base' in names else [])


def slots(v):
    for backend in BACKENDS:
        for case in (CASES if v != 'base' else ['ordinary']):
            for cache in CACHES:
                for index in range(WARMUPS + SAMPLES):
                    yield backend, case, cache, index


def failure_reason(error):
    return str(error) if isinstance(error, InvalidMeasurement) else type(error).__name__


def collect_round(server, variant, path, snapshots, scratch):
    with path.open('x') as log:
        for slot in slots(variant):
            backend, name, cache, _ = slot
            key = variant, backend, name
            try:
                stage = 'snapshot'
                if key not in snapshots:
                    snapshots[key] = build_snapshot(server, backend, CASES[name], scratch / '-'.join(key))
                stage = 'sample'
                result = sample(server, snapshots[key], cache)
            except Exception as error:
                stack = [f'{Path(frame.filename).name}:{frame.name}:{frame.lineno}'
                         for frame in traceback.extract_tb(error.__traceback__)]
                print(json.dumps(dict(slot=slot, failure=failure_reason(error), stage=stage, stack=stack)),
                      file=log, flush=True)
                return failure_reason(error)
            print(json.dumps(dict(slot=slot, **result), separators=(',', ':')), file=log, flush=True)
    return None


def run_matrix(builds, root, command, *, synthetic=False):
    require(set(builds) == {*VARIANTS, 'base'} or (len(builds) == 1 and set(builds) <= {*VARIANTS, 'base'}),
            'expected one build or base and A through E')
    with exclusive(), tempfile.TemporaryDirectory(dir='/tmp') as scratch:
        root.mkdir(parents=True, exist_ok=False)
        manifest = dict(source='synthetic' if synthetic else 'release', command=command, seed=SEED,
                        history_window=HISTORY_WINDOW, model_window=MODEL_WINDOW,
                        max_messages={name: case.max_messages for name, case in CASES.items()},
                        machine=machine(Path(scratch)), builds={}, schedule=[])
        replay_builds = {}
        for v, ref in builds.items():
            (root / v).mkdir()
            server = Path(ref['server']).resolve(strict=True)
            info = dict(server=str(server), server_sha256=checksum(server), commit=ref.get('commit'))
            replay_builds[v] = dict(server=str(server), commit=info['commit'])
            for kind in ('counts', 'checks'):
                if kind in ref:
                    file = Path(ref[kind]).resolve(strict=True)
                    info[kind] = dict(path=str(file), sha256=checksum(file))
                    replay_builds[v][kind] = str(file)
            manifest['builds'][v] = info
        if not synthetic:
            cli = [sys.executable, str(Path(__file__).with_name('handoff_bench.py').resolve())]
            if len(builds) == 1:
                name, = builds
                cli += ['--variant', name, '--server', replay_builds[name]['server']]
            else:
                save(root / 'builds.json', replay_builds)
                cli += ['--matrix', str(root / 'builds.json')]
            manifest['rerun'] = shlex.join([*cli, '--out', str(root.with_name(root.name + '-rerun'))])
            manifest['replay'] = shlex.join([*cli[:2], '--compare', str(root)])
        snapshots, failed = {}, {}
        for i in range(ROUNDS * 2):
            for v in order(builds, i):
                path = root / v / f'round-{i + 1}.jsonl'
                info = manifest['builds'][v]
                server = Path(info['server'])
                entry = dict(round=i + 1, variant=v, start_ns=time.monotonic_ns(), file=str(path.relative_to(root)))
                if v in failed:
                    path.write_text(json.dumps(dict(failure='prior_failure')) + '\n')
                elif checksum(server) != info['server_sha256']:
                    path.write_text(json.dumps(dict(failure='changed_binary')) + '\n')
                    failed[v] = 'changed binary'
                else:
                    error = collect_round(server, v, path, snapshots, Path(scratch))
                    if error:
                        failed[v] = error
                if v in failed:
                    entry['failure'] = failed[v]
                entry.update(end_ns=time.monotonic_ns(), sha256=checksum(path), ok=v not in failed)
                manifest['schedule'].append(entry)
                save(root / 'matrix.json', manifest)
            if len(builds) == 1 and failed:
                result = dict(verdict='failed', source=manifest['source'], reason=failed[v])
                save(root / 'comparison.json', result)
                return result
            if (i + 1) % ROUNDS == 0:
                result = compare_runs(root)
                save(root / 'comparison.json', result)
                if result['verdict'] != 'retest':
                    return result


def verify_race(turn, requests):
    attempts = turn.get('attempts', [])
    require(len(attempts) == 2, 'missing race requests')
    winner, loser = sorted(attempts, key=lambda a: a['request_id'] != turn['request_id'])
    revision = winner['expected_revision']
    conflict = loser['request_id']
    require(type(revision) is int and 0 <= revision < 2**53 - 1
            and type(winner.get('revision')) is int and type(loser.get('expected_revision')) is int
            and winner == dict(request_id=turn['request_id'], expected_revision=revision, revision=revision + 1)
            and loser == dict(request_id=conflict, expected_revision=revision, reason='conflict')
            and conflict and conflict not in requests, 'wrong race outcome')
    requests.add(conflict)


def verify_sample(record, case, runs, requests):
    require(record.get('max_messages') == case.max_messages, 'wrong storage limit')
    require(record['gateway_exit'] == record['provider_exit'] == 0, 'process failure')
    rows, turns, metrics = record['rows'], record['turns'], record['metrics']
    require(len(turns) == (case.switches or 1) and len(rows) == 2 * (case.depth + len(turns)),
            'wrong amount of work')
    require(all(row['id'] for row in rows) and len({row['id'] for row in rows}) == len(rows), 'bad identities')
    expected, totals = [], {}
    end = -1
    for i in range(len(rows) // 2):
        j = i - case.depth
        agent = B if case.switches and j >= 0 and j % 2 == 0 else 'main'
        prompt = f'm{SEED}-{i}'
        text, reply = digest(prompt), digest(answer(agent, prompt))
        user, assistant = rows[2*i:2*i+2]
        require((user['author'], user['sha256'], assistant['author'], assistant['sha256']) ==
                ('user', text, agent, reply), 'wrong authors or content')
        expected.append(('user', text))
        if j >= 0:
            turn = turns[j]
            values = turn['metrics']
            require(turn['run_id'] and turn['run_id'] not in runs and turn['history_count'] == 2*i
                    and turn['model_sha256'] == digest(json.dumps(expected))
                    and turn.get('stream_sha256') == reply, 'missing or repeated work')
            runs.add(turn['run_id'])
            names = {'send_ns', 'first_delta_ns', 'history_ns'}
            if case.switches:
                request, pid = turn['request_id'], turn['pid']
                first, last = turn['timestamps']
                require(request and request not in requests and pid == turns[0]['pid'] and pid > 0
                        and first['received_ns'] >= end, 'invalid switch sequence')
                requests.add(request)
                if case.race:
                    verify_race(turn, requests)
                else:
                    require('attempts' not in turn, 'unexpected race')
                end = last['ready_ns']
                events = [dict(first, v=1, pid=pid, kind='switched', request_id=request),
                          dict(last, v=1, pid=pid, kind='ready', run_id=turn['run_id'], rows=rows[:2*i])]
                core = measure_core(events, pid, request, turn['run_id'], rows[:2*i])
                require(turn['rows_sha256'] == digest(json.dumps(rows[:2*i], sort_keys=True)),
                        'changed Core input')
                require(core.items() <= values.items(), 'incorrect timing')
                names.add('switch_rtt_ns')
            require(all(type(values[k]) is int and values[k] > 0 for k in names), 'missing client duration')
            for k, value in values.items():
                totals[k] = totals.get(k, 0) + value
        expected.append(('assistant', reply))
    require(totals.items() <= metrics.items(), 'invalid totals')
    peak = {'rusage_info_v4': 'peak_footprint_bytes', 'procfs': 'peak_rss_bytes'}[record['usage_source']]
    require(metrics[peak] > 0 and metrics['store_bytes'] > 0 and type(metrics['growth_bytes']) is int,
            'missing resource metrics')
    for k in ('read_bytes', 'write_bytes', 'read_calls', 'write_calls'):
        if record['usage_source'] == 'rusage_info_v4' and k.endswith('_calls'):
            require(metrics[k] is None, 'Darwin call counts unavailable')
        else:
            require(type(metrics[k]) is int and metrics[k] >= 0, 'missing I/O measurements')
    return metrics


def p95(values):
    return sorted(values)[math.ceil(.95 * len(values)) - 1]


def stats(series):
    values = [v for group in series for v in group]
    if all(v is None for v in values):
        return None
    rounds = [p95(group) for group in series]
    return dict(count=len(values), median=statistics.median(values), p95=p95(values),
                round_p95=rounds, p95_range=[min(rounds), max(rounds)],
                latest_p95=p95([v for group in series[-ROUNDS:] for v in group]))


def summarize(root, v, entries):
    samples, runs, requests, snapshots = {}, set(), set(), {}
    for index, entry in enumerate(entries):
        path = root / v / f'round-{index + 1}.jsonl'
        require(entry['ok'] is True and entry['file'] == str(path.relative_to(root))
                and checksum(path) == entry['sha256'], 'failed run or checksum mismatch')
        with path.open() as stream:
            for slot, line in zip(slots(v), stream, strict=True):
                record = json.loads(line)
                require(record['slot'] == list(slot), 'wrong slot')
                backend, case, cache, i = slot
                scenario = CASES[case]
                metrics = verify_sample(record, scenario, runs, requests)
                revision = record['turns'][0]['attempts'][0]['expected_revision'] if scenario.race else None
                snapshot = (record['rows'][:2 * scenario.depth], revision)
                require(snapshot == snapshots.setdefault((backend, case), snapshot), 'changed snapshot')
                if i >= WARMUPS:
                    cell = samples.setdefault(f'{backend}/{case}/{cache}', {})
                    for metric, value in metrics.items():
                        cell.setdefault(metric, [[] for _ in entries])[index].append(value)
    return {key: {k: stats(groups) for k, groups in data.items()} for key, data in samples.items()}


def evidence(info):
    def load(kind):
        file = Path(info[kind]['path'])
        require(checksum(file) == info[kind]['sha256'], 'changed evidence')
        return json.loads(file.read_text())
    require('checks' in info and 'counts' in info, 'missing checks or counts')
    checks, counts = load('checks'), load('counts')
    require(re.fullmatch('[0-9a-f]{40}', info['commit']) and info['commit'] == checks['commit'] == counts['head']
            and counts['base'] == BASE and checks['server_sha256'] == info['server_sha256']
            and all(checks['passed'][key] is True for key in CHECKS), 'missing or failed checks')
    require(counts.get('method') == COUNT_METHOD and counts['before']['production'] == 24557
            and counts['after']['production'] == counts['before']['production'] + counts['net']['production'],
            'incompatible code counts')
    require(type(counts['after']['production']) is int and counts['after']['production'] > 0
            and type(counts['whole_repo']['net']) is int, 'bad code counts')
    return dict(production=counts['after']['production'], whole_repo=counts['whole_repo'])


def compare_runs(root: Path) -> dict:
    manifest = json.loads((root / 'matrix.json').read_text())
    builds, schedule = manifest['builds'], manifest['schedule']
    if len(builds) == 1 and schedule and schedule[-1].get('failure'):
        return dict(verdict='failed', source=manifest['source'], reason='incomplete standalone run')
    rounds = len(schedule) // len(builds)
    require(manifest['source'] in ('synthetic', 'release') and manifest['seed'] == SEED
            and manifest.get('history_window') == HISTORY_WINDOW and manifest.get('model_window') == MODEL_WINDOW
            and manifest.get('max_messages') == {name: case.max_messages for name, case in CASES.items()}
            and rounds in (ROUNDS, ROUNDS * 2), 'incomplete run')
    expected = [(i + 1, v) for i in range(rounds) for v in order(builds, i)]
    require([(e['round'], e['variant']) for e in schedule] == expected, 'incorrect rotation')
    end = 0
    for entry in schedule:
        require(end <= entry['start_ns'] < entry['end_ns'], 'overlapping timings')
        end = entry['end_ns']
    versions, eligible = {}, []
    result = dict(source=manifest['source'], rounds=rounds, variants=versions, eligible=eligible,
                  max_messages=manifest['max_messages'], model_window=MODEL_WINDOW, history_window=HISTORY_WINDOW,
                  winner=None, preferred=None, verdict='no_eligible', command=manifest['command'],
                  manifest_sha256=checksum(root / 'matrix.json'), real_model_first_delta_ns=None)
    full = set(builds) == {*VARIANTS, 'base'}
    require(full or len(builds) == 1, 'missing build')
    for v in order(builds, 0)[::-1]:
        data = versions[v] = {}
        try:
            entries = [e for e in schedule if e['variant'] == v]
            cells = data['cells'] = summarize(root, v, entries)
            if not full:
                continue
            if v == 'base':
                require(builds[v]['commit'] == BASE, 'wrong base')
                continue
            require(all(info['server_sha256'] != builds[v]['server_sha256']
                        for name, info in builds.items() if name != v), 'reused binary')
            data.update(evidence(builds[v]))
            ten = [cells[f'{b}/ten/warm']['elapsed_ns'] for b in BACKENDS]
            data['pooled_p95_ns'] = max(c['latest_p95'] for c in ten)
            data['round_max_p95_ns'] = [max(pair) for pair in zip(*(c['round_p95'] for c in ten), strict=True)]
            scores = data['round_max_p95_ns'][-ROUNDS:]
            data['score_ns'] = statistics.median(scores)
            data['range_ns'] = [min(scores), max(scores)]
            data['long_p95_ns'] = {b: cells[f'{b}/long/warm']['elapsed_ns']['latest_p95'] for b in BACKENDS}
            data['persistent_bytes'] = max(cells[f'{b}/ten/cold']['growth_bytes']['median'] for b in BACKENDS)
            regressions, ratios = [], {}
            require('failure' not in versions['base'], 'base incomplete')
            for key, old in versions['base']['cells'].items():
                for k in ('send_ns', 'history_ns', 'first_delta_ns'):
                    name = f'{key}/{k}'
                    new = cells[key][k]
                    ratios[name] = old[k]['p95'] / new['p95']
                    if min(new['round_p95']) > max(old[k]['round_p95']):
                        regressions.append(name)
            data.update(ordinary_ratios=ratios, regressions=regressions)
            if not regressions:
                eligible.append(v)
        except (KeyError, IndexError, ValueError, TypeError, OSError) as error:
            data['failure'] = failure_reason(error)
    if not full:
        result['verdict'] = 'standalone' if all('failure' not in d for d in versions.values()) else 'failed'
    if not eligible:
        return result
    eligible.sort(key=lambda v: (versions[v]['score_ns'], v))
    best = versions[eligible[0]]
    tied = [v for v in eligible if versions[v]['range_ns'][0] <= best['range_ns'][1]
            or versions[v]['pooled_p95_ns'] <= best['pooled_p95_ns']]
    if len(tied) > 1:
        result['reason'] = ('pooled P95 disagrees with round ranking' if any(
            versions[v]['pooled_p95_ns'] <= best['pooled_p95_ns'] for v in tied[1:])
            else 'overlapping P95 ranges')
        if rounds == ROUNDS:
            result['verdict'] = 'retest'
        else:
            def cost(v):
                return versions[v]['persistent_bytes'], versions[v]['production']
            tied.sort(key=cost)
            result.update(verdict='inconclusive', preferred=tied[0] if cost(tied[0]) < cost(tied[1]) else None,
                          reason=result['reason'] + ', prefer less persistent growth then production code')
    else:
        result.update(verdict='winner', winner=eligible[0], reason='lowest median of round slower-store ten-turn warm P95',
                      a_ratio=versions['A']['score_ns'] / best['score_ns'] if 'score_ns' in versions['A'] else None,
                      ordinary_ratios=best['ordinary_ratios'], whole_repo=best['whole_repo'])
    return result
