import asyncio
import json
import sys
import tempfile
import tomllib
import unittest
from copy import deepcopy
from pathlib import Path
from unittest.mock import patch

from baseline_evidence import ARGS, EXPECTED, MESSAGE
from delegation import Runtime
from delegation_evidence import load_logs, verify_delegation, verify_effects
from delegation_scenarios import START, matrix, replay, verify_processes, verify_recovery, verify_steps
from delegation_fixture import Ledger, capture
from drive import digest, free_port


def message(prefix='', system=None):
    body = {'model': 'fixture', 'messages': [{'role': 'user', 'content': prefix + MESSAGE}]}
    if system:
        body['system'] = system
    return json.dumps(body).encode()


TITLE = message('Generate a concise topic title ', 'You are a title generator. Output ONLY the title, nothing else.')
REQUESTS = [message('Task objective: ', 'You are a strategist planning a long task before any work begins.'),
            message('Select the mode for the primary requested outcome. Use recent context for follow-ups. '),
            TITLE, message(), b'{}', b'{', b'{']


def http(body, missing=0):
    return f'POST /v1/messages HTTP/1.1\r\nContent-Length: {len(body)+missing}\r\n\r\n'.encode() + body


async def post(port, data):
    reader, writer = await asyncio.open_connection('127.0.0.1', port)
    writer.write(data)
    writer.write_eof()
    reply = await reader.read()
    writer.close()
    await writer.wait_closed()
    return reply


INSTANCE = 'b77cf564-faf2-4c74-9d81-ea089532c0cc'
FIXTURE = Path(__file__).with_name('delegation_fixture.py').resolve()
FAILED = dict(EXPECTED, account='A')
PENDING = dict(ARGS, head='h1', run='r1', status='pending', account='A')
DRAFT = dict(ARGS, session='s', source='checks', account='A', step='unit-test', deadline=900000,
             read_limit=2, destination='local')
FRAME = dict(delegation_id='d', attempt_id='send', location='local', instance=INSTANCE,
             facts=dict(EXPECTED, observed_at=61000))


def view(hit=False, delivery='delivered'):
    def attempt(name, kind, at, reason=None):
        return dict(attempt_id=name, kind=kind, admitted_at=at, settled_at=at, reason=reason)

    attempts = [attempt('read1', 'read', 1000)]
    if hit:
        attempts += [attempt('read2', 'read', 61000),
                     attempt('send', 'send', 61000, 'unknown_outcome' if delivery == 'unknown' else None)]
    terms = dict(draft=DRAFT, reads_remaining=0 if hit else 1, notifications_remaining=0 if hit else 1)
    obs = (dict(head='h2', run='r2', observed_at=61000, check=dict(status='failed', failed_step='unit-test'))
           if hit else dict(head='h1', run='r1', observed_at=1000, check=dict(status='pending')))
    return dict(delegation_id='d', as_of=obs['observed_at'], delivery=delivery if hit else 'unused',
                phase='completed' if hit else 'waiting',
                details=dict(terms=terms, confirmed_at=1000, attempts=attempts, observation=obs))


def done():
    event = asyncio.Event()
    event.set()
    return event


