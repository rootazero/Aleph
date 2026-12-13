"""Repeated cold Core starts on copies of the same completed chat history fixture."""
import hashlib
import json
import math
import shutil
import sqlite3
import time
import uuid
from collections import Counter
from contextlib import closing
from pathlib import Path
from statistics import median

from auto_mode_gateway import desktop_profile, start_desktop


def run_id(epoch):
    return str(uuid.UUID(int=epoch))


def key(epoch):
    return f'agent:main:main:s{epoch}'


def populate(data, count, seed):
    """Clone an offline single-turn fixture, keeping the transcript and event log in sync."""
    source = data / 'sessions' / key(1)
    meta = (source / 'metadata.json').read_text()
    transcript = (source / 'transcript.jsonl').read_text()
    with closing(sqlite3.connect(data / 'sessions.db')) as db, db:
        events = db.execute('SELECT session_id, seq, turn_id, event_type, payload_json, created_at '
                            'FROM session_events ORDER BY seq').fetchall()
        assert {row[3] for row in events} >= {'user_message', 'assistant_message', 'run_finished'}
        assert len({row[0] for row in events}) == 1 and json.loads(events[0][0])['epoch'] == 1
        turns = {row[2] for row in events if row[2]}
        db.execute('DELETE FROM session_events')
        for epoch in range(1, count + 1):
            folder = data / 'sessions' / key(epoch)
            folder.mkdir(exist_ok=True)
            replacements = {seed['run_id']: run_id(epoch), key(1): key(epoch),
                            'seed-message': f'message-{epoch}', 'seed-answer': f'answer-{epoch}'}
            for index, turn in enumerate(sorted(turns), 1):
                replacements[turn] = str(uuid.UUID(int=(index << 64) + epoch))

            def rewrite(text, replacements=replacements):
                for old, new in replacements.items():
                    text = text.replace(old, new)
                return text

            (folder / 'metadata.json').write_text(rewrite(meta))
            (folder / 'transcript.jsonl').write_text(rewrite(transcript))
            session_id = json.dumps({**json.loads(events[0][0]), 'epoch': epoch}, separators=(',', ':'))
            db.executemany('INSERT INTO session_events (session_id,seq,turn_id,event_type,payload_json,created_at) '
                           'VALUES (?,?,?,?,?,?)', [(session_id, seq, replacements.get(turn), kind, rewrite(body), at)
                                                   for _, seq, turn, kind, body, at in events])


def peak_kib(pid):
    status = Path(f'/proc/{pid}/status')
    if status.exists():
        for line in status.read_text().splitlines():
            if line.startswith('VmHWM:'):
                return int(line.split()[1])
    return None


def measure(server, output, data, count):
    samples = {'cold_list': [], 'update': [], 'switch': []}
    calls = Counter()
    digest = hashlib.sha256()
    expected = {key(n): run_id(n) for n in range(1, count + 1)}
    topics = {}

    def call(method, params):
        calls[method] += 1
        return local(method, params)

    def verify(listing):
        rows = listing['sessions']
        assert len(rows) == count and {r['key']: r['last_run']['run_id'] for r in rows} == expected
        for row in rows:
            assert row['message_count'] == 2 and row['mode'] == 'code', row
            if row['key'] in topics:
                assert row['topic'] == topics[row['key']], row
        # Ordering can break ties at second resolution. Compare results by session identity.
        snapshot = sorted((r['key'], r['topic'], r['last_run']['disposition'], r.get('activity')) for r in rows)
        digest.update(json.dumps(snapshot, sort_keys=True).encode())

    with desktop_profile(output, lambda _: 'unexpected request') as (home, _):
        # One round issues 221 measured RPCs on the same local connection.
        with (home / 'config.toml').open('a') as config:
            config.write('\n[gateway.rate_limit.rpc_default]\nmax_requests = 300\n')
        target = home / 'data'
        target.mkdir()
        shutil.copytree(data / 'sessions', target / 'sessions')
        shutil.copyfile(data / 'sessions.db', target / 'sessions.db')
        with start_desktop(server, home, output) as (local, process):
            start = time.perf_counter_ns()
            listing = call('sessions.list', {})
            samples['cold_list'].append(time.perf_counter_ns() - start)
            verify(listing)
            for index in range(100):
                session = key(1 + (index * 37) % count)
                topics[session] = f'update-{index}'
                start = time.perf_counter_ns()
                result = call('sessions.set_topic', {'session_key': session, 'topic': topics[session]})
                listing = call('sessions.list', {})
                samples['update'].append(time.perf_counter_ns() - start)
                assert result['updated'] and result['session_key'] == session
                verify(listing)
                if index % 5 == 4:
                    epoch = 1 + (index // 5 * 73) % count
                    start = time.perf_counter_ns()
                    history = call('chat.history', {'session_key': key(epoch)})
                    samples['switch'].append(time.perf_counter_ns() - start)
                    assert history['session_key'] == key(epoch) and not history['active_run']
                    user, assistant = history['messages']
                    assert user['content'] == f'message-{epoch}' and assistant['content'] == f'answer-{epoch}'
                    assert assistant['run_id'] == run_id(epoch)
                    digest.update(json.dumps([user['content'], assistant['content'], assistant['run_id'],
                                              history.get('outcome')], sort_keys=True).encode())
            rss = peak_kib(process.pid)
    return {'server': str(server), 'samples_ns': samples, 'rpc_counts': calls, 'peak_rss_kib': rss,
            'sql_count': None, 'result_sha256': digest.hexdigest()}


def stats(samples):
    values = sorted(samples)
    return {'n': len(values), 'median': median(values), 'p95': values[math.ceil(.95 * len(values)) - 1],
            'min': values[0], 'max': values[-1]}


def benchmark(servers, output, data, seed, sizes, rounds):
    report = {'scope': 'Desktop IPC, cold first list, set_topic + list per update, history per switch',
              'sql_count': None, 'sql_note': 'Server exposes no SQL statement counter', 'sizes': {}}
    for count in sizes:
        fixture = data.parent / f'fixture-{count}'
        fixture.mkdir()
        shutil.copytree(data / 'sessions', fixture / 'sessions')
        # Shutdown can leave the seed database's schema and events in its WAL.
        with closing(sqlite3.connect(data / 'sessions.db')) as source, \
                closing(sqlite3.connect(fixture / 'sessions.db')) as destination:
            source.backup(destination)
        populate(fixture, count, seed)
        results = {label: [] for label in servers}
        for index in range(rounds):
            order = list(servers) if index % 2 == 0 else list(reversed(servers))
            for label in order:
                path = output / f'{count}-{index+1}-{label}'
                receipt = measure(servers[label], path, fixture, count)
                (path / 'samples.json').write_text(json.dumps(receipt, indent=2) + '\n')
                results[label].append(receipt)
                print(count, index + 1, label, receipt['rpc_counts'], receipt['peak_rss_kib'], flush=True)
        hashes = {r['result_sha256'] for runs in results.values() for r in runs}
        assert len(hashes) == 1, f'Different results at size {count}, comparison invalid: {hashes}'
        summary = {'result_sha256': hashes.pop()}
        for label, runs in results.items():
            timings = {op: stats([v for r in runs for v in r['samples_ns'][op]]) for op in runs[0]['samples_ns']}
            summary[label] = {'server': str(servers[label]), 'latency_ns': timings,
                              'rpc_counts': sum((r['rpc_counts'] for r in runs), Counter()),
                              'peak_rss_kib': [r['peak_rss_kib'] for r in runs]}
        report['sizes'][count] = summary
        (output / 'benchmark.json').write_text(json.dumps(report, indent=2) + '\n')
