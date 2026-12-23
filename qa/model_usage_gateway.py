#!/usr/bin/env python3
"""Exercise team usage through the real Gateway Desktop IPC and trace store."""
import argparse
import json
import math
import os
import sqlite3
import ssl
import statistics
import sys
import tempfile
import time
import uuid
from contextlib import contextmanager, closing
from http.cookies import SimpleCookie
from pathlib import Path
from urllib.request import Request, urlopen

from websockets.sync.client import connect

QA = Path(__file__).resolve().parent
sys.path.insert(0, str(QA / 'nsh_s2_shell'))
from desktop_ipc import desktop_rpc
from run import Gateway, fixture_port, pairing_ticket, write_config

sys.path.insert(0, str(QA / 'nsh_s3_chat'))
from fixture_provider import install


class Refused(Exception):
    pass


def paired_web_session(server, root, env, aleph, port, user):
    origin = f'https://127.0.0.1:{port}'
    certificate = aleph / 'data' / 'tls' / 'cert.pem'
    tls = ssl.create_default_context(cafile=str(certificate))
    ticket = pairing_ticket(server, root, env, user)
    request = Request(origin + '/v1/session',
                      data=json.dumps({'bootstrap_ticket': ticket}).encode(),
                      headers={'Content-Type': 'application/json', 'Origin': origin})
    with urlopen(request, context=tls, timeout=10) as response:
        assert response.status == 204
        cookies = SimpleCookie(response.headers['Set-Cookie'])
        cookie = '; '.join(f'{name}={item.coded_value}' for name, item in cookies.items())
    return origin, certificate, cookie


@contextmanager
def paired_web_rpc(server, root, env, aleph, port, user, *, observe_event=None, features=None, transport=connect):
    origin, certificate, cookie = paired_web_session(server, root, env, aleph, port, user)
    tls = ssl.create_default_context(cafile=str(certificate))
    with transport(f'wss://127.0.0.1:{port}/v1/ws', origin=origin, ssl=tls,
                 subprotocols=['aleph.protocol.v1'], additional_headers={'Cookie': cookie},
                 proxy=None, open_timeout=10) as connection:
        next_id = 0

        def read_frame(method, timeout=15):
            received = connection.recv(timeout=timeout)
            assert isinstance(received, bytes) and int.from_bytes(received[:4], 'big') == len(received) - 4
            frame = json.loads(received[4:])
            if 'method' in frame and observe_event is not None:
                observe_event(frame)
            return frame

        def call(method, params):
            nonlocal next_id
            next_id += 1
            payload = json.dumps({'jsonrpc': '2.0', 'id': next_id, 'method': method, 'params': params}).encode()
            connection.send(len(payload).to_bytes(4, 'big') + payload)
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline:
                frame = read_frame(method, deadline - time.monotonic())
                if frame.get('id') != next_id:
                    continue
                if 'error' in frame:
                    raise Refused(frame['error'])
                return frame['result']
            raise TimeoutError(method)

        hello = call('system.hello', {'protocol': {'major': 1, 'minor': 0}, 'features': ['live_events'] if features is None else features,
                                    'client': {'name': 'Model usage QA', 'version': '1', 'platform': 'web', 'ui_runtime': 'test'}})
        assert 'live_events' in hello['features'], hello
        assert len(hello['subject']) == 32, hello
        call.hello = hello
        call.read_frame = read_frame
        yield call


def wait_for_report(call, team):
    end = time.monotonic() + 45
    while time.monotonic() < end:
        report = call('teams.usage', {'team_id': team, 'mode': 'team_runs'})
        if report['total']['call_count']:
            return report
        time.sleep(0.2)
    raise RuntimeError(f'No settled usage for team {team}')


