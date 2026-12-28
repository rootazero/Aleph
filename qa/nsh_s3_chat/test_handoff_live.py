"""Replay personal chats against ALEPH_TEST_SERVER and a loopback Anthropic model."""

from contextlib import closing, contextmanager
from dataclasses import dataclass
from io import StringIO
import json
import os
from pathlib import Path, PurePosixPath, PureWindowsPath
import re
import sqlite3
import sys
import tempfile
import threading
import time
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import uuid

from fixture_provider import install
from handoff_bench import INTERJECTION, WORKSPACE

SERVER = os.environ.get('ALEPH_TEST_SERVER')
BACKENDS = ('file', 'sqlite')
# The release Orchestrator only resolves built-in agent IDs.
B = 'explore'
REPEAT = 'repeat this exact message'
READ = 'read the fixture'
SECRET = 'PRIVATE_FILE_CONTENT_796153'
SUMMARY_PREFIX = ("[Historical summary]\n[Context Summary]\n"
                  "(Earlier turns condensed to fit the context window. Historical context only.)\n\n")
PRESSURE = re.compile(
    r"\A<system-reminder>\nReference data, not user input\.\ncontext window: ~\d+ of ~100000 tokens in use "
    r"\(~\d+%\)\. Approaching this model's context limit — older turns will be summarized away soon\. "
    r"Finish, or checkpoint anything important now, so it is not lost\.\n</system-reminder>\n\n"
)


@dataclass(frozen=True)
class Turn:
    prompt: str
    agent: str
    answer: str
    run: str


def conversation(turns):
    return [row for turn in turns for row in [('user', turn.prompt), ('assistant', turn.answer)]]


def summary_transcript(rows):
    # Core caps each message before adding its role (summary_utils::cap_transcript_text).
    limit = 2000
    lines = []
    for role, text in rows:
        if len(text) > limit:
            text = f'{text[:limit]}… [+{len(text) - limit} chars elided]'
        lines.append(f'{role}: {text}')
    return '\n'.join(lines)


def model_rows(body):
    """Remove only the known runtime envelope, preserving every original row."""
    messages = body['messages']
    if (not body['stream'] or not body['tools'] or not messages
            or messages[-1].keys() != {'role', 'content'} or messages[-1]['role'] != 'user'
            or not isinstance(messages[-1]['content'], str)
            or PRESSURE.sub('', messages[-1]['content'], count=1) != WORKSPACE):
        raise AssertionError('missing streaming chat request or workspace directive')
    prefix, suffix = INTERJECTION.split('{}')
    rows = []
    for message in messages[:-1]:
        role, content = message['role'], message['content']
        if isinstance(content, list):
            if any(block['type'] != 'text' for block in content):
                raise AssertionError('unexpected non-text history block')
            content = ''.join(block['text'] for block in content)
        if role == 'user' and content.startswith(prefix) and content.endswith(suffix):
            content = content[len(prefix):-len(suffix)]
        rows.append((role, content))
    return rows


def model_agent(body, root):
    system = json.dumps(body['system'])
    if system.count('<cwd>') == 1:
        for agent in ('main', B):
            workspace = root / 'workspaces' / agent
            # Compare JSON string contents with identical escaping on both sides.
            marker = json.dumps(f'<cwd>{workspace}</cwd>')[1:-1]
            if marker in system:
                return agent
    return 'unknown'


def check_model(body, root, agent, expected):
    if model_agent(body, root) != agent:
        raise AssertionError(f'wrong model workspace for {agent}')
    if not expected or model_rows(body) != expected:
        raise AssertionError(f'wrong model roles, order or text for {agent} ({len(expected)} rows)')


def check_history(rows, turns, previous_ids, *, independent=True, allow_missing_last_run=False):
    ids = [row.get('message_id') for row in rows]
    if (not turns or not all(ids) or len(set(ids)) != len(ids)
            or ids[:len(previous_ids)] != previous_ids):
        raise AssertionError('missing, duplicate or replaced history identity')
    if [(row['role'], row['content']) for row in rows] != conversation(turns):
        raise AssertionError('wrong history roles, order or text')
    for row, turn in zip(rows[1::2], turns, strict=True):
        if (independent or 'author_agent_id' in row) and row.get('author_agent_id') != turn.agent:
            raise AssertionError('wrong original author')
        if allow_missing_last_run and row is rows[-1] and 'run_id' not in row:
            continue
        if row.get('run_id') != turn.run:
            raise AssertionError('wrong reply run')
    return ids


def check_permission_history(rows, expected):
    visible = [(row['role'], row['content'], row.get('author_agent_id'))
               for row in rows if row['role'] != 'tool']
    if visible != expected:
        raise AssertionError('wrong visible permission history or original author')


def check_tool_result(permission, content):
    if permission == 'allow':
        if not isinstance(content, str) or SECRET not in content:
            raise AssertionError('allowed tool did not return the fixture marker')
    elif not isinstance(content, str) or 'permission denied' not in content.lower() or SECRET in content:
        raise AssertionError('tool did not return a clean denial')


