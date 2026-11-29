#!/usr/bin/env python3
"""Verify a real Cron failure alert is written to Memory by an isolated Gateway."""

import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import sqlite3
import sys
import tempfile
import time

import run as shell_qa

sys.path.insert(0, str(shell_qa.HERE.parent / 'nsh_s3_chat'))
import fixture_provider


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', required=True, type=Path)
    parser.add_argument('--web', required=True, type=Path)
    parser.add_argument('--out', required=True, type=Path)
    args = parser.parse_args()
    server, web, out = args.server.resolve(), args.web.resolve(), args.out.resolve()
    out.mkdir(parents=True)

    with ExitStack() as resources:
        root = Path(resources.enter_context(tempfile.TemporaryDirectory(prefix='aleph-s5-cron-delivery-')))
        home, aleph = root / 'home', root / 'aleph'
        home.mkdir(mode=0o700)
        aleph.mkdir(mode=0o700)
        port = shell_qa.fixture_port()
        shell_qa.write_config(aleph, port, web, cron_enabled=True)
        config = aleph / 'config.toml'
        config.write_text(config.read_text().replace('[cron]\n', '[cron]\ncheck_interval_secs = 1\n'),
                          encoding='utf-8')
        provider = fixture_provider.install(aleph, root / 'ready', root / 'release',
                                            root / 'web-release', out / 'provider.log')
        resources.callback(provider.server_close)
        resources.callback(provider.shutdown)

        database = aleph / 'data/cron-qa.db'
        job_id = shell_qa.seed_scheduled_job(database)
        name = 'S5 Memory delivery permanent failure'
        missing_owner = 'u-s5-nonexistent-fixture-owner'
        with sqlite3.connect(database) as db:
            job = json.loads(db.execute('SELECT data FROM cron_jobs WHERE id=?', (job_id,)).fetchone()[0])
            job.update(name=name, enabled=True, state={}, owner_user_id=missing_owner, scope_id=missing_owner,
                       schedule_kind={'kind': 'at', 'at': int(time.time() * 1000) + 8000})
            db.execute('UPDATE cron_jobs SET name=?, enabled=1, data=? WHERE id=?',
                       (name, json.dumps(job), job_id))

        env = {'PATH': os.environ['PATH'], 'HOME': str(home), 'ALEPH_HOME': str(aleph),
               'RUST_LOG': 'info', 'NO_PROXY': '127.0.0.1,localhost'}
        log = resources.enter_context((out / 'gateway.log').open('wb'))
        gateway = shell_qa.Gateway(server, root, env, port, log)
        resources.callback(gateway.stop)
        gateway.start()

        expected = f"Cron job '{name}' ({job_id}) failed permanently"
        deadline = time.monotonic() + 35
        matches = []
        while time.monotonic() < deadline:
            matches = [path for path in (aleph / 'raw/memories').rglob('*.md')
                       if expected in path.read_text(encoding='utf-8')]
            if matches:
                break
            time.sleep(0.2)
        gateway_exit = gateway.stop()
        shell_qa.require(gateway_exit == 0, f'Gateway stopped with exit {gateway_exit}')
        shell_qa.require(len(matches) == 1, f'Expected one persisted alert for {job_id}, found {len(matches)}')
        with sqlite3.connect(database) as db:
            job = json.loads(db.execute('SELECT data FROM cron_jobs WHERE id=?', (job_id,)).fetchone()[0])
        state = job['state']
        shell_qa.require(not job['enabled'] and state['last_run_status'] == 'error' and state['run_count'] == 1,
                         'The expected permanent failure did not disable the job after one run')
        shell_qa.require('principal gone' in state['last_error'] and state['last_failure_alert_at_ms'] > 0,
                         'The failed job has no matching alert state')
        result = {'jobId': job_id, 'enabled': job['enabled'], 'runCount': state['run_count'],
                  'recordCount': len(matches), 'destination': 'Memory', 'recordSha256': shell_qa.sha256(matches[0]),
                  'alertRecordedAtMs': state['last_failure_alert_at_ms'], 'serverSha256': shell_qa.sha256(server),
                  'gatewayExit': gateway_exit}
        (out / 'report.json').write_text(json.dumps(result, indent=2) + '\n', encoding='utf-8')
        print('PASS cron failure alert delivered to Memory')


if __name__ == '__main__':
    main()
