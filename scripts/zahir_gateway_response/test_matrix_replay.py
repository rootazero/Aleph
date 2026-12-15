import unittest
from matrix_replay import ordered
from live import encode
from hashlib import sha256


class TestReplay(unittest.TestCase):
    def test_joint_receipts_require_same_process(self):
        from matrix_replay import joint_receipts
        records = 'joint 45\nsame\ndifferent\n0 ok\nextra'
        with self.assertRaises(ValueError):
            joint_receipts(records, 46)
        self.assertEqual(joint_receipts(records, 45), 'same\ndifferent\n0 ok\n')

    def test_matrix_gap_duplicate_tamper_reorder(self):
        def frame(i):
            raw = encode(dict(id=i))
            return dict(raw=raw, pid=3, request=raw, start=2*i, end=2*i+1,
                        client=0, length=len(raw), sha=sha256(raw.encode()).hexdigest())
        a, b = map(frame, (10000, 10001))
        for bad in [[a,a], [b], [a,dict(b,sha='')], [dict(a,pid=4)], [a,dict(b,start=0)],
                    [a,dict(b,end=-1)], [dict(a,length=2)], [dict(a,raw=b['raw'])]]:
            with self.assertRaises(ValueError):
                list(ordered(map(encode,bad),3))
        self.assertEqual(list(ordered(map(encode,[dict(b,client=1),a]),3)),[a,dict(b,client=1)])
