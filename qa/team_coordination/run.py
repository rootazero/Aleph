#!/usr/bin/env python3
"""Compare real Gateway task control, task-board reads, and Team Chat on loopback."""

import argparse
from contextlib import closing, contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import sqlite3
import statistics
import subprocess
import sys
import threading
import time

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE.parent / 'nsh_s2_shell'), str(HERE.parent / 'nsh_voice'), str(HERE.parent)]
from fixture import chat_events
from run import Gateway, fixture_port, sha256, write_config


class Model(BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def do_POST(self):
        if self.path != '/v1/messages' or self.headers.get('x-api-key') != 'test-key':
            self.send_error(404)
            return
        size = int(self.headers['Content-Length'])
        if not 0 < size < 12 * 1024 * 1024:
            self.send_error(413)
            return
        request = json.loads(self.rfile.read(size))
        coordinator = 'You are the Coordinator of a multi-persona group chat' in json.dumps(request)
        text = (json.dumps({'respondents': [{'persona_id': 'reviewer', 'order': 1, 'guidance': ''}]})
                if coordinator else 'QA_COORDINATION_REPLY')
        answer = {
            'id': 'qa-reply', 'type': 'message', 'role': 'assistant', 'model': request['model'],
            'content': [{'type': 'text', 'text': text}], 'stop_reason': 'end_turn',
            'usage': {'input_tokens': 8, 'output_tokens': 8},
        }
        stream = request.get('stream', False)
        body = b''.join(chat_events(answer)) if stream else json.dumps(answer).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream' if stream else 'application/json')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)
        self.server.completed.append('coordinator' if coordinator else 'reply')


@contextmanager
def gateway_run(binary, root, model, copy_from=None, *, persona_runtime=True, environment_model=True, execution=None):
    root.mkdir(mode=0o700, parents=True)
    home = root / 'home'
    aleph = home / '.aleph'
    aleph.mkdir(parents=True)
    if copy_from is not None:
        shutil.copytree(copy_from / 'home/.aleph/data', aleph / 'data')
    port = fixture_port()
    write_config(aleph, port, None, tls_enabled=False)
    endpoint = f'http://127.0.0.1:{model.server_port}'
    with (aleph / 'config.toml').open('a') as config:
        config.write(f'''
[gateway.rate_limit.rpc_default]
max_requests = 10000
''')
        if execution:
            config.write('[execution]\n')
            for key, value in execution.items():
                config.write(f'{key} = {json.dumps(value)}\n')
        if persona_runtime:
            config.write(f'''
[general]
default_provider = "coordination-qa"
[providers.coordination-qa]
protocol = "anthropic"
enabled = true
verified = true
base_url = "{endpoint}"
api_key = "test-key"
models = ["coordination-qa"]
''')
        config.write('''
[[personas]]
id = "reviewer"
name = "Reviewer"
system_prompt = "Provide a short review."
''')
    env = {key: value for key, value in os.environ.items() if key not in (
        'ANTHROPIC_MODEL', 'ANTHROPIC_BASE_URL', 'ANTHROPIC_AUTH_TOKEN', 'ANTHROPIC_API_KEY', 'OPENAI_API_KEY', 'HTTP_PROXY', 'HTTPS_PROXY', 'ALL_PROXY',
        'http_proxy', 'https_proxy', 'all_proxy',
    )}
    env.update(HOME=str(home), ALEPH_HOME=str(aleph), NO_PROXY='127.0.0.1')
    if persona_runtime and environment_model:
        env.update(ANTHROPIC_MODEL='coordination-qa', ANTHROPIC_BASE_URL=endpoint, ANTHROPIC_API_KEY='test-key')
    with (root / 'gateway.log').open('w') as log:
        gateway = Gateway(binary, root, env, port, log)
        try:
            gateway.start(graceful_shutdown=True)
            yield f'ws://127.0.0.1:{port}/ws', aleph, gateway.child.pid
        finally:
            if gateway.child is not None:
                code = gateway.stop()
                (root / 'gateway.exit').write_text(f'{code}\n')
                if code != 0 and sys.exc_info()[0] is None:
                    raise RuntimeError(f'Gateway exited {code}')


def drive(address, root, rounds, board_rows, *extra):
    completed = subprocess.run(['node', str(HERE / 'drive.mjs'), address, str(rounds), str(board_rows), *extra],
                               capture_output=True, text=True, timeout=180)
    (root / 'client.log').write_text(completed.stdout + completed.stderr)
    if completed.returncode != 0:
        raise RuntimeError(f'Protocol v1 fixture failed, see {root / "client.log"}')
    return json.loads(completed.stdout)


def cpu_seconds(pid):
    if sys.platform != 'linux':
        return None
    tail = Path(f'/proc/{pid}/stat').read_text().rsplit(') ', 1)[1].split()
    return (int(tail[11]) + int(tail[12])) / os.sysconf('SC_CLK_TCK')


def sample(binary, root, model, rounds, board_rows, persona):
    start = len(model.completed)
    with gateway_run(binary, root, model) as (address, aleph, pid):
        cpu_start = cpu_seconds(pid)
        wall_start = time.monotonic()
        receipt = drive(address, root, rounds, board_rows, 'enabled' if persona else 'disabled')
        receipt['client_wall_seconds'] = time.monotonic() - wall_start
        if cpu_start is not None:
            receipt['gateway_cpu_seconds'] = round(cpu_seconds(pid) - cpu_start, 3)
        with closing(sqlite3.connect(aleph / 'data/coord.db')) as task_db:
            rows = task_db.execute('SELECT status, metadata FROM coord_tasks WHERE team_id = ?',
                                   (receipt['team_id'],)).fetchall()
            assert len(rows) == board_rows and all(row[0] == 'pending' for row in rows), rows
            assert sorted(json.loads(row[1])['seed'] for row in rows) == list(range(board_rows))
        if persona:
            session_id = receipt['persona']['session_id']
            with closing(sqlite3.connect(aleph / 'data/state.db')) as db:
                assert db.execute('SELECT 1 FROM group_chat_sessions WHERE id = ?', (session_id,)).fetchone()
                persisted = db.execute('''SELECT round FROM group_chat_turns
                    WHERE session_id = ? AND content = ? ORDER BY round''',
                    (session_id, 'QA_COORDINATION_REPLY')).fetchall()
                assert persisted == [(1,), (2,), (3,)], persisted
                receipt['persona']['persisted_replies'] = len(persisted)
        requests = model.completed[start:]
        assert requests.count('coordinator') == (3 if persona else 0), requests
        assert requests.count('reply') >= rounds + (5 if persona else 2), requests
        receipt['provider_responses'] = len(requests)
        receipt['errors'] = 0
    (root / 'receipt.json').write_text(json.dumps(receipt, indent=2) + '\n')
    return receipt


def summarize(samples):
    result = {}
    for key in ('controls', 'boards', 'fanout'):
        medians = [statistics.median(row[key]) for row in samples]
        times = sorted(ms for row in samples for ms in row[key])
        result[key] = {'median_ms': statistics.median(medians), 'min_run_median_ms': min(medians),
                       'max_run_median_ms': max(medians), 'p95_ms': times[(95 * len(times) - 1) // 100],
                       'samples': len(times), 'runs': len(medians)}
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('baseline', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--candidate', type=Path)
    parser.add_argument('--runs', type=int, default=5)
    parser.add_argument('--rounds', type=int, default=8)
    parser.add_argument('--board-rows', type=int, default=128)
    args = parser.parse_args()
    if min(args.runs, args.rounds, args.board_rows) < 1:
        parser.error('run counts and board rows must be positive')
    binaries = {'baseline': args.baseline.resolve()}
    if args.candidate:
        binaries['candidate'] = args.candidate.resolve()
    samples = {side: [] for side in binaries}
    output = args.output.resolve()
    output.mkdir(mode=0o700, parents=True)
    report = {'artifacts': {side: sha256(binary) for side, binary in binaries.items()}}
    with ThreadingHTTPServer(('127.0.0.1', 0), Model) as model:
        model.completed = []
        worker = threading.Thread(target=model.serve_forever, daemon=True)
        worker.start()
        try:
            for i in range(args.runs):
                order = tuple(binaries) if i % 2 == 0 else tuple(reversed(binaries))
                for side in order:
                    root = output / f'{i:02d}-{side}'
                    samples[side].append(sample(binaries[side], root, model, args.rounds, args.board_rows, i == 0))
            report['persona_unavailable'] = {}
            for side, binary in binaries.items():
                root = output / f'{side}-persona-unavailable'
                with gateway_run(binary, root, model, persona_runtime=False) as (address, _, _):
                    report['persona_unavailable'][side] = drive(address, root, 0, 0, 'unavailable')
            if args.candidate:
                prior = samples['baseline'][0]
                root = output / 'candidate-reads-baseline'
                with gateway_run(binaries['candidate'], root, model, output / '00-baseline') as (address, aleph, _):
                    reopened = drive(address, root, args.rounds, args.board_rows, 'disabled',
                                     prior['team_id'], prior['task_id'], prior['persona']['session_id'])
                    with closing(sqlite3.connect(aleph / 'data/state.db')) as db:
                        persisted = db.execute('''SELECT round FROM group_chat_turns
                            WHERE session_id = ? AND content = ? ORDER BY round''',
                            (prior['persona']['session_id'], 'QA_COORDINATION_REPLY')).fetchall()
                    assert persisted == [(1,), (2,), (3,)], persisted
                    reopened['persisted_persona_replies'] = len(persisted)
                    report['database_reopen'] = reopened
        finally:
            model.shutdown()
            worker.join()
    report['measurements'] = {side: summarize(rows) for side, rows in samples.items()}
    (output / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps(report, indent=2))


if __name__ == '__main__':
    main()
