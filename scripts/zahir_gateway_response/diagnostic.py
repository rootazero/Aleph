"""Keep observed exit deltas separate from server spans and client latency."""
from collections import defaultdict
from pathlib import Path
from statistics import median
import json
import sys

from records import parse, require

PHASES = ('rebuild', 'header', 'encode', 'tree_drop', 'response_drop')


def union_ns(intervals):
    total, right = 0, 0
    for start, end in sorted(intervals):
        require(0 <= start <= end, 'interval')
        total += max(0, end - max(start, right))
        right = max(right, end)
    return total


def stage_costs(events, request):
    spans = {e['name']: e for e in events}
    require(len(spans) == len(events), 'duplicate stage')
    require(set(request['required']) <= spans.keys(), 'missing stage')
    costs = {k:'absent' for k in request['absent']}
    require(not costs.keys() & spans.keys(), 'unexpected stage')
    children = defaultdict(list)
    for e in events:
        require(all(e[k] == request[k] for k in ('pid','id')), 'identity')
        require(e['cpu'] >= 0 and not e.get('wait'), 'unattributed wait or CPU')
        parent = e.get('parent')
        require(parent is None or parent in spans, 'parent')
        seen = {e['name']}
        ancestor = parent
        while ancestor is not None:
            require(ancestor in spans and ancestor not in seen, 'ancestry')
            seen.add(ancestor)
            ancestor = spans[ancestor].get('parent')
        enclosing = spans.get(parent,request)
        require(enclosing['start'] <= e['start'] <= e['end'] <= enclosing['end'], 'containment')
        children[parent].append((e['start'],e['end']))
    for name, e in spans.items():
        elapsed = e['end']-e['start']
        costs[name] = dict(inclusive=elapsed, exclusive=elapsed-union_ns(children[name]))
    costs['residual'] = request['end']-request['start']-union_ns(children[None])
    return costs


def from_census(event, pid, rpc_id, length):
    require((event['pid'], event['id'], event['bytes']) == (pid,rpc_id,length), 'census identity')
    for phase in PHASES:
        require(len(event[phase]) == 5 and all(type(n) is int and n >= 0 for n in event[phase]), phase)
    # The original five scopes are sequential, non-overlapping and synchronous.
    residual = event['ns'] - sum(event[k][4] for k in PHASES)
    require(residual >= 0, 'overdrawn exit')
    return dict(residual=residual, outer=event['ns'], **{k:event[k][4] for k in PHASES})


def census(root):
    groups = defaultdict(list)
    for n in (1,100,1000):
        path = root / f'shapeLD-{n}'
        pid = parse((path/'identity.json').read_bytes())['pid']
        logs = {}
        with (path/'server.log').open(errors='replace') as source:
            for line in source:
                if line.startswith('Z8 '):
                    event = parse(line[3:])
                    require(event['id'] not in logs,'duplicate id')
                    logs[event['id']] = event
        with (path/'frames.jsonl').open() as frames:
            for line in frames:
                row = parse(line)
                if row['name'] == 'edge':
                    continue
                event = logs.pop(row['k'])
                costs = from_census(event,pid,parse(row['raw'])['id'],len(row['raw'].encode()))
                if row['i'] >= 5:
                    groups[f"{n}/{row['name']}"].append(costs)
        require(not logs,'unpaired diagnostics')
    require(len(groups)==7 and all(len(v)==30 for v in groups.values()),'sample coverage')
    return {key:{field:median(row[field] for row in rows) for field in rows[0]}
            for key,rows in groups.items()}


if __name__ == '__main__':
    print(json.dumps(census(Path(sys.argv[1])),sort_keys=True))
