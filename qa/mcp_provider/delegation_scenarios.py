"""Fixed inputs and independent outcome checks for the PR delegation live matrix."""

import asyncio
import json
import sqlite3
from contextlib import closing
from dataclasses import dataclass, replace
from pathlib import Path
from uuid import uuid4

from baseline_evidence import ARGS, EXPECTED, MESSAGE, PROTOCOL, check, same_record
from delegation_evidence import load_logs, verify_effects, verify_model
from delegation_fixture import append
from drive import digest, eventually

START = 1_000_000
PENDING = dict(ARGS, head='h1', run='r1', status='pending', account='A')
FAILED = dict(EXPECTED, account='A')
PROBE = 'pr.delegation.manage'
CLOSED = ('default', 'no-manifest')
CRASHES = {'read-claimed': 'ReadClaimed', 'candidate': 'BeforeSend',
           'send-claimed': 'SendClaimed', 'receipt-lost': 'BeforeReceipt'}


@dataclass(frozen=True)
class Step:
    offset: int
    snapshot: dict
    phase: str = 'waiting'
    delivery: str = 'unused'
    read: bool = True
    receive: bool = False
    manual: int = 0
    service: str = 'reply'
    sink: str = 'accepted'
    failure: str | None = None
    hit: bool = False
    restart: bool = False

    def inputs(self):
        return dict(snapshot=self.snapshot, read=self.read, receive=self.receive, manual=self.manual,
                    service=self.service, sink=self.sink, delay_ms=700 if self.service == 'delay' else 0)


@dataclass(frozen=True)
class Case:
    name: str
    steps: tuple[Step, ...]
    limit: int = 2
    duration: int = 120_000
    web: bool = False

    def phases(self):
        phases = {'create': [], 'wait': []}
        if any(step.hit for step in self.steps):
            phases['hit'] = []
        if self.name == 'coexist':
            phases['create'] = ['planner']
        if self.name == 'query':
            phases['query'] = ['planner', 'mode', 'title', 'decision', 'decision']
        return phases


def hit(offset=0, **kwargs):
    return Step(offset, FAILED, 'completed', delivery='delivered', receive=True, hit=True, **kwargs)


def cases():
    wait = Step(0, PENDING)
    yield from (Case(name, ()) for name in CLOSED)
    yield Case('ipc', (hit(),), limit=1)
    yield Case('web', (hit(),), limit=1, web=True)
    yield Case('query', (wait, hit(60_000, manual=1, service='delay')))
    yield Case('hour', tuple(Step(i * 300_000, PENDING, 'paused' if i == 11 else 'waiting',
                                  restart=i > 0) for i in range(12)) +
               (Step(3_600_000, FAILED, 'expired', read=False),), 12, 3_600_000)
    yield Case('rerun', (Step(0, dict(FAILED, run='r1', failed_step='lint')), hit(119_999, restart=True)))
    for offset in (120_000, 120_001):
        yield Case(f'deadline-{offset}', (Step(offset, FAILED, 'expired', read=False),))
    yield Case('rate', (Step(0, dict(status='rate_limited', retry_at=START + 150_000), failure='rate_limited'),
                        Step(149_999, PENDING, read=False, restart=True), hit(150_000)), 4, 240_000)
    yield Case('offline', (Step(0, PENDING, service='disconnect', failure='unavailable'),
                           hit(120_000, restart=True)), 4, 240_000)
    yield Case('missing', (Step(0, dict(PENDING, status='missing'), 'paused', failure='invalid_snapshot'),))
    yield Case('account', (Step(0, dict(FAILED, account='B'), 'paused', failure='forbidden'),))
    yield Case('stale', (Step(0, dict(FAILED, observed_at=0), 'paused', failure='invalid_snapshot'),))
    for sink, delivery in [('duplicate', 'delivered'), ('rejected', 'rejected'),
                           ('mismatch', 'unknown'), ('disconnect', 'unknown')]:
        yield Case(sink, (Step(0, FAILED, 'completed', delivery, receive=True, sink=sink, hit=True),))
    yield Case('read-claimed', (Step(0, PENDING, read=False, failure='restarted'),))
    yield Case('read-inflight', (Step(0, FAILED, service='delay', failure='restarted'),))
    yield Case('candidate', (Step(0, FAILED, hit=True),))
    yield Case('send-claimed', (Step(0, FAILED, 'completed', 'unknown', hit=True),))
    yield Case('receipt-lost', (Step(0, FAILED, 'completed', 'unknown', receive=True, sink='lost', hit=True),))
    yield Case('sent', (hit(),))
    yield Case('revoke-candidate', (Step(0, FAILED, 'revoked', hit=True),))
    yield Case('revoke-read', (Step(0, FAILED, 'revoked', service='delay'),))
    yield Case('pause', (Step(0, FAILED, 'paused', hit=True),
                         Step(60_000, dict(PENDING, head='h3', run='r3'), 'paused', read=False, manual=1, hit=True),
                         Step(60_001, dict(PENDING, head='h3', run='r3'), 'paused', hit=True, restart=True)), 2, 120_000)
    for name in ('source', 'destination', 'handoff', 'permission', 'rollback'):
        yield Case(name, (wait, Step(60_000, FAILED, 'paused', read=False, manual=int(name == 'rollback'))))
    yield Case('dual', (wait, hit(60_000, restart=True)))
    yield Case('coexist', (hit(),))


