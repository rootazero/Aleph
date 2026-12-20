"""Exercise desktop handoff and the shared Main route on an isolated Gateway."""

import ast
from contextlib import closing, contextmanager
import hashlib
from http.client import HTTPConnection
from itertools import count
import json
from pathlib import Path
import re
import sqlite3
import tempfile
from types import SimpleNamespace
import unittest
import uuid

import test_handoff_live as live


@contextmanager
def web(gateway):
    from session_plan.run import rpc, session
    with session(f'ws://127.0.0.1:{gateway.port}/ws') as ws:
        ids = count(2)
        yield lambda method, **params: rpc(ws, method, params, next(ids))


def stored_sessions(gateway, backend):
    data = gateway.root / 'aleph/data'
    if backend == 'sqlite':
        with closing(sqlite3.connect((data / 'sessions.db').as_uri() + '?mode=ro', uri=True)) as db:
            return dict(db.execute('SELECT key, state FROM sessions'))
    rows = [json.loads(path.read_text()) for path in (data / 'sessions').glob('*/metadata.json')]
    return {row['key']: row.get('state') for row in rows}


def main_reservation(gateway, backend):
    data = gateway.root / 'aleph/data'
    base = 'agent:main:main'
    if backend == 'sqlite':
        with closing(sqlite3.connect((data / 'sessions.db').as_uri() + '?mode=ro', uri=True)) as db:
            row = db.execute('SELECT epoch FROM session_epoch_reservations WHERE base_key = ?',
                             (base,)).fetchone()
            return row[0] if row else None
    path = data / 'sessions/.epoch-reservations' / hashlib.sha256(base.encode()).hexdigest()
    return int(path.read_text())


def check_shared_main(before, keys):
    shared = [key for key in keys if key == 'agent:main:main' or key.startswith('agent:main:main:s')]
    if shared != [before]:
        raise AssertionError(f'shared Main route changed: {before} -> {shared}')


def new_chat(chat):
    chat.key = chat.revision = None
    chat.agent = 'main'
    chat.turns, chat.ids = [], []