class TestDelegation(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)

    async def start(self, roles=(), *, hit=False, respond=None):
        phases = {'create': roles, 'wait': []}
        if hit:
            phases.update(hit=[], query=['decision'])
        self.ledger = Ledger(self.root, INSTANCE, phases, respond=respond)
        ledger = self.ledger
        server = await self.enterAsyncContext(await asyncio.start_server(
            lambda r, w: capture(r, w, ledger), '127.0.0.1', 0))
        self.port = server.sockets[0].getsockname()[1]
        return self.ledger

    async def fixture(self, mode, *rows):
        proc = await asyncio.create_subprocess_exec(
            sys.executable, '-B', *(['-O'] if sys.flags.optimize else []), FIXTURE, mode,
            cwd=self.root, stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE)
        data = ''.join(json.dumps(row) + '\n' for row in rows).encode()
        out, err = await asyncio.wait_for(proc.communicate(data), 5)
        self.assertEqual((proc.returncode, err), (0, b''))
        return [json.loads(line) for line in out.splitlines()]

    async def read(self, expected):
        params = dict(name='pr_checks', arguments=ARGS)
        catalog, reply = await self.fixture('service', dict(id=1, method='tools/list'),
                                            dict(id=2, method='tools/call', params=params))
        self.assertEqual([t['name'] for t in catalog['result']['tools']], ['pr_checks'])
        self.assertEqual(json.loads(reply['result']['content'][0]['text']), expected)

    async def wait_phase(self):
        self.ledger.tick(1000, PENDING)
        await self.read(PENDING)
        self.ledger.record(view())
        await self.ledger.advance(done(), done())

    async def test_inject_each_role(self):
        ledger = await self.start()
        await ledger.advance(done(), done())
        for i, body in enumerate(REQUESTS):
            await post(self.port, http(body, 10 if i == 6 else 0))
        await self.wait_phase()
        wire, parsed = ledger.wire, ledger.parsed
        self.assertEqual((wire, parsed), (7, 5))
        self.assertEqual(ledger.roles, dict(planner=1, mode=1, title=1, decision=1, unknown=1, retry=0))
        with self.assertRaisesRegex(AssertionError, 'wait: unknown role'):
            verify_delegation(self.root)

    async def test_each_extra_fails_alone(self):
        for i, body in enumerate(REQUESTS):
            with self.subTest(i=i):
                self.root = Path(self.tmp.name) / str(i)
                self.root.mkdir()
                ledger = await self.start(['title'])
                await post(self.port, http(TITLE))
                await ledger.advance(done(), done())
                await post(self.port, http(body, 10 if i == 6 else 0))
                await self.wait_phase()
                self.assertEqual(ledger.roles['retry'], int(body == TITLE))
                reason = ('unexpected model requests' if i < 4 else
                          'unknown role' if i == 4 else 'unmatched error')
                with self.assertRaisesRegex(AssertionError, f'wait: {reason}'):
                    verify_delegation(self.root)

    async def test_title_barrier(self):
        auxiliary, entered, release = asyncio.Event(), asyncio.Event(), asyncio.Event()

        async def respond(body):
            entered.set()
            await release.wait()

        ledger = await self.start(['title'], respond=respond)
        advancing = asyncio.create_task(ledger.advance(done(), auxiliary))
        await asyncio.sleep(0)
        self.assertFalse(advancing.done())
        title = asyncio.create_task(post(self.port, http(TITLE)))
        await asyncio.wait_for(entered.wait(), 2)
        auxiliary.set()
        await asyncio.sleep(0)
        self.assertFalse(advancing.done())
        release.set()
        self.assertTrue((await title).startswith(b'HTTP/1.1 200'))
        await advancing
        await self.wait_phase()
        result = verify_delegation(self.root)
        self.assertEqual((result['create_http'], result['wait_http']), (1, 0))

    async def test_truncated_body(self):
        ledger = await self.start()
        await ledger.advance(done(), done())
        reader, writer = await asyncio.open_connection('127.0.0.1', self.port)
        writer.write(http(b'{', 5))
        async with asyncio.timeout(2):
            while not ledger.wire:
                await asyncio.sleep(0)
        self.assertEqual(ledger.parsed, 0)
        writer.write_eof()
        await reader.read()
        writer.close()
        await writer.wait_closed()
        await self.wait_phase()
        self.assertIn('IncompleteReadError', (self.root / 'model.jsonl').read_text())
        with self.assertRaisesRegex(AssertionError, 'wait: unmatched error'):
            verify_delegation(self.root)

    async def test_unattributed_connection(self):
        ledger = await self.start()
        await post(self.port, b'')
        await ledger.advance(done(), done())
        await self.wait_phase()
        with self.assertRaisesRegex(AssertionError, 'create: unmatched close'):
            verify_delegation(self.root)

    async def test_pipelined_requests(self):
        ledger = await self.start(['title'])
        await post(self.port, http(TITLE) + http(TITLE))
        await ledger.advance(done(), done())
        await self.wait_phase()
        self.assertEqual(ledger.wire, 2)
        with self.assertRaisesRegex(AssertionError, 'create: unmatched request'):
            verify_delegation(self.root)

    async def scenario(self, sink='accepted', delivery='delivered', *, frames=(FRAME,), extra=None):
        ledger = await self.start(['title'], hit=True)
        title = http(TITLE)
        await post(self.port, title.replace(b'POST', b'JUNK') if extra == 'create' else title)
        await ledger.advance(done(), done())
        await self.wait_phase()
        ledger.tick(61000, FAILED, sink=sink, receive=True, delay_ms=1)
        await self.read(FAILED)
        replies = await self.fixture('sink', *frames)
        if extra == 'hit':
            await post(self.port, http(message()))
        ledger.record(view(True, delivery))
        await ledger.advance(done(), done())
        await post(self.port, http(message()))
        await ledger.advance(done(), done())
        return replies

    def reseal(self, path):
        seal = self.root / 'seal.json'
        data = json.loads(seal.read_text())
        data['files'][path.stem] = digest(path)
        seal.write_text(json.dumps(data))

    async def test_live_matrix_requires_all_phases(self):
        await self.scenario()
        summary = verify_delegation(self.root)
        wait_http, hit_http = summary['wait_http'], summary['hit_http']
        self.assertEqual(wait_http, 0)
        self.assertEqual(hit_http, 0)
        self.assertEqual(summary['query_http'], 1)
        for name in ('phases', 'model'):
            path = self.root / f'{name}.jsonl'
            path.write_text(''.join(line for line in path.read_text().splitlines(True)
                                    if json.loads(line)['phase'] != 'query'))
            self.reseal(path)
        logs, _ = load_logs(self.root)
        cases = {case.name: case for case in matrix()}
        with self.assertRaisesRegex(AssertionError, 'missing live phase'):
            verify_steps(cases['query'], logs)
        with self.assertRaisesRegex(AssertionError, 'missing or duplicate live case'):
            replay(self.root)

        hour = cases['hour']
        clock, core = [], []
        for i in range(13):
            count = min(12, i + 1)
            phase = 'expired' if i == 12 else 'paused' if i == 11 else 'waiting'
            snapshot = FAILED if i == 12 else PENDING
            clock.append(dict(tick=i + 1, phase='wait', now=START + i * 300_000, read=i < 12,
                              snapshot=snapshot, receive=False, service='reply', manual=0, sink='accepted', delay_ms=0))
            terms = dict(reads_remaining=12 - count, notifications_remaining=1)
            attempts = [dict(kind='read', reason=None) for _ in range(count)]
            reason = 'expired' if i == 12 else 'budget_exhausted' if i == 11 else None
            core.append(dict(view=dict(phase=phase, reason=reason, delivery='unused', details=dict(terms=terms, attempts=attempts))))
        logs = dict(clock=clock, core=core, phases=[dict(phase=p, expected=[]) for p in ('create', 'wait')])
        reads, sends = verify_steps(hour, logs)
        self.assertEqual((reads, sends), (12, 0))
        with self.assertRaisesRegex(AssertionError, 'missing live step'):
            verify_steps(hour, dict(logs, core=core[1:]))
        with self.assertRaisesRegex(AssertionError, 'wrong live input'):
            verify_steps(hour, dict(logs, clock=clock[::-1]))
        core[-1]['view']['details']['terms']['reads_remaining'] = 1
        with self.assertRaisesRegex(AssertionError, 'wrong live budget'):
            verify_steps(hour, logs)

    def test_live_candidate_invalidation_does_not_excuse_missing_send(self):
        cases = {case.name: case for case in matrix()}
        case = cases['candidate']
        first, restarted, sent = view(), view(), view(True)
        first.update(reason=None)
        first['details'].update(attempts=[], observation=None)
        first['details']['terms']['reads_remaining'] = 2
        restarted.update(reason='restarted')
        restarted['details'].update(next_read=START + 60_000, observation=dict(
            head='h2', run='r2', observed_at=START, check=dict(status='failed', failed_step='unit-test')))
        sent.update(reason=None)
        sent['details']['observation'].update(head='h3', run='r3', observed_at=START + 60_000)
        for record in (first, restarted, sent):
            record['as_of'] = START + (60_000 if record is sent else 0)
            record['details']['confirmed_at'] = START
            record['details']['terms']['draft'] = dict(DRAFT, deadline=START + case.duration)
            for action in record['details']['attempts']:
                action['admitted_at'] = action['settled_at'] = START if action['attempt_id'] == 'read1' else START + 60_000
        core = [dict(view=v, ns=at) for v, at in [(first, 3), (restarted, 15), (sent, 17)]]
        clock = [dict(tick=i, ns=ns, now=START + step.offset, phase='hit' if step.hit else 'wait', **step.inputs())
                 for i, (step, ns) in enumerate(zip(case.steps, (2, 4, 16)), 1)]
        logs = dict(clock=clock, core=core, phases=[dict(phase=p, expected=[]) for p in ('create', 'wait', 'hit')])
        self.assertEqual(verify_steps(case, logs), (2, 1))
        with self.assertRaisesRegex(AssertionError, 'missing live step'):
            verify_steps(case, dict(logs, core=core[:-1], clock=clock[:-1]))
        missing_send = deepcopy(core[:2])
        missing_send[0]['view']['details']['terms']['reads_remaining'] = 1
        with self.assertRaisesRegex(AssertionError, 'unexpected outcome'):
            verify_steps(cases['ipc'], dict(logs, clock=[clock[0], dict(clock[1], receive=True)], core=missing_send))

        candidate = dict(restarted, phase='candidate', reason=None)
        events = []

        def event(ns, name, **data):
            events.append(dict(ns=ns, event=name, instance=INSTANCE, **data))

        event(-1, 'setup')
        event(0, 'starting', boot=1)
        event(1, 'boot', boot=1, pid=101)
        event(5, 'BeforeSend', delegation_id='d')
        event(6, 'inflight', view=candidate)
        event(7, 'kill', boot=1, pid=101)
        event(8, 'starting', boot=2)
        event(9, 'boot', boot=2, pid=102)
        event(10, 'recovered', view=restarted)
        event(11, 'stop', boot=2, pid=102)
        event(12, 'starting', boot=3)
        event(13, 'boot', boot=3, pid=103)
        event(14, 'recovered', view=restarted)
        event(18, 'stop', boot=3, pid=103)
        event(19, 'reaped')
        self.assertEqual(verify_processes(case, events, INSTANCE), 3)
        verify_recovery('candidate', events, sent, logs)
        for ns, reason in [(5, 'expected one BeforeSend'), (7, 'expected one kill'),
                           (9, 'missing or divergent recovery'), (10, 'missing or divergent recovery'),
                           (14, 'missing or divergent recovery')]:
            with self.subTest(remove=ns), self.assertRaisesRegex(AssertionError, reason):
                verify_recovery('candidate', [e for e in events if e['ns'] != ns], sent, logs)
        for ns, fields, reason in [
            (5, dict(ns=7), 'wrong crash boundary'),
            (6, dict(view=restarted), 'wrong interruption'),
            (7, dict(ns=9), 'missing or divergent recovery'),
            (10, dict(view=candidate), 'missing or divergent recovery'),
            (14, dict(ns=16), 'missing or divergent recovery'),
        ]:
            with self.subTest(change=ns), self.assertRaisesRegex(AssertionError, reason):
                broken = [dict(e, **fields) if e['ns'] == ns else e for e in events]
                verify_recovery('candidate', broken, sent, logs)

    async def test_model_listener_cannot_reuse_the_gateway_port(self):
        case = next(c for c in matrix() if c.name == 'ipc')
        listen = asyncio.start_server
        assigned = []

        def allocate():
            assigned.append(free_port())
            return assigned[-1]

        async def reuse_released_port(handler, host, port):
            return await listen(handler, host, assigned[-1] if assigned else port)

        with (patch('drive.free_port', allocate), patch('asyncio.start_server', reuse_released_port),
              patch.object(Runtime, 'start'), patch.object(Runtime, 'stop'), patch.object(Runtime, 'reap')):
            runtime = Runtime(self.root / 'server', self.root / 'default', self.root / 'provider')
            async with runtime.setup(case, self.root) as store:
                config = tomllib.loads((store / 'config.toml').read_text())
                gateway = config['gateway']
                self.assertNotEqual(config['providers']['qa-local']['base_url'],
                                    f"http://{gateway['host']}:{gateway['port']}")

    async def test_live_start_failure_has_no_retry(self):
        runtime = Runtime(None, None, None)
        runtime.port = free_port()
        runtime.case = next(c for c in matrix() if c.name == 'ipc')
        runtime.root = runtime.store = self.root
        runtime.instance = INSTANCE
        runtime.ledger = Ledger(self.root, INSTANCE, runtime.case.phases())
        message = 'Error: "Aleph error: PR delegation service temporarily unavailable"'
        for boot in range(1, 6):
            (self.root / f'gateway-{boot}.log').write_text(message)
        with patch('drive.gateway') as gateway:
            gateway.return_value.__aenter__.side_effect = AssertionError('Gateway exited 1; unavailable')
            with self.assertRaisesRegex(AssertionError, 'Gateway exited 1; unavailable'):
                await runtime.start()
            await runtime.stop()
            gateway.assert_called_once()

    def test_live_downtime_crosses_deadline(self):
        case = next(c for c in matrix() if c.name == 'downtime')
        wait, expired = case.steps
        self.assertTrue(wait.read and wait.offset < case.duration)
        self.assertTrue(expired.restart and expired.offset > case.duration)
        self.assertFalse(expired.read or expired.receive)
        self.assertEqual(expired.phase, 'expired')

    def test_live_failed_start_is_rejected(self):
        for case in matrix():
            store = self.root / case.name / 'home/.aleph'
            store.mkdir(parents=True)
            (store / 'live.json').write_text('{}')
            (store / 'events.jsonl').write_text('{"event":"startup-unavailable","boot":1}\n')
        with self.assertRaisesRegex(AssertionError, 'failed Gateway startup'):
            replay(self.root)

    async def test_live_expiry_and_revocation_are_not_generic_exceptions(self):
        await self.scenario()
        logs, instance = load_logs(self.root)
        with self.assertRaisesRegex(AssertionError, 'invalid expiry'):
            verify_effects(logs, instance, expired_before_read=True)
        with self.assertRaisesRegex(AssertionError, 'expected revoked'):
            verify_effects(logs, instance, revoked_read='read1')
        with self.assertRaisesRegex(AssertionError, 'effects after retirement'):
            verify_effects(logs, instance, retired_at=2)

    async def test_pending_connection_at_create_barrier(self):
        await self.scenario()
        self.assertEqual(verify_delegation(self.root)['create_http'], 1)
        path = self.root / 'model.jsonl'
        lines = path.read_text().splitlines(True)
        index, = [i for i, row in enumerate(map(json.loads, lines))
                  if row['phase'] == 'create' and row['event'] == 'close']
        del lines[index]
        path.write_text(''.join(lines))
        self.reseal(path)
        with self.assertRaisesRegex(AssertionError, 'create: pending connection'):
            verify_delegation(self.root)

    async def test_tamper_fact_or_receipt(self):
        replies = await self.scenario()
        self.assertEqual(replies, [dict(delegation_id='d', attempt_id='send', instance=INSTANCE,
                                       location='local', result='accepted')])
        result = verify_delegation(self.root)
        self.assertEqual([result[k] for k in ('reads', 'sends', 'wait_http', 'hit_http', 'query_http')],
                         [2, 1, 0, 0, 1])
        for name, original, replacement in [('service', 'h2', 'h3'), ('sink', 'accepted', 'rejected'),
                                             ('model', 'decision', 'unknown'), ('core', 'read2', 'read1'),
                                             ('clock', '61000', '61001')]:
            path = self.root / (name + '.jsonl')
            text = path.read_text()
            self.assertIn(original, text)
            path.write_text(text.replace(original, replacement, 1))
            with self.assertRaisesRegex(AssertionError, f'{name}: changed evidence'):
                verify_delegation(self.root)
            path.write_text(text)
        for path in self.root.glob('*.jsonl'):
            text = path.read_text()
            path.unlink()
            with self.assertRaisesRegex(AssertionError, rf'incomplete delegation evidence: .*{path.stem}\.jsonl'):
                verify_delegation(self.root)
            path.write_text(''.join(text.splitlines(True)[:-1]))
            with self.assertRaisesRegex(AssertionError, f'{path.stem}: changed evidence'):
                verify_delegation(self.root)
            path.write_text(text)
        self.assertEqual(verify_delegation(self.root), result)

    async def test_sink_modes(self):
        for mode, delivery, count in [('disconnect', 'unknown', 0), ('mismatch', 'unknown', 1),
                                      ('rejected', 'rejected', 1), ('duplicate', 'delivered', 2)]:
            with self.subTest(mode=mode):
                self.root = Path(self.tmp.name) / mode
                self.root.mkdir()
                self.assertEqual(len(await self.scenario(mode, delivery)), count)
                self.assertEqual(verify_delegation(self.root)['sends'], 1)

    async def test_unknown_is_not_success(self):
        await self.scenario('mismatch', 'delivered')
        with self.assertRaisesRegex(AssertionError, 'receipt does not prove delivery'):
            verify_delegation(self.root)

    async def test_duplicate_receive(self):
        replies = await self.scenario(frames=(FRAME, FRAME))
        self.assertEqual(len(replies), 2)
        with self.assertRaisesRegex(AssertionError, 'duplicate receive'):
            verify_delegation(self.root)

    async def test_send_at_deadline(self):
        deadline = DRAFT['deadline']
        for now in (deadline - 1, deadline):
            with self.subTest(now=now):
                self.root = Path(self.tmp.name) / str(now)
                self.root.mkdir()
                ledger = await self.start(hit=True)
                await ledger.advance(done(), done())
                await self.wait_phase()
                ledger.tick(61000, FAILED)
                await self.read(FAILED)
                candidate = view(True)
                candidate.update(phase='candidate', delivery='unused')
                candidate['details']['attempts'].pop()
                candidate['details']['terms']['notifications_remaining'] = 1
                ledger.record(candidate)
                ledger.tick(now, FAILED, read=False, receive=True)
                await self.fixture('sink', FRAME)
                sent = view(True)
                sent['as_of'] = now
                sent['details']['attempts'][-1].update(admitted_at=now, settled_at=now)
                ledger.record(sent)
                await ledger.advance(done(), done())
                await post(self.port, http(message()))
                await ledger.advance(done(), done())
                if now < deadline:
                    self.assertEqual(verify_delegation(self.root)['sends'], 1)
                else:
                    with self.assertRaisesRegex(AssertionError, 'send at or after deadline'):
                        verify_delegation(self.root)

    async def test_wait_requires_evidence(self):
        ledger = await self.start()
        await self.wait_phase()  # Simulate shifting the entire wait into creation.
        await ledger.advance(done(), done())
        with self.assertRaisesRegex(AssertionError, 'empty wait or hit phase'):
            verify_delegation(self.root)

    async def test_replay_checks_relations_without_relying_on_digest(self):
        await self.scenario()
        result = verify_delegation(self.root)
        for name, field, value, reason in [
                ('model', 'phase', 'wait', 'query: crossed barrier'),
                ('sink', 'reply.attempt_id', 'other', 'wrong receipt'),
                ('sink', 'reply.result', 'rejected', 'wrong receipt'),
                ('service', 'tick', 1, 'unattributed effect'),
                ('core', 'view.details.observation.head', 'h3', 'Core result mismatch'),
                ('clock', 'now', 3, 'clock mismatch'),
                ('phases', 'ready', 0, 'query: invalid barrier')]:
            with self.subTest(field=field):
                file = self.root / (name + '.jsonl')
                old = file.read_text()
                rows = list(map(json.loads, old.splitlines()))
                row = rows[-1]
                *parents, key = field.split('.')
                for parent in parents:
                    row = row[parent]
                row[key] = value
                file.write_text(''.join(json.dumps(r) + '\n' for r in rows))
                self.reseal(file)
                with self.assertRaisesRegex(AssertionError, reason):
                    verify_delegation(self.root)
                file.write_text(old)
                self.reseal(file)
        self.assertEqual(verify_delegation(self.root), result)

    async def test_manual_and_rate_limit(self):
        ledger = await self.start()
        await ledger.advance(done(), done())
        ledger.tick(1000, PENDING, manual=1)
        await self.read(PENDING)
        await self.read(PENDING)
        ledger.record(view(), manual=[PENDING])
        rate = dict(status='rate_limited', retry_at=400000)
        ledger.tick(61000, rate)
        await self.read(rate)
        current = view()
        current['as_of'] = 61000
        current['details']['terms']['reads_remaining'] = 0
        current['details']['attempts'].append(dict(attempt_id='r2', admitted_at=61000, settled_at=61000,
                                                    kind='read', reason='rate_limited'))
        ledger.record(current)
        await ledger.advance(done(), done())
        result = verify_delegation(self.root)
        self.assertEqual([result[k] for k in ('business', 'protocol', 'reads', 'manual')], [3, 3, 2, 1])

    async def test_disconnect_records_request(self):
        ledger = await self.start()
        await ledger.advance(done(), done())
        ledger.tick(1000, PENDING, service='disconnect')
        params = dict(name='pr_checks', arguments=ARGS)
        self.assertEqual(await self.fixture('service', dict(id=1, method='tools/call', params=params)), [])
        current = view()
        current['details']['attempts'][0]['reason'] = 'disconnected'
        current['details']['observation'] = None
        ledger.record(current)
        await ledger.advance(done(), done())
        self.assertEqual(verify_delegation(self.root)['business'], 1)

    async def test_extra_hit_and_malformed_http(self):
        for phase, reason in [('create', 'unmatched error'), ('hit', 'unexpected model requests')]:
            with self.subTest(phase=phase):
                self.root = Path(self.tmp.name) / phase
                self.root.mkdir()
                await self.scenario(extra=phase)
                with self.assertRaisesRegex(AssertionError, f'{phase}: {reason}'):
                    verify_delegation(self.root)

    async def test_effect_before_first_tick_is_not_dropped(self):
        params = dict(name='pr_checks', arguments=ARGS)
        for name, request in [('service', dict(id=1, method='tools/call', params=params)), ('sink', FRAME)]:
            with self.subTest(name=name):
                self.root = Path(self.tmp.name) / name
                self.root.mkdir()
                ledger = await self.start()
                await self.fixture(name, request)
                self.assertEqual(json.loads((self.root / f'{name}.jsonl').read_text())['tick'], 0)
                await ledger.advance(done(), done())
                await self.wait_phase()
                with self.assertRaisesRegex(AssertionError, 'missing or unattributed business evidence'):
                    verify_delegation(self.root)

    async def test_receipt_lost_before_core_commit(self):
        replies = await self.scenario('lost', 'unknown')
        self.assertEqual(replies[0]['result'], 'accepted')
        self.assertEqual(verify_delegation(self.root)['received'], 1)

    async def test_wrong_receipt_facts_are_not_hidden_by_sealing(self):
        await self.scenario(frames=(dict(FRAME, facts=dict(FRAME['facts'], head='h1')),))
        with self.assertRaisesRegex(AssertionError, 'wrong received facts'):
            verify_delegation(self.root)

    async def test_hit_cannot_be_relabelled_wait(self):
        ledger = await self.start()
        await ledger.advance(done(), done())
        ledger.tick(1000, PENDING)
        await self.read(PENDING)
        ledger.record(view())
        ledger.tick(61000, FAILED, receive=True)
        await self.read(FAILED)
        await self.fixture('sink', FRAME)
        ledger.record(view(True))
        await ledger.advance(done(), done())
        with self.assertRaisesRegex(AssertionError, 'hit outside hit phase'):
            verify_delegation(self.root)

    async def test_recovery_discards_candidate_and_reads_again(self):
        ledger = await self.start(hit=True)
        await ledger.advance(done(), done())
        ledger.tick(1000, PENDING, read=False)
        start = view()
        start['details'].update(attempts=[], observation=None)
        start['details']['terms']['reads_remaining'] = 2
        ledger.record(start)
        await ledger.advance(done(), done())
        ledger.tick(61000, FAILED)
        await self.read(FAILED)
        current = view(True)
        current.update(phase='waiting', delivery='unused')
        details = current['details']
        details['terms']['notifications_remaining'] = 1
        details['attempts'] = details['attempts'][1:2]
        details['terms']['reads_remaining'] = 1
        ledger.record(current)
        ledger.tick(121000, PENDING)
        await self.read(PENDING)
        current['as_of'] = 121000
        details['terms']['reads_remaining'] = 0
        details['attempts'].append(dict(attempt_id='r3', kind='read', admitted_at=121000,
                                        settled_at=121000, reason=None))
        details['observation'] = dict(view()['details']['observation'], observed_at=121000)
        ledger.record(current)
        await ledger.advance(done(), done())
        await post(self.port, http(message()))
        await ledger.advance(done(), done())
        self.assertEqual(verify_delegation(self.root)['sends'], 0)
