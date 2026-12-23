"""Exercise the feature build with the same Gateway and model as C5."""

import json
import os
from pathlib import Path
import tempfile
import unittest

from handoff_sampling import Chat, isolated


@unittest.skipUnless(os.environ.get('ALEPH_HANDOFF_BENCH_SERVER'), 'requires handoff-bench build')
class HandoffInstrumentationTests(unittest.TestCase):
    def test_only_the_admitted_real_send_completes_the_switch(self):
        server = Path(os.environ['ALEPH_HANDOFF_BENCH_SERVER']).resolve(strict=True)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with isolated(server, 'file', root) as session:
                from model_usage_gateway import Refused

                chat = Chat(True)
                session.turn(chat, 'before')
                revision = chat.revision
                request, _, _ = session.switch(chat, None)
                with self.assertRaises(Refused) as caught:
                    session.call('chat.send', dict(session_key=chat.key, message='stale',
                                                   expected_revision=revision, mode='chat', stream=True))
                self.assertEqual(caught.exception.args[0]['data']['reason'], 'conflict')
                switched = json.loads(session.stream.read())
                self.assertEqual(switched['request_id'], request)
                accepted = session.turn(chat, 'after')
            events = [json.loads(line) for line in (root / 'trace.jsonl').read_text().splitlines()]
            self.assertEqual([event['kind'] for event in events], ['switched', 'ready'])
            self.assertEqual(events[1]['run_id'], accepted['run_id'])

    def test_switch_and_first_model_request_share_the_core_clock(self):
        server = Path(os.environ['ALEPH_HANDOFF_BENCH_SERVER']).resolve(strict=True)
        for backend in ('file', 'sqlite'):
            with self.subTest(backend=backend), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                with isolated(server, backend, root) as session:
                    chat = Chat(True)
                    prompt = 'PRIVATE repeated fixture input'
                    session.turn(chat, prompt)
                    session.turn(chat, prompt)
                    for depth in (4, 6):
                        revision = chat.revision
                        record = session.turn(chat, prompt, switch=True)
                        self.assertEqual(record['history_count'], depth)
                        switch, ready = record['timestamps']
                        self.assertGreater(switch['storage_ns'], 0)
                        self.assertGreater(ready['storage_ns'], 0)
                        self.assertGreater(ready['projection_ns'], 0)
                        replay = session.call('chat.switch_agent', dict(
                            session_key=chat.key, expected_revision=revision,
                            agent_id=chat.agent, request_id=record['request_id']))
                        self.assertEqual(replay['revision'], chat.revision)
                        self.assertEqual(session.stream.read(), '')
                self.assertNotIn(prompt, (root / 'trace.jsonl').read_text())