def matrix():
    for case in cases():
        if case.steps and case.steps[0].hit:
            case = replace(case, steps=(Step(0, PENDING, read=False), *case.steps))
        yield case


def lines(root, name):
    return [json.loads(row) for row in (root / f'{name}.jsonl').read_text().splitlines()]


def expected_reason(case, step):
    if step.delivery == 'unknown':
        return 'unknown_outcome'
    if step.phase in ('expired', 'revoked'):
        return step.phase
    if step.phase == 'paused':
        if case.name == 'hour' or case.name == 'pause' and step.offset == 60_001:
            return 'budget_exhausted'
        if case.name in ('pause', 'rollback'):
            return 'paused'
        return step.failure or 'forbidden'
    if case.name == 'candidate' and step.read:
        return 'restarted'
    if case.name == 'rate' and not step.hit:
        return 'rate_limited'
    return step.failure


def verify_steps(case, logs):
    phases = case.phases()
    check([p['phase'] for p in logs['phases']] == list(phases), 'missing live phase')
    for row in logs['phases']:
        check(row['expected'] == phases[row['phase']], 'unexpected model plan')
    check(len(logs['clock']) == len(logs['core']) == len(case.steps), 'missing live step')
    reads = sends = 0
    for i, (step, tick, record) in enumerate(zip(case.steps, logs['clock'], logs['core']), 1):
        now = START + step.offset
        expected = dict(tick=i, now=now, phase='hit' if step.hit else 'wait', **step.inputs())
        check(same_record({k: tick[k] for k in expected}, expected), 'wrong live input')
        view = record['view']
        check((view['phase'], view['delivery']) == (step.phase, step.delivery),
              f"{case.name}/{i}: unexpected outcome {view['phase']}/{view['delivery']}")
        check(view['reason'] == expected_reason(case, step), 'wrong live reason')
        reads += int(step.read or step.failure == 'restarted')
        sends += int(step.delivery != 'unused')
        details = view['details']
        if case.name in ('source', 'destination') and i == 2:
            check(details is None and view['reason'] == 'forbidden' and view['available_actions'] == ['revoke'],
                  'retired registration disclosed details')
            continue
        terms = details['terms']
        check((terms['reads_remaining'], terms['notifications_remaining']) == (case.limit - reads, 1 - sends),
              'wrong live budget')
        check([a['kind'] for a in details['attempts']] == ['read'] * reads + ['send'] * sends,
              'wrong live attempts')
        if step.delivery != 'unused':
            reason = 'unknown_outcome' if step.delivery == 'unknown' else None
            check(details['attempts'][-1]['reason'] == reason, 'wrong send result')
        if step.read or step.failure:
            check(details['attempts'][reads - 1]['reason'] == step.failure, 'wrong read result')
    return reads, sends


