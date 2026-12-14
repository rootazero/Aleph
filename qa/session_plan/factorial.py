"""Paired replay of a captured receipt. Never feeds a modified payload to a service."""
import argparse
from collections import Counter
from contextlib import closing
import copy
import hashlib
import json
import os
from pathlib import Path
import random
import re
import shutil
import sqlite3
import statistics
import subprocess
import sys
import time

from stages import exclusive_ns

CELLS = ('D00', 'D10', 'D01', 'D11')
ORDERS = ('1243', '2314', '3421', '4132')
TEST = 'plan_probe::replay::replay_session_plan'


def encode(obj):
    return json.dumps(obj, ensure_ascii=False, separators=(',', ':'), sort_keys=True, allow_nan=False).encode()


def digest(raw):
    return hashlib.sha256(raw).hexdigest()


def save(path, obj):
    with path.open('xb') as f:
        f.write(encode(obj))


def require(condition, message):
    if not condition:
        raise ValueError(message)


def variants(receipt):
    grid = {}
    for name in CELLS:
        v = copy.deepcopy(receipt)
        if name[1] == '0':
            for item in v['snapshot']['items']:
                require(type(item.get('number')) is int and item['number'] > 0, 'Missing number')
                del item['number']
        if name[2] == '0':
            del v['plan_stamp']
        grid[name] = v
    validate(receipt, grid)
    return grid


def validate(receipt, grid):
    require(set(grid) == set(CELLS), 'Wrong cell set')
    for name, val in grid.items():
        restored = copy.deepcopy(val)
        if name[2] == '0':
            require('plan_stamp' not in restored, 'Unexpected stamp')
            restored['plan_stamp'] = receipt['plan_stamp']
        for item, original in zip(restored['snapshot']['items'], receipt['snapshot']['items'], strict=True):
            if name[1] == '0':
                require('number' not in item, 'Unexpected number')
                item['number'] = original['number']
        require(encode(restored) == encode(receipt), f'Unexpected fields in {name}')


def effects(values):
    require(set(values) == set(CELLS), 'Incomplete quartet')
    a, b, c, d = (values[k] for k in CELLS)
    return dict(number_without=b-a, number_with=d-c, stamp_without=c-a,
                stamp_with=d-b, joint=d-a, interaction=d-b-c+a)


def schedule(state, db):
    return [dict(state=state, db=db, group=g, order=order, slot=i, cell=CELLS[int(s)-1])
            for g, order in enumerate(ORDERS * 5) for i, s in enumerate(order)]


def check_grid(rows, state, db):
    require(rows == schedule(state, db), 'Order, database or coverage mismatch')
    orders = [tuple(r['cell'] for r in rows[i:i+4]) for i in range(0, len(rows), 4)]
    for column in zip(*orders):
        require(Counter(column) == dict.fromkeys(CELLS, 5), 'Unbalanced slot')
    counts = Counter(pair for order in orders for pair in zip(order, order[1:]))
    require(counts == {(a, b): 5 for a in CELLS for b in CELLS if a != b}, 'Unbalanced carryover')


def read_jsonl(path):
    with path.open() as f:
        for line in f:
            yield json.loads(line)


