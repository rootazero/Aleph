"""Isolated release Gateway, private snapshots and a separate loopback model."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager, nullcontext
from copy import deepcopy
from dataclasses import dataclass, field
import asyncio
import hashlib
import json
import multiprocessing
import os
from pathlib import Path
import shutil
import sqlite3
import sys
import tempfile
import threading
import time
import uuid

from fixture_provider import install
from handoff_bench import ROOT, process_usage
from handoff_trace import measure_core, require, validate_ready
from test_handoff_live import B, Provider, Turn, check_history, connect, conversation, model_agent, model_rows


DEFAULT_MAX_MESSAGES = 100


@contextmanager
def sampling_transport(uri, **options):
    # Keep TLS handshake, reads and writes on one event loop per connection.
    from websockets.asyncio.client import connect as open_socket

    async def open_once():
        return await open_socket(uri, **options)

    with asyncio.Runner() as runner:
        socket = runner.run(open_once())

        class Transport:
            def send(self, payload):
                runner.run(socket.send(payload))

            def recv(self, timeout):
                return runner.run(asyncio.wait_for(socket.recv(), timeout))

        try:
            yield Transport()
        finally:
            runner.run(socket.close())


@dataclass(frozen=True)
class Case:
    depth: int
    switches: int = 1
    race: bool = False

    @property
    def max_messages(self):
        if 2 * (self.depth + (self.switches or 1)) > DEFAULT_MAX_MESSAGES:
            return HISTORY_WINDOW
        return DEFAULT_MAX_MESSAGES


CASES = {'short': Case(1), 'ten': Case(10), 'long': Case(500), 'frequent': Case(10, 100),
         'race': Case(10, race=True), 'ordinary': Case(1, 0)}
SEED = 20261220
HISTORY_WINDOW = 2 * max(case.depth + (case.switches or 1) for case in CASES.values())
MODEL_WINDOW = 500_000


def digest(text):
    return hashlib.sha256(text.encode()).hexdigest()


def answer(agent, prompt):
    return f'{agent} {digest(prompt)[:12]}'


def serve(root, pipe):
    aux = Provider(root)

    def reply(body):
        if not body.get('tools'):
            return aux.reply(body)
        try:
            rows = model_rows(body)
            agent = model_agent(body, root)
            pipe.send((agent, [(role, digest(text)) for role, text in rows]))
            return answer(agent, rows[-1][1])
        except Exception:
            pipe.send(None)
            return None

    unused = root / 'unused'
    provider = install(root / 'aleph', unused, unused, unused, Path(os.devnull), reply_for=reply)
    try:
        with (root / 'aleph/config.toml').open('a') as config:
            config.write(f'''
[[providers.qa-s3.model_defs]]
id = "qa-s3-model"
context_window = {MODEL_WINDOW}
''')
        pipe.send(provider.server_port)
        pipe.recv()
    finally:
        provider.shutdown()
        provider.server_close()
    pipe.send('stopped')


@contextmanager
def isolated(server, backend, root, max_messages=DEFAULT_MAX_MESSAGES):
    if str(ROOT / 'qa') not in sys.path:
        sys.path.insert(0, str(ROOT / 'qa'))
    from model_usage_gateway import Gateway, fixture_port, write_config
    (root / 'home').mkdir()
    aleph = root / 'aleph'
    aleph.mkdir(exist_ok=True)
    port = fixture_port()
    write_config(aleph, port, None)
    with (aleph / 'config.toml').open('a') as config:
        config.write(f'''
[[agents.list]]
id = "{B}"
name = "Reviewer"
model = {{ provider = "qa-s3", model = "qa-s3-model" }}
[general]
session_store_backend = "{backend}"
[policies.memory.session_compactor]
enabled = true
fresh_tail_count = {HISTORY_WINDOW}
leaf_chunk_tokens = 1000
d1_min_fanout = 4
d2_min_fanout = 3
max_summary_depth = 2
token_estimate_ratio = 3.5
[gateway.rate_limit.rpc_default]
max_requests = 10000
[gateway.rate_limit.rpc_heavy]
max_requests = 1000
''')
    trace = root / 'trace.jsonl'
    trace.touch(mode=0o600, exist_ok=False)
    env = dict(PATH=os.environ['PATH'], HOME=str(root / 'home'), ALEPH_HOME=str(aleph),
               TMPDIR=str(root), NO_PROXY='127.0.0.1,localhost', ALEPH_HANDOFF_TRACE=str(trace))
    if max_messages != DEFAULT_MAX_MESSAGES:
        env['ALEPH_HANDOFF_MAX_MESSAGES'] = str(max_messages)
    ctx = multiprocessing.get_context('spawn')
    parent, child = ctx.Pipe()
    provider = ctx.Process(target=serve, args=(root, child))
    provider.start()
    child.close()
    try:
        require(parent.poll(10) and type(parent.recv()) is int, 'model startup failed')
        with open(os.devnull, 'w') as log, trace.open() as stream:
            gateway = Gateway(server, root, env, port, log)
            try:
                gateway.start(graceful_shutdown=True)
                del env['ALEPH_HANDOFF_TRACE']  # Pairing subprocesses must not write Core events.
                env.pop('ALEPH_HANDOFF_MAX_MESSAGES', None)
                session = Session(gateway, parent, stream)
                with connect(gateway, session.observe, transport=sampling_transport) as call:
                    session.call = call
                    yield session
            finally:
                if gateway.child:
                    require(gateway.stop() == 0, 'Gateway exit failure')
            require(not stream.read(), 'extra Core events')
        parent.send('stop')
        provider.join(10)
        require(provider.exitcode == 0 and parent.poll() and parent.recv() == 'stopped',
                'model exit failure or extra model request')
    finally:
        if provider.is_alive():
            provider.terminate()
        provider.join()
        parent.close()


@dataclass
class Chat:
    independent: bool
    key: str = ''
    agent: str = 'main'
    revision: int | None = None
    turns: list = field(default_factory=list)
    ids: list = field(default_factory=list)

    def binding(self, binding):
        require(binding and binding['agent_id'] == self.agent and type(binding['revision']) is int
                and 0 <= binding['revision'] < 2**53 and not binding.get('blocked'),
                'invalid independent chat binding')
        if self.revision is None:
            self.revision = binding['revision']
        require(self.revision == binding['revision'], 'stale binding')

    def rows(self):
        return [dict(id=identity, author='user' if role == 'user' else self.turns[i // 2].agent,
                     sha256=digest(text)) for i, (identity, (role, text)) in
                enumerate(zip(self.ids, conversation(self.turns), strict=True))]


class Session:
    def __init__(self, gateway, pipe, stream):
        self.gateway, self.pipe, self.stream = gateway, pipe, stream
        self.pid = gateway.child.pid
        self.accepted = None
        self.finished = False
        self.chunks = []

    def observe(self, frame):
        event = frame['params']
        method = frame['method']
        if method == 'stream.run_accepted':
            require(self.accepted is None, 'duplicate stream acceptance')
            self.accepted = (event['run_id'], event['session_key'])
            self.last_seq = -1
        elif method in ('stream.response_chunk', 'stream.run_complete'):
            require(self.accepted and self.accepted[0] == event['run_id'] and not self.finished,
                    'out-of-order stream event')
            seq = event.get('seq')
            if seq is not None:
                require(type(seq) is int and self.last_seq < seq < 2**64, 'invalid stream sequence')
                self.last_seq = seq
            if method == 'stream.run_complete':
                require(self.chunks, 'empty stream')
                self.finished = True
            elif event.get('delta'):
                if not self.chunks:
                    self.first = time.monotonic_ns()
                self.chunks.append(event['delta'])
        elif method == 'stream.run_error':
            raise ValueError('failed run')

    def history(self, chat):
        start = time.monotonic_ns()
        rows, seen, before = [], set(), None
        while True:
            page = self.call('chat.history', dict(session_key=chat.key, limit=100,
                                                  scrollback={'before': before} if before else {}))
            require(page['session_key'] == page['session']['session_key'] == chat.key
                    and not page['active_run'] and not page['pending'], 'history changed or busy')
            if chat.independent:
                chat.binding(page['session'].get('agent_binding'))
            boundary = page['scrollback']
            require(boundary['status'] == 'ready' and boundary['requested_before'] == before,
                    'incomplete history page')
            rows[:0] = page['messages']
            before = boundary['next_before']
            if before is None:
                break
            require(before not in seen and page['messages'], 'stuck history page')
            seen.add(before)
        elapsed = time.monotonic_ns() - start
        if chat.independent:
            chat.ids = check_history(rows, chat.turns, chat.ids)
        else:
            ids = [row['message_id'] for row in rows]
            require([(row['role'], row['content']) for row in rows] == conversation(chat.turns)
                    and all(ids) and len(set(ids)) == len(ids) and ids[:len(chat.ids)] == chat.ids
                    and [row['run_id'] for row in rows[1::2]] == [turn.run for turn in chat.turns],
                    'wrong ordinary history')
            chat.ids = ids
        return elapsed

    def switch(self, chat, other):
        target = B if chat.agent == 'main' else 'main'
        barrier = threading.Barrier(2) if other else None

        def attempt(call, request):
            params = dict(session_key=chat.key, expected_revision=chat.revision,
                          agent_id=target, request_id=request)
            if barrier:
                barrier.wait(10)
            start = time.monotonic_ns()
            reply = call('chat.switch_agent', params)
            return reply, time.monotonic_ns() - start

        attempts = []
        if other:
            from model_usage_gateway import Refused

            successes = []
            with ThreadPoolExecutor(2) as workers:
                futures = {}
                for call in (self.call, other):
                    request = str(uuid.uuid4())
                    futures[request] = workers.submit(attempt, call, request)
                for request, future in futures.items():
                    evidence = dict(request_id=request, expected_revision=chat.revision)
                    try:
                        binding, rtt = future.result()
                    except Refused as error:
                        reason = error.args[0].get('data', {}).get('reason')
                        if reason != 'conflict':
                            raise
                        evidence['reason'] = reason
                    else:
                        evidence['revision'] = binding['revision']
                        successes.append((request, binding, rtt))
                    attempts.append(evidence)
            require(len(successes) == 1, 'expected one conflict and one successful switch')
            request, binding, rtt = successes[0]
        else:
            request = str(uuid.uuid4())
            binding, rtt = attempt(self.call, request)
        chat.agent, chat.revision = target, chat.revision + 1
        chat.binding(binding)
        return request, rtt, attempts

    def turn(self, chat, prompt, *, switch=False, other=None):
        rows = chat.rows()
        expected = [(role, digest(text)) for role, text in conversation(chat.turns) + [('user', prompt)]]
        if switch:
            request, rtt, attempts = self.switch(chat, other)
        params = dict(session_key=chat.key) if chat.key else dict(agent_id=chat.agent)
        if chat.independent:
            if chat.key:
                params['expected_revision'] = chat.revision
            else:
                params['independent_chat'] = True
        start = time.monotonic_ns()
        receipt = self.call('chat.send', dict(params, stream=True, mode='chat', message=prompt))
        ack = time.monotonic_ns() - start
        if chat.independent:
            chat.binding(receipt.get('agent_binding'))
        run = receipt['run_id']
        chat.key = chat.key or receipt['session_key']
        require(chat.key and chat.key == receipt['session_key'] and run and receipt['message_id']
                and receipt['streaming'] and run not in {t.run for t in chat.turns}, 'invalid receipt')
        require(self.pipe.poll(15), 'model not reached')
        observed = self.pipe.recv()
        require(observed == (chat.agent, expected), 'wrong model input')
        deadline = time.monotonic() + 30
        while not self.finished:
            self.call.read_frame('stream.run_complete', max(0, deadline - time.monotonic()))
        require(self.accepted == (run, chat.key) and self.first > start, 'wrong stream identity')
        streamed = ''.join(self.chunks)
        require(streamed == answer(chat.agent, prompt), 'wrong stream content')
        chat.turns.append(Turn(prompt, chat.agent, streamed, run))
        while time.monotonic() < deadline:
            page = self.call('chat.history', dict(session_key=chat.key, scrollback={}))
            if not page['active_run'] and not page['pending'] and page['messages'] and (
                    page['messages'][-1].get('run_id') == run):
                break
            time.sleep(.02)
        else:
            raise TimeoutError('run never settled')
        metrics = dict(send_ns=ack, first_delta_ns=self.first - start, history_ns=self.history(chat))
        events = [json.loads(line) for line in self.stream]
        record = dict(run_id=run, history_count=len(rows), model_sha256=digest(json.dumps(observed[1])),
                      stream_sha256=digest(streamed), metrics=metrics)
        self.accepted, self.finished = None, False
        self.chunks.clear()
        if switch:
            if attempts:
                record['attempts'] = attempts
            metrics.update(measure_core(events, self.pid, request, run, rows), switch_rtt_ns=rtt)
            record.update(request_id=request, pid=self.pid, rows_sha256=digest(json.dumps(events[1]['rows'], sort_keys=True)),
                          timestamps=[{k: v for k, v in event.items() if k in
                                       ('received_ns', 'committed_ns', 'ready_ns', 'storage_ns', 'projection_ns')}
                                      for event in events])
        elif events:
            require(len(events) == 1, 'unexpected Core trace')
            validate_ready(events[0], self.pid, run, rows)
        return record


@dataclass
class Snapshot:
    backend: str
    case: Case
    path: Path
    chat: Chat


def store_bytes(aleph, backend):
    data = aleph / 'data'
    files = (data / 'sessions').rglob('*') if backend == 'file' else data.glob('sessions.db*')
    return sum(path.stat().st_size for path in files if path.is_file())


def build_snapshot(server, backend, case, path):
    chat = Chat(bool(case.switches))
    with tempfile.TemporaryDirectory(dir='/tmp') as directory:
        root = Path(directory)
        with isolated(server, backend, root, case.max_messages) as session:
            for index in range(case.depth):
                session.turn(chat, f'm{SEED}-{index}')
        data = root / 'aleph/data'
        if backend == 'file':
            require((data / 'sessions' / chat.key / 'metadata.json').is_file(), 'missing file store')
        else:
            db = sqlite3.connect((data / 'sessions.db').as_uri() + '?mode=ro', uri=True)
            try:
                count, = db.execute('SELECT COUNT(*) FROM messages WHERE session_key=?', (chat.key,)).fetchone()
                require(count == case.depth * 2, 'missing sqlite history')
            finally:
                db.close()
        shutil.copytree(data, path / 'data')
    return Snapshot(backend, case, path, chat)


def sample(server, snapshot, cache):
    case, backend = snapshot.case, snapshot.backend
    chat = deepcopy(snapshot.chat)
    with tempfile.TemporaryDirectory(dir='/tmp') as directory:
        root = Path(directory)
        shutil.copytree(snapshot.path / 'data', root / 'aleph/data')
        initial = store_bytes(root / 'aleph', backend)
        with isolated(server, backend, root, case.max_messages) as session:
            if cache == 'warm':
                warm = Chat(bool(case.switches))
                session.turn(warm, 'warmup')
                if case.switches:
                    session.turn(warm, 'warmup switch', switch=True)
                session.history(chat)
            with connect(session.gateway, transport=sampling_transport) if case.race else nullcontext() as other:
                before = process_usage(session.pid)
                turns = [session.turn(chat, f'm{SEED}-{case.depth + index}',
                                      switch=bool(case.switches), other=other)
                         for index in range(case.switches or 1)]
                after = process_usage(session.pid)
        size = store_bytes(root / 'aleph', backend)
        require(initial and size, 'empty store')
        metrics = {k: sum(turn['metrics'][k] for turn in turns) for k in turns[0]['metrics']}
        metrics.update(store_bytes=size, growth_bytes=size - initial)
        for key, value in after.items():
            if key.startswith('peak_'):
                metrics[key] = value
            elif key != 'source':
                metrics[key] = value - before[key] if value is not None else None
        return dict(metrics=metrics, turns=turns, rows=chat.rows(), usage_source=after['source'],
                    max_messages=case.max_messages, gateway_exit=0, provider_exit=0)
