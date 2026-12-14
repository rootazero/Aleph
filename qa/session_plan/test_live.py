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
    def test_spill_gap_cannot_pass_with_a_stale_or_unpaired_terminal(self):
        from spill_gap import check_summary
        current = dict(instance_id='i', revision='2')
        plan = dict(items=[dict(number=1, text='Check 1', status='completed')])
        history = dict(plan=plan, plan_stamp=current)
        for valid in ({}, history):
            self.assertTrue(check_summary(history, valid, True))
        for invalid in (dict(plan=plan), dict(plan_stamp=current),
                        dict(plan=plan, plan_stamp=dict(current, revision='1')),
                        dict(plan=None, plan_stamp=current)):
            self.assertFalse(check_summary(history, invalid, True))
        self.assertFalse(check_summary(history, {}, False))

    def test_clear_terminal_uses_legacy_empty_snapshot(self):
        from run import check_terminal
        stamp = dict(instance_id='i', revision='2')
        def verify(plan):
            check_terminal({'terminal': dict(plan=plan, plan_stamp=stamp)}, None, stamp, False)
        verify(dict(items=[], complete=False))
        with self.assertRaises(ValueError):
            verify(None)

    def test_clear_then_missing_then_stale(self):
        from live import observe_plan
        active = dict(plan={'items': []}, plan_stamp=dict(instance_id='i', revision='2'))
        cleared = dict(plan=None, plan_stamp=dict(instance_id='i', revision='3'))
        self.assertEqual(observe_plan(active, {}), active)
        restored = observe_plan(observe_plan(active, cleared), {})
        restored = observe_plan(restored, active)
        self.assertIsNone(restored['plan'])
        self.assertEqual(restored['plan_stamp']['revision'], '3')
        for partial in (dict(plan=None), dict(plan_stamp=active['plan_stamp'])):
            with self.assertRaises(ValueError):
                observe_plan(active, partial)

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
