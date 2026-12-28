#!/usr/bin/env python3
"""Exercise the packaged Web or Linux Panel against the isolated PR delegation matrix."""

import argparse
import asyncio
from contextlib import asynccontextmanager
import json
import os
from pathlib import Path
import shutil
import socket
import sys
from uuid import uuid4

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'mcp_provider'))
from delegation import Runtime, drive, save, web as web_peer
from delegation_evidence import load_logs, verify_effects, verify_model
from delegation_scenarios import START, PENDING, FAILED, Case, Step, advance, barrier, lines, settle, status


@asynccontextmanager
async def browser(rt, size):
    script = HERE / 'pr_delegations_web.cjs'
    child = await asyncio.create_subprocess_exec('node', str(script), f'https://{drive.HOST}:{rt.port}',
                                                 str(rt.root), size, rt.case.name, stdin=asyncio.subprocess.PIPE,
                                                 stdout=asyncio.subprocess.PIPE)

    async def command(action, *args):
        child.stdin.write((json.dumps([action, *args]) + '\n').encode())
        await child.stdin.drain()
        line = await asyncio.wait_for(child.stdout.readline(), 80)
        assert line, f'browser terminated during {action}'
        reply = json.loads(line)
        assert 'error' not in reply, (action, reply)
        return reply.get('result')

    try:
        ticket = await rt.owner.result('gateway.ticket.create', {'user_id': 'u-owner'})
        await command('pair', ticket['ticket'])
        yield command
    finally:
        child.stdin.close()
        try:
            await asyncio.wait_for(child.wait(), 12)
        finally:
            if child.returncode is None:
                child.kill()
                await child.wait()
    assert child.returncode == 0


@asynccontextmanager
async def member_observer(rt):
    if not rt.case.web or rt.case.name != 'main':
        yield
        return
    user = (await rt.owner.result('users.create', dict(display_name='QA member', role='member')))['user']['user_id']
    topics = []
    async with web_peer(rt.owner, rt.port, rt.context, user, notifications=topics) as member:
        assert not (await rt.manage('list', 'list', peer=member))['views']
        yield
        # Send a member-owned update after the owner's activity, then drain this same socket.
        offset = len(topics)
        await member('session.create', dict(independent_chat=True, idempotency_key='member-observer'))
        async with asyncio.timeout(10):
            while True:
                assert not (await rt.manage('list', 'list', peer=member))['views']
                if 'stream.session_updated' in topics[offset:]:
                    break
                await asyncio.sleep(.1)
        denial = await rt.manage('get', 'error', peer=member, delegation_id=rt.id)
        rt.event('member', reason=denial['reason'], changes=topics.count('pr.delegation.changed'),
                 session_updates=topics.count('stream.session_updated'))
        assert denial['reason'] == 'forbidden' and 'pr.delegation.changed' not in topics


async def overlap(rt, do, draft):
    # Keep the browser preview open while a different grant completes its read.
    hold = rt.store / 'BeforeRead.hold'
    hold.touch()
    await do('mark')
    preview = await rt.manage('preview_create', 'preview', operation_id='other', draft=dict(draft, step='lint'))
    receipt = await rt.manage('confirm_create', 'detail', operation_id='other', handle=preview['handle'])
    rt.id = receipt['view']['delegation_id']
    await barrier(rt, 'BeforeRead')
    await advance(rt.ledger)
    rt.ledger.tick(START, PENDING)
    hold.unlink()
    rt.ledger.record(await settle(rt, Step(0, PENDING), 1))
    async with asyncio.timeout(12):
        while not await do('observed'):
            await asyncio.sleep(.1)
    await do('shot', 'overlap')
    (rt.store / 'BeforeRead.reached').unlink()
    hold.touch()
    await do('press', 'Confirm creation')
    await do('wait', 'Pause delegation')
    rows = (await rt.manage('list', 'list'))['views']
    assert len(rows) == 2
    new, = [row for row in rows if row['delegation_id'] != rt.id]
    rt.id = new['delegation_id']
    await barrier(rt, 'BeforeRead')
    confirmed = await status(rt)
    assert confirmed['details']['terms']['draft'] == draft and not confirmed['details']['attempts']
    rt.event('confirmed', view=confirmed)
    for row in rows:
        await rt.manage('revoke', 'detail', delegation_id=row['delegation_id'],
                        control_version=row['control_version'], operation_id=str(uuid4()))
    hold.unlink()
    async with asyncio.timeout(12):
        while not await do('retired'):
            await asyncio.sleep(.1)
    await do('wait', 'Revoked · Notification unused')
    await do('shot', 'retired')


