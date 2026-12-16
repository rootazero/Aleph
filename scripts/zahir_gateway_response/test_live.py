import unittest
from live import transition, committed, compare_inventory


class Live(unittest.TestCase):
    def test_zero_revisions_are_scoped(self):
        from records import inspect_frame
        import json
        response = dict(id=1, jsonrpc='2.0', traceparent='00-'+'a'*32+'-'+'b'*16+'-01',
                        result=dict(cursor=9, capabilities=[dict(descriptor=dict(id='voice/conversation', revision=0))]))
        response = dict(sorted(response.items()))
        with self.assertRaises(ValueError):
            inspect_frame(json.dumps(response), 1)
        inspect_frame(json.dumps(response), 1, zero={'voice/conversation'})
        with self.assertRaises(ValueError):
            inspect_frame(json.dumps(response), 1, zero={'other'})

    def test_order_and_membership(self):
        a = {'a': 3, 'b': 3}
        b = {'a': 4, 'b': 4}
        for bad in [dict(b=4, a=4), {'a': 4}, dict(a=4, b=3), dict(a=3, b=3)]:
            with self.assertRaises(ValueError):
                transition(a, bad, {'a', 'b'}, set())
        transition(a, b, {'a', 'b'}, set())
        with self.assertRaises(ValueError):
            compare_inventory([1, 2], [2, 1])

    def test_replay_uses_effects_not_ack_order(self):
        first = dict(path='x', old_value=1, new_value=2)
        second = dict(path='x', old_value=2, new_value=3)
        self.assertEqual(committed({'x': 1}, [second, first], 3), [1, 0])
        self.assertEqual(committed({'x': 1}, [dict(second,old_value=1), first], 2), [0, 1])
        with self.assertRaises(ValueError):
            committed({'x': 1}, [second, first], 9)
        with self.assertRaises(ValueError):
            committed({'x': 1}, [first, first], 2)
