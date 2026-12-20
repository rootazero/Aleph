"""Small real control checks. No production model or desktop process."""

import os
from pathlib import Path
import tempfile
import unittest

from handoff_sampling import CASES, Case, build_snapshot, sample


CONTROL = os.environ.get('HANDOFF_CONTROL_SERVER')


@unittest.skipUnless(CONTROL, 'set HANDOFF_CONTROL_SERVER to the old release binary')
class OldGatewayTests(unittest.TestCase):
    def test_control_survives_snapshot_restore_on_both_stores(self):
        for backend in ('file', 'sqlite'):
            with self.subTest(backend=backend), tempfile.TemporaryDirectory(dir='/tmp') as directory:
                server = Path(CONTROL).resolve(strict=True)
                snapshot = build_snapshot(server, backend, CASES['ordinary'], Path(directory))
                for cache in ('cold', 'warm'):
                    result = sample(server, snapshot, cache)
                    self.assertGreater(result['metrics']['send_ns'], 0)
                    self.assertGreater(result['metrics']['history_ns'], 0)
                    self.assertGreater(result['metrics']['first_delta_ns'], 0)
                    self.assertNotIn('core_ns', result['metrics'])
                    self.assertEqual(result['turns'][0]['history_count'], 2)
                    self.assertNotIn('qa-dummy', str(result))
                    self.assertNotIn('m20261220', str(result))

    def test_ordinary_history_survives_compression_and_rpc_thresholds(self):
        server = Path(CONTROL).resolve(strict=True)
        for backend in ('file', 'sqlite'):
            with self.subTest(backend=backend), tempfile.TemporaryDirectory(dir='/tmp') as directory:
                snapshot = build_snapshot(server, backend, Case(32, 0), Path(directory))
                record = sample(server, snapshot, 'cold')
                self.assertEqual(record['turns'][0]['history_count'], 64)
                self.assertEqual(len(record['rows']), 66)

    def test_old_gateway_is_not_a_candidate(self):
        with tempfile.TemporaryDirectory(dir='/tmp') as directory, self.assertRaisesRegex(
                ValueError, 'independent chat'):
            build_snapshot(Path(CONTROL).resolve(strict=True), 'file', CASES['short'], Path(directory))


