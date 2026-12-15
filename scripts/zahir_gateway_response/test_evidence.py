import unittest

from evidence import check_trace, check_team


class EvidenceTests(unittest.TestCase):
    def test_double_commit(self):
        sample = dict(built=2000,calls=2000,commits=1,notify=1)
        for key in sample:
            with self.assertRaises(ValueError):
                check_trace(dict(sample, **{key: sample[key]+1}),1000,2)
        check_trace(sample,1000,2)

    def test_wrong_cached_response(self):
        first = dict(id=2,jsonrpc='2.0',result={'team_id':'x'},traceparent='header')
        hit = dict(jsonrpc='2.0',result=first['result'],id=3)
        conflict = dict(jsonrpc='2.0',error=dict(code=-32602,
            message='idempotency_key already belongs to a different request'),id=4)
        for bad in [dict(hit,result={'team_id':'y'}),dict(hit,id=2),dict(hit,traceparent=None)]:
            with self.assertRaises(ValueError):
                check_team(first,bad,conflict)
        check_team(first,hit,conflict)
