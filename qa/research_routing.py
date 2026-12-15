"""Check that scripted Auto selection starts independent studies without pinning the mode."""
import argparse
import asyncio
import json
from pathlib import Path
from unittest.mock import patch

import auto_mode_dual as dual

CHAINS = [
    [('对照两份财报核实增长率，列出支持和反驳的材料。', 'research'),
     ('再找独立来源核实第二项，保留反例。', 'research'),
     ('先不核查了，简单解释一下统计口径是什么意思。', 'chat')],
    [('Compare the two studies and cite conflicting evidence.', 'research'),
     ('Continue.', 'research'),
     ('Now put those approved figures into a slide deck.', 'work')],
]


async def replay(rpc):
    async def call(method, params):
        return await asyncio.to_thread(rpc, method, params)

    for chain in CHAINS:
        key, studies = None, set()
        for text, mode in chain:
            key = await dual.send_turn(call, text, key, baseline=False)
            rows = rpc('research.list', {'session_key': key})['items']
            ids = {row['study_id'] for row in rows}
            assert len(ids) == len(rows) == len(studies) + int(mode == 'research')
            assert studies <= ids and all(row['state'] == 'partial' for row in rows)
            studies = ids


def run(server, out):
    routes = dict(turn for chain in CHAINS for turn in chain)
    contexts, executions = [], []

    def reply(body):
        first = body['messages'][0]['content']
        if isinstance(first, str) and 'Context JSON: ' in first and 'Available modes:' in first:
            context = json.loads(first.split('Context JSON: ', 1)[1])
            assert 'research' in first.split('Context JSON: ', 1)[0] and not body.get('tools')
            contexts.append((context['current'], context['previous_user']))
            return routes[context['current']]
        system = str(body.get('system'))
        if 'Usage mode:' in system:
            text = contexts[-1][0]
            assert f'Usage mode: {routes[text]}' in system
            executions.append(text)
        return 'fixture answer'

    with patch.dict(dual.ROUTES, routes), dual.desktop_core(server, out, reply) as (rpc, *_):
        asyncio.run(replay(rpc))
    assert contexts == [(turn[0], chain[i - 1][0] if i else None)
                        for chain in CHAINS for i, turn in enumerate(chain)], contexts
    assert executions == list(routes), executions
    print('Six scripted Auto turns, four studies, Chat and Work exits, no saved mode')


if __name__ == '__main__':
    if not __debug__:
        raise RuntimeError('Research checks require Python assertions')
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('output', type=Path)
    args = parser.parse_args()
    run(args.server.resolve(strict=True), args.output.resolve())
