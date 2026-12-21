#!/usr/bin/env python3
"""Exercise Desktop IPC and a paired Gateway Panel on one local Core. Requires websockets >= 15."""
import argparse
import asyncio
from collections import Counter
from functools import partial
import json
from pathlib import Path
import socket
from threading import Barrier

import websockets

from auto_mode_gateway import desktop_core, fixture_env
from gateway_network_access import SET, Rpc, assert_state, edit, status
from gateway_network_live import wait_state


async def send_turn(call, text, session=None, mode=None, *, baseline, memory='on'):
    params = {'message': text, 'stream': True}
    if session:
        params['session_key'] = session
        params['memory'] = memory
    if mode:
        params['mode'] = mode
    sent = await call('chat.send', params)
    key, run = sent['session_key'], sent['run_id']
    if session:
        assert session == key
    async with asyncio.timeout(20):
        while True:
            history = await call('chat.history', {'session_key': key})
            if not history['active_run'] and any(
                m.get('run_id') == run and m['role'] == 'assistant' for m in history['messages']
            ):
                break
            await asyncio.sleep(.2)
    state = history['session']
    if not baseline:
        assert state['last_run']['run_id'] == run and state['default_mode'] == 'auto'
    assert state.get('mode') == mode
    if baseline or mode:
        assert not state.get('mode_route')
    else:
        assert state['mode_route'] == {'mode': ROUTES[text], 'run_id': run, 'reason': 'model'}
    return key


ROUTES = {'Before networking': 'chat', 'Implement a parser': 'code', 'Design a card': 'design',
          'Add tests': 'code', 'Write a report': 'work', 'Explain a parser': 'chat',
          'Explain concurrency': 'chat', 'Draft a slide': 'work',
          'Analyze simulated spot prices': 'trade', 'Preview a simulated limit order': 'trade'}


async def concurrent_turns(send, local, web, desktop, baseline):
    _, remote = await asyncio.gather(send(local, 'Implement a parser', desktop),
                                     send(web, 'Design a card'))
    assert desktop != remote
    await asyncio.gather(send(local, 'Add tests', desktop), send(web, 'Write a report', remote))
    await asyncio.gather(send(local, 'Explain concurrency', desktop, memory='off'),
                         send(web, 'Draft a slide', remote, memory='off'))
    await asyncio.gather(send(local, 'Analyze simulated spot prices', desktop, memory='off'),
                         send(web, 'Preview a simulated limit order', remote, memory='off'))
    await asyncio.gather(send(local, 'Manual desktop', desktop, 'work'),
                         send(web, 'Manual web', remote, 'chat'))
    if not baseline:
        await asyncio.gather(send(local, 'Fixed simulation desktop', mode='trade'),
                             send(web, 'Fixed simulation web', mode='trade'))
    for call, key, mode, excluded in [(web, desktop, 'work', 'Manual web'),
                                      (local, remote, 'chat', 'Manual desktop')]:
        history = await call('chat.history', {'session_key': key})
        assert history['session']['mode'] == mode and excluded not in str(history['messages'])


async def exercise(binary, home, process, rpc, port, baseline, second=None):
    send = partial(send_turn, baseline=baseline)

    async def local(method, params):
        return await asyncio.to_thread(rpc, method, params)

    def check_network(enabled):
        state = 'ready' if enabled else 'disabled'
        item = assert_state(wait_state(rpc, state), enabled, enabled, state)
        record = status(binary, home)
        assert record['pid'] == process.pid and bool(record.get('url')) == enabled
        with socket.socket() as sock:
            sock.settimeout(1)
            assert (sock.connect_ex(('127.0.0.1', port)) == 0) == enabled
        return item

    def toggle(item, enabled):
        receipt = rpc(SET, {**edit(item, enabled), 'idempotency_key': f'auto-dual-{enabled}'})
        assert receipt['outcome'] == 'applied', receipt
        return check_network(enabled)

    if second is not None:
        async def paired(method, params):
            return await asyncio.to_thread(second, method, params)

        desktop = await send(local, 'Before networking')
        await concurrent_turns(send, local, paired, desktop, baseline)
        await send(local, 'Explain a parser')
        assert rpc('chat.history', {'session_key': desktop})['session']['mode'] == 'work'
        return

    disabled = check_network(False)
    desktop = await send(local, 'Before networking')
    ready = toggle(disabled, True)
    ticket = rpc('gateway.ticket.create', {})['ticket']
    async with websockets.connect(f'ws://127.0.0.1:{port}/ws', proxy=None) as ws:
        web = Rpc(ws).result
        await web('connect', {'client_type': 'panel', 'bootstrap_ticket': ticket,
                              'device_id': 'auto-mode-qa', 'device_name': 'Auto mode QA'})
        await concurrent_turns(send, local, web, desktop, baseline)
        assert ws.close_code is None
        toggle(ready, False)
        await asyncio.wait_for(ws.wait_closed(), timeout=5)
        assert ws.close_code == 1001, ws.close_code
    # The local connection stays usable after Gateway withdrawal.
    await send(local, 'Explain a parser')
    assert rpc('chat.history', {'session_key': desktop})['session']['mode'] == 'work'