def run_team(call, name, tariff=None):
    team = call('teams.create_from_roster', {'team_name': name, 'leader_id': 'main',
                'member_ids': ['qa-reviewer'], 'idempotency_key': str(uuid.uuid4())})['team_id']
    call('teams.chat.send', {'team_id': team, 'message': 'Measure team model usage',
                             'idempotency_key': str(uuid.uuid4())})
    report = wait_for_report(call, team)
    counts = report['total']
    calls = counts['call_count']
    assert counts['context_tokens'] == 112 * calls, report
    assert counts['input_tokens'] == 100 * calls, report
    assert counts['output_tokens'] == 12 * calls, report
    coverage = counts['cost']
    if tariff is None:
        assert coverage['unpriced_calls'] == calls, report
        assert coverage.get('usd') is None, report
    else:
        assert coverage['complete_calls'] == calls, report
        assert coverage['rate_basis'] == {'configured': calls, 'direct': 0, 'vendor_inferred': 0}, report
        assert abs(coverage['usd'] - calls * tariff) < 1e-12, report
    assert all(row['provider'] == 'qa-s3' and row['dispatched_model'] == 'qa-s3-model' and
               row['reported_model'] == 'qa-s3-model' for row in report['by_model']), report
    return team, report


def measure_report(call, query, expected, repeats=25):
    samples = []
    for _ in range(repeats):
        started = time.perf_counter_ns()
        response = call('teams.usage', query)
        samples.append((time.perf_counter_ns() - started) / 1e6)
        assert response == expected, response
    samples.sort()
    p95 = samples[math.ceil(repeats * 0.95) - 1]
    return {'samples': repeats, 'p50_ms': statistics.median(samples), 'p95_ms': p95}


