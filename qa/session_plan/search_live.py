"""Drive one authorized scratchpad + ctx_search run. Never retry an empty result."""
import argparse
import hashlib
import json
from pathlib import Path
from threading import Event
import time

from run import (check_restore, check_terminal, control_instance, gateway, receive_change,
                 rpc, sample_input, session, turn)


POSITIONS = {'first': (0, 'amberquartz'), 'middle': (499, 'cobaltslate'), 'last': (999, 'topazleaf')}


def validate_hit(row, session_key, run_id, source):
    times = [row.get(k + '_ns') for k in ('submit', 'write', 'receipt', 'dispatch', 'start', 'hit', 'complete')]
    if (not all(type(t) is int and t > 0 for t in times) or times != sorted(times)
            or times[4] >= times[5] or times[5] >= times[6] or row['attempts'] != 1
            or row['hits'] < 1 or (row['session'], row['run'], row['source']) != (session_key, run_id, source)):
        raise ValueError('Invalid first-query identity, order, count or result')


def inputs(workload):
    prefix, action, plan, _ = sample_input('1000', workload)
    for index, text in [*POSITIONS.values(), (4, 'endofblock'), (5, 'startofblock'),
                        (41, '银杏树🌿，東京。'), (50, '12345678901234567890'),
                        (93, 'repeatedtitle'), (257, 'repeatedtitle')]:
        action['items'][index]['text'] = plan['items'][index]['text'] = text
    plan['objective'] = action['value'] = 'objectiveorchid'
    if workload == 'identical':
        prefix['value'] = action['value']
    return prefix, action, plan


def check_workload(row):
    if row['provider_turns'] != row['vetoes'] + 2:
        raise ValueError(f'Inconsistent provider and verifier counts: {row}')
    # Keep benchmark workloads matched even when the first hit is correct.
    if (row['provider_turns'], row['vetoes'], row['reason']) != (14, 12, 'verifier_veto'):
        raise ValueError(f'Search workload drift: {row}')


class Barrier:
    def __init__(self, marker, action, query):
        self.marker = marker
        self.calls = [(marker, 'scratchpad', action), ('find_' + marker, 'ctx_search', query)]
        self.ready = Event()
        self.turns = 0
        self.row = dict(attempts=0)

    def __call__(self, messages, tools):
        # Background title requests include the user marker but have no tools.
        if not {'scratchpad', 'ctx_search'}.intersection(tools) or (
                'QA_SESSION_PLAN ' + self.marker not in json.dumps(messages)):
            return None
        self.turns += 1
        if self.turns > 2:
            return None
        call = self.calls[self.turns - 1]
        if call[1] not in tools:
            self.row['error'] = f'{call[1]} not offered'
            return None
        if self.turns == 2:
            if not self.ready.wait(10):
                self.row['error'] = 'receipt timeout'
                return None
            self.row['dispatch_ns'] = time.monotonic_ns()
        return call

    def collect(self, ws, key, frames):
        row = self.row
        params = dict(message='QA_SESSION_PLAN ' + self.marker, mode='work', stream=True)
        if key:
            params['session_key'] = key
        row['submit_ns'] = time.monotonic_ns()
        sent = rpc(ws, 'chat.send', params, 2)
        if key and key != sent['session_key']:
            raise ValueError('Wrong prefix session')
        results = []
        vetoes = 0
        active = None
        deadline = time.monotonic() + 40
        while (remaining := deadline - time.monotonic()) > 0:
            raw = ws.recv(timeout=remaining, decode=False)
            now = time.monotonic_ns()
            frame = json.loads(raw)
            method, p = frame.get('method'), frame.get('params', {})
            if p.get('run_id') != sent['run_id']:
                continue
            if frames is not None:
                frames.append(raw)
            if method == 'stream.run_accepted':
                row.update(session=p['session_key'], run=p['run_id'])
            elif method == 'stream.agent_trace' and p['event']['kind'] == 'verifier_veto':
                vetoes += 1
            elif method == 'stream.tool_start':
                if active or len(results) >= 2:
                    raise ValueError('Repeated tool call')
                active, name, args = self.calls[len(results)]
                if (p['tool_id'], p['tool_name'], p['params']) != (active, name, args):
                    raise ValueError('Wrong tool request')
                if results:
                    row.update(start_ns=now, attempts=row['attempts'] + 1)
                else:
                    row['write_ns'] = now
            elif method == 'stream.tool_end':
                if not active or p['tool_id'] != active or not p['result']['success']:
                    raise ValueError('Missing, mismatched or failed tool call')
                results.append(p['result']['output'])
                active = None
                if len(results) == 1:
                    row['receipt_ns'] = now
                    self.ready.set()
                else:
                    row['hit_ns'] = now
            elif method == 'stream.run_error':
                raise RuntimeError(p)
            elif method == 'stream.run_complete':
                row['complete_ns'] = now
                row.update(provider_turns=self.turns, vetoes=vetoes, reason=p['summary']['terminate_reason'])
                if len(results) != 2 or p['summary']['tool_calls'] != 2 or 'error' in row:
                    raise ValueError(f'Incomplete fixture: {self.turns} turns {row}')
                return sent, results, p['summary']
        raise TimeoutError(self.marker)