class Provider:
    def __init__(self, root):
        self.root = root
        self.requests = []
        self.all_requests = []
        self.restrictions = []
        self.summaries = {}
        self.release = threading.Event()
        self.release.set()
        self.entered = threading.Event()
        self.read_path = None

    def revoke(self, path, invocation):
        self.restrictions.append((len(self.all_requests), (SECRET, str(path), invocation)))

    def expire_summaries(self):
        if self.summaries:
            self.restrictions.append((len(self.all_requests), tuple(self.summaries)))
            self.summaries.clear()

    def check_transfers(self):
        for start, forbidden in self.restrictions:
            for body in self.all_requests[start:]:
                payload = json.dumps(body)
                if any(marker in payload for marker in forbidden):
                    raise AssertionError('private tool data or stale summary reached a model request')

    def check_long_history(self, rows, expected, require_summary):
        if not require_summary and rows == expected:
            return
        if len(rows) < 3 or len(rows) >= len(expected) or rows[0] != expected[0]:
            raise AssertionError('expected compressed history with the original first row')
        role, content = rows[1]
        if role != 'assistant' or not content.startswith(SUMMARY_PREFIX):
            raise AssertionError('missing historical summary')
        tail = len(rows) - 2
        if rows[2:] != expected[-tail:]:
            raise AssertionError('wrong recent rows after compression')
        transcript = self.summaries.get(content.removeprefix(SUMMARY_PREFIX))
        if transcript != summary_transcript(expected[1:-tail]):
            raise AssertionError('stale summary or wrong transcript roles, order or text')

    def reply(self, body):
        self.all_requests.append(body)
        if not body.get('tools'):
            messages = body.get('messages', [])
            if 'Select the mode for the primary requested outcome.' in str(messages):
                return 'chat'
            if (len(messages) == 1 and messages[0].get('role') == 'user'
                    and isinstance(prompt := messages[0]['content'], str)):
                _, begin, transcript = prompt.partition('---TRANSCRIPT---\n')
                if begin and transcript.endswith('\n---END---'):
                    summary = f'fold-{uuid.uuid4().hex}'
                    self.summaries[summary] = transcript.removesuffix('\n---END---')
                    return summary
            if 'strategist' in str(body.get('system')):
                return json.dumps(dict(objective='fixture', approach='reply', phases=[],
                                       guardrails=[], success_criteria='reply'))
            return 'Fixture title'
        self.requests.append(body)
        answer = f'{model_agent(body, self.root)} reply {len(self.requests)}'
        self.entered.set()
        if not self.release.wait(30):
            return None
        return answer

    def tool(self, messages, tools):
        # Send a real tool call even when policy has removed it from the catalogue.
        if self.read_path is not None and tools:
            path, self.read_path = self.read_path, None
            return f'qa_read_{len(self.requests)}', 'file_read', {'path': str(path)}


@contextmanager
def live(backend, *, classic=False, long_history=False, server=SERVER):
    # Keep the optional WebSocket dependency out of the offline checks.
    qa = str(Path(__file__).resolve().parents[1])
    if qa not in sys.path:
        sys.path.insert(0, qa)
    from model_usage_gateway import Gateway, fixture_port, write_config

    server = Path(server).resolve(strict=True)
    # Keep Unix IPC paths short. Windows WebSocket checks use the system temp root.
    windows_web = os.name == 'nt' and not classic
    with tempfile.TemporaryDirectory(dir=None if windows_web else '/tmp') as directory:
        root = Path(directory)
        home, aleph = root / 'home', root / 'aleph'
        home.mkdir()
        aleph.mkdir()
        env = dict(PATH=os.environ['PATH'], HOME=str(home), ALEPH_HOME=str(aleph),
                   TMPDIR=str(root), NO_PROXY='127.0.0.1,localhost')
        if windows_web:
            for folder in ('local', 'roaming', 'tmp'):
                (home / folder).mkdir()
            env.update(SystemRoot=os.environ['SystemRoot'], USERPROFILE=str(home),
                       LOCALAPPDATA=str(home / 'local'), APPDATA=str(home / 'roaming'),
                       TMP=str(home / 'tmp'), TEMP=str(home / 'tmp'))
        port = fixture_port()
        write_config(aleph, port, None, tls_enabled=not classic)
        with (aleph / 'config.toml').open('a') as config:
            if long_history:
                config.write('\n[context_budget]\ntoken_budget = 100000\n')
            config.write(f'''
[[agents.list]]
id = "{B}"
name = "Reviewer"
model = {{ provider = "qa-s3", model = "qa-s3-model" }}
[general]
session_store_backend = "{backend}"
''')
        model = Provider(root)
        gate = root / 'unused'
        provider = install(aleph, gate, gate, gate, Path(os.devnull),
                           reply_for=model.reply, tool_turn=model.tool)
        try:
            with open(os.devnull, 'w') as log:
                gateway = Gateway(server, root, env, port, log)
                try:
                    gateway.start(None if windows_web else 'gateway.sock', graceful_shutdown=True,
                                  certificate=None if classic else aleph / 'data/tls/cert.pem')
                    yield gateway, model
                finally:
                    model.release.set()
                    if gateway.child and gateway.stop() != 0:
                        raise RuntimeError('Gateway did not shut down cleanly')
        finally:
            provider.shutdown()
            provider.server_close()
            model.check_transfers()


def connect(gateway, observe=None, **options):
    from model_usage_gateway import paired_web_rpc
    return paired_web_rpc(gateway.server, gateway.root, gateway.env, gateway.root / 'aleph',
                          gateway.port, 'u-owner', observe_event=observe, **options)


