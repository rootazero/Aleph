#!/usr/bin/env python3
"""Exercise real chat execution and account receipts, or benchmark IPC list and history calls."""
import argparse
import asyncio
import json
from contextlib import asynccontextmanager
from pathlib import Path
from threading import Barrier, Event

import websockets
from auto_mode_gateway import desktop_profile, start_desktop
from gateway_network_access import SET, Rpc, edit
from ipc_profile import ipc_tmpdir
from gateway_network_live import wait_state


class Provider:
    """Hold both execution requests until the driver has inspected the live sessions."""

    def arm(self, label):
        self.label = label
        self.arrived = set()
        self.ready = Event()
        self.release = Event()
        self.barrier = Barrier(2, action=self.ready.set, timeout=12)

    def __call__(self, body):
        system = str(body.get('system'))
        if 'Usage mode:' not in system:
            return 'fixture title'
        messages = str(body['messages'])
        modes = [mode for mode in ('code', 'work') if f'{self.label}-{mode}-only' in messages]
        assert len(modes) == 1, messages
        mode, = modes
        assert f'Usage mode: {mode}' in system and mode not in self.arrived, mode
        self.arrived.add(mode)
        self.barrier.wait()
        assert self.release.wait(12), 'driver did not release the provider'
        return f'{self.label}-{mode}-answer'


def record_event(events, frame):
    if frame.get('method') == 'stream.session_receipt_changed':
        payload = frame['params']
        assert '_receipt_user' not in frame and set(payload) <= {'session_key', 'type'}, frame
        assert payload.get('type', 'session_receipt_changed') == 'session_receipt_changed'
        events.append(payload['session_key'])


class PanelConnection(websockets.ClientConnection):
    async def recv(self, *args, **kwargs):
        raw = await super().recv(*args, **kwargs)
        record_event(self.receipts, json.loads(raw))
        return raw


@asynccontextmanager
async def panel(port, name, **credential):
    async with websockets.connect(f'ws://127.0.0.1:{port}/ws', proxy=None,
                                  create_connection=PanelConnection) as ws:
        ws.receipts = []
        rpc = Rpc(ws)
        hello = await rpc.result('connect', {'client_type': 'panel', 'device_id': name,
                                             'device_name': name, **credential})
        assert hello['authorized'] and hello['user_id'], hello.keys()
        yield rpc, hello


def network(local, enable, label):
    before, after = ('disabled', 'ready') if enable else ('ready', 'disabled')
    item = wait_state(local, before)
    result = local(SET, {**edit(item, enable), 'idempotency_key': f'activity-{label}-{enable}'})
    assert result['outcome'] == 'applied', result
    wait_state(local, after)


def rows(reply):
    sessions = {row['key']: row for row in reply['sessions']}
    assert len(sessions) == len(reply['sessions'])
    return sessions


async def finished(call, sent):
    key, run = sent['session_key'], sent['run_id']
    async with asyncio.timeout(20):
        while True:
            history = await call('chat.history', {'session_key': key})
            if not history['active_run'] and any(
                m.get('run_id') == run and m['role'] == 'assistant' for m in history['messages']
            ):
                assert history['session_key'] == key
                return history
            await asyncio.sleep(.05)


def check_outcome(row, history, run, baseline):
    outcome = history.get('outcome')
    assert row.get('activity') == outcome, (row, outcome)
    if baseline:
        assert outcome is None
        return None
    assert outcome and outcome['kind'] == 'completed', outcome
    result = outcome['result']
    assert result['run_id'] == run and all(isinstance(result[k], str) and result[k]
                                           for k in ('seq', 'generation', 'run_id')), result
    return result


async def pair(provider, local, label, baseline, web=None, room=None):
    async def desktop(method, params):
        return await asyncio.to_thread(local, method, params)

    provider.arm(label)
    prompts = {mode: {'message': f'{label}-{mode}-only', 'mode': mode, 'stream': True}
               for mode in ('code', 'work')}
    if room:
        prompts['work'].update(room)
    try:
        if web:
            code, work = await asyncio.gather(desktop('chat.send', prompts['code']),
                                               web.result('chat.send', prompts['work']))
        else:
            # The same framed connection receives both run IDs before either model can answer.
            code = await desktop('chat.send', prompts['code'])
            work = await desktop('chat.send', prompts['work'])
        assert code['session_key'] != work['session_key'] and code['run_id'] != work['run_id']
        if room:
            assert work['session_key'] == room['session_key']
        assert await asyncio.to_thread(provider.ready.wait, 12), provider.arrived
        assert provider.arrived == {'code', 'work'}
        live = rows(await desktop('sessions.list', {}))
        for sent in (code, work):
            activity = live[sent['session_key']].get('activity')
            assert activity == (None if baseline else {'kind': 'running'}), activity
    finally:
        provider.release.set()
    report = {'entered_before_release': sorted(provider.arrived)}
    for mode, sent, other in [('code', code, 'work'), ('work', work, 'code')]:
        history = await finished(desktop, sent)
        messages = history['messages']
        assert history['session']['mode'] == mode and f'{other}-only' not in str(messages), messages
        assert any(m['role'] == 'user' and prompts[mode]['message'] in str(m) for m in messages)
        assert any(m.get('run_id') == sent['run_id'] and f'{label}-{mode}-answer' in str(m)
                   for m in messages), messages
        key = sent['session_key']
        row = rows(await desktop('sessions.list', {}))[key]
        result = check_outcome(row, history, sent['run_id'], baseline)
        report[mode] = {'session_key': key, 'run_id': sent['run_id'], 'result': result,
                        'message_count': len(messages)}
    return report