def check_read_plan(view, next_read=None):
    details = view['details']
    plan = details['next_read'], details['terms']['last_planned_read']
    assert plan == (next_read, START + 900_000 if next_read is not None else None), (view['phase'], plan)
    if view['phase'] in ('paused', 'revoked'):
        end = START if view['phase'] == 'revoked' else None
        assert details['gap'] == dict(start=START, end=end, reason='paused'), details['gap']
    elif view['phase'] == 'completed':
        assert details['gap'] is None


async def exercise(rt, ui, scenario):
    async def do(action, *args):
        print(action, *args, flush=True)
        return await ui(action, *args)

    async def expect(phase):
        async with asyncio.timeout(12):
            while True:
                view = await status(rt)
                if view['phase'] == phase:
                    break
                await asyncio.sleep(.1)
        rt.event(phase, view=view)
        assert view['details']['terms']['draft'] == draft
        return view

    async def displayed_plan(*, tracking=False):
        await do('wait', 'Next read · ' + ('1970-01-01 00:21:40.000 UTC' if tracking else '—'))
        await do('wait', 'Last planned read · ' + ('1970-01-01 00:31:40.000 UTC' if tracking else '—'))

    await do('wait', '会话唤醒页签' if scenario == 'chinese' else 'Session wakeups tab')
    async with asyncio.timeout(12):
        while (capability := await do('capability')) is None:
            await asyncio.sleep(.1)
    assert capability is (scenario not in ('default', 'no-manifest'))
    await do('shot', 'tasks')
    if scenario in ('default', 'no-manifest'):
        await do('absent', 'PR delegations tab')
        return
    if scenario == 'chinese':
        await do('press', 'PR 委托页签')
        await do('wait', '暂无 PR 委托。')
        await do('press', '新建 PR 委托')
        await do('session')
        await do('press', '预置 checks · A · inbox')
        for label, text in [('仓库', 'example/app'), ('PR 编号', '412'), ('失败步骤', 'unit-test'),
                            ('截止时间 (UTC)', '1970-01-01 00:18:40'), ('读取上限', '2')]:
            await do('fill', label, text)
        await do('press', '预览委托')
        await do('wait', '确认创建')
        await do('wait', '预览到期 · 1970-01-01 00:18:40.000 UTC')
        await do('shot', 'chinese')
        rt.ledger.tick(START + 120_000, PENDING, read=False)
        await do('press', '确认创建')
        await do('wait', '确认已失效，请重新预览。')
        await do('shot', 'expired')
        assert not (await rt.manage('list', 'list'))['views']
        return
    await do('press', 'PR delegations tab')
    await do('wait', 'No PR delegations.')
    await do('press', 'New PR delegation')
    await do('session')
    await do('press', 'Preset checks · A · inbox')
    draft = dict(session=rt.session, source='checks', account='A', destination='inbox', repository='example/app',
                 pr=412, step='unit-test', deadline=START + 1_200_000, read_limit=4)
    for label, text in [('Repository', 'example/app'), ('PR number', '412'), ('Failed step', 'unit-test'),
                        ('Deadline (UTC)', '1970-01-01 00:36:40'), ('Read limit', '4')]:
        await do('fill', label, text)
    await do('shot', 'draft')
    await do('press', 'Preview delegation')
    await do('wait', 'Confirm creation')
    await do('shot', 'preview')
    await do('press', 'Cancel preview')
    await do('press', 'Preview delegation')
    await do('wait', 'Confirm creation')
    assert not (await rt.manage('list', 'list'))['views']
    assert rt.service_calls() == 0 and not lines(rt.store, 'sink')
    rt.event('before-confirm', calls=0, sends=0)
    if scenario == 'overlap':
        await overlap(rt, do, draft)
        return
    if scenario == 'expired':
        rt.ledger.tick(START + 300_000, PENDING, read=False)
        await do('press', 'Confirm creation')
        await do('wait', 'Confirmation invalid. Preview again.')
        await do('shot', 'expired')
        assert not (await rt.manage('list', 'list'))['views']
        return
    if scenario in ('lost', 'member'):
        await do('lose')
    hold = rt.store / 'BeforeRead.hold'
    hold.touch()
    await do('press', 'Confirm creation')
    async with asyncio.timeout(10):
        while not (rows := (await rt.manage('list', 'list'))['views']):
            await asyncio.sleep(.1)
    row, = rows
    rt.id = row['delegation_id']
    await barrier(rt, 'BeforeRead')
    check_read_plan(await expect('waiting'), START)
    await advance(rt.ledger)
    if scenario not in ('lost', 'member'):
        await do('wait', 'Pause delegation')
        await do('mark')
    hit = scenario == 'unknown'
    if hit:
        rt.ledger.tick(START, PENDING, read=False)
        rt.ledger.record(await status(rt))
        await advance(rt.ledger)
    step = Step(0, FAILED, 'completed', delivery='unknown', receive=True, sink='disconnect') if hit else Step(0, PENDING)
    # Release the read before waiting out the independent 30s IPC call timeout.
    rt.ledger.tick(START, **step.inputs())
    hold.unlink()
    view = await settle(rt, step, 2 if hit else 1)
    rt.ledger.record(view)
    if scenario in ('lost', 'member'):
        await do('disconnected')
        await do('shot', 'disconnected')
        if scenario == 'member':
            member = (await rt.owner.result('users.create', dict(display_name='QA member', role='member')))['user']
            ticket = await rt.owner.result('gateway.ticket.create', {'user_id': member['user_id']})
            await ui('changeUser', ticket['ticket'])
        await do('reconnect')
        if scenario == 'member':
            await do('wait', 'No PR delegations.')
            await do('shot', 'member')
            await expect('waiting')
            await rt.manage('revoke', 'detail', delegation_id=rt.id, control_version=row['control_version'], operation_id='cleanup')
            return
    await do('wait', 'head · h2 · Run · r2' if hit else 'head · h1 · Run · r1')
    if scenario != 'lost':
        await do('changed')
    check_read_plan(view, None if hit else START + 300_000)
    await displayed_plan(tracking=not hit)
    await do('shot', 'background')
    assert rt.service_calls() == 1
    assert view['details']['terms']['reads_remaining'] == 3 and view['delivery'] == step.delivery
    if hit:
        await do('wait', 'Completed · Delivery unknown · No automatic resend')
        assert not view['available_actions'] and len(lines(rt.store, 'sink')) == 1
        return
    await do('press', 'Pause delegation')
    await do('wait', 'Paused · Notification unused')
    paused = await expect('paused')
    check_read_plan(paused)
    await displayed_plan()
    await do('wait', 'Gap · 1970-01-01 00:16:40.000 UTC → ongoing · Paused')
    await do('shot', 'paused')
    if scenario == 'main':
        binding = await rt.peer('chat.switch_agent', dict(session_key=rt.session, agent_id='other',
                                expected_revision=0, request_id=str(uuid4())))
        rt.event('binding', binding=binding)
    await do('press', 'Preview resume')
    await do('wait', 'Confirm resume')
    await do('wait', 'Session · ' + rt.session)
    await do('wait', 'Previous agent · main · v0')
    await do('wait', 'New agent · other · v1' if scenario == 'main' else 'New agent · main · v0')
    await do('wait', 'Last planned read · 1970-01-01 00:31:40.000 UTC')
    await do('shot', 'resume')
    await do('press', 'Confirm resume')
    await do('wait', 'Tracking · Notification unused')
    resumed = await expect('waiting')
    assert resumed['control_version'] > paused['control_version']
    expected_agent = dict(agent_id='other', revision=1) if scenario == 'main' else dict(agent_id='main', revision=0)
    check_read_plan(resumed, START + 300_000)
    await displayed_plan(tracking=True)
    assert resumed['details']['terms'] == dict(view['details']['terms'], agent=expected_agent)
    assert resumed['details']['terms']['reads_remaining'] == 3
    await do('press', 'Revoke delegation')
    check_read_plan(await expect('revoked'))
    await do('wait', 'Revoked · Notification unused')
    await displayed_plan()
    await do('wait', 'Gap · 1970-01-01 00:16:40.000 UTC → 1970-01-01 00:16:40.000 UTC · Paused')
    await do('shot', 'revoked')
    if rt.case.web:
        await do('focus', rt.id)
    assert rt.service_calls() == 1 and not lines(rt.store, 'sink')


