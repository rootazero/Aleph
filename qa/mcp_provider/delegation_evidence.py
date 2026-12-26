"""Replay the independent logs of a single fixed-clock PR delegation."""

import json
from collections import Counter, defaultdict
from pathlib import Path

from baseline_evidence import ARGS, PROTOCOL, check, pr_arguments, same_record
from delegation_fixture import LOGS, ROLES
from drive import digest


def verify_model(phases, entries):
    names = [row['phase'] for row in phases]
    check(names in (['create', 'wait'], ['create', 'wait', 'hit'], ['create', 'wait', 'query'],
                    ['create', 'wait', 'hit', 'query']), 'missing or misplaced phase')
    totals = dict.fromkeys(ROLES, 0)
    summary = {}
    seen = set()
    connections = wire = parsed = previous = 0
    remaining = iter(entries)
    event = next(remaining, None)
    for phase in phases:
        name = phase['phase']
        check(previous < phase['start'] <= phase['ready'] <= phase['ns'], f'{name}: invalid barrier')
        active = {}
        roles = []
        start = wire
        while event and event['ns'] <= phase['ns']:
            check(event['phase'] == name and phase['start'] <= event['ns'], f'{name}: crossed barrier')
            cid = event['connection']
            kind = event['event']
            if kind == 'open':
                connections += 1
                check(cid == connections, f'{name}: missing connection')
                active[cid] = ('request', None)
            else:
                check(cid in active and active[cid][0] == kind, f'{name}: unmatched {kind}')
                if kind == 'request':
                    wire += 1
                    check(event['seq'] == wire, f'{name}: missing request')
                    active[cid] = ('parsed', wire)
                elif kind == 'close':
                    del active[cid]
                else:
                    check(event['seq'] == active[cid][1], f'{name}: wrong request')
                    if kind == 'parsed':
                        parsed += 1
                        role = event['role']
                        check(role in ('planner', 'mode', 'title', 'decision'), f'{name}: unknown role')
                        roles.append(role)
                        totals[role] += 1
                        totals['retry'] += int(event['fingerprint'] in seen)
                        seen.add(event['fingerprint'])
                        active[cid] = ('end', event['seq'])
                    else:
                        active[cid] = ('close', None)
            event = next(remaining, None)
        check(not active, f'{name}: pending connection')
        check((connections, wire, parsed) == (phase['connections'], phase['wire'], phase['parsed'])
              and same_record(totals, phase['roles']), f'{name}: counter mismatch')
        check(Counter(roles) == Counter(phase['expected']), f'{name}: unexpected model requests')
        check(name not in ('wait', 'hit') or wire == start, f'{name}: background model request')
        summary[name + '_http'] = wire - start
        previous = phase['ns']
    check(event is None, 'model traffic after final barrier')
    return dict(summary, roles=totals, wire=wire, parsed=parsed)


def verify_service(tick, calls, manual):
    report = tick['snapshot']
    check(len(manual) == tick['manual'] and len(calls) == tick['read'] + len(manual), 'service call count')
    check(all(same_record(result, report) for result in manual), 'wrong direct read')
    check(tick['service'] in ('reply', 'disconnect', 'error', 'delay'), 'unknown service script')
    for call in calls:
        params = call['params']
        check(params['name'] == 'pr_checks' and pr_arguments(params['arguments']), 'wrong service target')
        result = call['result']
        if tick['service'] == 'disconnect':
            check(result is None, 'service did not disconnect')
        elif tick['service'] == 'error':
            check(result['isError'] is True, 'missing service error')
        else:
            block, = result['content']
            check(block['type'] == 'text' and not result.get('isError')
                  and same_record(json.loads(block['text']), report), 'wrong service snapshot')