async def observe_web(client, turn, unread):
    key = turn['session_key']
    row = rows(await client.result('sessions.list'))[key]
    history = await client.result('chat.history', {'session_key': key})
    if unread:
        assert check_outcome(row, history, turn['run_id'], False) == turn['result']
    else:
        assert not row.get('activity') and not history.get('outcome'), (row, history.get('outcome'))


def cleared(local, turns):
    listing = rows(local('sessions.list', {}))
    for turn in turns:
        key = turn['session_key']
        assert not listing[key].get('activity'), listing[key]
        assert not local('chat.history', {'session_key': key}).get('outcome')


def ack(turn):
    return {'session_key': turn['session_key'], 'result': turn['result']}


async def receipts(local, web, other, turns, events, baseline):
    private, shared = turns['code'], turns['work']
    private_key, shared_key = private['session_key'], shared['session_key']
    assert private_key not in rows(await other.result('sessions.list'))
    assert 'error' in await other.call('chat.history', {'session_key': private_key})
    await observe_web(other, shared, not baseline)
    for turn in (private, shared):
        await observe_web(web, turn, not baseline)
    if baseline:
        missing = await web.call('sessions.acknowledge', {'session_key': shared_key,
                                  'result': {'generation': '0', 'run_id': shared['run_id'], 'seq': '0'}})
        assert missing['error']['code'] == -32601, missing
        return {'supported': False, 'error': missing['error']}

    assert 'error' in await other.call('sessions.acknowledge', ack(private))
    forged = await web.call('sessions.acknowledge', {**ack(shared), 'user_id': 'untrusted'})
    assert forged['error']['code'] == -32602, forged
    assert local('sessions.acknowledge', ack(shared)) == {'changed': True}
    assert local('sessions.acknowledge', ack(shared)) == {'changed': False}
    await observe_web(web, shared, False)
    await observe_web(web, private, True)
    assert await web.result('sessions.acknowledge', ack(private)) == {'changed': True}
    async with asyncio.timeout(5):
        while shared_key not in web.socket.receipts or private_key not in events:
            await web.result('health')
            local('sessions.list', {})
            await asyncio.sleep(.05)
    await observe_web(other, shared, True)
    assert other.socket.receipts == [], other.socket.receipts
    cleared(local, (private, shared))
    return {'supported': True, 'web_events': web.socket.receipts.copy(), 'ipc_events': events.copy(),
            'other_events': other.socket.receipts.copy(), 'other_account_still_unread': shared_key}


async def direct_command(local, web):
    sent = local('chat.send', {'message': '/rename Activity', 'stream': True})
    key = sent['session_key']
    async with asyncio.timeout(10):
        while True:
            history = await web.result('chat.history', {'session_key': key})
            outcome = history.get('outcome')
            if outcome and not history.get('active_run'):
                break
            await asyncio.sleep(.05)
    assert outcome['kind'] == 'completed' and not history.get('outcome_without_reply'), history
    result = outcome['result']
    assert any(row.get('run_id') == result['run_id'] and row['role'] == 'assistant'
               and 'Activity' in str(row['content']) for row in history['messages']), history
    turn = {'session_key': key, 'result': result}
    assert await web.result('sessions.acknowledge', ack(turn)) == {'changed': True}
    cleared(local, [turn])
    return turn