async def denials(rt, draft):
    async def preview(peer, op, grant):
        return await rt.manage('preview_create', 'preview', peer=peer, operation_id=op, draft=grant)

    for params in [dict(action='list', version=2), dict(action='send', version=1),
                   dict(action='list', version=1, owner='u-owner')]:
        error = await rt.peer(PROBE, params, expected_error=-32602)
        append(rt.store, 'events', event='invalid', params=params, code=error['code'])
    expired = await preview(rt.peer, 'expired', draft)
    check(expired['expires_at'] == START, 'unexpected TTL')
    clock = rt.store / 'clock.next'
    clock.write_text(str(START))
    clock.replace(rt.store / 'clock')
    async with rt.connection() as other:
        gone = await preview(other, 'gone', draft)
    original = await preview(rt.peer, 'same', draft)
    for op, params, reason in [
        ('expired', dict(handle=expired['handle']), 'invalid_confirmation'),
        ('gone', dict(handle=gone['handle']), 'invalid_confirmation'),
        ('same', dict(draft=dict(draft, pr=413)), 'conflict'),
        ('account', dict(draft=dict(draft, account='B')), 'forbidden'),
        ('domain', dict(draft=dict(draft, source='calendar')), 'forbidden'),
        ('budget', dict(draft=dict(draft, read_limit=0)), 'budget_exhausted'),
        ('wrong', dict(handle=original['handle']), 'invalid_confirmation'),
    ]:
        action = 'preview_create' if 'draft' in params else 'confirm_create'
        result = await rt.manage(action, 'error', operation_id=op, **params)
        check(result['reason'] == reason, (op, result))
        append(rt.store, 'events', event='denied', operation=op, reason=reason)
    check(not (await rt.manage('list', 'list'))['views'], 'denied operation created a grant')


async def create(case, runtime, store):
    await runtime.manage('list', 'list')
    session = (await runtime.peer('session.create', dict(independent_chat=True, idempotency_key='qa')))['session_key']
    runtime.session = session
    draft = dict(ARGS, session=session, source='checks', account='A', step='unit-test', destination='inbox',
                 deadline=START + case.duration, read_limit=case.limit)
    if case.name in ('ipc', 'web'):
        await denials(runtime, draft)
    params = dict(operation_id='create', draft=draft)
    preview = await runtime.manage('preview_create', 'preview', **params)
    confirm = dict(operation_id='create', handle=preview['handle'])
    async with runtime.connection() as other:
        error = await runtime.manage('confirm_create', 'error', peer=other, **confirm)
        check(error['reason'] == 'invalid_confirmation', 'unexpected cross-connection reply')
        append(store, 'events', event='cross', reason=error['reason'])
    (store / 'BeforeRead.hold').touch()
    created = await runtime.manage('confirm_create', 'detail', **confirm)
    runtime.id = created['view']['delegation_id']
    if case.name in ('ipc', 'web'):
        await runtime.reject_impostors()
        retry = await runtime.manage('confirm_create', 'detail', **confirm)
        check(retry['view']['delegation_id'] == runtime.id, 'replay created a new grant')
        append(store, 'events', event='idempotent', delegation_id=runtime.id)
    return created['view']


async def advance(ledger):
    # Callers await the RPC, auxiliary traffic and process boundary before sealing.
    ready = asyncio.Event()
    ready.set()
    await ledger.advance(ready, ready)


async def status(rt):
    return (await rt.manage('get', 'detail', delegation_id=rt.id))['view']


async def barrier(rt, name):
    path = rt.store / (name + '.reached')
    async with asyncio.timeout(10):
        while not path.exists() or not path.read_text():
            await asyncio.sleep(.01)
    check(path.read_text() == rt.id, 'wrong barrier owner')
    append(rt.store, 'events', event=name, delegation_id=rt.id)