def run(server, output, configure_tariff=False):
    output.mkdir(parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory(prefix='aleph-usage-', dir='/tmp') as directory:
        root = Path(directory)
        home, aleph = root / 'home', root / 'aleph'
        home.mkdir(mode=0o700)
        aleph.mkdir(mode=0o700)
        port = fixture_port()
        write_config(aleph, port, None)
        release = root / 'release'
        release.touch()
        provider = install(aleph, root / 'ready', release, release, output / 'provider.log')
        with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
            config.write('\n[gateway.rate_limit.rpc_default]\nmax_requests = 1000\n')
            config.write('\n[[agents.list]]\nid = "qa-reviewer"\nname = "QA Reviewer"\nprovider = "qa-s3"\nmodel = "qa-s3-model"\n')
        env = {'PATH': os.environ['PATH'], 'HOME': str(home), 'ALEPH_HOME': str(aleph),
               'RUST_LOG': 'info', 'NO_PROXY': '127.0.0.1,localhost'}
        with (output / 'gateway.log').open('w', encoding='utf-8') as log:
            gateway = Gateway(server, root, env, port, log)
            try:
                gateway.start('owner.sock', graceful_shutdown=True)
                with desktop_rpc(gateway.endpoint, name='team-usage-qa') as call:
                    team, report = run_team(call, 'Desktop usage QA')
                    calls = report['total']['call_count']
                    print(f'Desktop IPC provider → team report: {calls} attempt(s), {112 * calls} tokens', flush=True)
                    usage_query = {'team_id': team, 'mode': 'team_runs'}
                    desktop_timing = measure_report(call, usage_query, report)
                    revisions = []
                    if configure_tariff:
                        connection = {'enabled': True, 'protocol': 'anthropic', 'models': ['qa-s3-model'],
                                      'base_url': f'http://127.0.0.1:{provider.server_port}'}
                        for output_rate in (5, 10):
                            defs = [{'id': 'qa-s3-model', 'cost': {'input': 2, 'output': 1, 'tiers': [
                                {'input_tokens_above': 99, 'output': output_rate},
                                {'input_tokens_above': 100, 'output': 100},
                            ]}}]
                            call('providers.update', {'name': 'qa-s3', 'config': {**connection, 'model_defs': defs}})
                            roster = call('providers.catalog', {'view': 'all'})['items']
                            row = next(row for entry in roster if entry['id'] == 'qa-s3'
                                       for row in entry['roster'] if row['id'] == 'qa-s3-model')
                            assert row['cost']['basis'] == 'configured', row
                            assert [tier['min_input_tokens'] for tier in row['cost_tiers']] == [100, 101], row
                            revision_team, revision = run_team(call, f'Tariff revision {output_rate}',
                                                               tariff=(100 * 2 + 12 * output_rate) / 1_000_000)
                            revisions.append((revision_team, revision))
                            assert call('teams.usage', usage_query) == report
                        call('providers.update', {'name': 'qa-s3', 'config': {**connection, 'model_defs': []}})
                member = 'u-usage-member'
                with closing(sqlite3.connect(aleph / 'data' / 'security.db')) as db, db:
                    db.execute("INSERT INTO users (user_id, display_name, role, status, created_at) "
                               "VALUES (?, 'Usage QA member', 'member', 'active', 1700000000)", (member,))
                with paired_web_rpc(server, root, env, aleph, port, member) as call:
                    try:
                        call('teams.usage', {'team_id': team, 'mode': 'team_runs'})
                    except Refused as error:
                        assert 'not found' in error.args[0]['message'].lower(), error
                    else:
                        raise AssertionError('member read the other user’s team usage')
                    member_team, member_report = run_team(call, 'Web member usage QA')
                    web_timing = measure_report(call, {'team_id': member_team, 'mode': 'team_runs'}, member_report)
                    print('Paired Web v1 member read own usage and was denied the other team', flush=True)
                assert gateway.stop() == 0
                gateway.child = None
                with sqlite3.connect(aleph / 'data' / 'state.db') as db:
                    rows = db.execute('''SELECT usage_attempt_id, event_json FROM task_traces
                                         WHERE event_kind = 'provider_usage' AND usage_team_id = ?
                                         ORDER BY id''', (team,)).fetchall()
                assert len(rows) == calls, rows
                assert len({attempt_id for attempt_id, _ in rows}) == calls
                assert all(json.loads(payload)['output_tokens'] == 12 for _, payload in rows)
                with closing(sqlite3.connect(aleph / 'data' / 'state.db')) as db:
                    scope_keys = db.execute('SELECT DISTINCT usage_session_key, usage_coord_task_id FROM task_traces '
                                            'WHERE usage_team_id = ?', (team,)).fetchall()
                session_files = sorted(str(path.relative_to(aleph)) for path in aleph.rglob('metadata.json'))
                (output / 'replay-scopes.json').write_text(json.dumps({'scopes': scope_keys, 'files': session_files}) + '\n')
                gateway.start('reopen.sock', graceful_shutdown=True)
                with desktop_rpc(gateway.endpoint, name='team-usage-replay-qa') as call:
                    replay = call('teams.usage', usage_query)
                    assert replay == report, (report, replay)
                    for revision_team, revision in revisions:
                        replay_revision = call('teams.usage', {'team_id': revision_team, 'mode': 'team_runs'})
                        assert replay_revision == revision, (revision, replay_revision)
                with closing(sqlite3.connect(aleph / 'data' / 'state.db')) as db:
                    replay_rows = db.execute('''SELECT usage_attempt_id, event_json FROM task_traces
                                               WHERE event_kind = 'provider_usage' AND usage_team_id = ?
                                               ORDER BY id''', (team,)).fetchall()
                assert replay_rows == rows, (rows, replay_rows)
                print('Gateway reopen preserved the report and keys', flush=True)
                (output / 'report.json').write_text(json.dumps({'desktop': report, 'web_member': member_report,
                    'desktop_report_timing': desktop_timing, 'web_report_timing': web_timing,
                    'denied_cross_team': True,
                    'tariff_revisions': [revision for _, revision in revisions],
                    'durable_attempts': len(rows), 'replay_matches': True}, indent=2) + '\n')
            finally:
                if gateway.child is not None:
                    gateway.stop()
                provider.shutdown()
                provider.server_close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--configure-tariff', action='store_true')
    args = parser.parse_args()
    run(args.server.resolve(strict=True), args.out.resolve(), args.configure_tariff)


if __name__ == '__main__':
    main()
