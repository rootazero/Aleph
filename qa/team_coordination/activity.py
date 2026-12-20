#!/usr/bin/env python3
"""Compare two Gateways on copies of the same private-session data."""

import argparse
import sqlite3
import threading
import time
from pathlib import Path

from collaboration import (
    Model,
    client,
    fixture,
    gateway_run,
    measure_activity,
    save,
    stage_gateway,
    templates,
    wait_for,
)


def seed(server, root, model, previous, count):
    with gateway_run(server, root, model, previous) as (address, home, _), client(address) as rpc:
        for i in range(len(rpc('teams.list')['teams']), count):
            team = rpc('teams.create', name=f'QA team {i}', leader_id='main')['team_id']
        if previous:
            return
        templates(home)
        rows = []
        for n in (1, 2):
            session = rpc(
                'chat.send',
                session_key=f'agent:main:main:s{n}',
                channel='gui:qa-activity',
                message='/workflow run room --team ' + team,
            )['session_key']
            run = wait_for(
                lambda: next(
                    (
                        r
                        for r in rpc('workflow.list_runs', team_id=team, session=session)['runs']
                        if r['steps'] and all(t['status'] == 'completed' for t in r['steps'])
                    ),
                    None,
                )
            )
            rows.append((session, run['run_id']))
        assert rows[0][0] != rows[1][0] and rows[0][1] != rows[1][1]
        return team, rows


def check_scope(rpc, team, rows):
    for session, expected in rows:
        assert not rpc('workflow.list_runs', session=session)['runs']
        scoped = rpc('workflow.list_runs', session=session, team_id=team)['runs']
        combined = rpc('workflow.list_runs', session=session, include_teams=True)
        assert combined['includes_teams'] and combined['runs'] == scoped
        assert [row['run_id'] for row in scoped] == [expected]


def changes(address, home, rpc, team, origin, count, result):
    for capability in ('swarm', 'teams'):
        for enabled in (False, True):
            item = next(
                row
                for row in rpc('capabilities.settings.list')['items']
                if row['id'] == capability + ':native'
            )
            receipt = rpc(
                'capabilities.settings.set', id=item['id'], enabled=enabled, revision=item['revision']
            )
            assert receipt['outcome'] == 'applied'
            # Let the asynchronous config reload finish before opening another client.
            time.sleep(1)
            mode = 'isolated' if enabled else capability + '-off'
            result[f'{capability}-{enabled}'] = measure_activity(address, *origin, count, mode)
    with sqlite3.connect(home / 'data/teams.db') as db:
        assert db.execute('UPDATE teams SET owner_user_id=? WHERE id=?', ('qa-other', team)).rowcount == 1
    result['revoked'] = measure_activity(address, *origin, count, 'revoked')
    assert not rpc('workflow.list_runs', session=origin[0], include_teams=True)['runs']


def compare(baseline, candidate, out):
    out.mkdir(mode=0o700, parents=True)
    servers = {
        key: stage_gateway(binary.resolve(), out / key / 'install')
        for key, binary in [('old', baseline), ('new', candidate)]
    }
    report = {}
    previous = None
    with fixture['ThreadingHTTPServer'](('127.0.0.1', 0), Model) as model:
        model.calls, model.samples, model.pending, model.live = [], [], None, None
        threading.Thread(target=model.serve_forever, daemon=True).start()
        try:
            for count in (1, 4, 16):
                root = out / f'seed-{count}'
                data = seed(servers['old'], root, model, previous, count)
                if data:
                    team, rows = data
                previous = root
                for key, server in servers.items():
                    with (
                        gateway_run(server, out / key / str(count), model, root) as (address, home, _),
                        client(address) as rpc,
                    ):
                        sample = measure_activity(address, *rows[0], count, 'isolated')
                        result = report.setdefault(key, {})
                        result[str(count)] = sample
                        save(out / 'result.json', report)
                        assert sample['calls'] == (1 + 4 * (1 + count) if key == 'old' else 5)
                        if key == 'new':
                            check_scope(rpc, team, rows)
                        if count == 16:
                            result['other'] = measure_activity(address, *rows[1], count, 'isolated')
                            changes(address, home, rpc, team, rows[0], count, result)
                            save(out / 'result.json', report)
        finally:
            model.shutdown()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ('baseline', 'server', 'out'):
        parser.add_argument('--' + flag, type=Path, required=True)
    args = parser.parse_args()
    compare(args.baseline, args.server, args.out.resolve())