def verify_wire(root, scenario, web):
    wire = json.loads((root / 'wire.json').read_text())['wire']
    pending = set()
    hellos = []
    calls = []
    for row in wire:
        if 'id' in row:
            assert row['id'] not in pending, row
            pending.add(row['id'])
            if row.get('action'):
                calls.append(row)
        if 'reply' in row:
            pending.remove(row['reply'])
            if row['method'] == 'system.hello':
                assert row['subject']
                hellos.append(row['sameSubject'])
    assert not pending, pending
    assert hellos == {'lost': [True, True], 'member': [True, False]}.get(scenario, [True]), hellos
    capabilities = [r['capability'] for r in wire if r.get('method') == 'panel.capabilities.snapshot' and 'reply' in r]
    assert capabilities and all(value is (scenario not in ('default', 'no-manifest')) for value in capabilities)
    if scenario in ('default', 'no-manifest'):
        assert not calls
        return
    assert any(r.get('method') == 'sessions.list' and r.get('owned') is True for r in wire)
    operations = [r for r in calls if r['action'] not in ('list', 'get')]
    expected = ['preview_create'] * (1 if scenario == 'chinese' else 2) + ['confirm_create']
    if scenario == 'lost':
        expected += ['lookup'] * (1 if web else 2)
        assert any(r.get('disconnect') for r in wire)
    if scenario in ('main', 'lost'):
        expected += ['pause', 'preview_resume', 'confirm_resume', 'revoke']
    assert [r['action'] for r in operations] == expected, operations
    for i, row in enumerate(operations):
        if row['action'] in ('confirm_create', 'confirm_resume', 'lookup'):
            assert row['operation'] and row['operation'] == operations[i - 1]['operation']
    if scenario in ('expired', 'chinese'):
        assert any(r.get('reason') == 'invalid_confirmation' for r in wire)