class LifecycleOracleTests(unittest.TestCase):
    def test_wrong_channel_epoch_or_replaced_message_id(self):
        channel = 'agent:main:main:s1'
        desktop = 'agent:main:desktop.fixture'
        check_shared_main(channel, [channel, desktop])
        for wrong in ([desktop], ['agent:explore:main:s1', desktop], [channel, 'agent:main:main:s2']):
            with self.subTest(keys=wrong), self.assertRaisesRegex(AssertionError, 'shared Main'):
                check_shared_main(channel, wrong)
        turns = [live.Turn('old', 'main', 'reply', 'run')]
        rows = [dict(role='user', content='old', message_id='user'),
                dict(role='assistant', content='reply', message_id='original',
                     author_agent_id='main', run_id='run')]
        ids = live.check_history(rows, turns, [])
        rows[1]['message_id'] = 'replacement'
        with self.assertRaisesRegex(AssertionError, 'history identity'):
            live.check_history(rows, turns, ids)

    def test_unmaterialized_main_reservation(self):
        key = 'agent:main:main:s1'
        shared = dict(session_key=key, session=dict(agent_id='main'), messages=[dict(content='old')])
        with tempfile.TemporaryDirectory() as directory:
            gateway = SimpleNamespace(root=Path(directory))
            chat = SimpleNamespace(gateway=gateway, call=lambda method, params: shared)
            data = gateway.root / 'aleph/data'
            reservations = data / 'sessions/.epoch-reservations'
            reservations.mkdir(parents=True)
            reservation = reservations / hashlib.sha256(b'agent:main:main').hexdigest()
            metadata = data / 'sessions/fixture/metadata.json'
            metadata.parent.mkdir()
            metadata.write_text(json.dumps(dict(key=key, state='active')))
            reservation.write_text('1')
            with closing(sqlite3.connect(data / 'sessions.db')) as db:
                db.execute('CREATE TABLE sessions (key TEXT, state TEXT)')
                db.execute("INSERT INTO sessions VALUES (?, 'active')", (key,))
                db.execute('CREATE TABLE session_epoch_reservations (base_key TEXT, epoch INTEGER)')
                db.execute("INSERT INTO session_epoch_reservations VALUES ('agent:main:main', 1)")
                db.commit()
                checks = LifecycleTests()
                for backend in live.BACKENDS:
                    checks.check_channel(chat, backend, shared, 'fixture')
                reservation.write_text('2')
                db.execute('UPDATE session_epoch_reservations SET epoch = 2')
                db.commit()
                for backend in live.BACKENDS:
                    with self.subTest(backend=backend), self.assertRaisesRegex(AssertionError, 'reservation'):
                        checks.check_channel(chat, backend, shared, 'fixture')

    def test_independent_successor(self):
        key = 'agent:explore:desktop.61'
        successor = 'agent:explore:desktop:chat:61:s1'
        checks = LifecycleTests()
        with self.subTest(case='canonical'):
            checks.check_successor(key, successor, independent=True)
        for old, new in [(key, key + ':s1'), (key, 'agent:explore:desktop:chat:62:s1'),
                         ('agent:main:desktop.61', 'agent:main:desktop:chat:61:s1'),
                         ('agent:explore:desktop.6', 'agent:explore:desktop:chat:6:s1')]:
            with self.subTest(old=old, new=new), self.assertRaises(AssertionError):
                checks.check_successor(old, new, independent=True)

    def test_history_must_be_readable_then_deleted_on_both_connections(self):
        chat = live.LiveTests()
        chat.key = 'agent:main:desktop.61'
        messages = [dict(content='old')]
        page = dict(session_key=chat.key, session=dict(session_key=chat.key), messages=messages)
        checks = LifecycleTests()

        def missing(method, **params):
            raise RuntimeError({'code': -32009, 'message': 'session not found'})

        def missing_desktop(method, params):
            raise RuntimeError("chat.history failed: {'code': -32009, 'message': 'session not found'}")

        def wrong_error(method, params):
            raise RuntimeError("chat.history failed: {'code': -32601, 'message': 'expected -32009'}")

        chat.call = lambda method, params: page
        checks.check_readable(lambda method, **params: page, chat, messages)
        with self.subTest(case='wrong Web history'), self.assertRaises(AssertionError):
            checks.check_readable(lambda method, **params: dict(page, messages=[]), chat, messages)
        with self.subTest(case='stale desktop snapshot'), self.assertRaises(AssertionError):
            checks.check_deleted_history(missing, chat)
        chat.call = wrong_error
        with self.subTest(case='wrong desktop code'), self.assertRaises(AssertionError):
            checks.check_deleted_history(missing, chat)
        chat.call = missing_desktop
        checks.check_deleted_history(missing, chat)
        with self.subTest(case='stale Web snapshot'), self.assertRaises(AssertionError):
            checks.check_deleted_history(lambda method, **params: page, chat)


