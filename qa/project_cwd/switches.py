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


async def exercise(binary, out):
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
    args = parser.parse_args()
    asyncio.run(exercise(args.binary.resolve(), args.out.resolve()))