async def exercise(local, port, provider, events, baseline, report):
    report['same_ipc'] = await pair(provider, local, 'same', baseline)
    network(local, True, 'first')
    ticket = local('gateway.ticket.create', {})['ticket']
    async with panel(port, 'owner', bootstrap_ticket=ticket) as (web, owner):
        account = await web.result('users.create', {'display_name': 'Second reader', 'role': 'admin'})
        user_id = account['user']['user_id']
        assert owner['user_id'] != user_id
        project = (await web.result('projects.create', {'name': 'Activity QA'}))['project']['id']
        await web.result('projects.member.add', {'id': project, 'user_id': user_id})
        room = await web.result('projects.room_session', {'id': project, 'agent_id': 'main'})
        ticket = local('gateway.ticket.create', {'user_id': user_id})['ticket']
        async with panel(port, 'other', bootstrap_ticket=ticket) as (other, second):
            assert second['user_id'] == user_id
            pair_report = await pair(provider, local, 'cross', baseline, web,
                                     {'project_id': project, 'session_key': room['session_key']})
            report['ipc_web'] = pair_report
            report['receipts'] = await receipts(local, web, other, pair_report, events, baseline)
    async with panel(port, 'owner', device_token=owner['device_token']) as (web, connected):
        assert connected['user_id'] == owner['user_id']
        if not baseline:
            report['direct_command'] = await direct_command(local, web)
        for mode in ('code', 'work'):
            await observe_web(web, pair_report[mode], False)
        network(local, False, 'first')
        await asyncio.wait_for(web.socket.wait_closed(), timeout=5)
        assert web.socket.close_code == 1001, web.socket.close_code
        report['withdrawal_close_code'] = web.socket.close_code
    cleared(local, [pair_report[k] for k in ('code', 'work')])
    return user_id


async def after_restart(local, port, user_id, report, baseline):
    turns = report['ipc_web']
    cleared(local, [turns[k] for k in ('code', 'work')])
    listing = rows(local('sessions.list', {}))
    for mode in ('code', 'work'):
        turn = report['same_ipc'][mode]
        key = turn['session_key']
        history = local('chat.history', {'session_key': key})
        assert check_outcome(listing[key], history, turn['run_id'], baseline) == turn['result']
    network(local, True, 'restart')
    ticket = local('gateway.ticket.create', {'user_id': user_id})['ticket']
    async with panel(port, 'other-restart', bootstrap_ticket=ticket) as (other, hello):
        assert hello['user_id'] == user_id
        await observe_web(other, turns['work'], not baseline)
        if not baseline:
            assert await other.result('sessions.acknowledge', ack(turns['work'])) == {'changed': True}
            await observe_web(other, turns['work'], False)
    network(local, False, 'restart')
    report['restart_verified'] = True


def exercise_server(server, output, baseline):
    provider, events, report = Provider(), [], {'server': str(server), 'baseline': baseline}
    with desktop_profile(output, provider) as (home, port), ipc_tmpdir(home) as tmpdir:
        with start_desktop(server, home, output, lambda frame: record_event(events, frame), tmpdir=tmpdir) as (local, _):
            user_id = asyncio.run(exercise(local, port, provider, events, baseline, report))
        with start_desktop(server, home, output, name='restart', tmpdir=tmpdir) as (local, _):
            asyncio.run(after_restart(local, port, user_id, report, baseline))
    (output / 'activity.json').write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps(report))


def run_benchmark(args):
    from chat_session_benchmark import benchmark

    servers = {'baseline': args.compare.resolve()} if args.compare else {}
    servers['baseline' if args.baseline else 'candidate'] = args.server.resolve()
    seed_server = next(iter(servers.values()))
    output = args.output.resolve()
    with desktop_profile(output / 'seed', lambda _: 'seed-answer') as (home, _):
        with start_desktop(seed_server, home, output / 'seed') as (local, _):
            seed = local('chat.send', {'message': 'seed-message', 'mode': 'code', 'stream': True})
            assert seed['session_key'] == 'agent:main:main:s1'

            async def call(method, params):
                return local(method, params)

            asyncio.run(finished(call, seed))
        benchmark(servers, output, home / 'data', seed, args.sizes, args.rounds)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--baseline', action='store_true', help='Require the old server without activity RPCs')
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument('--bench', action='store_true', help='Measure one server instead of running functional QA')
    modes.add_argument('--compare', type=Path, metavar='BASE', help='Alternate baseline and candidate benchmarks')
    parser.add_argument('--sizes', nargs='+', type=int, default=[10, 100, 1000])
    parser.add_argument('--rounds', type=int, default=5)
    args = parser.parse_args()
    if not __debug__:
        parser.error('QA requires Python assertions')
    if args.compare and args.baseline:
        parser.error('--compare takes a candidate server and a baseline path')
    if args.rounds < 1 or min(args.sizes) < 1 or len(set(args.sizes)) != len(args.sizes):
        parser.error('rounds and distinct fixture sizes must be positive')
    if args.bench or args.compare:
        run_benchmark(args)
    else:
        exercise_server(args.server.resolve(), args.output.resolve(), args.baseline)