def run(binary, evidence, baseline, *, web=False):
    overlaps = Counter()
    routing = Barrier(2, timeout=4, action=lambda: overlaps.update(['routing']))
    execution = Barrier(2, timeout=4, action=lambda: overlaps.update(['execution']))
    contexts, executions, candidates = {}, {}, {}
    expected = {text: 'work' if baseline else mode for text, mode in ROUTES.items()}
    expected.update({'Manual desktop': 'work', 'Manual web': 'chat'})

    if not baseline:
        expected.update({'Fixed simulation desktop': 'trade', 'Fixed simulation web': 'trade'})

    def reply(body):
        first = body['messages'][0]['content']
        if isinstance(first, str) and 'Context JSON: ' in first and 'Available modes:' in first:
            context = json.loads(first.split('Context JSON: ', 1)[1])
            text = context['current']
            assert text not in contexts and not body.get('tools')
            modes = json.loads(first.split('Available modes: ', 1)[1].split('\nContext JSON: ', 1)[0])
            candidates[text] = {item['id']: item['purpose'] for item in modes}
            assert list(candidates[text]) == ['chat', 'work', 'code', 'design', 'research', 'trade']
            assert 'simulated' in candidates[text]['trade']
            contexts[text] = context['previous_user']
            if text not in ('Before networking', 'Explain a parser'):
                routing.wait()
            return ROUTES[text]
        system = str(body.get('system'))
        if 'Usage mode:' in system:
            messages = str(body['messages'])
            text = max(expected, key=messages.rfind)
            assert text in messages, 'missing test prompt'
            assert text not in executions and f'Usage mode: {expected[text]}' in system, text
            if expected[text] == 'trade':
                assert 'simulated trading' in system
                assert not {'workbench.trade', 'workbench_trade'} & {tool['name'] for tool in body.get('tools', [])}
            executions[text] = expected[text]
            if text not in ('Before networking', 'Explain a parser'):
                execution.wait()
        return 'fixture answer'

    with desktop_core(binary, evidence, reply, web=web) as (rpc, home, process, port):
        if web:
            from model_usage_gateway import paired_web_rpc
            with paired_web_rpc(binary, home.parent, fixture_env(home), home, port, 'u-owner') as second:
                asyncio.run(exercise(binary, home, process, rpc, port, baseline, second))
        else:
            asyncio.run(exercise(binary, home, process, rpc, port, baseline))
    assert not routing.broken and not execution.broken
    assert overlaps['routing'] == (0 if baseline else 4) and overlaps['execution'] == (5 if baseline else 6)
    previous = {'Before networking': None, 'Implement a parser': 'Before networking',
                'Design a card': None, 'Add tests': 'Implement a parser',
                'Write a report': 'Design a card', 'Explain a parser': None,
                'Explain concurrency': None, 'Draft a slide': None,
                'Analyze simulated spot prices': None, 'Preview a simulated limit order': None}
    assert contexts == ({} if baseline else previous), contexts
    assert executions == expected, executions
    receipt = {'transport': 'web-v1-pair' if web else 'desktop-and-web', 'previous_user': contexts, 'executions': executions,
               'candidates': candidates,
               'overlapping_auto_pairs': overlaps['routing'], 'overlapping_execution_pairs': overlaps['execution']}
    (evidence / 'dual.json').write_text(json.dumps(receipt, indent=2))
    print(receipt)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--baseline', action='store_true', help='Expect Work for unpinned turns')
    parser.add_argument('--web', action='store_true', help='Pair two Web v1 clients and skip network toggle checks')
    args = parser.parse_args()
    run(args.server.resolve(), args.output.resolve(), args.baseline, web=args.web)
