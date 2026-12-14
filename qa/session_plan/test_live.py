"""An RPC reply can overtake frames from the event subscription."""
import json
import unittest
from collections import deque

from live import TOPIC, barrier


def change(key):
    return {'session_key': key, 'plan_stamp': {'instance_id': 'core', 'revision': '1'}, 'plan': None}


class Subscription:
    def __init__(self, *changes):
        self.frames = deque({'method': 'event', 'params': {'topic': TOPIC, 'data': row}}
                            for row in changes)

    def send(self, request):
        self.frames.appendleft({'id': json.loads(request)['id'], 'result': {}})

    def recv(self, timeout):
        if not self.frames:
            raise TimeoutError('No more subscribed events')
        return json.dumps(self.frames.popleft())


class LiveDelivery(unittest.TestCase):
    def test_partial_frame_fails(self):
        from contextlib import nullcontext
        from unittest.mock import Mock, patch
        from nsh_s2_shell.desktop_ipc import desktop_rpc
        stream = Mock()
        stream.write.side_effect = len
        for header, body, phase, expected in [((182).to_bytes(4, 'big'), b'', 'body', 182),
                                              (b'\x00', b'', 'header', 4)]:
            read = Mock(side_effect=[header, body])
            with patch('nsh_s2_shell.desktop_ipc.desktop_stream', return_value=nullcontext((stream, read))):
                actual = len(header) if phase == 'header' else len(body)
                message = rf'system.hello {phase} expected={expected} received={actual} elapsed_ns=\d+'
                with self.assertRaisesRegex(RuntimeError, message), desktop_rpc(None):
                    self.fail('Truncated frame accepted')

    def test_delayed_denied_frame_is_visible_before_positive_marker(self):
        denied, allowed = change('private'), change('room')
        ws = Subscription(denied, allowed)
        self.assertEqual(barrier(ws, allowed), [denied, allowed])

    def test_unrelated_session_at_same_revision_cannot_end_check(self):
        with self.assertRaises(TimeoutError):
            barrier(Subscription(change('other')), change('room'))

    def test_prior_instance_with_same_session_and_revision_is_not_the_marker(self):
        expected = change('room')
        stale = change('room')
        stale['plan_stamp']['instance_id'] = 'retired'
        self.assertEqual(barrier(Subscription(stale, expected), expected), [stale, expected])

    def test_silent_subscription_cannot_pass(self):
        with self.assertRaises(TimeoutError):
            barrier(Subscription(), change('room'))
