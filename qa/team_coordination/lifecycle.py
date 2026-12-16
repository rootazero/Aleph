#!/usr/bin/env python3
"""Exercise collaboration cold start and retirement against a real gateway."""
from concurrent.futures import ThreadPoolExecutor
from http.server import ThreadingHTTPServer
from pathlib import Path
import json
import runpy
import shutil
from types import SimpleNamespace
import subprocess
import sys
import tempfile
import threading
import time

fixture = runpy.run_path(str(Path(__file__).with_name('run.py')))
gateway_run = fixture['gateway_run']
drive = fixture['drive']


def opened(pid):
    names = subprocess.check_output(['lsof', '-w', '-p', str(pid), '-Fn'], text=True).splitlines()
    return [name for name in names if name.endswith(('/coord.db', '/teams.db'))]


def check_workers(home, expected):
    deadline = time.monotonic() + 5
    while True:
        logs = ''.join(path.read_text(errors='replace') for path in (home / 'logs').glob('aleph-server.log*'))
        started = logs.count('TeamDispatcher loop started')
        stopped = logs.count('TeamDispatcher loop stopped')
        if logs and started - stopped == expected:
            print('dispatchers', started, 'started', stopped, 'stopped')
            return
        if time.monotonic() >= deadline:
            raise AssertionError((expected, started, stopped))
        time.sleep(.05)


def stage_gateway(binary, install):
    # Run the same packaged companion under the temporary operator-owned root.
    companion = binary.with_name('aleph-subagents-provider' + binary.suffix)
    helpers = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'subagents/provider_lifecycle.py'))
    release = helpers['stage'](install, companion, 'qa-collaboration')
    helpers['select_default'](release.parent.parent, 'qa-collaboration')
    return Path(shutil.copy2(binary, install / binary.name))


def verify_delegation(binary, root):
    binary = stage_gateway(binary, root / 'install')
    port = fixture['fixture_port']()
    requests = root / 'requests.jsonl'
    mock = Path(__file__).resolve().parents[1] / 'teamchat_rooms/mock_llm.mjs'
    provider = subprocess.Popen(['node', str(mock), str(port), str(requests)], stdout=subprocess.PIPE, text=True)
    try:
        assert 'listening' in provider.stdout.readline()
        directory = root / 'delegation'
        with gateway_run(binary, directory, SimpleNamespace(server_port=port),
                         execution={'workflow_enabled': False}) as (address, _, _):
            try:
                assert drive(address, directory, 0, 0, 'lifecycle', 'delegate')['delegated']
            except RuntimeError:
                print((directory / 'client.log').read_text())
                raise
            turns = [json.dumps(json.loads(line)['body']['messages']) for line in requests.read_text().splitlines()]
            assert any('QA-CHILD' in turn and 'QA-DELEGATE' not in turn for turn in turns)
    finally:
        provider.terminate()
        provider.wait(timeout=5)


def verify(binary, root, model):
    verify_delegation(binary, root)
    cold = root / 'cold'
    with gateway_run(binary, cold, model, execution={'tasks_enabled': False, 'teams_enabled': False}) as (_, home, pid):
        files = opened(pid)
        print('cold', files)
        check_workers(home, 0)
        assert not files and not (home / 'data/coord.db').exists() and not (home / 'data/teams.db').exists()
    live = root / 'live'
    with gateway_run(binary, live, model, execution={'tasks_enabled': False, 'workflow_enabled': False}) as (address, home, pid):
        def step(*args):
            try:
                return drive(address, live, 0, 0, 'lifecycle', *args)
            except RuntimeError:
                print((live / 'client.log').read_text())
                raise
        step('standby')
        check_workers(home, 0)
        assert not opened(pid)
        templates = home / 'teams/templates'
        templates.mkdir(parents=True, exist_ok=True)
        leader = '[leader]\nid = "self"\n'
        (templates / 'plain.toml').write_text(leader)
        (templates / 'with-task.toml').write_text(leader + '[[tasks]]\nkey = "t"\nowner = "self"\nsubject = "work"\n')
        assert step('templates')['checked']
        team = step('chat')['team_id']
        assert not (home / 'data/coord.db').exists()
        assert step('enable')['enabled']
        assert not (home / 'data/coord.db').exists()
        def read_board(index):
            client = live / f'client-{index}'
            client.mkdir()
            return drive(address, client, 0, 0, 'lifecycle', 'list', team)['empty']
        with ThreadPoolExecutor(max_workers=8) as pool:
            assert all(pool.map(read_board, range(8)))
        check_workers(home, 0)
        assert sum(name.endswith('/coord.db') for name in opened(pid)) == 1
        task = step('start', team)['task_id']
        files = opened(pid)
        print('active', files)
        check_workers(home, 1)
        assert sum(name.endswith('/coord.db') for name in files) == 1
        assert sum(name.endswith('/teams.db') for name in files) == 1
        step('stop')
        check_workers(home, 0)
        assert not opened(pid) and (home / 'data/coord.db').exists()
        assert step('restart', team)['task_id'] == task
        check_workers(home, 0)
        assert step('resume', task)['resumed']
        check_workers(home, 1)
        step('stop')
        check_workers(home, 0)
        assert not opened(pid)
    empty = root / 'empty'
    with gateway_run(binary, empty, model, persona_runtime=False) as (address, _, _):
        assert drive(address, empty, 0, 0, 'unavailable')['unavailable_methods'] == 6
    configured = root / 'configured'
    with gateway_run(binary, configured, model, environment_model=False) as (address, _, _):
        assert drive(address, configured, 1, 1, 'enabled')['persona']['rounds'] == 3


if __name__ == '__main__':
    with ThreadingHTTPServer(('127.0.0.1', 0), fixture['Model']) as model, tempfile.TemporaryDirectory() as root:
        model.completed = []
        worker = threading.Thread(target=model.serve_forever, daemon=True)
        worker.start()
        try:
            verify(Path(sys.argv[1]).resolve(), Path(root), model)
        finally:
            model.shutdown()
            worker.join()
