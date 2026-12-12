#!/usr/bin/env python3
"""Compare real Gateway processes in isolated homes through the same Desktop IPC client."""

import argparse
import base64
from contextlib import closing, contextmanager
import hashlib
import json
import math
import os
from pathlib import Path
import socket
import statistics
import subprocess
import tempfile
import time
from urllib.request import ProxyHandler, build_opener

from nsh_s2_shell.desktop_ipc import desktop_rpc


CONFIG = '''[gateway]
host = "127.0.0.1"
port = {port}
[agents]
[[agents.list]]
id = "main"
default = true
name = "Main Agent"
[memory]
enabled = false
[memory.dreaming]
enabled = false
[memory.profile]
enabled = false
[memory.embedding]
providers = []
active_provider_id = ""
[cron]
enabled = false
[heartbeat]
enabled = false
[mcp]
enabled = false
[acp]
enabled = false
[evolution]
enabled = false
[skills]
enabled = false
'''


def tcp_listeners(pid):
    result = subprocess.run(
        ['lsof', '-w', '-a', '-nP', '-p', str(pid), '-iTCP', '-sTCP:LISTEN'],
        capture_output=True, text=True, timeout=10,
    )
    if result.returncode not in (0, 1) or result.stderr:
        raise RuntimeError(f'listener inspection failed: {result}')
    return [line for line in result.stdout.splitlines() if '(LISTEN)' in line]


def fixture_env(home):
    return {**os.environ, 'HOME': str(home), 'ALEPH_HOME': str(home), 'TMPDIR': str(home)}


@contextmanager
def launch(binary, endpoint, env, log_path, *, ipc_only):
    args = [str(binary), '--bundled-content-only', '--desktop-ipc', str(endpoint)]
    if ipc_only:
        args.append('--desktop-ipc-only')
    args.append('start')
    with log_path.open('wb') as log:
        start = time.perf_counter_ns()
        with subprocess.Popen(args, env=env, stdout=log, stderr=log) as server:
            try:
                yield server, start
            finally:
                if server.poll() is None:
                    server.terminate()
                    try:
                        server.wait(timeout=10)
                    except subprocess.TimeoutExpired:
                        server.kill()
                        server.wait(timeout=5)


def await_socket(server, endpoint, log_path):
    deadline = time.monotonic() + 45
    while not endpoint.is_socket():
        if server.poll() is not None:
            return False
        if time.monotonic() >= deadline:
            raise TimeoutError(f'IPC endpoint was not bound: {log_path}')
        time.sleep(.005)
    return True


def run_sample(binary, *, ipc_only, occupied, rpc_samples, evidence, name):
    with tempfile.TemporaryDirectory(prefix='al-ipc-', dir='/tmp') as folder:
        home = Path(folder)
        endpoint = home / 'core.sock'
        env = fixture_env(home)
        with closing(socket.socket()) as reservation:
            reservation.bind(('127.0.0.1', 0))
            reservation.listen()
            port = reservation.getsockname()[1]
            if occupied:
                assert any(f':{port} (LISTEN)' in row for row in tcp_listeners(os.getpid()))
            else:
                reservation.close()
            (home / 'config.toml').write_text(CONFIG.format(port=port))
            log_path = evidence / f'{name}.log'
            with launch(binary, endpoint, env, log_path, ipc_only=ipc_only) as (server, start):
                return observe(server, binary, env, endpoint, port, start, rpc_samples,
                               log_path, ipc_only=ipc_only, occupied=occupied)


