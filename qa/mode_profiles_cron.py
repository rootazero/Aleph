#!/usr/bin/env python3
"""Fire and edit one real cron job, observing only synthetic provider requests."""
import argparse
import json
from pathlib import Path
import re
import time

from auto_mode_gateway import desktop_core
from model_usage_gateway import Refused


def run(server, output, legacy):
    executions, routes, rows = [], [], []

    def reply(body):
        if 'Context JSON: ' in str(body['messages'][0]['content']):
            routes.append('unexpected classification')
            return 'code'
        mode = re.search(r'Usage mode: (\w+)', str(body.get('system')))
        if mode:
            executions.append(mode.group(1))
        return 'fixture answer'

    with desktop_core(server, output, reply, web=True, cron=True) as (rpc, *_):
        job = rpc('cron.create', {'name': 'Mode QA', 'agent_id': 'main',
                                  'prompt': 'Summarize this test run',
                                  'schedule_kind': {'kind': 'every', 'every_ms': 86400000}})['job']
        key = {'job_id': job['id']}

        def read_mode():
            return next(row.get('execution_mode') for row in rpc('cron.list', {})['jobs']
                        if row['id'] == job['id'])

        def fire(expected):
            before = len(rpc('cron.runs', key)['runs'])
            assert rpc('cron.run', key)['status'] == 'queued'
            deadline = time.monotonic() + 90
            while time.monotonic() < deadline:
                runs = rpc('cron.runs', key)['runs']
                if len(runs) > before:
                    assert all(row['status'] == 'ok' for row in runs), runs
                    break
                time.sleep(2)
            else:
                raise TimeoutError(f'fire {before + 1}')
            rows.append(dict(declared=read_mode(), observed=executions[before:], routes=len(routes)))
            assert len(runs) == before + 1 and executions[before:] == [expected] and not routes, rows
            print(rows[-1], flush=True)

        assert read_mode() is None
        fire('work' if legacy else 'chat')
        if not legacy:
            rpc('cron.update', {**key, 'execution_mode': 'work'})
            rpc('cron.update', {**key, 'name': 'Renamed'})
            for invalid in ['auto', 'unknown', 42]:
                try:
                    rpc('cron.update', {**key, 'execution_mode': invalid})
                except Refused as error:
                    assert error.args[0]['code'] == -32602, error
                else:
                    raise AssertionError(f'accepted {invalid!r}')
                assert read_mode() == 'work'
            fire('work')
            for mode in ['design', None]:
                rpc('cron.update', {**key, 'execution_mode': mode})
                assert read_mode() == mode
                fire(mode or 'chat')
    (output / 'cron.json').write_text(json.dumps(rows, indent=2), encoding='utf-8')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--legacy', action='store_true', help='Check only the previous Work default')
    args = parser.parse_args()
    run(args.server.resolve(strict=True), args.output.resolve(), args.legacy)
