import unittest
from wire import check_case, mutations


class WireTests(unittest.TestCase):
    def test_explicit_null_and_identity(self):
        header = '00-' + 'a'*32 + '-' + 'b'*16 + '-01'
        raw = '{"id":null,"jsonrpc":"2.0","result":null,"traceparent":"' + header + '"}'
        payload = dict(id=None,jsonrpc='2.0',result=None)
        for wrong in [raw.replace('null','0',1), raw.replace('"result":null,',''), raw+' ']:
            with self.assertRaises(ValueError):
                check_case(payload, header, len(raw), wrong)
        check_case(payload, header, len(raw), raw)

    def test_mutations_are_distinct(self):
        bad = mutations(dict(id=1,jsonrpc='2.0',result=[dict(row=1,revision=21)]),'h')
        self.assertGreaterEqual(len(set(bad.values())), 7)
