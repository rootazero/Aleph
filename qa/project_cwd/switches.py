#!/usr/bin/env python3
# /// script
# requires-python = ">=3.11"
# dependencies = ["websockets>=15"]
# ///
"""Compare directory switches on two concurrent transports, without timed model calls."""
import argparse
import asyncio
import json
from pathlib import Path
import ssl
import time

import dual
import measure
from auto_mode_gateway import start_desktop
from chat_session_activity import network


async def pinned_queue(ipc, web, provider, key, root, a, b):
    state = await dual.directory(ipc, key)
    state = await dual.directory(ipc, key, 'switch', expected_revision=state['revision'], path=str(a))
    first = dual.Turn('active', expected_layers=dual.PROJECT_A)
    first.release = asyncio.Event()
    queued = dual.Turn('queued', write=True, expected_layers=dual.PROJECT_A)
    try:
        await dual.send(web.result, provider, first, session_key=key)
        await asyncio.wait_for(first.arrived.wait(), 7)
        receipt = await dual.send(web.result, provider, queued, session_key=key, queue_mode='queue')
        switched = await dual.directory(ipc, key, 'switch', expected_revision=state['revision'], path=str(b))
        dual.selected(switched, b)
        history = await web.result('chat.history', {'session_key': key})
        pending, = history['pending']
        assert pending['owned'] and pending['message'] == queued.marker, pending
        assert pending.get('directory') == {'state': 'selected', 'cwd': str(a), 'revision': state['revision']}, pending
    finally:
        first.release.set()
    await dual.finish(web.result, provider, queued, receipt, {'turns': {}, 'samples': {}})
    queued.check_files(root, a)
    dual.selected(await dual.directory(ipc, key), b)
    print('queued in A, switched to B, wrote in A, kept B')


async def exercise(binary, out, queue=False):
    out.mkdir(parents=True)
    provider = dual.Provider(out)
    samples = {'ipc': [], 'web': []}
    async with dual.profile(out, provider) as (home, port):
        a, b = dual.make_projects(home.parent)
        with start_desktop(binary, home, out) as (local, _):
            async def ipc(method, params):
                return await asyncio.to_thread(local, method, params)

            seed = dual.Turn('offline')
            sent = await dual.send(ipc, provider, seed)
            key = await dual.finish(ipc, provider, seed, sent, {'turns': {}, 'samples': {}})
            network(local, True, 'cwd')
            ticket = local('gateway.ticket.create', {})['ticket']
            tls = ssl.create_default_context(cafile=str(home / 'data/tls/cert.pem'))
            async with dual.panel(port, tls, 'cwd-owner', bootstrap_ticket=ticket) as (web, _):
                if queue:
                    await pinned_queue(ipc, web, provider, key, home.parent, a, b)
                    network(local, False, 'cwd')
                    return
                state = await dual.directory(ipc, key)
                order = [('ipc', ipc), ('web', web.result)]
                for _ in range(10):
                    for name, call in order:
                        for path in (a, b):
                            before = state['revision']
                            started = time.monotonic()
                            state = await dual.directory(call, key, 'switch', path=str(path),
                                                         expected_revision=before)
                            samples[name].append(dual.elapsed(started))
                            dual.selected(state, path, a.parent if path == a else b)
                            assert state['revision'] == before + 1, state
                    order.reverse()
                network(local, False, 'cwd')
    measure.save(out / 'timings.json', samples)
    print({key: measure.summary(values) for key, values in samples.items()})


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--queue', action='store_true', help='verify a queued follow-up across a manual switch')
    args = parser.parse_args()
    asyncio.run(exercise(args.binary.resolve(), args.out.resolve(), args.queue))