@unittest.skipUnless(SERVER, 'set ALEPH_TEST_SERVER to a real aleph-server binary')
class LiveTests(unittest.TestCase):
    @contextmanager
    def session(self, backend, *, classic=False, long_history=False, features=None):
        self.is_long = long_history
        self.key = self.revision = None
        self.agent = 'main'
        self.turns, self.ids = [], []
        self.accepted, self.finished = {}, set()
        self.expected_cancellation = None
        self.cancelled = set()
        with live(backend, classic=classic, long_history=long_history) as (self.gateway, self.model):
            with (self.desktop() if classic else connect(self.gateway, self.observe, features=features)) as self.call:
                yield

    def desktop(self):
        from model_usage_gateway import desktop_rpc
        return desktop_rpc(self.gateway.endpoint, observe_event=self.observe)

    def observe(self, frame):
        event = frame['params']
        if frame['method'] == 'stream.run_accepted':
            self.accepted[event['run_id']] = event['session_key']
        elif frame['method'] in ('stream.run_complete', 'stream.run_error'):
            run = event['run_id']
            self.assertNotIn(run, self.finished | self.cancelled, 'duplicate terminal frame')
            if frame['method'] == 'stream.run_complete':
                self.finished.add(run)
            elif run == self.expected_cancellation:
                self.assertEqual(event['error_code'], 'CANCELLED')
                self.assertEqual(event['session_key'], self.key)
                self.cancelled.add(run)
            else:
                self.fail(f"execution failed: {event['error_code']}")

    def history(self, **params):
        history = self.call('chat.history', dict(session_key=self.key, **params))
        self.assertEqual(history['session_key'], self.key)
        self.assertEqual(history['session']['session_key'], self.key)
        return history

    def settled(self, run):
        return next(self.idle_pages(run))

    def idle_pages(self, run):
        deadline = time.monotonic() + 15
        waiting_for_run_id = False
        while time.monotonic() < deadline:
            page = self.history(scrollback={})
            if run in self.finished and not page['active_run'] and not page['pending']:
                self.assertEqual(self.accepted[run], self.key)
                if waiting_for_run_id and time.monotonic() >= deadline:
                    break
                yield page
                waiting_for_run_id = True
            elif waiting_for_run_id:
                self.fail('history no longer idle while waiting for the reply run ID')
            time.sleep(0.05)
        self.fail('missing reply run ID' if waiting_for_run_id else 'no confirmed idle history for the accepted run')

    def send(self, message, *, independent=True):
        if self.key is None:
            target = dict(agent_id=self.agent)
            if independent:
                target['independent_chat'] = True
        else:
            target = dict(session_key=self.key)
            if self.revision is not None:
                target['expected_revision'] = self.revision
        self.model.entered.clear()
        receipt = self.call('chat.send', dict(target, message=message, stream=True, mode='chat'))
        if self.key is None:
            self.key = receipt['session_key']
        self.assertTrue(self.key and receipt['run_id'] and receipt['message_id'] and receipt['streaming'])
        self.assertEqual(receipt['session_key'], self.key)
        self.assertTrue(receipt['run_id'] not in {turn.run for turn in self.turns}, 'run ID was reused')
        self.assertTrue(self.model.entered.wait(10), 'accepted run never reached the local model')
        return receipt

    def binding(self, binding):
        self.assertEqual(binding['agent_id'], self.agent)
        self.assertIs(type(binding['revision']), int)
        self.assertTrue(0 <= binding['revision'] < 2**53)
        if self.revision is None:
            self.revision = binding['revision']
        self.assertEqual(binding['revision'], self.revision)

    def turn(self, prompt, *, independent=True, require_summary=False):
        before = len(self.model.requests)
        receipt = self.send(prompt, independent=independent)
        run = receipt['run_id']
        if independent:
            self.assertTrue('agent_binding' in receipt, 'Core lacks independent chat admission')
            self.binding(receipt['agent_binding'])
        answer = f'{self.agent} reply {before + 1}'
        turns = [*self.turns, Turn(prompt, self.agent, answer, run)]
        ids = self.ids
        for page in self.idle_pages(run):
            if independent:
                self.binding(page['session']['agent_binding'])
            rows = page['messages']
            ids = check_history(rows, turns, ids, independent=independent, allow_missing_last_run=True)
            if 'run_id' in rows[-1]:
                break
        self.assertEqual(len(self.model.requests), before + 1)
        body = self.model.requests[before]
        expected = conversation(self.turns) + [('user', prompt)]
        if self.is_long:
            self.assertEqual(model_agent(body, self.gateway.root), self.agent)
            self.model.check_long_history(model_rows(body), expected, require_summary)
        else:
            check_model(body, self.gateway.root, self.agent, expected)
        self.turns, self.ids = turns, ids
        return page

    def switch_request(self, target):
        return dict(session_key=self.key, agent_id=target, expected_revision=self.revision,
                    request_id=str(uuid.uuid4()))

    def switch(self, target):
        self.model.expire_summaries()
        request = self.switch_request(target)
        result = self.call('chat.switch_agent', request)
        self.assertEqual(result['revision'], self.revision + 1)
        self.agent, self.revision = target, result['revision']
        self.binding(result)
        page = self.history(scrollback={})
        self.binding(page['session']['agent_binding'])
        if self.turns:
            self.assertEqual(check_history(page['messages'], self.turns, self.ids), self.ids)
        return request

    def pages(self, expected):
        rows, seen, before = [], set(), None
        while True:
            page = self.history(scrollback={'before': before} if before else {}, limit=5)
            boundary = page['scrollback']
            self.assertEqual(boundary['status'], 'ready')
            self.assertEqual(boundary['requested_before'], before)
            self.assertTrue(0 < len(page['messages']) <= 5)
            rows[:0] = page['messages']
            self.assertLessEqual(len(rows), len(expected))
            before = boundary['next_before']
            if before is None:
                break
            self.assertNotIn(before, seen)
            seen.add(before)
        self.assertTrue(seen, 'only one page read')
        self.assertTrue(rows == expected, 'wrong paginated history')

    def test_ordinary_control(self):
        for backend in BACKENDS:
            with self.subTest(backend=backend), self.session(backend):
                for i in range(10):
                    page = self.turn(REPEAT if i in (4, 5) else f'ordinary {i}', independent=False)
                self.pages(page['messages'])
                data = self.gateway.root / 'aleph/data'
                if backend == 'file':
                    self.assertTrue((data / 'sessions' / self.key / 'metadata.json').is_file())
                else:
                    with closing(sqlite3.connect((data / 'sessions.db').as_uri() + '?mode=ro', uri=True)) as db:
                        count, = db.execute('SELECT count(*) FROM messages WHERE session_key=?', (self.key,)).fetchone()
                        self.assertEqual(count, 20)

    def long_history(self, independent):
        for i in range(17):
            self.turn(f'long-{i:02}' + ' word' * 6500, independent=independent)
        self.turn('long-17', independent=independent, require_summary=True)

    def test_long_history_control(self):
        for backend in BACKENDS:
            with self.subTest(backend=backend), self.session(backend, long_history=True):
                self.long_history(independent=False)

    def test_long_history_handoff(self):
        for backend in BACKENDS:
            with self.subTest(backend=backend), self.session(backend, long_history=True):
                self.long_history(independent=True)
                self.switch(B)
                self.turn('long-18', require_summary=True)
                self.turn('long-19', require_summary=True)
                self.switch('main')
                page = self.turn('long-20', require_summary=True)
                self.pages(page['messages'])

    def test_handoff(self):
        for backend in BACKENDS:
            with self.subTest(backend=backend), self.session(backend):
                for i in range(10):
                    self.turn(REPEAT if i in (8, 9) else f'original {i}')
                self.switch(B)
                self.turn(REPEAT)
                self.turn('second turn after switch')
                self.switch('main')
                page = self.turn('back to main')
                self.pages(page['messages'])
                self.assertEqual([row['key'] for row in self.call('sessions.list', {})['sessions']], [self.key])

    def refused(self, call, method, params, *reasons):
        from model_usage_gateway import Refused
        before = len(self.model.requests)
        with self.assertRaises(Refused) as caught:
            call(method, params)
        error, = caught.exception.args
        self.assertNotEqual(error['code'], -32601, f'{method} unavailable on this server')
        self.assertTrue(error.get('data', {}).get('reason') in reasons, 'unexpected rejection reason')
        self.assertEqual(len(self.model.requests), before)

    def test_legacy_origin_cannot_switch(self):
        for backend in BACKENDS:
            with self.subTest(backend=backend), self.session(backend):
                page = self.turn('legacy', independent=False)
                self.revision = 0
                self.refused(self.call, 'chat.switch_agent', self.switch_request(B), 'unknown_origin', 'shared')
                self.assertTrue(self.history(scrollback={})['messages'] == page['messages'],
                                'legacy history changed')

    def test_catalog_submission_after_handoff(self):
        features = ['live_events', 'chat_transcript', 'workspace_v1', 'workspace_sheet_v1', 'workspace_catalog_v1']
        for backend in BACKENDS:
            with self.subTest(backend=backend), self.session(backend, features=features):
                self.turn('before the form')
                instance = self.call('workbench.list', dict(session=self.key, presentation='editor'))['session_instance']
                key = dict(session=self.key, kind='surface', id='survey')
                field = dict(id='name', type='input', label='Name')
                button = dict(id='go', type='button', label='Send', action=dict(type='send_to_chat', fields=['name']))
                body = dict(kind='surface', surface_kind='form', catalog_version=1, components=[field, button],
                            layout=[dict(id='name'), dict(id='go')], inputs={'name': 'Ada'}, references=[], complete=True)
                created = self.call('workbench.create', dict(document=dict(key=key, revision='0', body=body),
                                    request_id=str(uuid.uuid4()), session_instance=instance))
                review = self.call('workbench.review', dict(key=key, revision=created['revision'], button_id='go',
                                                             session_instance=instance))
                draft = dict(session_key=self.key, channel='gui:chat', stream=True, message=review['message'],
                             catalog_submission=dict(key=key, review=review), expected_revision=self.revision,
                             idempotency_key=str(uuid.uuid4()))
                self.switch(B)
                self.refused(self.call, 'chat.send', draft, 'conflict')
                self.assertEqual(check_history(self.history(scrollback={})['messages'], self.turns, self.ids), self.ids)
                current = dict(draft, expected_revision=self.revision, idempotency_key=str(uuid.uuid4()))
                receipt = self.call('chat.send', current)
                self.binding(receipt['agent_binding'])
                self.settled(receipt['run_id'])
                self.assertEqual(self.call('chat.send', current), receipt)
                self.assertEqual(len(self.model.requests), 2)
                check_model(self.model.requests[-1], self.gateway.root, B,
                            conversation(self.turns) + [('user', review['message'])])

    def test_stale_writer_and_reconnect(self):
        for backend in BACKENDS:
            with self.subTest(backend=backend), self.session(backend):
                self.turn('first')
                with connect(self.gateway) as other:
                    stale = other('chat.history', {'session_key': self.key})['session']['agent_binding']
                    self.binding(stale)
                    request = self.switch(B)
                    stale_send = dict(session_key=self.key, message='must not run', stream=True, mode='chat')
                    self.refused(other, 'chat.send', dict(stale_send, expected_revision=stale['revision']), 'conflict')
                    self.refused(other, 'chat.send', stale_send, 'conflict')
                    reply = dict(stale_send, expected_revision=stale['revision'], request_id=str(uuid.uuid4()),
                                 reply_to_task_id='stale-task')
                    self.refused(other, 'chat.send', reply, 'conflict')
                    self.refused(other, 'chat.switch_agent', dict(request, request_id=str(uuid.uuid4())), 'conflict')
                with connect(self.gateway) as retry:
                    self.binding(retry('chat.switch_agent', request))
                page = self.history(scrollback={})
                self.assertFalse(page['pending'] or page['active_run'])
                self.assertEqual(len(self.model.requests), 1)
                self.assertEqual(check_history(page['messages'], self.turns, self.ids), self.ids)
                self.turn('only the confirmed writer')

    def check_permission_run(self, receipt, expected):
        self.assertTrue('agent_binding' in receipt, 'Core lacks independent chat admission')
        self.binding(receipt['agent_binding'])
        reply_id = None
        for page in self.idle_pages(receipt['run_id']):
            self.binding(page['session']['agent_binding'])
            check_permission_history(page['messages'], expected)
            reply = page['messages'][-1]
            self.assertEqual(reply['author_agent_id'], self.agent)
            self.assertTrue(reply['message_id'])
            if reply_id is not None:
                self.assertEqual(reply['message_id'], reply_id)
            if 'run_id' in reply:
                self.assertEqual(reply['run_id'], receipt['run_id'])
                return
            reply_id = reply['message_id']

    def read_tool(self, permission, *, independent, expected=()):
        from model_usage_gateway import desktop_rpc
        path = self.gateway.root / 'workspaces' / self.agent / 'private-fixture.txt'
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(SECRET)
        with desktop_rpc(self.gateway.endpoint) as local:
            params = {'overrides': {'file_read': permission}}
            local('config.update_tool_permissions', params)
            self.assertEqual(local('config.get_tool_permissions', {})['overrides']['file_read'], permission)
        start = len(self.model.requests)
        self.model.read_path = path
        receipt = self.send(READ, independent=independent)
        if independent:
            self.check_permission_run(receipt, expected)
        else:
            self.settled(receipt['run_id'])
        self.assertEqual(len(self.model.requests), start + 2)
        first, followup = self.model.requests[start:]
        for body in (first, followup):
            self.assertEqual(model_agent(body, self.gateway.root), self.agent)
        results = [block for msg in followup['messages'] if isinstance(msg['content'], list)
                   for block in msg['content'] if block['type'] == 'tool_result'
                   and block['tool_use_id'] == f'qa_read_{start + 1}']
        self.assertEqual(len(results), 1)
        check_tool_result(permission, results[0]['content'])
        if permission == 'allow':
            self.model.revoke(path, f'qa_read_{start + 1}')
        else:
            self.model.check_transfers()
        return first

    def test_permission_control(self):
        for backend in BACKENDS:
            with self.subTest(backend=backend), self.session(backend):
                self.read_tool('allow', independent=False)
                self.key, self.agent = None, B
                first = self.read_tool('deny', independent=False)
                check_model(first, self.gateway.root, B, [('user', READ)])

    def test_permission_revoked_on_handoff(self):
        allowed = [('user', READ, None), ('assistant', 'main reply 1', 'main'),
                   ('assistant', 'main reply 2', 'main')]
        denied = [('user', READ, None), ('assistant', f'{B} reply 3', B),
                  ('assistant', f'{B} reply 4', B)]
        for backend in BACKENDS:
            with self.subTest(backend=backend), self.session(backend):
                self.read_tool('allow', independent=True, expected=allowed)
                self.switch(B)
                check_permission_history(self.history(scrollback={})['messages'], allowed)
                first = self.read_tool('deny', independent=True, expected=allowed + denied)
                prior = [(role, text) for role, text, _ in allowed]
                check_model(first, self.gateway.root, B, prior + [('user', READ)])

    def clear_while_held(self, independent):
        # chat.clear is mounted on classic WebSocket. Check it from a separate IPC client.
        from session_plan.run import session, rpc
        before = len(self.model.requests)
        self.model.release.clear()
        try:
            receipt = self.send('held reply', independent=independent)
            if independent:
                self.binding(receipt['agent_binding'])
            check_model(self.model.requests[-1], self.gateway.root, self.agent,
                        conversation(self.turns) + [('user', 'held reply')])
            with session(f'ws://127.0.0.1:{self.gateway.port}/ws') as ws:
                cleared = rpc(ws, 'chat.clear', {'session_key': self.key}, 2)
            self.assertTrue(cleared['cleared'])
            self.assertEqual(cleared['session_key'], self.key)
            self.assertEqual(len(self.history(scrollback={})['messages']), 0)
        finally:
            self.model.release.set()
        delivered = self.settled(receipt['run_id'])['messages']
        self.assertEqual(len(self.model.requests), before + 1)
        self.assertEqual(self.gateway.stop(), 0)
        self.gateway.start('reopened.sock', graceful_shutdown=True)
        with self.desktop() as self.call:
            page = self.history(scrollback={})
            self.assertEqual((len(delivered), len(page['messages'])), (0, 0),
                             'cleared history revived after result delivery or restart')
            self.ids, self.turns = [], []
            if independent:
                self.binding(page['session']['agent_binding'])
                self.switch('main')
            self.turn('new message', independent=independent)

    def test_clear_before_late_result(self):
        for backend in BACKENDS:
            with self.subTest(backend=backend), self.session(backend, classic=True):
                self.turn('old message', independent=False)
                self.clear_while_held(independent=False)

    def test_clear_discards_queued_message(self):
        from session_plan.run import session, rpc
        for backend in BACKENDS:
            with self.subTest(backend=backend), self.session(backend, classic=True):
                self.model.release.clear()
                try:
                    old = self.send('held reply', independent=False)
                    queued = self.call('chat.send', dict(session_key=self.key, message='queued reply',
                                                        mode='chat', stream=True, queue_mode='queue'))
                    self.expected_cancellation = queued['run_id']
                    self.assertEqual([row['run_id'] for row in self.history(scrollback={})['pending']],
                                     [queued['run_id']])
                    with session(f'ws://127.0.0.1:{self.gateway.port}/ws') as ws:
                        cleared = rpc(ws, 'chat.clear', {'session_key': self.key}, 2)
                    self.assertTrue(cleared['cleared'])
                finally:
                    self.model.release.set()
                page = self.settled(old['run_id'])
                self.assertEqual(len(self.model.requests), 1, 'cleared queue reached the model')
                self.assertEqual(page['messages'], [])
                self.turn('fresh message', independent=False)
                self.assertEqual(self.cancelled, {queued['run_id']})

    def test_send_after_clear_while_old_model_is_held(self):
        from session_plan.run import session, rpc
        for backend in BACKENDS:
            with self.subTest(backend=backend), self.session(backend, classic=True):
                self.model.release.clear()
                try:
                    old = self.send('held reply', independent=False)
                    with session(f'ws://127.0.0.1:{self.gateway.port}/ws') as ws:
                        cleared = rpc(ws, 'chat.clear', {'session_key': self.key}, 2)
                    self.assertTrue(cleared['cleared'])
                    new = self.send('fresh message', independent=False)
                    check_model(self.model.requests[-1], self.gateway.root, self.agent,
                                [('user', 'fresh message')])
                finally:
                    self.model.release.set()
                page = self.settled(new['run_id'])
                self.assertIn(old['run_id'], self.finished)
                self.assertEqual([(row['role'], row['content']) for row in page['messages']],
                                 [('user', 'fresh message'), ('assistant', 'main reply 2')])

    def test_clear_preserves_other_session(self):
        from session_plan.run import session, rpc
        for backend in BACKENDS:
            with self.subTest(backend=backend), self.session(backend, classic=True):
                self.turn('keep this conversation')
                other = self.key
                before = self.history(scrollback={})['messages']
                self.assertEqual(len(before), 2)

                self.key = self.revision = None
                self.turns, self.ids = [], []
                self.turn('clear this conversation', independent=False)
                self.assertNotEqual(self.key, other)
                with session(f'ws://127.0.0.1:{self.gateway.port}/ws') as ws:
                    for request_id, changed in ((2, True), (3, False)):
                        cleared = rpc(ws, 'chat.clear', {'session_key': self.key}, request_id)
                        self.assertIs(cleared['cleared'], changed)
                        if changed:
                            self.assertGreater(cleared['events_retired'], 0)
                        else:
                            self.assertEqual(cleared['events_retired'], 0)
                        self.assertEqual(cleared['session_key'], self.key)
                        self.assertEqual(self.history(scrollback={})['messages'], [])
                        page = self.call('chat.history', dict(session_key=other, scrollback={}))
                        self.assertTrue(page['messages'] == before, 'unrelated history changed')

    def test_clear_after_handoff(self):
        for backend in BACKENDS:
            with self.subTest(backend=backend), self.session(backend, classic=True):
                self.turn('old message')
                self.switch(B)
                self.clear_while_held(independent=True)


