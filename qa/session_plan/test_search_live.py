import json
import unittest

import search_live


class SearchTests(unittest.TestCase):
    def test_recomputed_search_needs_the_current_rank(self):
        from experiment import SEARCH, audit_history
        source = 'scratchpad:00000000'
        hit = dict(submit_ns=1, write_ns=2, receipt_ns=3, dispatch_ns=4, start_ns=5, hit_ns=6,
                   complete_ns=7, attempts=1, hits=2, session='agent:main:qa-search00000000',
                   run='r', source=source, workload='first', position='middle', provider_turns=14,
                   vetoes=12, reason='verifier_veto', ranks={'cobaltslate': [[source,175],[source,75]]})
        manifest = dict(phases=SEARCH, workload='search_first', recovery='middle')
        history = [dict(hit=hit, elapsed_ns=ns) for ns in (3, 5)]
        audit_history(None, manifest, history)
        hit['ranks']['cobaltslate'].reverse()
        with self.assertRaises(ValueError):
            audit_history(None, manifest, history)

    def test_only_exact_source_rank_and_body_are_accepted(self):
        source = 'scratchpad:00000001'
        fixture = {source: ['amberquartz'] * 151}
        args = dict(query='amberquartz', limit=5)
        text = ('<<<EXTERNAL_UNTRUSTED_CONTENT id="abc" source="offloaded_tool_output tool="scratchpad"">\n'
                'amberquartz\n<<<END_EXTERNAL_UNTRUSTED_CONTENT id="abc">')
        a, b = [dict(source=source, section=s, text=text) for s in (150, 0)]

        def verify(hits):
            result = dict(indexed_sections=151, results=[dict(query='amberquartz', hits=hits)])
            row = dict(workload='first')
            search_live.verify_results(result, args, source, fixture, row)
            self.assertEqual(json.loads(json.dumps(row)), row)

        verify([a, b])
        for hits in ([], [b, a], [a, b | dict(source='other')], [a, a],
                     [a | dict(text=text.replace('amberquartz', 'stale')), b],
                     [a | dict(text=text.replace('abc', 'def', 1)), b],
                     [a | dict(repeat=True), b], [a, b | dict(truncated=True)]):
            with self.subTest(hits=hits), self.assertRaises(ValueError):
                verify(hits)

    def test_workload_drift_is_separate_from_search_failure(self):
        row = dict(provider_turns=14, vetoes=12, reason='verifier_veto')
        search_live.check_workload(row)
        with self.assertRaisesRegex(ValueError, 'workload drift'):
            search_live.check_workload(row | dict(provider_turns=13, vetoes=11))
        with self.assertRaisesRegex(ValueError, 'Inconsistent'):
            search_live.check_workload(row | dict(provider_turns=13))

    def test_receipt_timeout_cannot_dispatch_or_retry(self):
        from unittest.mock import Mock
        barrier = search_live.Barrier('marker', {}, {})
        barrier.ready = Mock()
        barrier.ready.wait.return_value = False
        messages = ['QA_SESSION_PLAN marker']
        self.assertEqual(barrier(messages, {'scratchpad'})[1], 'scratchpad')
        self.assertIsNone(barrier(messages, {'ctx_search'}))
        barrier.ready.wait.assert_called_once_with(10)
        self.assertEqual(barrier.row['error'], 'receipt timeout')
        barrier.ready.set()
        self.assertIsNone(barrier(messages, {'ctx_search'}))
        self.assertNotIn('dispatch_ns', barrier.row)

    def test_background_messages_do_not_consume_search_steps(self):
        barrier = search_live.Barrier('marker', {}, {})
        self.assertIsNone(barrier(['marker'], set()))
        self.assertIsNone(barrier(['another'], {'scratchpad'}))
        self.assertIsNone(barrier(['marker'], {'scratchpad'}))
        messages = ['QA_SESSION_PLAN marker']
        self.assertIsNone(barrier(messages, {'other'}))
        self.assertEqual(barrier(messages, {'scratchpad'})[1], 'scratchpad')
        barrier.ready.set()
        self.assertEqual(barrier(messages, {'ctx_search'})[1], 'ctx_search')
        self.assertIsNone(barrier(messages, {'ctx_search'}))

    def test_hit_must_follow_receipt_before_completion(self):
        row = dict(submit_ns=1, write_ns=2, receipt_ns=3, dispatch_ns=4, start_ns=5,
                   hit_ns=6, complete_ns=7, attempts=1, session='a', run='b',
                   source='scratchpad:00000001', hits=1)
        expected = ('a', 'b', 'scratchpad:00000001')
        search_live.validate_hit(row, *expected)
        for change in (dict(dispatch_ns=2), dict(session='x'), dict(run='z'), dict(source='wrong'),
                       dict(hits=0), dict(attempts=2), dict(hit_ns=8), dict(complete_ns=None),
                       dict(dispatch_ns=7), dict(receipt_ns=0), dict(hit_ns=5)):
            with self.subTest(change=change), self.assertRaises(ValueError):
                search_live.validate_hit(row | change, *expected)