def observation(tick, draft, read, previous):
    report = tick['snapshot']
    if not tick['read'] or tick['service'] in ('error', 'disconnect') or read['reason'] is not None:
        check(read['reason'] is not None, 'missing read error')
        if tick['read'] and report.get('status') == 'rate_limited':
            check(read['reason'] == 'rate_limited', 'wrong rate limit outcome')
        return previous
    check(report['account'] == draft['account'] and pr_arguments({k: report[k] for k in ARGS}),
          'observation outside grant')
    status = report['status']
    check(status in ('pending', 'running', 'passed', 'failed'), 'invalid check status')
    state = dict(status=status)
    if status == 'failed':
        state['failed_step'] = report['failed_step']
    check(set(report) == set(state) | {'account', 'repository', 'pr', 'head', 'run'}, 'invalid snapshot')
    return dict(head=report['head'], run=report['run'], check=state, observed_at=read['settled_at'])


def verify_sink(tick, rows, view, instance, send, draft, obs):
    if not tick['receive']:
        check(not rows and view['delivery'] in ('not_sent', 'unknown'), 'unproven delivery')
        return
    identity = dict(delegation_id=view['delegation_id'], attempt_id=send['attempt_id'],
                    instance=instance, location=draft['destination'])
    facts = dict(ARGS, head=obs['head'], run=obs['run'], observed_at=obs['observed_at'], **obs['check'])
    check(rows and same_record(rows[0]['request'], dict(identity, facts=facts)), 'wrong received facts')
    check(not any('request' in row for row in rows[1:]), 'duplicate receive')
    mode = tick['sink']
    check(mode in ('accepted', 'rejected', 'duplicate', 'mismatch', 'disconnect', 'lost'), 'unknown sink mode')
    expected = dict(identity, result='rejected' if mode == 'rejected' else 'accepted')
    if mode == 'mismatch':
        expected['attempt_id'] += '-stale'
    count = {'disconnect': 0, 'duplicate': 2}.get(mode, 1)
    check(same_record([row['reply'] for row in rows[1:]], [expected] * count), 'wrong receipt')
    delivery = {'disconnect': 'unknown', 'mismatch': 'unknown', 'lost': 'unknown',
                'rejected': 'rejected'}.get(mode, 'delivered')
    check(view['delivery'] == delivery, 'receipt does not prove delivery')
    check(send['reason'] == ('unknown_outcome' if delivery == 'unknown' else None), 'wrong send outcome')