def observe(server, binary, env, endpoint, port, start, rpc_samples, log_path, *,
            ipc_only, occupied):
    if not await_socket(server, endpoint, log_path):
        if occupied and not ipc_only and 'Address already in use' in log_path.read_text():
            return {'outcome': 'port_conflict', 'exit_code': server.returncode}
        raise RuntimeError(f'Core exited early with {server.returncode}: {log_path}')
    socket_ms = (time.perf_counter_ns() - start) / 1e6
    with desktop_rpc(endpoint, name='standalone-ipc-qa') as rpc:
        hello_ms = (time.perf_counter_ns() - start) / 1e6
        values = []
        for _ in range(rpc_samples):
            request_start = time.perf_counter_ns()
            response = rpc('health', {})
            values.append((time.perf_counter_ns() - request_start) / 1e6)
            assert 'status' in response
        assert isinstance(rpc('sessions.list', {}), dict)
        if ipc_only:
            try:
                rpc('gateway.ticket.create', {})
            except RuntimeError as error:
                assert 'Enable the Gateway network listener' in str(error)
            else:
                raise AssertionError('IPC-only Core returned a network pairing ticket')

    status = json.loads(subprocess.check_output([str(binary), 'status', '--json'],
                                                env=env, timeout=10))
    assert status['running'] and status['pid'] == server.pid, status
    if ipc_only or 'endpoint_verified' in status:
        assert Path(status['desktop_ipc']['path']) == endpoint, status
    listeners = tcp_listeners(server.pid)
    if ipc_only or occupied:
        assert status.get('endpoint_verified') and not status.get('url'), status
        assert not listeners, listeners
    else:
        deadline = time.monotonic() + 5
        while not status.get('url') and time.monotonic() < deadline:
            time.sleep(.05)
            status = json.loads(subprocess.check_output([str(binary), 'status', '--json'],
                                                        env=env, timeout=10))
        listeners = tcp_listeners(server.pid)
        assert status.get('url') and any(f':{port} (LISTEN)' in row for row in listeners), status
        opener = build_opener(ProxyHandler({}))
        with opener.open(f'http://127.0.0.1:{port}/ready', timeout=5) as ready:
            assert ready.status == 200

    stop_args = [str(binary), 'stop']
    if ipc_only:
        stop = subprocess.run(stop_args, env=env, capture_output=True, text=True, timeout=12)
        assert stop.returncode == 0, stop.stderr
        assert server.wait(timeout=10) == 0, log_path
    else:
        # Preserve the same reaping behavior for both dual-listener variants.
        with subprocess.Popen(stop_args, env=env, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, text=True) as stop:
            assert server.wait(timeout=10) == 0, log_path
            _, stderr = stop.communicate(timeout=12)
            assert stop.returncode == 0, stderr
    stopped = json.loads(subprocess.check_output([str(binary), 'status', '--json'],
                                                 env=env, timeout=10))
    assert not stopped['running'] and not stopped.get('desktop_ipc'), stopped
    # Explicit endpoints belong to the caller's directory. The file may remain.
    with closing(socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)) as connection:
        try:
            connection.connect(str(endpoint))
        except (FileNotFoundError, ConnectionRefusedError):
            pass
        else:
            raise AssertionError(f'IPC listener still accepts after stop: {endpoint}')
    return {'outcome': 'ready', 'ipc_socket_ms': socket_ms, 'hello_ms': hello_ms, 'health_ms': values,
            'tcp_listener_count': len(listeners)}


def verify_session_recovery(binary, evidence):
    message = 'Persisted Desktop IPC fixture'
    with tempfile.TemporaryDirectory(prefix='al-ipc-', dir='/tmp') as folder:
        home = Path(folder)
        env = fixture_env(home)
        with closing(socket.socket()) as reservation:
            reservation.bind(('127.0.0.1', 0))
            port = reservation.getsockname()[1]
        (home / 'config.toml').write_text(CONFIG.format(port=port))

        first = home / 'first.sock'
        first_log = evidence / 'session-first.log'
        with launch(binary, first, env, first_log, ipc_only=True) as (server, _):
            assert await_socket(server, first, first_log), first_log
            with desktop_rpc(first) as rpc:
                key = rpc('chat.send', {'message': message, 'mode': 'chat'})['session_key']
                deadline = time.monotonic() + 15
                while time.monotonic() < deadline:
                    if any(row['key'] == key for row in rpc('sessions.list', {})['sessions']):
                        history = rpc('chat.history', {'session_key': key})
                        if (not history['active_run'] and not history['pending']
                                and any(row['content'] == message for row in history['messages'])):
                            break
                    time.sleep(.05)
                else:
                    raise RuntimeError(f'fixture chat did not persist: {first_log}')
                exported = rpc('session.export_html', {'session_key': key, 'format': 'markdown'})
                artifact = exported['url'].split('/')[-2]
            server.terminate()
            assert server.wait(timeout=10) == 0, first_log

        second = home / 'second.sock'
        second_log = evidence / 'session-second.log'
        with launch(binary, second, env, second_log, ipc_only=True) as (server, _):
            assert await_socket(server, second, second_log), second_log
            with desktop_rpc(second) as rpc:
                history = rpc('chat.history', {'session_key': key})
                assert any(row['content'] == message for row in history['messages'])
                chunk = rpc('artifacts.read_chunk', {'session_key': key, 'id': artifact, 'offset': 0})
                raw = base64.b64decode(chunk['data'], validate=True)
                assert chunk['offset'] == 0 and len(raw) == chunk['size'] == exported['size']
                assert message.encode() in raw
        return {'outcome': 'session_and_artifact_recovered', 'artifact_bytes': len(raw)}