class SyntheticSessionTests(unittest.TestCase):
    def test_conflict_evidence_matches_submitted_requests(self):
        import sys
        from types import SimpleNamespace
        from unittest.mock import patch
        from handoff_sampling import B, Chat, Session

        class Refused(Exception):
            pass

        attempts = []

        def success(method, params):
            attempts.append(params)
            return dict(agent_id=B, revision=8)

        def conflict(method, params):
            attempts.append(params)
            raise Refused(dict(data=dict(reason='conflict')))

        session = Session(SimpleNamespace(child=SimpleNamespace(pid=9)), None, None)
        session.call = conflict
        with patch.dict(sys.modules, model_usage_gateway=SimpleNamespace(Refused=Refused)):
            request, _, evidence = session.switch(Chat(True, 'key', 'main', 7), success)
        self.assertEqual({a['request_id'] for a in attempts}, {a['request_id'] for a in evidence})
        self.assertEqual(len({a['request_id'] for a in attempts}), 2)
        self.assertEqual(evidence[1], dict(request_id=request, expected_revision=7, revision=8))
        self.assertEqual(evidence[0]['reason'], 'conflict')
        self.assertEqual(evidence[0]['expected_revision'], 7)

    def test_stream_sequence_rejects_repeats_and_reversals(self):
        from types import SimpleNamespace
        from handoff_sampling import Session

        for method in ('stream.response_chunk', 'stream.run_complete'):
            for seq in (5, 4, True, -1, 2**64):
                with self.subTest(method=method, seq=seq):
                    session = Session(SimpleNamespace(child=SimpleNamespace(pid=9)), None, None)
                    session.observe(dict(method='stream.run_accepted', params=dict(run_id='r', session_key='key')))
                    session.observe(dict(method='stream.response_chunk', params=dict(run_id='r', seq=5, delta='a')))
                    session.observe(dict(method='stream.response_chunk', params=dict(run_id='r', delta='b')))
                    with self.assertRaises(ValueError):
                        session.observe(dict(method=method, params=dict(run_id='r', seq=seq, delta='c')))

    def test_complete_receipt_and_model_are_not_core_measurements(self):
        import io
        import json
        from types import SimpleNamespace
        from handoff_sampling import Chat, Session, answer, digest
        from test_handoff_live import B, Turn

        reply = answer(B, 'next')
        accepted, chunk, complete = 'run_accepted', 'response_chunk', 'run_complete'
        valid = [(accepted, ''), (chunk, reply[:2]), (chunk, reply[2:]), (complete, '')]
        numbered = [(accepted, '', 9), (chunk, reply[:2], 0), ('context_gauge', '', 20),
                    (chunk, reply[2:], 3), (complete, '', 4)]
        for trace, frames, error in [
                (True, valid, None), (True, numbered, None), (False, valid, 'Core trace'),
                (True, [(accepted, ''), (chunk, 'ok'), (complete, '')], 'stream'),
                (True, [valid[0], valid[2], valid[1], valid[3]], 'stream'),
                (True, [valid[1], valid[0], *valid[2:]], 'stream'),
                (True, [*valid[:2], valid[3], valid[2]], 'stream'),
                (True, [*valid, valid[3]], 'stream')]:
            with self.subTest(trace=trace, frames=frames):
                chat = Chat(True, 'key', 'main', 0, [Turn('first', 'main', 'answer', 'old')], ['1', '2'])
                binding = dict(agent_id=B, revision=1)
                call_pipe = SimpleNamespace(poll=lambda timeout: True, recv=lambda: (B, [
                    ('user', digest('first')), ('assistant', digest('answer')), ('user', digest('next'))]))
                session = Session(SimpleNamespace(child=SimpleNamespace(pid=9)), call_pipe, io.StringIO())
                events = []

                def call(method, params):
                    if method == 'chat.switch_agent':
                        events.append(dict(kind='switched', v=1, pid=9, request_id=params['request_id'],
                                           received_ns=0, committed_ns=10, storage_ns=5, projection_ns=0))
                        return binding
                    if method == 'chat.send':
                        self.assertEqual(params['expected_revision'], 1)
                        events.append(dict(kind='ready', v=1, pid=9, run_id='run', received_ns=13,
                                           ready_ns=38, storage_ns=2, projection_ns=12, rows=chat.rows()))
                        if trace:
                            session.stream = io.StringIO(''.join(json.dumps(e) + '\n' for e in events))
                        for name, delta, *seq in frames:
                            event = dict(run_id='run', session_key='key', delta=delta)
                            if seq:
                                event['seq'] = seq[0]
                            session.observe(dict(method='stream.' + name, params=event))
                        return dict(run_id='run', session_key='key', message_id='3', agent_binding=binding,
                                    streaming=True)
                    self.assertEqual(method, 'chat.history')
                    return dict(session_key='key', active_run=None, pending=[],
                                session=dict(session_key='key', agent_binding=binding),
                                scrollback=dict(status='ready', requested_before=None, next_before=None),
                                messages=[dict(message_id='1', role='user', content='first'),
                                          dict(message_id='2', role='assistant', content='answer',
                                               run_id='old', author_agent_id='main'),
                                          dict(message_id='3', role='user', content='next'),
                                          dict(message_id='4', role='assistant', content=answer(B, 'next'),
                                               run_id='run', author_agent_id=B)])

                session.call = call
                if error:
                    with self.assertRaisesRegex(ValueError, error):
                        session.turn(chat, 'next', switch=True)
                else:
                    result = session.turn(chat, 'next', switch=True)
                    self.assertEqual(result['metrics']['core_ns'], 35)
                    self.assertEqual(result['metrics']['elapsed_ns'], 38)
                    self.assertEqual(result['stream_sha256'], digest(reply))