def first_hit(fixture, case):
    from live import TOPIC, data
    from payload import expected_spill
    url, root, script = fixture
    workload = case['workload']
    prefix, action, plan = inputs(workload)
    marker = case['marker']
    _, term = POSITIONS[case['position']]
    query = case.get('query', dict(query=term, limit=5))
    instance = control_instance(url, script)
    key = 'agent:main:qa-' + marker
    stamp = dict(instance_id=instance, revision='2' if workload == 'changed' else '1')
    barrier = Barrier(marker, action, query)
    row = barrier.row
    trace = case.get('trace', {})
    frames = [] if 'out' in case else trace.get('frames')
    trace.update(stage='subscribe', timing=row)
    with session(url) as feed, session(url) as ws:
        rpc(feed, 'events.subscribe', {'topics': [TOPIC]}, 2)
        if prefix:
            meta = {}
            trace['stage'] = 'prefix_completion'
            actual, receipts = turn(url, script, [prefix], 'prefix_' + marker + '_p', trace.get('frames'), key, meta=meta)
            if actual != key or not receipts[0][0]['success']:
                raise ValueError('Failed prefix')
            prior = plan | dict(objective=prefix['value'])
            initial = stamp | dict(revision='1')
            trace['stage'] = 'prefix_event'
            receive_change(feed, key, prior, initial, data)
            check_terminal(meta, prior, initial, True)
        trace['stage'] = 'search_turn'
        script.tool_turn = barrier
        try:
            sent, (receipt, output), summary = barrier.collect(ws, key, frames)
        finally:
            script.tool_turn = None
            if 'out' in case:
                (case['out'] / (marker + '.jsonl')).write_bytes(b'\n'.join(frames) + b'\n')
                (case['out'] / (marker + '.json')).write_text(json.dumps(row))
        key = sent['session_key']
        trace['stage'] = 'commit_event'
        if workload != 'identical':
            receive_change(feed, key, plan, stamp, data)
        check_terminal(dict(terminal={k: summary[k] for k in ('plan', 'plan_stamp') if k in summary}),
                       plan, stamp, True)
        trace['stage'] = 'history'
        check_restore(plan, stamp['revision'], instance, rpc(ws, 'chat.history', dict(session_key=key), 3), 0, 0)
    trace['stage'] = 'spill'
    if not receipt.startswith('[Full output persisted: '):
        raise ValueError('Expected a full spill')
    path = Path(receipt.split(': ', 1)[1].split(' (', 1)[0]).resolve()
    expected = expected_spill(plan, stamp)
    if not path.is_relative_to(root.resolve()) or path.read_bytes() != expected:
        raise ValueError('Spill outside profile or wrong bytes')
    source = 'scratchpad:' + marker[-8:]
    result = json.loads(output)
    row.update(workload=workload, position=case['position'], sha256=hashlib.sha256(expected).hexdigest())
    bodies = {}
    if prefix:
        bodies['scratchpad:' + (marker + '_p_0')[-8:]] = sections(expected_spill(prior, initial))
    bodies[source] = sections(expected)
    trace['stage'] = 'verify_search'
    verify_results(result, query, source, bodies, row)
    row['source'] = next((label for ranks in row['ranks'].values() for label, _ in ranks if label == source), None)
    validate_hit(row, key, sent['run_id'], source)
    row.update(first_query=row['hit_ns'] - row['receipt_ns'], submit_to_hit=row['hit_ns'] - row['submit_ns'],
               search_tool_ns=row['hit_ns'] - row['start_ns'])
    trace['stage'] = 'verify_workload'
    check_workload(row)
    return row


# Expected order on the isolated B fixture. A changed objective is shorter
# in the prefix, which affects the rank of section 150.
SECTIONS = {
    'amberquartz': [150, 0], 'cobaltslate': [175, 75], 'topazleaf': [200, 150],
    'objectiveorchid': [150], 'repeatedtitle': [155, 163, 14, 38],
    'endofblock': [150, 0], 'startofblock': [150, 1],
    '银杏树': [152, 6], '東京': [152, 6], '银杏树🌿，東京。': [152, 6],
    '12345678901234567890': [152, 7], '1000': [0, 200, 150], 'in_progress': [150, 200],
    'pending': [1, 4, 7, 10, 13], 'step': [151, 153, 154, 156, 157],
    'snapshot': [1, 2, 14, 5, 8], 'items': [1, 2, 14, 5, 8], 'number': [2, 14, 5, 8, 11],
    '银': [], '🌿': [], '，': [],
}


