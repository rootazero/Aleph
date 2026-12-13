"""Check raw probe receipts without building the Core."""

import tempfile
import unittest
from pathlib import Path

import measure_resource_discovery as measure


def receipt():
    for i in range(5, 35):
        for size in (1, 2, 100, 1000):
            yield f'RESOURCE,{size},{i},1,2,3,4'
        for case in ('true_empty', 'dense', 'sparse', 'empty', 'reader', 'reader2', 'during_write', 'channels',
                     'sparse_reader', 'sparse_reader2', 'sparse_during_write',
                     'empty_reader', 'empty_reader2', 'empty_during_write',
                     'true_empty_reader', 'true_empty_reader2', 'channels_reader', 'channels_reader2',
                     'channels_during_write'):
            yield f'DISCOVERY,{case},{i},1,50,5,6'
            if not case.endswith('during_write'):
                yield f'WIRE,{case},{i},abc'
        yield f'WRITE,{i},7'
        for case in ('sparse', 'empty', 'channels'):
            yield f'WRITE,{case},{i},7'
    for size in (1, 100, 1000):
        for mode in ('noop', 'single', 'all', 'concurrent'):
            n = size if mode == 'all' else int(mode != 'noop')
            for i in range(35):
                yield f'DELTA,{size},{mode},{i},1,2,{n},{n},{int(n > 0)},0'
    yield 'PROBES_OK'


class ReceiptTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.data = '\n'.join(receipt())

    def test_replay_rejected_on_either_arm(self):
        for arm in ('a', 'b'):
            with self.subTest(arm=arm):
                path = self.root / f'1-{arm}.log'
                path.write_text(self.data)
                self.assertEqual(len(measure.samples(path, True)['providers/1/noop/update']), 30)
                path.write_text(self.data.replace('noop,0,1,2,0,0,0,0', 'noop,0,1,2,0,1,0,0'))
                with self.assertRaises(ValueError):
                    measure.samples(path, True)

    def test_requires_true_empty_and_named_writes(self):
        path = self.root / 'run.log'
        path.write_text(self.data)
        result = measure.samples(path)
        self.assertEqual(result['sparse_during_write/replace'], [7] * 30)
        self.assertEqual(result['true_empty/describe'], [5] * 30)
        for record in ('DISCOVERY,true_empty,', 'WRITE,channels,'):
            path.write_text(self.data.replace(record, 'MISSING,'))
            with self.assertRaises(ValueError):
                measure.samples(path)

    def test_rejects_same_size_response_with_changed_payload(self):
        path = self.root / 'run.log'
        path.write_text(self.data)
        a = measure.samples(path)
        path.write_text(self.data.replace('WIRE,dense,5,abc', 'WIRE,dense,5,def'))
        b = measure.samples(path)
        with self.assertRaisesRegex(ValueError, 'dense/wire'):
            measure.compare([dict(a=a, b=b)])

    def test_invalid_runs(self):
        path = self.root / 'run.log'
        for invalid in (self.data[:-1], 'STAGE,bad\n' + self.data,
                        'WRITE,5,7\n' + self.data, self.data.replace('WRITE,8,7', ''),
                        self.data.replace('noop,0,1,2,0,0,0,0', 'noop,0,1,2,0,0,0,1')):
            path.write_text(invalid)
            with self.assertRaises(ValueError):
                measure.samples(path, True)

    def test_nearest_rank(self):
        for q, rank in ((.50, 15), (.95, 29), (.99, 30)):
            self.assertEqual(measure.quantile_ns(list(range(30, 0, -1)), q), rank)

    def test_duration_rate(self):
        self.assertEqual(measure.rate([[100_000_000, 300_000_000]]), 5.0)
        self.assertIsNone(measure.rate([[0]]))

    def test_private_environment(self):
        a, b = [measure.probe_environment(self.root / arm) for arm in 'ab']
        for name in ('HOME', 'TMPDIR', 'ALEPH_HOME', 'XDG_CONFIG_HOME', 'XDG_CACHE_HOME', 'XDG_DATA_HOME'):
            self.assertNotEqual(a[name], b[name])
            self.assertTrue(Path(a[name]).is_dir())
        self.assertEqual(a['CARGO_HOME'], b['CARGO_HOME'])


if __name__ == '__main__':
    unittest.main()