async def settle(rt, step, count):
    async with asyncio.timeout(12):
        while True:
            view = await status(rt)
            if view['details'] is None and view['phase'] == step.phase:
                return view
            attempts = (view['details'] or {}).get('attempts', [])
            if (view['phase'] == step.phase and len(attempts) >= count
                    and all(a['settled_at'] is not None for a in attempts)):
                return view
            await asyncio.sleep(.22)
            if view['phase'] in ('completed', 'revoked', 'expired') and view['phase'] != step.phase:
                raise AssertionError((step.phase, view))


CRASH_CASES = {*CRASHES, 'read-inflight', 'sent'}
CHANGES = {'source', 'destination', 'permission', 'rollback', 'handoff'}


def database(store):
    path = store / 'data/tasks.db'
    with closing(sqlite3.connect(path.as_uri() + '?mode=ro', uri=True)) as conn:
        rows = conn.execute('SELECT id,progress FROM pr_delegations').fetchall()
        attempts = conn.execute('SELECT id,delegation,sending,pending FROM pr_delegation_attempts ORDER BY sequence')
        return dict(tasks={key: json.loads(value) for key, value in rows}, attempts=list(attempts),
                    bytes=sum(f.stat().st_size for f in path.parent.glob('tasks.db*')))


async def intervene(rt, name, boundary):
    if boundary:
        await barrier(rt, boundary)
    else:
        await eventually(lambda: rt.effects()[0] == 1, 'missing in-flight read')
    before = await status(rt)
    append(rt.store, 'events', event='inflight', view=before)
    if name in CRASH_CASES:
        await rt.stop(crash=True)
    else:
        action = 'pause' if name == 'pause' else 'revoke'
        result = await rt.manage(action, 'detail', operation_id=action, delegation_id=rt.id, control_version=1)
        append(rt.store, 'events', event=action, view=result['view'])
    if boundary:
        (rt.store / (boundary + '.hold')).unlink()
    if name in CRASH_CASES:
        await rt.start()


async def change(rt, name):
    if name == 'handoff':
        for revision, agent in enumerate(('other', 'main')):
            result = await rt.peer('chat.switch_agent', dict(session_key=rt.session, agent_id=agent,
                                   expected_revision=revision, request_id=str(uuid4())))
            append(rt.store, 'events', event='handoff', binding=result)
        await rt.stop()
        return
    await rt.stop()
    path = rt.store / 'delegation.json'
    manifest = json.loads(path.read_text())
    source, = manifest['sources']
    if name in ('source', 'destination'):
        source[name + '_instance'] = str(uuid4())
        if name == 'source':
            mcp = rt.store / 'mcp_config.json'
            config = json.loads(mcp.read_text())
            source['definition_instance'] = config['definition_instances']['checks'] = str(uuid4())
            mcp.write_text(json.dumps(config))
    elif name == 'rollback':
        manifest['rollback'] = True
    elif name == 'permission':
        config = rt.store / 'config.toml'
        config.write_text(config.read_text().replace('checks__pr_checks = "allow"', 'checks__pr_checks = "deny"'))
    path.write_text(json.dumps(manifest))
    append(rt.store, 'events', event=name, manifest=manifest)


async def resume(rt):
    params = dict(operation_id='resume', delegation_id=rt.id, control_version=2)
    preview = await rt.manage('preview_resume', 'preview', **params)
    resumed = await rt.manage('confirm_resume', 'detail', **params, handle=preview['handle'])
    append(rt.store, 'events', event='resume', view=resumed['view'])


async def coexist(rt):
    await rt.peer('chat.send', dict(session_key=rt.session, message=f'/loop 30m QA unrelated task {MESSAGE}'))
    async with asyncio.timeout(6):
        while not (row := (await rt.peer('loop.wakeup.manage', dict(action='status', session=rt.session)))['row']):
            await asyncio.sleep(.25)
    append(rt.store, 'events', event='loop', key=row['key'], count=row['iterations_used'])
    second = dict(PENDING, account='B')
    append(rt.store / 'second', 'clock', tick=1, snapshot=second, service='reply')
    manual = await rt.manual('other__pr_checks')
    check(manual == second, 'wrong parallel account')
    append(rt.store, 'events', event='other', result=manual)


