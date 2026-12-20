#!/usr/bin/env python3
"""Verify scoped NSH team conversations through an isolated configured Core."""
from contextlib import closing
import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time

qa = Path(__file__).resolve().parents[1]
sys.path.extend([str(qa / 'nsh_voice'), str(qa)])
from fixture import Provider
from desktop_ipc import desktop_rpc
from run import Gateway, fixture_port, pairing_ticket, start_reverse_proxy, stop, write_config

def run_browser(browser, data, evidence):
    # Only seed the executor's output. Listing, reviewing and rereading use Core.
    with subprocess.Popen(['node', str(Path(__file__).with_suffix('.cjs'))], text=True,
                          stdin=subprocess.PIPE) as child:
        child.stdin.write(json.dumps(browser))
        child.stdin.close()
        deadline = time.monotonic() + 180
        try:
            while child.poll() is None:
                if time.monotonic() > deadline:
                    raise TimeoutError('team browser timed out')
                request = evidence / 'fixture.json'
                if not request.exists():
                    time.sleep(0.05)
                    continue
                action = json.loads(request.read_text())
                if action['kind'] == 'result':
                    with closing(sqlite3.connect(data / 'coord.db')) as db, db:
                        db.execute("""INSERT INTO coord_tasks
                            (id, team_id, subject, status, owner, result, created_at)
                            VALUES ('qa-review', 'team.nsh.cobalt', 'Release review', 'waiting_review',
                                    'main', 'Verified local delivery', unixepoch())""")
                        db.execute("""INSERT INTO coord_task_runs
                            (id, task_id, agent_id, started_at, ended_at, status)
                            VALUES ('qa-attempt', 'qa-review', 'main', unixepoch(), unixepoch(), 'completed')""")
                        db.execute("""INSERT INTO coord_run_steps(run_id, step_id, position, task_id)
                            VALUES (?, 'review', 0, 'qa-review')""", (action['run'],))
                elif action['kind'] == 'revoke':
                    with closing(sqlite3.connect(data / 'coord.db')) as db:
                        assert db.execute("SELECT status FROM coord_tasks WHERE id='qa-review'").fetchone() == ('completed',)
                    with closing(sqlite3.connect(data / 'teams.db')) as db, db:
                        db.execute("UPDATE teams SET owner_user_id='u-nsh-fixture-other' WHERE id='team.nsh.cobalt'")
                else:
                    raise ValueError('unknown fixture request')
                request.unlink()
            if child.returncode:
                raise subprocess.CalledProcessError(child.returncode, child.args)
        finally:
            if child.poll() is None:
                child.kill()


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('server', type=Path)
parser.add_argument('assets', type=Path)
parser.add_argument('evidence', type=Path)
parser.add_argument('--transport', choices=('loopback', 'native', 'proxy'), default='loopback')
parser.add_argument('--width', choices=(390, 1100), type=int, default=1100)
args = parser.parse_args()
server, assets, evidence = (path.resolve() for path in (args.server, args.assets, args.evidence))
evidence.mkdir(mode=0o700, exist_ok=False)
with tempfile.TemporaryDirectory(prefix='aleph-nsh-team-chat-') as temporary:
    root = Path(temporary).resolve()
    home = root / 'home'
    aleph = home / '.aleph'
    aleph.mkdir(mode=0o700, parents=True)
    env = os.environ | {'HOME': str(home), 'ALEPH_HOME': str(aleph), 'NO_PROXY': '127.0.0.1'}
    port = fixture_port()
    write_config(aleph, port, assets, preview_bookmarks=True, reverse_proxy=args.transport == 'proxy')
    config = aleph / 'config.toml'
    if args.transport == 'loopback':
        config.write_text(config.read_text().replace('[gateway.tls]\nenabled = true', '[gateway.tls]\nenabled = false'))
    with Provider(audio=b'') as provider, (evidence / 'gateway.log').open('w') as log:
        threading.Thread(target=provider.serve_forever, daemon=True).start()
        config.write_text(config.read_text() + f'''
[gateway.rate_limit.rpc_default]
max_requests = 1000
[general]
language = "en"
default_provider = "phase9-qa"
[providers.phase9-qa]
enabled = true
verified = true
protocol = "anthropic"
base_url = "http://127.0.0.1:{provider.server_port}"
api_key = "{provider.token}"
models = ["phase9-qa"]
timeout_seconds = 20
''')
        gateway = Gateway(server, root, env, port, log)
        proxy = None
        try:
            gateway.start('fixture.sock', graceful_shutdown=True)
            # The team store opens lazily on the first authorized access.
            with desktop_rpc(gateway.endpoint, name='team-fixture') as call:
                call('teams.list', {})
            browser = {'origin': f'http://127.0.0.1:{port}', 'width': args.width, 'evidence': str(evidence)}
            if args.transport != 'loopback':
                if args.transport == 'proxy':
                    with (evidence / 'proxy.log').open('w') as proxy_log:
                        proxy, browser_port, cert = start_reverse_proxy(root, port, proxy_log)
                else:
                    browser_port, cert = port, next(aleph.rglob('cert.pem'))
                public_key = subprocess.check_output(['openssl', 'x509', '-in', cert, '-pubkey', '-noout'])
                der = subprocess.check_output(['openssl', 'pkey', '-pubin', '-outform', 'DER'], input=public_key)
                browser.update(origin=f'https://127.0.0.1:{browser_port}',
                               ticket=pairing_ticket(server, root, env),
                               spki=base64.b64encode(hashlib.sha256(der).digest()).decode())
            with closing(sqlite3.connect(aleph / 'data' / 'teams.db')) as db, db:
                db.executemany('''INSERT INTO teams
                    (id, name, leader_id, created_at, owner_user_id) VALUES (?, ?, 'main', 1, ?)''', [
                    ('team.nsh.cobalt', 'Cobalt team fixture', 'u-owner'),
                    ('team.nsh.juniper', 'Juniper team fixture', 'u-owner'),
                    ('team.nsh.private', 'Unshared team fixture', 'u-nsh-fixture-other'),
                ])
                db.execute("INSERT INTO team_members (team_id, agent_id, role, joined_at) "
                           "VALUES ('team.nsh.cobalt', 'main', 'leader', 1)")
            run_browser(browser, aleph / 'data', evidence)
        finally:
            if proxy is not None:
                (evidence / 'proxy.exit').write_text(f'{stop(proxy)}\n')
            code = gateway.stop() if gateway.child is not None else None
            (evidence / 'core.exit').write_text(f'{code}\n')
            provider.done.set()
            provider.shutdown()
    assert code == 0, code