@unittest.skipUnless(live.SERVER, 'set ALEPH_TEST_SERVER to a real aleph-server binary')
class LifecycleTests(unittest.TestCase):
    def test_lifecycle_and_channel_isolation(self):
        for backend in live.BACKENDS:
            chat = live.LiveTests()
            with self.subTest(backend=backend), chat.session(backend, classic=True):
                shared = chat.turn('sharedroute', independent=False)
                channel = shared['session_key']
                self.assertEqual(channel, 'agent:main:main:s1')
                self.check_channel(chat, backend, shared, 'shared first turn')
                new_chat(chat)
                chat.turn('firstmarker')
                self.assertNotEqual(channel, chat.key)
                self.check_channel(chat, backend, shared, 'independent first turn')
                chat.switch(live.B)
                self.check_channel(chat, backend, shared, 'switch')
                chat.turn('secondmarker')
                self.check_channel(chat, backend, shared, 'after switch reply')
                self.lifecycle(chat, backend, shared)

    def check_channel(self, chat, backend, shared, stage):
        key = shared['session_key']
        states = stored_sessions(chat.gateway, backend)
        check_shared_main(key, states)
        with self.subTest(stage=stage):
            self.assertEqual(main_reservation(chat.gateway, backend), 1, 'shared Main reservation changed')
        self.assertNotEqual(states[key], 'stopped')
        page = chat.call('chat.history', dict(session_key=key, scrollback={}))
        self.assertEqual(page['session_key'], key)
        self.assertEqual(page['session']['agent_id'], 'main')
        self.assertEqual(page['messages'], shared['messages'])

    def test_ordinary_lifecycle_control(self):
        for backend in live.BACKENDS:
            chat = live.LiveTests()
            with self.subTest(backend=backend), chat.session(backend, classic=True):
                chat.turn('firstmarker', independent=False)
                shared = chat.turn('secondmarker', independent=False)
                self.check_channel(chat, backend, shared, 'ordinary reply')
                self.lifecycle(chat, backend, None)

    def lifecycle(self, chat, backend, shared):
        others = [shared['session_key']] if shared else []
        key = chat.key
        renamed = chat.call('sessions.set_topic', dict(session_key=key, topic='Lifecycle title'))
        self.assertTrue(renamed['updated'])
        self.assertEqual(renamed['session_key'], key)
        before = chat.history(scrollback={})['messages']
        self.assertEqual(chat.gateway.stop(), 0)
        chat.gateway.start('reopened.sock', graceful_shutdown=True)
        with chat.desktop() as chat.call, web(chat.gateway) as call:
            rows = call('sessions.list')['sessions']
            self.assertCountEqual([r['key'] for r in rows], [key, *others])
            self.assertEqual([r['key'] for r in rows if r.get('topic') == 'Lifecycle title'], [key])
            page = self.check_readable(call, chat, before)
            if shared:
                self.check_channel(chat, backend, shared, 'reopened')
                chat.binding(page['session']['agent_binding'])
                self.assertEqual(live.check_history(page['messages'], chat.turns, chat.ids), chat.ids)
            latest = chat.turn('restartmarker', independent=bool(shared))
            self.check_archive(call, chat)
            self.check_export(call, chat)
            self.assertEqual(self.archived_keys(call), [])
            archived = call('memory.sessions.update_compression', session_id=key, status='archived')
            self.assertTrue(archived['success'])
            self.assertEqual(self.archived_keys(call), [key])
            self.check_readable(call, chat, latest['messages'])
            deleted = call('sessions.delete', session_key=key)
            self.assertTrue(deleted['deleted'])
            self.assertEqual(deleted['session_key'], key)
            self.check_deleted(call, chat, others)
        self.assertEqual(chat.gateway.stop(), 0)
        chat.gateway.start('deleted.sock', graceful_shutdown=True)
        with chat.desktop() as chat.call, web(chat.gateway) as call:
            self.check_deleted(call, chat, others)
            self.assertNotIn(key, stored_sessions(chat.gateway, backend))
            if backend == 'file':
                archive = chat.gateway.root / 'aleph/data/sessions/.archive'
                self.assertEqual([json.loads(p.read_text())['key'] for p in archive.glob('*/*/metadata.json')],
                                 [key])
            if shared:
                self.check_channel(chat, backend, shared, 'deleted and reopened')

    def check_readable(self, call, chat, before):
        page = chat.history(scrollback={})
        self.assertEqual(page['messages'], before)
        browser = call('chat.history', session_key=chat.key, scrollback={})
        self.assertEqual(browser['session_key'], chat.key)
        self.assertEqual(browser['session']['session_key'], chat.key)
        self.assertEqual(browser['messages'], before)
        return page

    def archived_keys(self, call):
        rows = call('memory.sessions.list', compression_status='archived')['sessions']
        for row in rows:
            self.assertEqual(row['compression_status'], 'archived')
        return [row['session_id'] for row in rows]

    def check_archive(self, call, chat):
        archive = call('memory.sessions.get', session_id=chat.key)
        self.assertEqual(archive['metadata']['session_id'], chat.key)
        for turn in chat.turns:
            self.assertIn(turn.prompt, archive['transcript'])
            self.assertIn(turn.answer, archive['transcript'])
            results = call('memory.sessions.search', query=turn.prompt)['results']
            self.assertEqual([hit['session_id'] for hit in results], [chat.key])
            self.assertEqual(results[0]['metadata']['session_id'], chat.key)
            self.assertIn(turn.prompt, results[0]['snippet'])

    def check_export(self, call, chat):
        receipt = call('session.export_html', session_key=chat.key, format='markdown',
                       idempotency_key=str(uuid.uuid4()))
        self.assertTrue(receipt['url'].startswith('/artifact/'))
        with closing(HTTPConnection('127.0.0.1', chat.gateway.port, timeout=5)) as client:
            client.request('GET', receipt['url'])
            response = client.getresponse()
            self.assertEqual(response.status, 200)
            data = response.read()
        self.assertEqual(len(data), receipt['size'])
        sections = data.decode().split('\n## ')[1:]
        self.assertEqual([s.partition('\n')[2].strip() for s in sections],
                         [text for _, text in live.conversation(chat.turns)])

    def check_deleted_history(self, call, chat):
        with self.assertRaises(RuntimeError) as caught:
            call('chat.history', session_key=chat.key, scrollback={})
        self.assertEqual(caught.exception.args[0]['code'], -32009, 'Web chat.history')
        with self.assertRaises(RuntimeError) as caught:
            chat.history(scrollback={})
        method, _, payload = str(caught.exception).partition(' failed: ')
        self.assertEqual(method, 'chat.history')
        self.assertEqual(ast.literal_eval(payload)['code'], -32009, 'Desktop chat.history')

    def check_deleted(self, call, chat, others):
        self.assertCountEqual([r['key'] for r in call('sessions.list')['sessions']], others)
        self.assertEqual(self.archived_keys(call), [])
        self.check_deleted_history(call, chat)
        for method, params in [('memory.sessions.get', dict(session_id=chat.key)),
                               ('session.export_html', dict(session_key=chat.key, format='markdown',
                                                            idempotency_key=str(uuid.uuid4())))]:
            with self.assertRaises(RuntimeError) as caught:
                call(method, **params)
            self.assertEqual(caught.exception.args[0]['code'], -32009, method)
        for turn in chat.turns:
            self.assertEqual(call('memory.sessions.search', query=turn.prompt)['results'], [])

    def test_new_chat_and_explicit_new(self):
        self.exercise_new(independent=True)

    def test_ordinary_new_control(self):
        self.exercise_new(independent=False)

    def exercise_new(self, independent):
        for backend in live.BACKENDS:
            chat = live.LiveTests()
            with self.subTest(backend=backend), chat.session(backend, classic=True):
                chat.agent = live.B
                original = chat.turn('loopowner', independent=independent)
                key = chat.key
                started = chat.call('loop.wakeup.manage', dict(action='start', session=key,
                                                             prompt='fixturewakeup', interval='2h'))
                self.assertTrue(started['success'])
                loop = started['row']['key']
                self.assertEqual(loop['session_id'], key)
                self.check_loop(chat, loop, 'active')
                new_chat(chat)
                chat.turn('ordinarynew', independent=independent)
                self.assertNotEqual(chat.key, key)
                self.assertCountEqual([r['key'] for r in chat.call('sessions.list', {})['sessions']],
                                      [key, chat.key])
                self.check_loop(chat, loop, 'active')
                self.assertNotEqual(stored_sessions(chat.gateway, backend)[key], 'stopped')
                with web(chat.gateway) as call:
                    old = call('chat.history', session_key=key, scrollback={})
                    self.assertEqual(old['messages'], original['messages'])
                    result = call('sessions.new', session_key=key, topic='Closing topic')
                    self.assertEqual(result['old_session_key'], key)
                    successor = result['new_session_key']
                    self.check_successor(key, successor, independent)
                    self.check_loop(chat, loop, 'stopped')
                    self.assertEqual(stored_sessions(chat.gateway, backend)[key], 'stopped')
                    sessions = call('sessions.list')['sessions']
                    self.assertCountEqual([r['key'] for r in sessions], [key, chat.key, successor])
                    self.assertEqual([r['key'] for r in sessions if r.get('topic') == 'Closing topic'], [key])
                    page = call('chat.history', session_key=successor)
                    self.assertEqual(page['session']['agent_id'], live.B)
                    self.assertEqual(page['messages'], [])

    def check_successor(self, key, successor, independent):
        if independent:
            match = re.fullmatch(r'agent:([^:]+):desktop\.((?:[0-9a-f]{2})+)', key)
            self.assertIsNotNone(match, key)
            agent, chat_id = match.groups()
            self.assertEqual(agent, live.B)
            self.assertEqual(successor, f'agent:{agent}:desktop:chat:{chat_id}:s1')
        else:
            self.assertEqual(successor, f'agent:{live.B}:main:s2')

    def check_loop(self, chat, loop, status):
        rows = chat.call('loop.list', {})['rows']
        self.assertEqual([(r['key'], r['status'], r['prompt']) for r in rows],
                         [(loop, status, 'fixturewakeup')])