async def exercise(case, rt, store, initial):
    name = case.name
    await barrier(rt, 'BeforeRead')
    append(store, 'events', event='create', view=initial, size=database(store)['bytes'])
    if name == 'dual':
        await rt.contend()
    if name == 'coexist':
        await coexist(rt)
        await eventually(lambda: rt.ledger.roles['planner'] == 1, 'missing loop planner')
    await advance(rt.ledger)
    count = 0
    for i, step in enumerate(case.steps):
        if name == 'query' and step.offset:
            await asyncio.sleep(60)
        if step.hit and rt.ledger.phase == 'wait':
            await advance(rt.ledger)
        if step.restart:
            await rt.stop()
        if i and name in CHANGES:
            await change(rt, name)
        boundary = CRASHES.get(name)
        if name in ('revoke-candidate', 'pause') and i == 1:
            boundary = 'BeforeSend'
        releasing = (store / 'BeforeRead.hold').exists() and (step.read or step.failure or step.offset)
        if boundary and releasing:
            (store / (boundary + '.hold')).touch()
        rt.ledger.tick(START + step.offset, **step.inputs())
        if rt.stack is None:
            await rt.start()
        if releasing:
            (store / 'BeforeRead.hold').unlink()
            if boundary or name in ('read-inflight', 'revoke-read'):
                await intervene(rt, name, boundary)
        if name == 'pause' and i == 3:
            await resume(rt)
        count += int(step.read or step.failure == 'restarted') + int(step.delivery != 'unused')
        manual = []
        if step.manual:
            if name == 'query':
                await eventually(lambda: rt.effects()[0] == 2, 'background read not dispatched')
            append(store, 'events', event='manual', tick=i + 1, view=await status(rt))
            manual.append(await rt.manual())
        view = await settle(rt, step, count)
        if name in CRASH_CASES and releasing:
            if name == 'sent':
                append(store, 'events', event='inflight', view=view)
                await rt.stop(crash=True)
                await rt.start()
                view = await status(rt)
            append(store, 'events', event='recovered', view=view)
            await rt.stop()
            await rt.start()
            view = await status(rt)
            append(store, 'events', event='recovered', view=view)
        rt.ledger.record(view, manual=manual)
    if name == 'query':
        await advance(rt.ledger)
        await rt.query()
    if name == 'coexist':
        row = (await rt.peer('loop.wakeup.manage', dict(action='status', session=rt.session)))['row']
        append(store, 'events', event='loop', key=row['key'], count=row['iterations_used'])
        await rt.peer('loop.wakeup.manage', dict(action='stop', session=rt.session))
    if name == 'rollback':
        disabled = await rt.manage('preview_create', 'error', operation_id='disabled',
                                   draft=initial['details']['terms']['draft'])
        blocked = await rt.manage('preview_resume', 'error', operation_id='disabled-resume', delegation_id=rt.id,
                                  control_version=view['control_version'])
        append(store, 'events', event='disabled', create=disabled['reason'], resume=blocked['reason'])
        await rt.stop()
        path = store / 'delegation.json'
        manifest = json.loads(path.read_text())
        manifest['rollback'] = False
        path.write_text(json.dumps(manifest))
        await rt.start()
        append(store, 'events', event='reenabled', view=await status(rt))
    await rt.stop()
    append(store, 'events', event='database', **database(store))


async def run_scenario(case, runtime, root: Path) -> dict:
    async with runtime.setup(case, root) as store:
        if case.name in CLOSED:
            result = await runtime.owner.call(PROBE, dict(version=1, action='list'))
            check(result.get('error', {}).get('code') == -32601, result)
            ipc = await runtime.peer(PROBE, dict(version=1, action='list'), expected_error=-32601)
            append(store, 'events', event='closed', code=result['error']['code'], ipc=ipc['code'])
            await advance(runtime.ledger)
        else:
            initial = await create(case, runtime, store)
            await exercise(case, runtime, store, initial)
    await advance(runtime.ledger)
    files = ['seal.json', 'events.jsonl']
    if case.name == 'coexist':
        files += ['second/service.jsonl', 'second/clock.jsonl']
    record = dict(case=case.name, instance=runtime.instance, files={f: digest(store / f) for f in files})
    (store / 'live.json').write_text(json.dumps(record))
    return verify_case(case, store)


