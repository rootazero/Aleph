import hashlib
import json
from pathlib import Path
import tempfile
import unittest

from records import classify, schedule, validate_run, parse, inspect_frame


class Records(unittest.TestCase):
    def test_backlog(self):
        for v, label in [(21,'other'), (22,'old'), (23,'new')]:
            self.assertEqual(classify((v,)*1000, (22,)*1000, (23,)*1000), label)
        with self.assertRaises(ValueError):
            classify((1,2), (1,1), (2,2))

    def test_open_loop(self):
        self.assertEqual(schedule(1000,100,1), [(0,0,1000),(0,1,990),(0,2,1005),(0,3,1040)])
        self.assertEqual(schedule(1000,101,2)[4], (1,0,80001000))

    def test_nested_duplicate(self):
        with self.assertRaises(ValueError):
            parse('{"r":{"x":1,"x":1}}')

    def test_mutations(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)/'frames'
            ident = dict(run='A', launch='start', pid=11, binary='b'*64)
            row = dict(descriptor=dict(id='row',revision=1))
            data = dict(cursor=9,capabilities=[row])
            header = '00-'+'a'*32+'-'+'b'*16+'-01'
            raw = json.dumps(dict(id=1,jsonrpc='2.0',result=data,traceparent=header))
            expect = dict(reader=1, connection='c1', seq=1, request=1, receipt=2,
                          plan=9, write=2, vector=[1], ids=['row'], cursor=9)
            event = dict(**ident, **expect, raw=raw, start=10, end=12, cpu=1,
                         rss_pid=11, rss=800, error=None, timeout=False, waits=[],
                         **{k:v for k,v in inspect_frame(raw,1).items() if k not in expect})
            trusted = dict(**ident, calls=[dict(**expect, digest=event['digest'])])
            def check(events):
                path.write_text(chr(10).join(map(json.dumps,events)))
                return validate_run(path, trusted)
            for name, value in dict(pid=12, launch='other', binary='a'*64, run='C', receipt=1,
                    rss_pid=13, seq=2, connection='c3', reader=2, cursor=8, start=8, end=0,
                    cpu=-1, plan=8, count=0, length=len(raw)+1, digest='x', vector=[2],
                    ids=['y'], raw=raw.replace('"id": 1','"id": true'), request=2,
                    waits=[[10,11]], error='bad', timeout=True, write=3).items():
                with self.subTest(field=name), self.assertRaises(ValueError):
                    check([dict(event, **{name:value})])
            for events in [[],[event,event]]:
                with self.assertRaises(ValueError):
                    check(events)
            self.assertEqual(check([event])['accepted'], 1)