def capture(folder):
    folder = folder / '1-probe'
    tx, = [t for t in read_jsonl(folder/'transactions.jsonl')
           if (t['case'], t['trial'], t['workload']) == ('1000', 1, 'first')]
    raw = (folder/'receipt.json').read_bytes()
    receipt = json.loads(raw)
    history = json.loads((folder/'history.json').read_bytes())
    spill = (folder/'spill.txt').read_bytes()
    require(raw == encode(receipt) and encode(history) == (folder/'history.json').read_bytes()
            and digest(spill) == tx['spill_sha256'], 'Raw capture mismatch')
    require([i['number'] for i in receipt['snapshot']['items']] == list(range(1, 1001)), 'Unexpected tasks')
    h = history['result']
    require(h['plan'] == receipt['snapshot'] and h['plan_stamp'] == receipt['plan_stamp']
            and h['session_key'] == tx['session'], 'History mismatch')
    captured = [(k, v) for pid, at, k, v in read_jsonl(folder/'capture.jsonl')
                if pid == tx['pid'] and tx['start'] <= at <= tx['end']]
    by_kind = dict(captured)
    require(len(captured) == len(by_kind), 'Ambiguous capture')
    require(by_kind['budget'] == [tx['tool'], raw.decode(), None] and by_kind['history'].encode() == encode(history)
            and by_kind['output'] == by_kind['value'] == receipt, 'Wrong paired capture')
    frames = [f for f in read_jsonl(folder/'frames.jsonl') if f['params'].get('run_id') == tx['run'] or
              (f['method'] == 'event' and f['params']['data']['session_key'] == tx['session']
               and f['params']['data']['plan_stamp'] == receipt['plan_stamp'])]
    event, = [f for f in frames if f['method'] == 'event']
    end, = [f for f in frames if f['method'] == 'stream.tool_end']
    terminal, = [f for f in frames if f['method'] == 'stream.run_complete']
    require(event['params']['data']['plan'] == h['plan'] and len(encode(event)) == tx['event_bytes']
            and end['params']['tool_id'] == tx['tool'] and not tx['terminal_plan']
            and not {'plan', 'plan_stamp'}.intersection(terminal['params']['summary']), 'Wrong frames')
    return dict(session=tx['session'], call=tx['tool'], history=history, event=event), receipt, spill, end, terminal


def program(build):
    artifact, = [r for r in read_jsonl(build) if r['reason'] == 'compiler-artifact'
                 and r['target']['name'] == 'alephcore' and r['profile']['test'] and r['executable']]
    exe = Path(artifact['executable'])
    require(artifact['profile']['opt_level'] != '0' and exe.parent.parent.name == 'release', 'Not optimized')
    listed = subprocess.check_output([exe, '--list', '--ignored', '--exact', TEST], text=True)
    require(listed.splitlines().count(TEST + ': test') == 1, 'Missing replay test')
    return exe


def rendered(v):
    """Independent oracle for this fixture's flat fields and one multiline progress block."""
    if isinstance(v, str):
        return v.encode()
    leaves, blocks = [], []

    def visit(node, path):
        if isinstance(node, (dict, list)) and node:
            for k, x in (sorted(node.items()) if isinstance(node, dict) else enumerate(node)):
                visit(x, [*path, str(k)])
            return
        name = '.'.join(path)
        value = node if isinstance(node, str) else encode(node).decode()
        if '\n' in value:
            blocks.append(f'## {name}\n' + value.rstrip('\n') + '\n')
        else:
            leaves.append(f'{name}: {value}\n')
    visit(v, [])
    return ''.join(leaves + blocks).encode()


def fields(v):
    if isinstance(v, list):
        return sum(map(fields, v))
    if isinstance(v, dict):
        return len(v) + sum(map(fields, v.values()))
    return 0


def shape(v):
    raw = v.encode() if isinstance(v, str) else encode(v)
    body = rendered(v)
    return dict(raw=digest(raw), bytes=len(raw), fields=fields(v), body=digest(body),
                body_bytes=len(body), lines=len(body.splitlines()))


def oracle_columns(body):
    lines = body.decode().splitlines()
    expected = []
    for i in range(0, len(lines), 20):
        chunk = '\n'.join(lines[i:i+20])
        if chunk.strip():
            title = next(s.strip() for s in lines[i:i+20] if s.strip())
            expected.extend([title[:100] + ('…' if len(title) > 100 else ''), chunk])
    return expected