def matching(events, name):
    return [row for row in events if row['event'] == name]


def one(events, name):
    rows = matching(events, name)
    check(len(rows) == 1, f'expected one {name} event')
    return rows[0]


def verify_recovery(name, events, final, logs):
    expected = {'read-claimed': 'reading', 'read-inflight': 'reading', 'candidate': 'candidate',
                'send-claimed': 'sending', 'receipt-lost': 'sending', 'sent': 'completed',
                'pause': 'candidate', 'revoke-candidate': 'candidate', 'revoke-read': 'reading'}
    before = one(events, 'inflight')
    view = before['view']
    check(view['phase'] == expected[name] and view['delegation_id'] == final['delegation_id'], 'wrong interruption')
    pending = view['details']['attempts'][-1]
    at = len(view['details']['attempts']) - 1
    check(final['details']['attempts'][at]['attempt_id'] == pending['attempt_id'], 'replaced in-flight attempt')
    if name in ('read-inflight', 'revoke-read'):
        call, = [row for row in logs['service'] if row['method'] == 'tools/call']
        check(call['ns'] < before['ns'] and pending['settled_at'] is None, 'not an in-flight read')
    if name in CRASH_CASES:
        kill = one(events, 'kill')
        recovered = matching(events, 'recovered')
        boots = matching(events, 'boot')
        check(len(boots) == 3 and len(recovered) == 2 and
              before['ns'] < kill['ns'] < boots[1]['ns'] < recovered[0]['ns'] < boots[2]['ns'] < recovered[1]['ns']
              and all(same_record(r['view'], final) for r in recovered), 'missing or divergent recovery')
        if name in CRASHES:
            check(one(events, CRASHES[name])['ns'] < before['ns'], 'wrong crash boundary')
        if name == 'receipt-lost':
            check(logs['sink'][-1]['ns'] < before['ns'], 'no receipt before crash')
        if name.startswith('read-') or name == 'candidate':
            check(final['reason'] == 'restarted', 'invalid crash disposition')
    else:
        action = 'pause' if name == 'pause' else 'revoke'
        stop = one(events, action)
        stopped = stop['view']
        check(before['ns'] < stop['ns'] and stopped['control_version'] == view['control_version'] + 1
              and stopped['phase'] == ('paused' if action == 'pause' else 'revoked'), 'invalid stop')
        check(stopped['details']['attempts'][-1]['attempt_id'] == pending['attempt_id'], 'wrong stopped attempt')
        if name == 'pause':
            check(stop['ns'] < one(events, 'manual')['ns'] < one(events, 'resume')['ns']
                  and final['details']['observation']['head'] == 'h3', 'pause did not discard old candidate')
        if name == 'revoke-read':
            check(stopped['details']['attempts'][-1]['settled_at'] is None and not final['details']['observation'],
                  'read did not straddle revoke')
            return pending['attempt_id']