def verify_publication_failure(binary, evidence):
    with tempfile.TemporaryDirectory(prefix='al-ipc-', dir='/tmp') as folder:
        home = Path(folder)
        endpoint = home / 'core.sock'
        # Rename cannot replace this directory with the discovery document.
        (home / 'data' / '.ipc-endpoint.json').mkdir(parents=True)
        with closing(socket.socket()) as listener:
            listener.bind(('127.0.0.1', 0))
            port = listener.getsockname()[1]
        (home / 'config.toml').write_text(CONFIG.format(port=port))
        env = fixture_env(home)
        with (evidence / 'failed-publication.log').open('wb') as log:
            result = subprocess.run(
                [str(binary), '--bundled-content-only', '--desktop-ipc', str(endpoint),
                 '--desktop-ipc-only', 'start'],
                env=env, stdout=log, stderr=log, timeout=45,
            )
        assert result.returncode != 0
        assert 'Desktop IPC endpoint publication failed' in (
            evidence / 'failed-publication.log'
        ).read_text()
        return {'outcome': 'publication_rejected', 'exit_code': result.returncode}


def distribution(values):
    if not values:
        return None
    ranked = sorted(values)
    return {'n': len(ranked), 'min': ranked[0], 'p50': statistics.median(ranked),
            'p95': ranked[math.ceil(.95 * len(ranked)) - 1], 'max': ranked[-1]}


def summarize(rows):
    report = {}
    for key in dict.fromkeys((row['variant'], row['occupied']) for row in rows):
        selected = [row for row in rows if (row['variant'], row['occupied']) == key]
        ready = [row for row in selected if row['outcome'] == 'ready']
        report[f'{key[0]}:{"occupied" if key[1] else "free"}'] = {
            'ready': len(ready), 'attempts': len(selected),
            'ipc_socket_ms': distribution([row['ipc_socket_ms'] for row in ready]),
            'first_hello_ms': distribution([row['hello_ms'] for row in ready]),
            'health_ms': distribution([ms for row in ready for ms in row['health_ms']]),
            'tcp_listener_counts': sorted({row['tcp_listener_count'] for row in ready}),
        }
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--baseline', type=Path, required=True)
    parser.add_argument('--candidate', type=Path, required=True)
    parser.add_argument('--evidence', type=Path, required=True)
    parser.add_argument('--samples', type=int, default=20)
    parser.add_argument('--rpc-samples', type=int, default=25)
    parser.add_argument('--matched-modes', action='store_true',
                        help='Compare both binaries with identical dual and IPC-only launch options.')
    args = parser.parse_args()
    if args.samples < 1 or args.rpc_samples < 1:
        parser.error('sample counts must be positive')
    args.evidence.mkdir(parents=True, exist_ok=False)
    binaries = {'baseline': args.baseline.resolve(strict=True),
                'candidate': args.candidate.resolve(strict=True)}
    hashes = {}
    for key, binary in binaries.items():
        with binary.open('rb') as stream:
            hashes[key] = hashlib.file_digest(stream, 'sha256').hexdigest()

    rows = []
    with (args.evidence / 'samples.jsonl').open('w') as raw:
        for mode in ((False, True) if args.matched_modes else (None,)):
            for occupied in (False, True):
                for index in range(args.samples):
                    variants = tuple(binaries)
                    if index % 2:
                        variants = variants[::-1]
                    for variant in variants:
                        ipc_only = variant == 'candidate' if mode is None else mode
                        label = variant if mode is None else f'{variant}-{"ipc" if mode else "dual"}'
                        row = run_sample(binaries[variant], ipc_only=ipc_only,
                                         occupied=occupied, rpc_samples=args.rpc_samples,
                                         evidence=args.evidence, name=f'{label}-{occupied}-{index}')
                        row.update(variant=label, occupied=occupied, index=index)
                        rows.append(row)
                        print(json.dumps(row), file=raw, flush=True)
    dual = run_sample(binaries['candidate'], ipc_only=False, occupied=False,
                      rpc_samples=args.rpc_samples, evidence=args.evidence, name='candidate-dual')
    blocked_dual = run_sample(binaries['candidate'], ipc_only=False, occupied=True,
                              rpc_samples=args.rpc_samples, evidence=args.evidence,
                              name='candidate-blocked-dual')
    failed_publication = verify_publication_failure(binaries['candidate'], args.evidence)
    session_recovery = verify_session_recovery(binaries['candidate'], args.evidence)
    report = {'binaries_sha256': hashes, 'variants': summarize(rows),
              'candidate_dual': dual, 'candidate_blocked_dual': blocked_dual,
              'candidate_failed_publication': failed_publication,
              'candidate_session_recovery': session_recovery}
    (args.evidence / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps(report, indent=2))


if __name__ == '__main__':
    main()