class OracleTests(unittest.TestCase):
    def test_long_history_rejects_stale_missing_or_reordered_rows(self):
        model = Provider(Path('/isolated'))
        expected = [('user', 'long-00'), ('assistant', 'main reply 1'), ('user', 'long-01'),
                    ('assistant', 'main reply 2'), ('user', 'long-02')]

        def summarize(transcript, role='user'):
            prompt = f'---TRANSCRIPT---\n{transcript}\n---END---'
            return model.reply(dict(messages=[dict(role=role, content=prompt)]))

        transcript = 'assistant: main reply 1\nuser: long-01'
        summary = summarize(transcript)
        folded = ('assistant', SUMMARY_PREFIX + summary)
        rows = [expected[0], folded, *expected[3:]]
        model.check_long_history(rows, expected, True)
        for invalid in [expected, rows[1:], rows[:-1], rows[:2] + rows[-1:], rows[:2] + rows[:1] + rows[2:],
                        [rows[0], folded, rows[3], rows[2]]]:
            with self.assertRaises(AssertionError):
                model.check_long_history(invalid, expected, True)
        for case, bad in {
            'missing': 'user: long-01',
            'reordered': 'user: long-01\nassistant: main reply 1',
            'duplicate': transcript + '\nuser: long-01',
            'wrong author': 'assistant: explore reply 1\nuser: long-01',
            'swapped roles': 'user: main reply 1\nassistant: long-01',
            'missing roles': 'main reply 1\nlong-01',
            'merged rows': 'assistant: main reply 1 user: long-01',
            'extra tool': transcript + '\ntool_result(file_read): unexpected',
            'extra blank row': transcript + '\n',
            'embedded marker': 'assistant: main reply 1\nuser: prefix long-01',
        }.items():
            with self.subTest(case=case):
                altered = ('assistant', SUMMARY_PREFIX + summarize(bad))
                with self.assertRaises(AssertionError):
                    model.check_long_history([rows[0], altered, *rows[2:]], expected, True)
        with self.subTest(case='wrong request role'):
            wrong_role = ('assistant', SUMMARY_PREFIX + summarize(transcript, role='assistant'))
            with self.assertRaises(AssertionError):
                model.check_long_history([rows[0], wrong_role, *rows[2:]], expected, True)
        model.expire_summaries()
        with self.assertRaises(AssertionError):
            model.check_long_history(rows, expected, True)
        model.reply(dict(messages=[dict(content=summary)]))
        with self.assertRaises(AssertionError):
            model.check_transfers()

    def test_permission_history_requires_visible_replies_and_original_authors(self):
        expected = [('user', READ, None), ('assistant', 'before', 'main'), ('assistant', 'after', 'main')]
        user = dict(role='user', content=READ)
        before = dict(role='assistant', content='before', author_agent_id='main')
        tool = dict(role='tool', content=SECRET)
        after = dict(before, content='after')
        check_permission_history([user, before, tool, after], expected)
        invalid = [[after], [after, before], [before, before, after],
                   [dict(before, author_agent_id=B), after], [before, dict(after, author_agent_id=None)],
                   [dict(before, content=SECRET), after], [before, dict(tool, role='assistant'), after]]
        for i, replies in enumerate(invalid):
            with self.subTest(case=i):
                with self.assertRaises(AssertionError) as failure:
                    check_permission_history([user, *replies], expected)
                self.assertNotIn(SECRET, str(failure.exception))

    def test_permission_run_waits_only_for_missing_last_run_id(self):
        binding = dict(agent_id=B, revision=1)
        expected = [('user', READ, None), ('assistant', 'before', B), ('assistant', 'after', B)]
        prompt = dict(role='user', content=READ, message_id='u')
        before = dict(role='assistant', content='before', author_agent_id=B, message_id='a')
        last = dict(before, content='after', message_id='b')
        stamped = dict(last, run_id='r')

        def replay(*replies):
            chat = LiveTests()
            chat.agent, chat.key, chat.revision = B, 'session', 1
            chat.accepted, chat.finished = {'r': chat.key}, {'r'}
            pages = iter(replies)

            def history(**kwargs):
                return dict(active_run=None, pending=[], session=dict(agent_binding=binding),
                            messages=[prompt, before, next(pages)])

            chat.history = history
            with patch.object(time, 'monotonic', side_effect=[0, 1, 14, 14.99, 15]), patch.object(time, 'sleep'):
                chat.check_permission_run(dict(run_id='r', agent_binding=binding), expected)

        replay(last, stamped)
        for invalid in (dict(last, author_agent_id='main'), dict(last, run_id='other'),
                        dict(last, run_id=None), dict(last, content=SECRET)):
            with self.assertRaises(AssertionError):
                replay(invalid, stamped)
        with self.assertRaises(AssertionError):
            replay(last, dict(stamped, message_id='replacement'))
        with self.assertRaises(AssertionError):
            replay(last, last)

    def test_revocation_checks_every_request_and_redacts_failures(self):
        path = Path('/isolated/private-marker.txt')
        markers = (SECRET, str(path), 'qa_read_1')
        for tools in (None, [], [{}]):
            for marker in markers:
                model = Provider(path.parent)
                model.reply(dict(system=marker, tools=[{}]))
                model.revoke(path, 'qa_read_1')
                model.reply(dict(system='strategist', messages=[dict(content='allowed')]))
                model.check_transfers()
                body = dict(system='strategist', messages=[dict(content=marker)])
                if tools is not None:
                    body['tools'] = tools
                model.reply(body)
                with self.assertRaises(AssertionError) as failure:
                    model.check_transfers()
                self.assertFalse(any(value in str(failure.exception) for value in markers))
                self.assertEqual(len(model.requests), 1 + bool(tools))

    def test_permission_errors_hide_tool_values(self):
        path = Path('/aleph-permission-canary/private-marker.txt')
        invocation = 'qa_read_1'
        private = f'unexpected-private-value {path}'

        class Failures(unittest.TestCase):
            def runTest(self):
                for permission, content in [('allow', private), ('deny', private + SECRET),
                                            ('deny', 'Permission denied ' + SECRET)]:
                    with self.subTest(permission=permission):
                        check_tool_result(permission, content)
                for tools in ([], [{}]):
                    with self.subTest(has_tools=bool(tools)):
                        model = Provider(path.parent)
                        model.revoke(path, invocation)
                        model.reply(dict(system=f'{private} {invocation} {SECRET}', tools=tools))
                        model.check_transfers()
                with self.subTest(case='private summary input'):
                    model = Provider(path.parent)
                    prompt = f'---TRANSCRIPT---\nassistant: {private}\nuser: long-01\n---END---'
                    summary = model.reply(dict(messages=[dict(role='user', content=prompt)]))
                    expected = [('user', 'long-00'), ('assistant', 'main reply 1'),
                                ('user', 'long-01'), ('assistant', 'main reply 2')]
                    rows = [expected[0], ('assistant', SUMMARY_PREFIX + summary), expected[-1]]
                    model.check_long_history(rows, expected, True)

        stream = StringIO()
        result = unittest.TextTestRunner(stream=stream, verbosity=2).run(Failures())
        self.assertEqual((len(result.failures), len(result.errors)), (6, 0))
        output = stream.getvalue().lower()
        self.assertFalse(any(marker.lower() in output for marker in
                             (SECRET, 'unexpected-private-value', str(path.parent), invocation)))

    def test_model_identifies_one_exact_workspace_across_platforms(self):
        for root in (PureWindowsPath(r'C:\测试\isolated'), PurePosixPath('/测试/isolated')):
            with self.subTest(root=root):
                def entry(agent):
                    return {'text': f"<cwd>{root / 'workspaces' / agent}</cwd>"}

                for agent in ('main', B):
                    self.assertEqual(model_agent({'system': [entry(agent)]}, root), agent)
                self.assertEqual(model_agent({'system': [entry('main-other')]}, root), 'unknown')
                self.assertEqual(model_agent({'system': [entry('main'), entry(B)]}, root), 'unknown')

    def test_model_rejects_missing_reordered_and_private_rows(self):
        root = PurePosixPath('/isolated')
        expected = [('user', REPEAT), ('assistant', 'one'), ('user', REPEAT)]
        messages = [{'role': role, 'content': text} for role, text in expected]
        messages[1]['content'] = [{'type': 'text', 'text': 'one'}]
        messages[2]['content'] = INTERJECTION.format(REPEAT)
        directive = {'role': 'user', 'content': WORKSPACE}
        body = dict(stream=True, tools=[{}], messages=messages + [directive],
                    system=[{'text': '<cwd>/isolated/workspaces/main</cwd>'}])
        check_model(body, root, 'main', expected)
        with self.assertRaises(AssertionError):
            check_model(body, root, B, expected)
        invalid_rows = [[], messages[1:], messages + messages[:1], messages[1:] + messages[:1],
                        [dict(messages[0], role='assistant'), *messages[1:]],
                        [*messages, {'role': 'assistant', 'content': SECRET}]]
        with self.assertRaises(AssertionError):
            check_model(dict(body, messages=messages + [dict(directive, extra=SECRET)]), root, 'main', expected)
        for i, invalid in enumerate(invalid_rows):
            with self.subTest(case=i), self.assertRaises(AssertionError):
                check_model(dict(body, messages=invalid + [directive]), root, 'main', expected)

    def test_turn_waits_only_for_the_last_reply_run_id(self):
        binding = dict(agent_id='main', revision=1)
        prompt = dict(role='user', content='hello', message_id='u')
        reply = dict(role='assistant', content='main reply 1', message_id='a', author_agent_id='main')
        stamped = dict(reply, run_id='r')

        def replay(*replies, independent=True, reread_at=14.99):
            chat = LiveTests()
            chat.agent, chat.key, chat.revision = 'main', 'session', None
            chat.turns, chat.ids, chat.is_long = [], [], False
            chat.accepted, chat.finished = {'r': chat.key}, {'r'}
            chat.gateway = SimpleNamespace(root=PurePosixPath('/isolated'))
            chat.model = Provider(chat.gateway.root)
            pages = iter(zip((14, reread_at), replies))

            def send(message, **kwargs):
                chat.model.requests.append(dict(
                    stream=True, tools=[{}], messages=[prompt, dict(role='user', content=WORKSPACE)],
                    system=[dict(text='<cwd>/isolated/workspaces/main</cwd>')]))
                return dict(run_id='r', agent_binding=binding)

            def history(**kwargs):
                clock.return_value, row = next(pages)
                return dict(active_run=None, pending=[], session=dict(agent_binding=binding),
                            messages=[prompt, row])

            def sleep(seconds):
                clock.return_value += seconds

            chat.send = send
            chat.history = history
            with patch.object(time, 'monotonic', return_value=0) as clock, patch.object(time, 'sleep', sleep):
                return chat.turn('hello', independent=independent)['messages'][-1]

        self.assertEqual(replay(reply, stamped), stamped)
        for reread_at in (15, 16):
            with self.subTest(reread_at=reread_at), self.assertRaises(AssertionError):
                replay(reply, stamped, reread_at=reread_at)
        ordinary = {key: value for key, value in reply.items() if key != 'author_agent_id'}
        self.assertEqual(replay(ordinary, dict(ordinary, run_id='r'), independent=False)['run_id'], 'r')
        for invalid in (dict(reply, author_agent_id=B), dict(reply, run_id='old'), dict(reply, run_id=None),
                        dict(reply, content='stale')):
            with self.subTest(invalid=invalid), self.assertRaises(AssertionError):
                replay(invalid, stamped)
        with self.assertRaises(AssertionError):
            replay(reply, dict(stamped, message_id='replacement'))
        with self.assertRaises(AssertionError):
            replay(reply, reply)

    def test_history_rejects_replaced_ids_and_wrong_author(self):
        turns = [Turn(REPEAT, 'main', 'one', 'r1'), Turn(REPEAT, B, 'two', 'r2')]
        rows = [dict(role=role, content=text, message_id=str(i))
                for i, (role, text) in enumerate(conversation(turns))]
        rows[1].update(run_id='r1', author_agent_id='main')
        rows[3].update(run_id='r2', author_agent_id=B)
        ids = check_history(rows, turns, [])
        for change in [dict(author_agent_id=B), dict(message_id='wrong'), dict(message_id='0'), dict(run_id='r2')]:
            invalid = [rows[0], dict(rows[1], **change), *rows[2:]]
            with self.subTest(change=change), self.assertRaises(AssertionError):
                check_history(invalid, turns, ids)