async def run(rt, root, args, scenario):
    web = not args.shell
    active = scenario not in ('default', 'no-manifest')
    case = Case(scenario, (Step(0, PENDING, hit=scenario == 'unknown'),), web=web)
    async with rt.setup(case, root, panel=args.panel if web else None, language='zh' if scenario == 'chinese' else 'en') as store:
        capabilities = await rt.peer('panel.capabilities.snapshot', {})
        assert capabilities.get('pr_delegation_available', False) is active
        save(root / 'capabilities.json', capabilities)
        if active:
            assert 'presets' not in await rt.manage('list', 'list')
            presets = (await rt.manage('list', 'list', include_presets=True))['presets']
            assert presets == [dict(account='A', destination='inbox', source='checks')]
            rt.session = (await rt.peer('session.create', dict(independent_chat=True, idempotency_key='qa')))['session_key']
        if web:
            host = browser(rt, args.size)
        else:
            from pr_delegations_native_linux import native
            host = native(rt, args.shell)
        async with member_observer(rt), host as ui:
            await exercise(rt, ui, scenario)
        await rt.stop()
        if scenario in ('main', 'unknown'):
            rt.ledger.tick(START + 300_000, FAILED, read=False)
            await rt.start()
            restored = await status(rt)
            rt.ledger.record(restored)
            assert restored['phase'] == ('revoked' if scenario == 'main' else 'completed')
            assert restored['delivery'] == ('unused' if scenario == 'main' else 'unknown')
            assert restored['as_of'] == START + 300_000 and not restored['available_actions']
            check_read_plan(restored)
            await rt.stop()
        while rt.ledger.phases:
            await advance(rt.ledger)
    verify_wire(root, scenario, web)
    logs, instance = load_logs(store)
    summary = verify_model(logs['phases'], logs['model'])
    assert instance == rt.instance and summary['wire'] == 0
    if scenario in ('main', 'unknown', 'lost', 'member', 'overlap'):
        summary.update(verify_effects(logs, instance))
    else:
        assert not rt.service_calls() and not logs['sink']
    save(root / 'summary.json', dict(summary, calls=rt.service_calls(), sink=len(logs['sink'])))
    print('PASS', scenario, flush=True)


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--default-gateway', type=Path, help='Defaults to the sibling default/aleph-server')
    for name in ('gateway', 'provider', 'work-dir'):
        parser.add_argument('--' + name, type=Path, required=True)
    parser.add_argument('--panel', type=Path, default=HERE.parents[1] / 'interfaces/panel/out-web/Aleph Panel')
    parser.add_argument('--shell', type=Path)
    parser.add_argument('--size', default='1440x900')
    cases = ['main', 'unknown', 'default', 'no-manifest', 'expired', 'lost']
    web_only = ['member', 'chinese', 'overlap']
    parser.add_argument('--case', choices=cases + web_only, action='append')
    args = parser.parse_args()
    if not __debug__ or {name for _, name in socket.if_nameindex()} != {'lo'}:
        parser.error('requires enabled assertions and a loopback-only network namespace')
    if args.shell and set(args.case or []) & set(web_only):
        parser.error(f'Web-only cases: {web_only}')
    root = args.work_dir.resolve()
    root.mkdir(parents=True, exist_ok=False)
    gateway = drive.stage_gateway(args.gateway, root / 'qa')
    default = drive.stage_gateway(args.default_gateway or args.gateway.parent.parent / 'default/aleph-server',
                                  root / 'default')
    assert drive.digest(gateway) != drive.digest(default)
    provider = drive.stage_provider(args.provider, gateway.parent / 'aleph-providers/mcp')
    (provider.parents[1] / 'default-revision').write_text(provider.parent.name + '\n')
    shutil.copytree(provider.parents[1], default.parent / 'aleph-providers/mcp')
    for scenario in args.case or (cases if args.shell else cases + web_only):
        print('start', scenario, flush=True)
        await run(Runtime(gateway, default, provider), root / scenario, args, scenario)


if __name__ == '__main__':
    os.umask(0o077)
    asyncio.run(main())