def verify_controls(case, logs, events, initial, final):
    name = case.name
    key = initial['delegation_id']
    terms = initial['details']['terms']
    session = terms['draft']['session']
    draft = dict(ARGS, session=session, source='checks', account='A', step='unit-test', destination='inbox',
                 deadline=START + case.duration, read_limit=case.limit)
    check(session and terms['draft'] == draft and terms['owner'] == terms['recipient'] == 'u-owner'
          and terms['scope'] == 'personal:u-owner' and initial['details']['confirmed_at'] == START
          and terms['reads_remaining'] == case.limit and terms['notifications_remaining'] == 1, 'wrong grant')
    check(terms['source_instance'] == one(events, 'setup')['source']['source_instance'], 'wrong source')
    check(one(events, 'cross')['reason'] == 'invalid_confirmation'
          and one(events, 'BeforeRead')['delegation_id'] == key,
          'wrong connection or barrier')
    for event in events:
        check(event.get('delegation_id', key) == key and event.get('view', initial)['delegation_id'] == key,
              'event for another delegation')
    for record in logs['core']:
        view = record['view']
        check(view['delegation_id'] == key, 'wrong live delegation')
        if view['details']:
            t = view['details']['terms']
            check(t['draft'] == draft and t['source_instance'] == terms['source_instance'] and
                  t['owner'] == t['recipient'] == terms['owner'], 'wrong live authority')
    if name in ('ipc', 'web'):
        check(one(events, 'local')['reason'] == 'forbidden', 'implicit local access')
        if name == 'web':
            check(one(events, 'member')['reason'] == 'forbidden', 'other member access')
        check(one(events, 'idempotent')['delegation_id'] == key, 'missing replay')
        check([e['operation'] for e in matching(events, 'denied')] ==
              ['expired', 'gone', 'same', 'account', 'domain', 'budget', 'wrong'], 'missing rejection')
        check([e['reason'] for e in matching(events, 'denied')] == ['invalid_confirmation'] * 2 +
              ['conflict', 'forbidden', 'forbidden', 'budget_exhausted', 'invalid_confirmation'], 'wrong denial')
        invalid = matching(events, 'invalid')
        check([e['code'] for e in invalid] == [-32602] * 3 and [e['params'] for e in invalid] == [
            dict(action='list', version=2), dict(action='send', version=1), dict(action='list', version=1, owner='u-owner')],
              'missing invalid request')
    if name == 'query':
        wait = logs['phases'][1]
        check(wait['ready'] - logs['core'][0]['ns'] >= 60_000_000_000
              and len(matching(events, 'boot')) == 1, 'missing uninterrupted wait')
        query = one(events, 'query')
        check(one(events, 'manual')['view']['phase'] == 'reading' and one(events, 'status')['ns'] < query['ns']
              and query['session'] == session and query['run_id'] == query['terminal_id']
              and query['terminal'] == 'stream.run_complete', 'missing manual overlap or query terminal')
    if name == 'rate':
        check(all(r['view']['details']['next_read'] == START + 150_000 for r in logs['core'][:2]), 'ignored retry_at')
    if name == 'offline':
        check(logs['core'][0]['view']['details']['next_read'] == START + 120_000, 'missing backoff')
    if name == 'handoff':
        check([e['binding'] for e in matching(events, 'handoff')] == [dict(agent_id='other', revision=1),
              dict(agent_id='main', revision=2)], 'missing ABA handoff')
    if name in CHANGES:
        check(final['reason'] == ('paused' if name == 'rollback' else 'forbidden'), 'wrong suspension reason')
        if name in ('source', 'destination'):
            changed = one(events, name)['manifest']['sources'][0]
            previous = terms['source_instance'] if name == 'source' else one(events, 'setup')['instance']
            check(changed[name + '_instance'] != previous, 'registration not replaced')
        if name == 'rollback':
            disabled = one(events, 'disabled')
            check(disabled['create'] == disabled['resume'] == 'unavailable', 'rollback did not block admission')
            check(one(events, 'reenabled')['view']['phase'] == 'paused' and 'resume' not in final['available_actions'],
                  'rollback revived delegation')
    if name == 'dual':
        check(one(events, 'contender')['holder'] == matching(events, 'boot')[0]['pid'], 'wrong contender')
    if name == 'coexist':
        loops = matching(events, 'loop')
        check(len(loops) == 2 and loops[0]['key'] == loops[1]['key'] and loops[0]['key']['session_id'] == session
              and all(not loop['count'] for loop in loops), 'lost original loop')
    if name in CRASH_CASES or name in ('pause', 'revoke-read', 'revoke-candidate'):
        return verify_recovery(name, events, final, logs)


