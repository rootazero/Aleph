import tempfile
import unittest
from pathlib import Path

import measure_resource_discovery as timing


def run_log():
    for i in range(5, 35):
        for n in (1, 2, 100, 1000):
            yield f'RESOURCE,{n},{i},10,20,30,40'
        for name, rows in [('dense', 1000), ('sparse', 10), ('empty', 0), ('reader', 1000),
                           ('reader2', 1000), ('during_write', 1000), ('channels', 128)]:
            yield f'DISCOVERY,{name},{i},{rows},123,2000000,1'
        yield f'WRITE,{i},23'
    yield 'test result: ok. 2 passed; 0 failed;'
    yield 'PROBES_OK'


class Measurement(unittest.TestCase):
    def test_nearest_rank(self):
        values = list(range(30, 0, -1))
        self.assertEqual(timing.quantile(values, 50), 15.5)
        self.assertEqual(timing.quantile(values, 95), 29)
        self.assertEqual(timing.quantile(values, 99), 30)

    def test_invalid_run(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / 'run'
            text = '\n'.join(run_log())
            path.write_text(text)
            self.assertEqual(timing.samples(path)['during_write/replace'], [23] * 30)
            for old, new in [('PROBES_OK', ''), ('WRITE,7,23', ''), ('WRITE,7,23', 'WRITE,8,23'),
                             ('ok. 2 passed', 'FAILED. 1 passed'), ('dense,6,1000', 'dense,6,999'),
                             ('1000,123,', '1000,0,'), ('dense,6,1000,123', 'dense,6,1000,121'), ('STAGE', 'STAGE'), ('LOCK', 'LOCK')]:
                with self.subTest(old=old, new=new):
                    path.write_text(text.replace(old, new) if old != new else old + ',x\n' + text)
                    self.assertRaises(ValueError, timing.samples, path)

    def test_waits_join_by_sample(self):
        from analyze_resource_contention import total_wait
        waits = [total_wait([(0, 1, 2), (3, 12, 13)]), total_wait([(0, 9, 10), (11, 12, 13)])]
        self.assertEqual(waits, [10, 10])
        self.assertRaises(ValueError, total_wait, [(0, 1, 3), (2, 3, 4)])
        self.assertRaises(ValueError, total_wait, [(4, 1, 5)])
