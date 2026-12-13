"""Check raw probe receipts without building the Core."""

import tempfile
import unittest
from pathlib import Path

import measure_resource_discovery_pass3 as measure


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
    for size in (1, 2, 100, 1000):
        modes = ['noop', 'single', 'all', 'concurrent'] if size != 2 else []
        if size > 1:
            modes.append('route')
        for mode in modes:
            n = size if mode == 'all' else int(mode in ('single', 'concurrent'))
            for i in range(35):
                swap = int(mode == 'route')
                yield f'DELTA,{size},{mode},{i},1,2,{n},{n},{int(n > 0)},0,{swap},8'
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

    def test_release_is_paired_with_the_same_update(self):
        raw = self.data.replace('100,all,5,1,2,', '100,all,5,90,2,').replace(
            '100,all,6,1,2,100,100,1,0,0,8', '100,all,6,1,2,100,100,1,0,0,97')
        metrics = measure.delta_samples(raw, self.root)
        values = metrics['providers/100/all/update_and_release']
        self.assertEqual(values[:2], [98, 98])
        self.assertEqual(measure.quantile_ns(values, .95), 98)

    def test_diagnostic_costs_are_disjoint_before_percentiles(self):
        from summarize_resource_trace import totals
        row = {'write_lock': 5, 'tree_write_lock': 4, 'prepare': 1, 'held': 33, 'ownership_commit': 25,
                   'tree_preflight': 2, 'tree_commit': 3, 'publish': 5, 'factory_hits': 100, 'notify_hits': 1,
                   'hydrate': 10, 'vault': 9, 'reload_wait': 1, 'publish_wait': 2, 'clone': 4, 'inputs': 4,
                   'factory': 200, 'publication': 69, 'apply': 300}
        totals('delta_100_all', 'write', row)
        self.assertEqual((row['wait'], row['tree_other'], row['apply_other']), (12, 11, 12))
        with self.assertRaisesRegex(ValueError, 'overlapping'):
            totals('delta_100_all', 'write', dict(row, apply=280))

    def test_rotation_rejects_early_success(self):
        from unittest.mock import Mock

        from measure_search_overlap import accept_ready
        listener, child = Mock(), Mock()
        listener.accept.side_effect = TimeoutError()
        child.poll.return_value = 0
        with self.assertRaisesRegex(RuntimeError, 'exited before'):
            accept_ready(listener, [child])
        listener.accept.assert_called_once()

    def test_rotations_require_overlap_and_factory_counts(self):
        from measure_search_overlap import overlap, samples, windows
        log = ['test result: ok. 1 passed;']
        for i in range(35):
            log.append(f'WINDOW,{i},{i * 10},{i * 10 + 4}')
            log.append(f'DELTA,100,all,{i},1,0,100,100,1,0,0,5')
            if i >= 5:
                log.append(f'USAGE,23,ThreadId(2),delta_100_all,{i},write,2,3,4')
                for name, n in [('factory', 100), ('vault', 0), ('notify', 1)]:
                    log.append(f'DETAIL,23,ThreadId(2),delta_100_all,{i},write,{name},{n},4,5,6')
        text = '\n'.join(log)
        intervals = windows(text)
        self.assertEqual(overlap(intervals, intervals), [4] * 30)
        with self.assertRaisesRegex(ValueError, 'did not overlap'):
            overlap(intervals, [(a + 4, b + 4) for a, b in intervals])
        self.assertEqual(samples(text, False)['factory_ns'], [4] * 30)
        with self.assertRaisesRegex(ValueError, 'factory'):
            samples(text.replace('factory,100', 'factory,99', 1), False)

    def test_route_requires_real_transition(self):
        path = self.root / 'run.log'
        path.write_text(self.data)
        result = measure.samples(path, True)
        self.assertNotIn('providers/1/route/update', result)
        for size in (2, 100, 1000):
            prefix = f'providers/{size}/route/'
            self.assertEqual(result[prefix + 'route_changes'], [1] * 30)
            self.assertEqual(result[prefix + 'turnover'], [0] * 30)
            self.assertEqual(result[prefix + 'release'], [8] * 30)
        path.write_text(self.data.replace('route,5,1,2,0,0,0,0,1', 'route,5,1,2,0,0,0,0,0'))
        with self.assertRaisesRegex(ValueError, 'route'):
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
            measure.compare([{'a': a, 'b': b}])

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