def inspect_seed(path, req):
    columns = oracle_columns(req['text'].encode())
    expected = []
    for i in range(req['seed']):
        suffix = req['call'][-8:] if req['replace'] and not i else f'{i:08}'
        for k in range(0, len(columns), 2):
            expected.append((columns[k], columns[k+1], 'scratchpad:'+suffix, k//2, req['session']))
    require(path.is_file() and not list(path.parent.glob('index.db-*')), 'Missing or open seed')
    with closing(sqlite3.connect(path.as_uri()+'?immutable=1', uri=True)) as db:
        require(db.execute('pragma integrity_check').fetchall() == [('ok',)], 'Invalid seed')
        for table in ('chunks', 'chunks_tri'):
            rows = db.execute(f'select c0,c1,c2,c3,c4 from {table}_content order by rowid')
            require(rows.fetchall() == expected, f'Wrong {table} seed contents or scope')
    return digest(path.read_bytes())


def invoke(exe, folder, request, seed=None, expected='absent', trace=True):
    folder.mkdir()
    store = folder/'store'
    store.mkdir()
    save(folder/'request.json', request)
    if seed:
        dest = store/'index.db'
        shutil.copyfile(seed, dest)
        require(digest(dest.read_bytes()) == expected and not list(store.glob('index.db-*')), 'Wrong initial DB')
    else:
        require(expected == 'absent' and not (store/'index.db').exists(), 'Unexpected initial DB')
    env = {k: v for k, v in os.environ.items() if not k.startswith('PLAN_')}
    env.update(PLAN_REPLAY_INPUT=str(folder/'request.json'), PLAN_REPLAY_OUT=str(store),
               ALEPH_HOME=str(folder), TMPDIR=str(folder))
    if trace:
        env['PLAN_STAGE_FILE'] = str(folder/'trace.txt')
    start = time.monotonic_ns()
    with (folder/'test.log').open('xb') as log, subprocess.Popen(
            [exe, '--exact', TEST, '--ignored', '--test-threads=1'], stdout=log, stderr=subprocess.STDOUT,
            cwd=folder, env=env) as child:
        try:
            while True:
                pid, status, usage = os.wait4(child.pid, os.WNOHANG)
                if pid:
                    child.returncode = os.waitstatus_to_exitcode(status)
                    break
                if time.monotonic_ns()-start > 30_000_000_000:
                    raise TimeoutError(folder)
                time.sleep(.002)
        finally:
            if child.returncode is None:
                child.kill()
    usage = dict(pid=pid, exit=child.returncode, wall_ns=time.monotonic_ns()-start,
                 cpu_ns=round((usage.ru_utime+usage.ru_stime)*1e9), block_in=usage.ru_inblock,
                 block_out=usage.ru_oublock, peak_bytes=usage.ru_maxrss*(1 if sys.platform == 'darwin' else 1024))
    save(folder/'usage.json', usage)
    log = (folder/'test.log').read_text()
    require(not child.returncode and f'test {TEST} ... ok' in log and '1 passed; 0 failed' in log,
            f'Replay failed at {folder}: {log[-750:]}')
    return usage


def stages(path, saved, count, typed, stamp, force, *, warm=False, structured=False, over=False):
    spans = []
    sums = Counter()
    calls = Counter()
    for line in path.read_text().splitlines():
        key, *rest = line.split()
        start, end, allocations, size, payload = map(int, rest)
        require(min(start, end-start, allocations, size, payload) >= 0, 'Invalid stage counters')
        spans.append((start, end, key))
        sums[key] += end-start
        sums[key+'_allocs'] += allocations
        sums[key+'_allocated'] += size
        calls[key] += 1
    once = ['through', 'clean', 'flatten', 'ingress_tokens']
    if over:
        once.append('hygiene')
    if warm or saved:
        once.append('index_open')
    if typed:
        once += ['receipt_value', 'plan_value', 'stamp_value', 'history_build', 'history_wire',
                 'event_wire', 'decode_wire', 'decode_snapshot']
        if stamp:
            once += ['event_dto', 'event_typed']
    if not force:
        once += ['budget', 'tokens']
    if saved:
        if structured or typed:
            once += ['parse_json', 'render']
        if not force:
            once += ['gate_tokens', 'offload', 'hint']
        once += ['persist', 'index', 'index_text', 'limits', 'chunk_lines', 'index_wait', 'index_hold',
                 'source_size', 'session_size', 'quota', 'begin_tx', 'delete_source', 'prepare',
                 'commit_tx', 'tokenize_tri', 'tokenize_porter']
    expected = Counter(once)
    expected.update(dict.fromkeys(('porter', 'trigram', 'chunk_title'), count))
    require(calls == expected, f'Missing {expected-calls} or unexpected {calls-expected} at {path}')
    (start, end), = [(a, b) for a, b, k in spans if k == 'through']
    after = {'tokenize_tri', 'tokenize_porter', 'plan_value', 'stamp_value', 'history_build',
             'history_wire', 'event_wire', 'decode_wire', 'decode_snapshot', 'event_dto', 'event_typed'}
    for a, b, key in spans:
        if key == 'index_open' and warm:
            require(b <= start, 'Late preopen')
            sums['preopen'] = sums.pop('index_open')
        elif key in after:
            require(end <= a, f'{key} inside measured request')
        else:
            require(start <= a <= b <= end, f'{key} outside measured request')
    # Synchronous replay on one test thread. Exclude the union of all inner spans.
    stack = []
    children = [[] for _ in spans]
    ordered = sorted(spans, key=lambda s: (s[0], -s[1]))
    for i, (a, b, key) in enumerate(ordered):
        while stack and ordered[stack[-1]][1] <= a:
            stack.pop()
        if stack:
            children[stack[-1]].append((a, b))
        stack.append(i)
    for (a, b, key), intervals in zip(ordered, children, strict=True):
        own = exclusive_ns((a, b), intervals)
        sums[key+'_exclusive'] += own
        if start <= a <= b <= end and key != 'through':
            sums['attributed'] += own
    require(sums['attributed'] + sums['through_exclusive'] == sums['through'], 'Double-counted intervals')
    return dict(sums), dict(calls)


def window(info, durations, audited):
    require(info['audited'] is audited, 'Unexpected vocabulary audit')
    counters = {k: info[k] for k in ('window_ns', 'window_calls', 'window_bytes')}
    require(all(type(v) is int and v > 0 for v in counters.values()), 'Invalid replay window')
    if durations:
        require(durations['through'] >= counters['window_ns'], 'Window exceeds outer span')
    return counters


def check_cell(folder, req, usage, trace=True):
    store = folder/'store'
    info = json.loads((store/'summary.json').read_bytes())
    require(info.pop('pid') == usage['pid'], 'Wrong process')
    receipt = req['receipt']
    typed = isinstance(receipt, dict) and 'snapshot' in receipt
    saved = info['saved']
    raw = (store/'source.txt').read_bytes()
    gate = (store/'gate.txt').read_bytes()
    want = shape(receipt)
    require(digest(raw) == want['raw'], f'Wrong source at {folder}')
    blobs = list(folder.rglob('*_scratchpad.txt'))
    expected = rendered(receipt)
    if saved:
        require(len(blobs) == 1 and blobs[0].read_bytes() == expected, f'Spill mismatch at {folder}')
        require(info['columns'] == oracle_columns(expected), f'Wrong chunk or title at {folder}')
    else:
        require(not blobs and not info['columns'] and not req.get('force'), 'Unexpected missing spill')
    count = len(info.pop('columns')) // 2
    info.update(chunks=count, gate_bytes=len(gate), gate_hash=digest(gate), **want)
    if typed:
        require(saved and gate == raw, 'Receipt changed routes')
        for kind in ('history', 'event'):
            message = copy.deepcopy(req[kind])
            data = message['result'] if kind == 'history' else message['params']['data']
            data['plan'] = receipt['snapshot']
            if 'plan_stamp' not in receipt:
                del data['plan_stamp']
            wire = (store/(kind+'.json')).read_bytes()
            require(wire == encode(message), f'{kind} bytes changed at {folder}')
            info[kind+'_bytes'] = len(wire)
            info[kind+'_hash'] = digest(wire)
    if trace:
        durations, calls = stages(folder/'trace.txt', saved, count, typed,
                                  typed and 'plan_stamp' in receipt, req.get('force'),
                                  warm=req.get('warm'), structured=isinstance(receipt, dict),
                                  over=info['gate_tokens'] > info['budget'])
    else:
        require(not (folder/'trace.txt').exists(), 'Unexpected stage log')
        durations, calls = {}, {}
    durations.update(window(info, durations, req['audit']))
    return dict(shape=info, metrics=durations, calls=calls, process=usage)


def contrasts(budget):
    def padded(n, length, width=5, body=False):
        data = {f'{i:0{width}d}': 'unit ' * 10 for i in range(n)}
        diff = length-len(rendered(data) if body else encode(data))
        require(diff >= 0, 'Invalid padding')
        data[next(iter(data))] += 'a'*diff
        return data

    def lines(n, length):
        unit, extra = divmod(length, n)
        return ''.join('t'*(unit-1+(i < extra))+'\n' for i in range(n))

    def numbered(n):
        return dict(items=[dict(text='A', status='pending', number=n) for _ in range(512)])

    def at(tokens):
        return 'a' * (tokens*7//2)

    pairs = dict(json_fields=[padded(n, 32000) for n in (100, 400)],
                 render_fields=[padded(n, 32000, body=True) for n in (100, 400)],
                 lines=[lines(n, 32000) for n in (100, 400)],
                 path=[padded(200, 32000, w, True) for w in (4, 24)],
                 body=[lines(400, n) for n in (24000, 48000)],
                 chunk19=[lines(n, 32000) for n in (399, 400)],
                 chunk20=[lines(n, 32000) for n in (400, 401)],
                 below=[at(budget-1), at(budget)], above=[at(budget), at(budget+1)])
    for n in (9, 99, 999):
        pairs[f'digits{n}'] = [numbered(n), numbered(n+1)]
    check_contrasts(pairs)
    return pairs


def check_contrasts(pairs):
    for name, (a, b) in pairs.items():
        left, right = shape(a), shape(b)
        dx = {k: right[k]-left[k] for k in ('bytes', 'body_bytes', 'fields', 'lines')}
        if name.endswith('_fields'):
            require(dx['fields'] > 0 and dx['bytes' if name == 'json_fields' else 'body_bytes'] == 0, name)
        elif name in ('lines', 'chunk19', 'chunk20'):
            require(dx['body_bytes'] == 0 and dx['lines'] == (300 if name == 'lines' else 1), name)
            if name.startswith('chunk'):
                require(left['lines'] % 20 == int(name[-2:]) % 20, name)
        elif name == 'path':
            require(dx['lines'] == dx['body_bytes'] == 0 and len(next(iter(a))) < len(next(iter(b))), name)
        elif name == 'body':
            require(dx['body_bytes'] > 0 and len(oracle_columns(rendered(a))) == len(oracle_columns(rendered(b))), name)
        elif name.startswith('digits'):
            require(dx['lines'] == 0 and dx['bytes'] == dx['body_bytes'] == 512, name)
            for x, y in zip(a['items'], b['items'], strict=True):
                require(x['number'] == int(name[6:]) and x | {'number': x['number']+1} == y, name)
        else:
            require(name in ('above', 'below') and dx['bytes'] in (3, 4), name)


DRAWS = None


def interval(vector):
    global DRAWS
    require(len(vector) == 20, 'Expected 20 matched contrasts')
    if DRAWS is None:
        rng = random.Random(20261213)
        DRAWS = [[layer + 4*rng.randrange(5) for layer in range(4) for _ in range(5)] for _ in range(10000)]
    point = statistics.median(vector)
    if min(vector) == max(vector):
        return [point]*3
    sample = sorted(statistics.median([vector[i] for i in draw]) for draw in DRAWS)
    return [point, sample[249], sample[9749]]


def summarize(values):
    rows = [effects(v) for v in values]
    return {key: interval([r[key] for r in rows]) for key in rows[0]}


# A warm handle is opened and queried before the measured span, still in a fresh process.
STATES = {
    'initialize': (None, False), 'empty': ('empty', False), 'empty_hot': ('empty', True),
    'existing': ('existing', False), 'existing_hot': ('existing', True),
    'retry': ('retry', False), 'retry_hot': ('retry', True),
    'long_hot': ('long', True), 'other_session': ('other', False),
}


def plan(out, base, receipt, spill, budget):
    require(rendered(receipt) == spill, 'Rendered capture mismatch')
    cells = variants(receipt)
    controls = contrasts(budget)
    details = {}
    for name, v in cells.items():
        removed = []
        if name[1] == '0':
            removed.extend(f'snapshot.items.{i}.number' for i in range(len(v['snapshot']['items'])))
        if name[2] == '0':
            removed.append('plan_stamp')
        details[name] = dict(removed=removed, **shape(v))
    save(out/'inputs.json', dict(capture=base, cells=details, controls={
        k: [shape(a), shape(b)] for k, (a, b) in controls.items()}))
    return cells, controls


def initialize(exe, out, base, spill):
    seeds = {None: (None, 'absent', 0)}
    for label, n in [('empty', 0), ('existing', 1), ('retry', 1), ('long', 10), ('other', 1)]:
        folder = out/('seed-'+label)
        session = base['session'] if label != 'other' else 'agent:main:else:s7'
        req = dict(session=session, call=base['call'], seed=n, text=spill.decode(), replace=label=='retry')
        invoke(exe, folder, req)
        path = folder/'store/index.db'
        count = n * (len(oracle_columns(spill))//2)
        seeds[label] = (path, inspect_seed(path, req), count if label != 'other' else 0)
    save(out/'seeds.json', {str(k): [str(p), sha, count] for k, (p, sha, count) in seeds.items()})
    return seeds


def logging_pairs(sha, state='empty_hot'):
    # Vary which arm goes first even within the same four-cell order.
    rows = schedule(state, sha)
    check_grid(rows, state, sha)
    return [dict(item, trace=trace) for item in rows
            for trace in ((False, True) if (item['group'] + item['group']//4) % 2 == 0 else (True, False))]


def measured_request(item):
    return dict(audit=False, warm=STATES[item['state']][1], force=item.get('force', False))


def grid(seeds, controls):
    items = []
    for state, (name, _) in STATES.items():
        items.extend(logging_pairs(seeds[name][1], state))
    for name in controls:
        for force in (False, True):
            for g in range(20):
                order = 'AB' if g % 2 == 0 else 'BA'
                for slot, cell in enumerate(order):
                    items.append(dict(state='empty_hot', db=seeds['empty'][1], group=g, order=order,
                                      slot=slot, cell=cell, contrast=name, force=force))
    return items


def sample(exe, out, items, base, cells, controls, seeds):
    failures = 0
    pids = set()
    for seq, item in enumerate(items):
        folder = out/f'{seq:05d}'
        name, _ = STATES[item['state']]
        seed, sha, sections = seeds[name]
        cell = item['cell']
        if 'contrast' in item:
            value = controls[item['contrast']]['AB'.index(cell)]
            context = {k: base[k] for k in ('session', 'call')}
        else:
            value, context = cells[cell], base
        trace = item.get('trace', True)
        req = dict(context, receipt=value, sections=sections, **measured_request(item))
        row = dict(seq=seq, item=item, request=digest(encode(req)))
        try:
            require(sha == item['db'], 'Seed mismatch')
            usage = invoke(exe, folder, req, seed, sha, trace)
            require(usage['pid'] not in pids, 'Reused process identifier')
            pids.add(usage['pid'])
            row.update(check_cell(folder, req, usage, trace))
            info = row['shape']
            if item.get('contrast') in ('below', 'above'):
                delta = 'AB'.index(cell) - int(item['contrast'] == 'below')
                require(info['gate_tokens'] == info['budget'] + delta, 'Wrong threshold')
                require(info['saved'] == (req['force'] or delta > 0), 'Wrong route')
        except Exception as exc:
            row.update(error=repr(exc))
            failures += 1
            if failures <= 3:
                print(seq, row['error'], flush=True)
        with (out/'results.jsonl').open('ab') as log:
            log.write(encode(row)+b'\n')
        if seq % 80 == 79:
            print(seq+1, '/', len(items), 'failures', failures, flush=True)
    require(failures == 0, f'{failures}/{len(items)} failed')


def dry_run(exe, out, cells, base, seeds, controls):
    items = grid(seeds, controls)
    selected = [item for item in items if item['group'] == 0]
    save(out/'intent.json', selected)
    sample(exe, out, selected, base, cells, controls, seeds)


def observations(row):
    shape = row['shape']
    data = dict(row['metrics'])
    for key in ('cpu_ns', 'block_in', 'block_out', 'peak_bytes'):
        data['process_'+key] = row['process'][key]
    for key, value in zip(('porter_terms', 'trigram_terms'), shape['tokens'] or [0, 0], strict=True):
        data[key] = value
    for name, n in zip(('db', 'wal', 'journal', 'shm'), shape['sizes'], strict=True):
        data[name+'_bytes'] = n
    return data


def validate_rows(rows, items):
    require([r['item'] for r in rows] == items and [r['seq'] for r in rows] == list(range(len(items))),
            'Missing, extra or reordered rows')
    require(not any('error' in r for r in rows), 'Failed row')
    require(len({r['process']['pid'] for r in rows}) == len(items), 'PID reused')
    require(len({r['shape']['sqlite'] for r in rows}) == 1, 'Mismatched SQLite')
    requests, shapes = {}, {}
    for row in rows:
        item, shape = row['item'], row['shape']
        key = (item.get('contrast'), item.get('force'), item['cell'])
        observed = [shape[k] for k in ('body', 'chunks', 'tokens', 'gate_hash', 'saved')]
        require(shapes.setdefault(key, observed) == observed, 'Unexpected route or payload')
        same = (key, item['state'], 'trace' in item)
        require(requests.setdefault(same, row['request']) == row['request'], 'Wrong request')


def analyze(out, items):
    rows = list(read_jsonl(out/'results.jsonl'))
    validate_rows(rows, items)
    grouped = {}
    for row in rows:
        require('error' not in row, 'Failed row')
        item = row['item']
        name = item.get('contrast')
        key = f"{name}-{int(item['force'])}" if name else item['state']
        cell = item['cell']
        data = observations(row)
        if 'trace' in item:
            logged = grouped.setdefault(f'logging-{key}-{cell}', [{} for _ in range(20)])
            logged[item['group']]['AB'[item['trace']]] = data
            if not item['trace']:
                key = 'quiet-'+key
        group = grouped.setdefault(key, [{} for _ in range(20)])
        group[item['group']][cell] = data
    summary, sensitivity = {}, {}
    for key, groups in grouped.items():
        common = set.intersection(*(set(v) for g in groups for v in g.values()))
        summary[key] = {}
        sensitivity[key] = {}
        for metric in sorted(common):
            samples = [{c: data[metric] for c, data in g.items()} for g in groups]
            if key.removeprefix('quiet-') in STATES:
                summary[key][metric] = summarize(samples)
                if not metric.endswith(('_allocated', '_allocs', '_exclusive')):
                    contrasts = [effects(s) for s in samples]
                    sensitivity[key][metric] = {
                        name: {order: statistics.median(r[name] for r in contrasts[i::4])
                               for i, order in enumerate(ORDERS)} for name in contrasts[0]}
            else:
                summary[key][metric] = interval([s['B']-s['A'] for s in samples])
    save(out/'effects.json', summary)
    save(out/'orders.json', sensitivity)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for field in ('build', 'capture', 'out'):
        p.add_argument('--'+field, required=True, type=Path)
    p.add_argument('--smoke', action='store_true', help='One order per condition, no inference')
    args = p.parse_args()
    base, receipt, spill, end, terminal = capture(args.capture)
    exe = program(args.build)
    out = args.out.resolve()
    out.mkdir(mode=0o700)
    paths = [Path(__file__), Path(__file__).with_name('probe.patch'), Path(__file__).with_name('stages.py'),
             exe, args.build, exe.parents[3]/'Cargo.lock']
    hashes = {str(path): digest(path.read_bytes()) for path in paths}
    save(out/'identity.json', dict(smoke=args.smoke, hashes=hashes, command=sys.argv,
                                  python=sys.version, sqlite=sqlite3.sqlite_version, load=os.getloadavg()))
    save(out/'unmodified.json', dict(tool_end=end, terminal=terminal))
    # Establish the compiled budget before constructing boundary cases. The
    # pilot checks exact D11 recovery and is never part of measured contrasts.
    pilot = out/'pilot'
    req = dict(base, receipt=receipt, audit=True)
    check = check_cell(pilot, req, invoke(exe, pilot, req))
    blob, = pilot.rglob('*_scratchpad.txt')
    preview = end['params']['result']['output']
    expected = re.sub(r'(?<=persisted: )[^\n]+_scratchpad[.]txt', lambda _: str(blob), preview, count=1)
    require((pilot/'store/preview.txt').read_bytes() == expected.encode(), 'Different D11 recovery hint')
    save(out/'pilot.json', check)
    cells, controls = plan(out, base, receipt, spill, check['shape']['budget'])
    # Vocabulary scans run only in separate validation processes.
    for cell, value in cells.items():
        if cell == 'D11':
            continue  # Already checked by the pilot.
        folder = out/('audit-'+cell)
        req = dict(base, receipt=value, audit=True)
        save(out/(cell+'.json'), check_cell(folder, req, invoke(exe, folder, req)))
    seeds = initialize(exe, out, base, spill)
    if args.smoke:
        dry_run(exe, out, cells, base, seeds, controls)
        return
    items = grid(seeds, controls)
    save(out/'intent.json', items)
    sample(exe, out, items, base, cells, controls, seeds)
    require(all(digest(Path(k).read_bytes()) == v for k, v in hashes.items()), 'Source or build changed')
    analyze(out, items)


if __name__ == '__main__':
    main()
