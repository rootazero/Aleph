"""Crash an isolated fixture while the model is held. Check recovery, export and deletion."""
import argparse
import base64
from contextlib import closing
from pathlib import Path
import sqlite3
from threading import Event
import time

from auto_mode_gateway import boot, desktop_profile, desktop_rpc, native_endpoint, start_desktop
from research_dual import HOLD, command, target


def counts(home, key):
    [db] = home.rglob('research.sqlite')
    with closing(sqlite3.connect(db.as_uri() + '?mode=ro', uri=True)) as conn:
        return tuple(conn.execute(f'SELECT COUNT(*) FROM {table} WHERE session=?', (key,)).fetchone()[0]
                     for table in ('research_studies', 'research_commands'))


def run(binary, out):
    started, release = Event(), Event()
    executions = []

    def reply(body):
        if 'Usage mode: research' in str(body.get('system')):
            executions.append(time.monotonic())
            started.set()
            assert release.wait(20)
        return 'fixture answer'

    with desktop_profile(out, reply) as (home, _):
        with boot(binary, home, out, 'held', '--desktop-ipc-auto', '--desktop-local',
                  '--desktop-shutdown-stdin') as (child, _):
            try:
                with desktop_rpc(native_endpoint(binary, home, child)) as rpc:
                    sent = rpc('chat.send', dict(mode='research', message=HOLD, stream=True, attachments=[dict(
                        name='notes.txt', mime_type='text/plain', data=base64.b64encode(b'fixture notes').decode())]))
                    session = dict(session_key=sent['session_key'])
                    assert started.wait(10)
                    [study] = rpc('research.list', session)['items']
                    assert study['state'] == 'running' and study['sources'][0]['private']
                child.kill()
                child.wait(timeout=5)
            finally:
                release.set()
        with start_desktop(binary, home, out, name='recovered') as (rpc, _):
            paused = rpc('research.get', target(study))
            assert paused['state'] == 'paused' and paused['budget'] == study['budget'], paused
            edit = command(paused, 'restart-edit', kind='add_question', text='What changed?')
            saved = rpc('research.update', edit)
            assert saved['state'] == 'paused'
        with start_desktop(binary, home, out, name='replayed') as (rpc, _):
            assert rpc('research.update', edit) == saved
            assert rpc('research.get', target(study)) == saved
            assert len(executions) == 1
            assert (rows := counts(home, sent['session_key'])) == (1, 1), rows
            export = rpc('session.export_html', dict(session, format='markdown'))
            [item] = [a for a in rpc('artifacts.summary', session)['items'] if a['filename'] == export['filename']]
            text = rpc('artifacts.read_text', dict(session, id=item['id']))['content']
            assert 'Private research omitted' in text and HOLD not in text and 'fixture notes' not in text
            assert rpc('sessions.delete', session)['deleted']
            assert counts(home, sent['session_key']) == (0, 0)
    print('Restart paused, no replay, command deduplicated, private export withheld, study and receipt purged')


if __name__ == '__main__':
    if not __debug__:
        raise RuntimeError('Research checks require Python assertions')
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('output', type=Path)
    args = parser.parse_args()
    run(args.server.resolve(strict=True), args.output.resolve())
