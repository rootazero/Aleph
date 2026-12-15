"""Inject a one-read Channel projection lag without a Core or network."""
import json
import sys
import tempfile
import unittest
from pathlib import Path
from types import ModuleType, SimpleNamespace
from unittest.mock import patch

# The fault fixture needs only the RPC callables, even on hosts without websockets.
with patch.dict(sys.modules, {'websockets': ModuleType('websockets'),
                              'websockets.asyncio.client': SimpleNamespace(ClientConnection=object)}):
    import zahir_provider_dual as dual


def response(names):
    return {'capabilities': [{'descriptor': {
        'id': dual.channel_id(name), 'namespace': dual.CHANNELS, 'kind': 'Resource', 'revision': 1,
        'provider_status': {'channel_id': name, 'state': 'disabled'},
    }} for name in names]}


async def member(*args):
    return response(())


class FirstReadTests(unittest.IsolatedAsyncioTestCase):
    async def check_lag(self, expected, stale, lagging):
        calls = []

        def operator(transport):
            async def describe(method, params):
                calls.append((transport, method, params))
                lag = transport == lagging and sum(t == transport for t, *_ in calls) == 1
                return response(stale if lag else expected)
            return describe

        _, restricted, receipt = await dual.first_channels(operator('ipc'), operator('gateway'), member, expected)
        self.assertEqual(restricted['capabilities'], [])
        self.assertCountEqual(calls, [(t, 'capabilities.describe', {'namespace': dual.CHANNELS})
                                      for t in ('ipc', 'gateway')])
        self.assertEqual(receipt['ok'], lagging is None)
        self.assertEqual(receipt['equal'], lagging is None)
        for transport in ('ipc', 'gateway'):
            actual = stale if transport == lagging else expected
            self.assertCountEqual(receipt[transport]['ids'], [dual.channel_id(name) for name in actual])
            self.assertGreaterEqual(receipt[transport]['elapsed_ns'], 0)
        return receipt

    async def test_creation_and_deletion_lag_saved_before_failure(self):
        for stage in ('channel-create', 'channel-delete'):
            with self.subTest(stage=stage), tempfile.TemporaryDirectory() as folder:
                create = await self.check_lag(('qa-cold', 'qa-peer'), ('qa-cold',),
                                              'gateway' if stage == 'channel-create' else None)
                delete = await self.check_lag(('qa-cold',), ('qa-cold', 'qa-peer'),
                                              'ipc' if stage == 'channel-delete' else None)
                report = {'concurrent_reads': 40, 'member_rows': 0,
                          'policy_targets': {'policies.browser': ['policies.browser']},
                          'immediate_reads': {'channel-create': create, 'channel-delete': delete}}
                evidence = Path(folder)
                with self.assertRaises(AssertionError):
                    dual.finish(evidence, report)
                self.assertEqual(json.loads((evidence / 'receipt.json').read_text()), report)

    async def test_error_is_recorded_without_rpc_details(self):
        async def unavailable(*args):
            raise RuntimeError('private RPC data')

        _, _, receipt = await dual.first_channels(unavailable, unavailable, member, ('qa-cold',))
        self.assertFalse(receipt['ok'])
        self.assertEqual(receipt['ipc']['error'], 'RuntimeError')
        self.assertNotIn('private RPC data', json.dumps(receipt))

    def test_search_overlap_requires_a_complete_snapshot_and_fresh_first_read(self):
        alpha, beta = (f'{dual.SEARCH}/{name}' for name in ('alpha', 'beta'))
        before = {alpha: 1, beta: 2}
        after = {alpha: 3, beta: 2}
        for during in (before, after):
            dual.check_search_edit(before, during, after, False)
        for during, first in [(before, before), ({beta: 2}, after), ({alpha: 2, beta: 2}, after),
                              (before, {alpha: 3, beta: 4})]:
            with self.subTest(during=during, first=first), self.assertRaises(AssertionError):
                dual.check_search_edit(before, during, first, False)

    async def test_same_stale_reply_on_both_transports_fails(self):
        async def stale(*args):
            return response(('qa-cold',))

        _, _, receipt = await dual.first_channels(stale, stale, member, ('qa-cold', 'qa-peer'))
        self.assertTrue(receipt['equal'])
        self.assertFalse(receipt['ok'])
        _, _, fresh = await dual.first_channels(stale, stale, member, ('qa-cold',))
        self.assertTrue(fresh['ok'])


if __name__ == '__main__':
    unittest.main()
