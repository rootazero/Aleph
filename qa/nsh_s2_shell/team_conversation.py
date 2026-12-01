#!/usr/bin/env python3
"""Verify scoped NSH team conversations through an isolated configured Core."""
from contextlib import closing
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import threading

qa = Path(__file__).resolve().parents[1]
sys.path.extend([str(qa / 'nsh_voice'), str(qa)])
from fixture import Provider
from run import Gateway, fixture_port, write_config

server, assets, evidence = (Path(arg).resolve() for arg in sys.argv[1:])
evidence.mkdir(mode=0o700, exist_ok=False)
with tempfile.TemporaryDirectory(prefix='aleph-nsh-team-chat-') as temporary:
    root = Path(temporary).resolve()
    home = root / 'home'
    aleph = home / '.aleph'
    aleph.mkdir(mode=0o700, parents=True)
    env = os.environ | {'HOME': str(home), 'ALEPH_HOME': str(aleph), 'NO_PROXY': '127.0.0.1'}
    port = fixture_port()
    write_config(aleph, port, assets, preview_bookmarks=True)
    config = aleph / 'config.toml'
    config.write_text(config.read_text().replace('[gateway.tls]\nenabled = true', '[gateway.tls]\nenabled = false'))
    with Provider(audio=b'') as provider, (evidence / 'gateway.log').open('w') as log:
        threading.Thread(target=provider.serve_forever, daemon=True).start()
        config.write_text(config.read_text() + f'''
[general]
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
        try:
            gateway.start()
            with closing(sqlite3.connect(aleph / 'data' / 'teams.db')) as db, db:
                db.executemany('''INSERT INTO teams
                    (id, name, leader_id, created_at, owner_user_id) VALUES (?, ?, 'main', 1, ?)''', [
                    ('team.nsh.cobalt', 'Cobalt team fixture', 'u-owner'),
                    ('team.nsh.juniper', 'Juniper team fixture', 'u-owner'),
                    ('team.nsh.private', 'Unshared team fixture', 'u-nsh-fixture-other'),
                ])
            subprocess.run(['node', str(Path(__file__).with_suffix('.cjs'))], check=True, text=True,
                           input=json.dumps({'origin': f'http://127.0.0.1:{port}'}), timeout=180)
        finally:
            code = gateway.stop() if gateway.child is not None else None
            (evidence / 'core.exit').write_text(f'{code}\n')
            provider.done.set()
            provider.shutdown()
    assert code == 0, code