def verify_case(case, store):
    record = json.loads((store / 'live.json').read_text())
    logs, instance = load_logs(store)
    events = lines(store, 'events')
    setup = one(events, 'setup')
    check(record['case'] == case.name and record['instance'] == instance == setup['instance']
          == setup['source']['destination_instance'], 'wrong evidence owner')
    check(setup['gateway'] == ('default' if case.name == 'default' else 'qa')
          and setup['manifest'] == (case.name != 'no-manifest')
          and setup['channel'] == ('web_v1' if case.web else 'ipc'), 'wrong deployment')
    files = ['seal.json', 'events.jsonl']
    if case.name == 'coexist':
        files += ['second/service.jsonl', 'second/clock.jsonl']
    check(record['files'] == {f: digest(store / f) for f in files}, 'changed live evidence')
    reads, sends = verify_steps(case, logs)
    summary = verify_model(logs['phases'], logs['model'])
    check(not summary['roles']['retry'], 'unexpected retry')
    check(one(events, 'reaped')['instance'] == instance and all(a['ns'] < b['ns'] for a, b in zip(events, events[1:])),
          'invalid process chronology')
    boots = [row['boot'] for row in matching(events, 'boot')]
    expected = 1 + sum(step.restart for step in case.steps) + int(case.name in CHANGES)
    expected += 2 if case.name in CRASH_CASES else int(case.name == 'rollback')
    check(len(boots) == expected and [row['boot'] for row in events if row['event'] in ('kill', 'stop')] == boots,
          'missing or unclosed Gateway')
    summary.update(case=case.name, evidence=str(store), startup_failures=len(matching(events, 'startup-unavailable')),
                   elapsed_ms=(logs['phases'][-1]['ns'] - logs['phases'][0]['start']) / 1e6)
    if case.name in CLOSED:
        closed = one(events, 'closed')
        check(closed['code'] == closed['ipc'] == -32601 and not logs['sink']
              and all(row['method'] in PROTOCOL for row in logs['service']), 'feature not closed')
        return summary
    created = one(events, 'create')
    initial = created['view']
    final = logs['core'][-1]['view']
    revoked = verify_controls(case, logs, events, initial, final)
    summary.update(verify_effects(logs, instance, expired_before_read=case.name.startswith('deadline-'),
                                  revoked_read=revoked, retired_at=2 if case.name in ('source', 'destination') else None))
    check((reads, sends) == (summary['reads'], summary['sends']), 'wrong effects')
    db = one(events, 'database')
    key = initial['delegation_id']
    last = next(r['view']['details'] for r in reversed(logs['core']) if r['view']['details'])
    attempts = [[a['attempt_id'], key, int(a['kind'] == 'send'), 0] for a in last['attempts']]
    check(list(db['tasks']) == [key] and db['tasks'][key]['observation'] == last['observation']
          and db['tasks'][key]['reads_used'] == reads and db['attempts'] == attempts, 'wrong durable attempts')
    summary.update(growth=db['bytes'] - created['size'], phase=final['phase'], delivery=final['delivery'],
                   timings_ms=[(r['ns'] - t['ns']) / 1e6 for r, t in zip(logs['core'], logs['clock'])],
                   fixed_ms=[t['now'] - START for t in logs['clock']],
                   direct=[row for r in logs['core'] for row in r['manual']])
    if case.name == 'coexist':
        other = lines(store / 'second', 'service')
        calls = [r for r in other if r['method'] not in PROTOCOL]
        check(len(calls) == 1 and calls[0]['method'] == 'tools/call' and calls[0]['params']['arguments'] == ARGS
              and json.loads(calls[0]['result']['content'][0]['text']) == one(events, 'other')['result']
              == dict(PENDING, account='B'), 'second account attribution')
        summary.update(other_business=1, other_protocol=len(other) - 1)
    return summary


def replay(root):
    cases = list(matrix())
    stores = {case.name: root / case.name / 'home/.aleph' for case in cases}
    check(len(stores) == len(cases) and all((store / 'live.json').is_file() for store in stores.values()),
          'missing or duplicate live case')
    results = [verify_case(case, stores[case.name]) for case in cases]
    instances = {json.loads((store / 'live.json').read_text())['instance'] for store in stores.values()}
    check(len(instances) == len(cases), 'reused live instance')
    return results