def sections(body):
    lines = body.decode().splitlines()
    return ['\n'.join(lines[i:i + 20]) for i in range(0, len(lines), 20)]


def expected_ranks(workload, term, labels):
    want = [(label, section) for section in SECTIONS[term] for label in labels]
    if workload == 'changed':
        if term == 'amberquartz':
            want[:2] = reversed(want[:2])
        if term == 'topazleaf':
            want[-2:] = reversed(want[-2:])
    return want


def verify_results(result, query, source, bodies, row):
    terms = query['queries'] if 'queries' in query else [query['query']]
    results = result['results']
    if ([r['query'] for r in results] != terms
            or result['indexed_sections'] != sum(map(len, bodies.values()))):
        raise ValueError('Wrong query or indexed scope')
    row.update(ranks={}, hits=0, repeats=0, truncated=0)
    for group in results:
        term = group['query']
        want = expected_ranks(row['workload'], term, bodies)
        ranks = [(h['source'], h['section']) for h in group['hits']]
        if ranks != want or (not ranks and not group.get('note')):
            raise ValueError(f'Wrong ranking or missing no-match note for {term}: {ranks} != {want}')
        row['ranks'][term] = [list(pair) for pair in ranks]
        row['hits'] += sum(label == source for label, _ in ranks)
    # The result budget is shared in rank-major order, not query-major order.
    seen = set()
    for rank in range(query['limit']):
        for group in results:
            if rank >= len(group['hits']):
                continue
            hit = group['hits'][rank]
            key = (hit['source'], hit['section'])
            if key in seen:
                if hit != dict(source=key[0], section=key[1], repeat=True):
                    raise ValueError('Wrong repeat marker')
                row['repeats'] += 1
                continue
            seen.add(key)
            # The search sanitizer folds this fixture's fullwidth ASCII comma.
            # The separately compared spill must retain its original bytes.
            body = bodies[key[0]][key[1]].replace('，', ',')
            if hit.get('repeat'):
                raise ValueError('Premature repeat marker')
            if hit.get('truncated'):
                if ('pending' not in terms or 'text' in hit or hit['title'] != body.splitlines()[0]):
                    raise ValueError('Incorrect title-only result')
                row['truncated'] += 1
                continue
            header, *lines, footer = hit['text'].splitlines()
            if (not header.startswith('<<<EXTERNAL_UNTRUSTED_CONTENT id="')
                    or footer != f'<<<END_EXTERNAL_UNTRUSTED_CONTENT id="{header.split(chr(34))[1]}">'
                    or '\n'.join(lines) != body or 'title' in hit):
                raise ValueError(f'Wrong section payload {key}')
    if 'pending' in terms and (row['truncated'], row['repeats']) != (10, 10):
        raise ValueError('Budget fixture did not exercise truncation and repeats')


MATRIX = [
    ['objectiveorchid', 'repeatedtitle'],
    ['endofblock', 'startofblock'],
    ['银杏树', '東京', '银杏树🌿，東京。'],
    ['12345678901234567890', '1000', 'in_progress'],
    ['amberquartz', 'cobaltslate', 'topazleaf', 'repeatedtitle', 'objectiveorchid'],
    ['pending', 'step', 'snapshot', 'items', 'number'],
    ['银杏树', '银', '🌿', '，'],
]


def search_cases():
    cases = [dict(position='first', workload='first', marker=f'qa_find{i:08d}',
                  query=dict(queries=queries, limit=5)) for i, queries in enumerate(MATRIX, 9)]
    cases.extend(dict(position=list(POSITIONS)[i % 3], workload=['first', 'identical', 'changed'][i // 3],
                      marker=f'qa_find{i:08d}') for i in range(9))
    return cases


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    from provenance import live_executable, verify_build
    server = args.server.resolve(strict=True)
    tree = server.parents[2]
    if server != tree / 'target/release/aleph-server':
        parser.error('Expected a stamped release build in target/release')
    build = verify_build(tree)
    args.out.mkdir(parents=True)
    cases = search_cases()
    (args.out / 'intent.json').write_text(json.dumps(cases, indent=2))
    with gateway(args.server.resolve(), args.out) as fixture, (args.out / 'results.jsonl').open('x') as results:
        pid = int((args.out / 'pid').read_text())
        live_executable(pid, server)
        for case in cases:
            row = first_hit(fixture, case | dict(out=args.out))
            row.update(pid=pid, revision=build['revision'], server_sha256=build['hashes']['aleph-server'])
            print(json.dumps(row), file=results, flush=True)
        if verify_build(tree) != build:
            raise ValueError('Build changed during search')


if __name__ == '__main__':
    main()
