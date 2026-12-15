#!/usr/bin/env python3
"""Compare common workflow operations on paired loopback WebSockets on two IPC-booted Cores."""
import argparse
import asyncio
import hashlib
import json
import sqlite3
from contextlib import AsyncExitStack, closing
from math import ceil
from pathlib import Path
from statistics import median
from time import perf_counter_ns

from gateway_network_access import SET, assert_state, edit
from gateway_network_live import wait_state
from workflow_dual import (
    COMMAND,
    INPUT,
    LEGACY,
    TEMPLATE,
    Audit,
    Script,
    invocation,
    panel,
    profile,
    start_desktop,
)

SIDES = ('baseline', 'candidate')


def comparable(pair):
    return (len(pair) == 2 and {row['side'] for row in pair} == set(SIDES)
            and all('error' not in row and row['ns'] > 0 for row in pair)
            and all(pair[0][key] == pair[1][key] for key in ('case', 'sample', 'result')))


def summarize(samples):
    return {
        'n': len(samples), 'median_ns': median(samples),
        'p95_ns': sorted(samples)[ceil(.95 * len(samples)) - 1],
        'ops_s': 1e9 * len(samples) / sum(samples),
    }


async def measure(rpc, side, case, sample):
    row = {'side': side, 'case': case, 'sample': sample}
    args = invocation(case, TEMPLATE)
    if case == 'list':
        del args['arguments']['name']
    try:
        start = perf_counter_ns()
        output = await rpc('tools.invoke', args)
        row['ns'] = perf_counter_ns() - start
        result = output['result']
        if case == 'list':
            names = sorted(w['name'] for w in result['workflows'])
            assert names == sorted([TEMPLATE, LEGACY]), names
            row['result'] = names
        else:
            definition = result['definition']
            assert definition['name'] == TEMPLATE and definition['steps'][0]['agent'] == 'explore'
            row['result'] = definition
    except (AssertionError, KeyError, IndexError, TypeError, ValueError, OSError, RuntimeError) as error:
        row['error'] = repr(error)
    return row


def execution_result(task, team):
    run, name, step, owner, actual_team, description, status, result = task
    if (not run or actual_team != team or name != TEMPLATE or step != 'check' or owner != 'explore'
            or f'Inspect {INPUT} and reply with OK.' not in description or status != 'completed'
            or (result or '').strip() != 'QA workflow OK'):
        raise ValueError(f'Unexpected execution result: {task!r}')
    return [name, step, owner, INPUT, status, result.strip()]


async def execute(rpc, side, sample, connection, team):
    # No other writer creates tasks in these two private profiles.
    high = connection.execute('SELECT coalesce(max(rowid), 0) FROM coord_tasks').fetchone()[0]
    start = perf_counter_ns()
    async with asyncio.timeout(30):
        if team:
            receipt = await rpc('tools.invoke', invocation('run', TEMPLATE, input=INPUT, team_id=team))
        else:
            receipt = await rpc('chat.send', {'message': COMMAND, 'mode': 'work', 'stream': True})
        while True:
            rows = connection.execute("""SELECT json_extract(metadata, '$.workflow_run_id'),
                json_extract(metadata, '$.workflow'), json_extract(metadata, '$.workflow_step'),
                owner, team_id, description, status, result FROM coord_tasks WHERE rowid > ?""", (high,)).fetchall()
            if rows and rows[0][6] not in ('pending', 'blocked', 'in_progress'):
                break
            await asyncio.sleep(.005)
    elapsed = perf_counter_ns() - start
    task, = rows
    if team and receipt['result']['run_id'] != task[0]:
        raise ValueError('Unexpected run identity')
    return {'side': side, 'case': 'execution', 'sample': sample, 'run': task[0], 'ns': elapsed,
            'result': execution_result(task, team)}


async def compare(baseline, candidate, output, *, execution=False):
    output.mkdir(parents=True, exist_ok=False)
    summary = {'binaries': {}, 'operations': {}}
    async with AsyncExitStack() as stack:
        clients, stores, teams = {}, {}, {}
        for side, binary in zip(SIDES, (baseline, candidate)):
            with binary.open('rb') as stream:
                summary['binaries'][side] = hashlib.file_digest(stream, 'sha256').hexdigest()
            directory = output / side
            directory.mkdir()
            home, port = stack.enter_context(profile(directory, Script(), memory=False, candidate=False))
            if execution:
                (home / 'agents' / 'explore').mkdir(parents=True)
                with (home / 'config.toml').open('a') as config:
                    config.write('\n[gateway.rate_limit.rpc_default]\nmax_requests = 1000\n'
                                 '[[agents.list]]\nid = "explore"\nname = "Explore"\n'
                                 'provider = "qa-s3"\nmodel = "qa-s3-model"\n')
            ipc, _ = stack.enter_context(start_desktop(binary.resolve(), home, directory))
            item = assert_state(wait_state(ipc, 'disabled'), False, False, 'disabled')
            result = ipc(SET, {**edit(item, True), 'idempotency_key': 'workflow-compare'})
            assert result['outcome'] == 'applied', result
            assert_state(wait_state(ipc, 'ready'), True, True, 'ready')
            ticket = ipc('gateway.ticket.create', {})['ticket']
            client, _ = await stack.enter_async_context(panel(port, ticket, Audit(), 'web'))
            clients[side] = client.result
            if execution:
                uri = (home / 'data' / 'coord.db').as_uri() + '?mode=ro'
                stores[side] = stack.enter_context(closing(sqlite3.connect(uri, uri=True)))
                teams[side] = None
                if side == 'baseline':
                    team = await client.result('teams.create', {'name': 'Workflow QA', 'leader_id': 'main',
                                                               'members': [{'agent_id': 'explore'}]})
                    teams[side] = team['team_id']
        stream = stack.enter_context((output / 'samples.jsonl').open('x'))
        for case in (('execution',) if execution else ('list', 'describe')):
            matched = {side: [] for side in SIDES}
            rejected = []
            for sample in range(-4, 30):
                order = SIDES[::-1] if sample % 2 else SIDES
                if execution:
                    pair = [await execute(clients[s], s, sample, stores[s], teams[s]) for s in order]
                else:
                    pair = [await measure(clients[side], side, case, sample) for side in order]
                print(json.dumps(pair), file=stream, flush=True)
                if not comparable(pair):
                    rejected.append(sample)
                elif sample >= 0:
                    for row in pair:
                        matched[row['side']].append(row['ns'])
            record = {'rejected': rejected}
            if not rejected:
                record.update({side: summarize(samples) for side, samples in matched.items()})
            summary['operations'][case] = record
    (output / 'summary.json').write_text(json.dumps(summary, indent=2) + '\n')
    print(json.dumps(summary))
    if any(case['rejected'] for case in summary['operations'].values()):
        raise SystemExit('Inspect unmatched or failed samples before comparing latency')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in (*SIDES, 'output'):
        parser.add_argument(name, type=Path)
    parser.add_argument('--execution', action='store_true', help='Compare team RPC and session command to settlement')
    asyncio.run(compare(**vars(parser.parse_args())))