def verify_effects(logs, instance, *, expired_before_read=False, revoked_read=None, retired_at=None):
    calls = defaultdict(list)
    sink = defaultdict(list)
    protocol = 0
    for row in logs['service']:
        if row['method'] in PROTOCOL:
            protocol += 1
        else:
            check(row['method'] == 'tools/call', 'unknown service operation')
            calls[row['tick']].append(row)
    for row in logs['sink']:
        sink[row['tick']].append(row)
    check(logs['clock'] and len(logs['clock']) == len(logs['core']), 'missing clock or Core evidence')
    phases = {p['phase']: p for p in logs['phases']}
    required = {'wait', 'hit'} & phases.keys()
    check(required <= {t['phase'] for t in logs['clock']}, 'empty wait or hit phase')
    previous = []
    ids = set()
    obs = grant = None
    reads = sends = manual = received = last = 0
    delivery = 'unused'
    hit = candidate = False
    for i, (tick, core) in enumerate(zip(logs['clock'], logs['core']), 1):
        phase = phases[tick['phase']]
        check(i == tick['tick'] == core['tick'] and last < tick['ns'] and
              phase['start'] <= tick['ns'] <= core['ns'] <= phase['ns'], 'wrong tick or phase')
        last = core['ns']
        business, frames = calls.pop(i, []), sink.pop(i, [])
        check(all(tick['ns'] <= row['ns'] <= last for row in business + frames), 'unattributed effect')
        verify_service(tick, business, core['manual'])
        manual += len(core['manual'])
        view = core['view']
        if i == retired_at:
            check(i == len(logs['clock']) and grant and grant[0] == view['delegation_id']
                  and view['details'] is None and view['as_of'] == tick['now'] and view['phase'] == 'paused'
                  and not (business or frames or tick['read'] or tick['receive']), 'effects after retirement')
            continue
        details = view['details']
        terms = details['terms']
        draft = terms['draft']
        identity = (view['delegation_id'], draft, details['confirmed_at'])
        if grant is None:
            grant = identity
        check(same_record(identity, grant) and pr_arguments({k: draft[k] for k in ARGS}), 'grant changed')
        now = tick['now']
        check(type(now) is int and now == view['as_of'], 'clock mismatch')
        attempts = details['attempts']
        check(same_record(previous, attempts[:len(previous)]), 'attempt history changed')
        new = attempts[len(previous):]
        previous = attempts
        check([a['kind'] for a in new] in ([], ['read'], ['send'], ['read', 'send']), 'extra attempt')
        for a in new:
            aid = a['attempt_id']
            check(isinstance(aid, str) and aid and aid not in ids and not sends, 'duplicate or late attempt')
            ids.add(aid)
            check(details['confirmed_at'] <= a['admitted_at'] == a['settled_at'] == now,
                  'attempt outside fixed clock')
            check(now < draft['deadline'], f"{a['kind']} at or after deadline")
            if a['kind'] == 'read':
                reads += 1
                if a['attempt_id'] == revoked_read:
                    check(tick['read'] and view['phase'] == 'revoked' and a['reason'] is None,
                          'expected revoked in-flight read')
                    continue
                obs = observation(tick, draft, a, obs)
                candidate = (a['reason'] is None and obs['check'] ==
                             dict(status='failed', failed_step=draft['step']))
                hit |= candidate
            else:
                check(candidate, 'send without matching observation')
                sends += 1
                verify_sink(tick, frames, view, instance, a, draft, obs)
                delivery = view['delivery']
                received += int(tick['receive'])
        if view['phase'] != 'candidate':
            candidate = False
        if new and hit:
            check(tick['phase'] == 'hit', 'hit outside hit phase')
        check(not tick['read'] or new and new[0]['kind'] == 'read', 'read without attempt')
        check(not (tick['receive'] or frames) or new and new[-1]['kind'] == 'send', 'send without attempt')
        check(same_record(obs, details['observation']) and delivery == view['delivery'], 'Core result mismatch')
        check(0 <= draft['read_limit'] - reads == terms['reads_remaining'] and
              1 - sends == terms['notifications_remaining'], 'wrong remaining budget')
    check(hit == ('hit' in phases), 'missing or spurious hit')
    if expired_before_read:
        check(not reads and not sends and not manual and view['phase'] == 'expired' and now >= draft['deadline'],
              'invalid expiry before first read')
    check(not calls and not sink and (reads or expired_before_read), 'missing or unattributed business evidence')
    return dict(reads=reads, sends=sends, received=received, manual=manual, protocol=protocol,
                business=len(logs['service']) - protocol)


def load_logs(root: Path):
    try:
        seal = json.loads((root / 'seal.json').read_text())
        logs = {}
        for name in LOGS:
            path = root / f'{name}.jsonl'
            check(seal['files'][name] == digest(path), f'{name}: changed evidence')
            logs[name] = [json.loads(line) for line in path.read_text().splitlines()]
        return logs, seal['instance']
    except (OSError, ValueError, KeyError, TypeError, IndexError, AttributeError) as exc:
        raise AssertionError(f'incomplete delegation evidence: {exc}') from exc


def verify_delegation(root: Path) -> dict:
    try:
        logs, instance = load_logs(root)
        summary = verify_model(logs['phases'], logs['model'])
        return dict(summary, **verify_effects(logs, instance))
    except (OSError, ValueError, KeyError, TypeError, IndexError, AttributeError) as exc:
        raise AssertionError(f'incomplete delegation evidence: {exc}') from exc
