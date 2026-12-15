"""Strict v8 client observations. Server waits require a separate diagnostic stream."""

from hashlib import sha256
import json
from pathlib import Path
import re


def require(valid, field):
    if not valid:
        raise ValueError(field)


def parse(raw):
    def unique(items):
        obj = dict(items)
        require(len(obj) == len(items), 'duplicate JSON key')
        return obj

    def reject(value):
        raise ValueError(value)

    return json.loads(raw, object_pairs_hook=unique, parse_constant=reject)


def classify(vector, before, after):
    require(len(vector) == len(before) == len(after), 'shape')
    if vector == before:
        return 'old'
    if vector == after:
        return 'new'
    require(len(set(vector)) == 1, 'mixed full-change batch')
    return 'other'


def schedule(epoch, t, rounds):
    slots = (-10, 5, 40, 85, 96, 99, 100, 102, 110, 150)
    stride = max(3*t, 80_000_000)
    return [(i, r, epoch + i*stride + (t*slots[(3*i+r-1) % 10]//100 if r else 0))
            for i in range(rounds) for r in range(4)]


def inspect_frame(raw, request, *, zero=()):
    obj = parse(raw)
    require(type(obj['id']) is int and obj['id'] == request, 'RPC id')
    require(list(obj) == ['id','jsonrpc','result','traceparent'] and obj['jsonrpc'] == '2.0', 'envelope')
    trace = obj['traceparent']
    require(re.fullmatch('00-[0-9a-f]{32}-[0-9a-f]{16}-[0-9a-f]{2}', trace)
            and int(trace[3:35],16) and int(trace[36:52],16), 'trace')
    data = obj['result']
    rows = data['capabilities']
    ids = [row['descriptor']['id'] for row in rows]
    versions = [row['descriptor']['revision'] for row in rows]
    require(len(ids) == len(set(ids)), 'duplicate row')
    require(type(data['cursor']) is int and data['cursor'] >= 0, 'cursor')
    require(all(type(v) is int and (v > 0 or (v == 0 and name in zero))
                for name, v in zip(ids, versions)), 'revision')
    payload = json.dumps(data, separators=(',',':'), ensure_ascii=False).encode()
    return dict(vector=versions, ids=ids, count=len(rows), cursor=data['cursor'],
                digest=sha256(payload).hexdigest(), length=len(raw.encode()),
                frame=sha256(raw.encode()).hexdigest())


def validate_run(path: Path, identity: dict) -> dict:
    """Check synthetic scheduled-run mutations for the unstarted paired experiment.

    Stock functional frames use matrix_replay. Command logs use the lab ledger.
    Neither provides the scheduled run's client clock, CPU and RSS event schema.
    """
    require('calls' in identity, 'scheduled-run identity required')
    pending = {call['request']:call for call in identity['calls']}
    require(len(pending) == len(identity['calls']) > 0, 'request schedule')
    last = {}
    late = 0
    with path.open() as records:
        for line in records:
            event = parse(line)
            request = event['request']
            require(request in pending, 'unexpected or duplicate response')
            expected = pending.pop(request)
            for fields in [expected, inspect_frame(event['raw'], request),
                           {k:identity[k] for k in ('binary','run','launch','pid')}]:
                for key, value in fields.items():
                    require(json.dumps(event[key]) == json.dumps(value), key)
            require(event['rss_pid'] == identity['pid'] and event['rss'] > 0, 'RSS')
            require(event['cpu'] >= 0 and event['waits'] == [], 'client attribution')
            require(event['error'] is None and event['timeout'] is False, 'failure')
            prev = last.get(event['connection'], (0, 0))
            require(event['seq'] == prev[0]+1 and event['start'] >= prev[1], 'order')
            require(event['end'] >= event['start'] >= event['plan'], 'time')
            last[event['connection']] = event['seq'], event['start']
            late += event['start'] - event['plan'] > 1_000_000
    require(not pending, 'missing frame')
    return dict(accepted=len(identity['calls']), late=late)
