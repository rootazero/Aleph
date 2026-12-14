"""IPC diagnostic with one plan-free session, varying messages instead of session count."""
import argparse
import asyncio
from contextlib import closing
import json
from pathlib import Path
import shutil
import sqlite3
import time

from provenance import digest, live_executable
from uuid import UUID


def run_id(turn):
    return str(UUID(int=turn))


def key(epoch):
    return f'agent:main:main:s{epoch}'


def verify_messages(history, count):
    if (history['plan'] is not None or history['active_run'] or history['count'] != count
            or history['total'] != count or len(history['messages']) != count):
        raise ValueError('Incomplete or contaminated message control')
    for n, row in enumerate(history['messages']):
        i = n // 2 + 1
        role, content = ('assistant', f'answer-{i}') if n % 2 else ('user', f'message-{i}')
        if (row['role'] != role or row['content'] != content
                or (n % 2 and row.get('run_id') != run_id(i))):
            raise ValueError(f'Wrong message at {n}')


def populate(data, count, seed):
    """Expand a closed real turn, preserving the single provenance event and row IDs."""
    if count < 2 or count % 2 or seed['session_key'] != key(1):
        raise ValueError('Expected even message count and one session')
    folder = data / 'sessions' / key(1)
    transcript = folder / 'transcript.jsonl'
    pair = list(map(json.loads, transcript.read_text().splitlines()))
    meta = folder / 'metadata.json'
    metadata = json.loads(meta.read_text())
    with closing(sqlite3.connect(data / 'sessions.db')) as db, db:
        events = db.execute('SELECT session_id, seq, turn_id, event_type, payload_json, created_at '
                            'FROM session_events ORDER BY seq').fetchall()
        if (len(pair) != 2 or [e[3] for e in events] != ['seed_provenance', 'turn_started',
                'user_message', 'run_started', 'assistant_message', 'run_finished', 'assistant_run_meta']):
            raise ValueError('Unexpected seed layout')
        db.execute('DELETE FROM session_events WHERE seq > 1')
        with transcript.open('w') as dest:
            for i in range(1, count // 2 + 1):
                shift = (i - 1) * (len(events) - 1)
                replace = {seed['run_id']: run_id(i), 'seed-message': f'message-{i}',
                           'seed-answer': f'answer-{i}'}
                for _, seq, turn, _, _, _ in events:
                    if turn:
                        replace[turn] = str(UUID(int=(seq << 64) + i))

                def rewrite(raw):
                    for old, new in replace.items():
                        raw = raw.replace(old, new)
                    return raw

                for row, seq in zip(pair, (3, 5), strict=True):
                    print(rewrite(json.dumps(dict(row, id=f'{key(1)}:{seq + shift}'))), file=dest)
                db.executemany('INSERT INTO session_events '
                               '(session_id,seq,turn_id,event_type,payload_json,created_at) VALUES (?,?,?,?,?,?)',
                               [(sid, seq + shift, replace.get(turn), kind, rewrite(body), at)
                                for sid, seq, turn, kind, body, at in events[1:]])
        metadata.update(message_count=count, last_message_preview=f'answer-{count // 2}')
        meta.write_text(json.dumps(metadata))


def measure(server, output, repeats):
    import sys
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    from chat_session_activity import desktop_profile, start_desktop, ipc_tmpdir, finished

    if repeats < 1:
        raise ValueError('No measurements requested')
    output.mkdir(parents=True)
    sizes = [10, 100, 1000]
    (output / 'intent.json').write_text(json.dumps(dict(server=digest(server), sizes=sizes,
        repeats=repeats, sessions=1, history_limit='full', clock='monotonic_ns', driver=digest(Path(__file__)))))
    with desktop_profile(output / 'seed', lambda _: 'seed-answer') as (home, _), ipc_tmpdir(home) as tmp:
        with start_desktop(server, home, output / 'seed', tmpdir=tmp) as (local, _):
            seed = local('chat.send', dict(message='seed-message', mode='code', stream=True))

            async def call(method, params):
                return local(method, params)

            asyncio.run(finished(call, seed))
        with (output / 'samples.jsonl').open('x') as dest:
            for count in sizes:
                out = output / str(count)
                with desktop_profile(out, lambda _: 'unexpected') as (profile, _), ipc_tmpdir(profile) as short:
                    data = profile / 'data'
                    data.mkdir()
                    shutil.copytree(home / 'data/sessions', data / 'sessions')
                    for item in (home / 'data').glob('sessions.db*'):
                        shutil.copyfile(item, data / item.name)
                    populate(data, count, seed)
                    with start_desktop(server, profile, out, tmpdir=short) as (rpc, process):
                        live_executable(process.pid, server)
                        for i in range(repeats + 1):
                            start = time.monotonic_ns()
                            history = rpc('chat.history', dict(session_key=key(1)))
                            elapsed = time.monotonic_ns() - start
                            verify_messages(history, count)
                            print(json.dumps(dict(pid=process.pid, messages=count, first=i == 0,
                                                  index=i, elapsed_ns=elapsed)), file=dest, flush=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--repeats', type=int, default=20)
    args = parser.parse_args()
    measure(args.server.resolve(), args.output.resolve(), args.repeats)
