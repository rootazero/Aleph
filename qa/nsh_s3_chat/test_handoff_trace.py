"""Synthetic Core records. These do not measure a release build."""

import unittest

from handoff_trace import measure_core, validate_ready


class SyntheticTraceTests(unittest.TestCase):
    def setUp(self):
        self.rows = [dict(id='u', author='user', sha256='a' * 64),
                     dict(id='r', author='main', sha256='b' * 64)]
        self.switch = dict(v=1, pid=8, kind='switched', request_id='q', received_ns=10,
                           committed_ns=30, projection_ns=0, storage_ns=5)
        self.ready = dict(v=1, pid=8, kind='ready', run_id='run', received_ns=40,
                          ready_ns=140, projection_ns=20, storage_ns=30, rows=self.rows.copy())

    def measure(self, *events):
        return measure_core(events, 8, 'q', 'run', self.rows)

    def test_optional_ready_must_report_actual_history(self):
        validate_ready(dict(self.ready, rows=[]), 8, 'run', [])
        with self.assertRaises(ValueError):
            validate_ready(self.ready, 8, 'run', [])

    def test_injected_delay_does_not_mix_clocks(self):
        before = self.measure(self.switch, self.ready)
        self.assertEqual(before, dict(elapsed_ns=130, core_ns=120, switch_ns=20, gap_ns=10,
                                      prepare_ns=100, projection_ns=20, storage_ns=35))
        self.ready['ready_ns'] += 20_000_000
        self.ready['projection_ns'] += 20_000_000
        after = self.measure(self.switch, self.ready)
        self.assertEqual(after['core_ns'] - before['core_ns'], 20_000_000)
        self.assertEqual(after['gap_ns'], 10)

    def test_incomplete_wrong_order_and_cross_run(self):
        for events in [(), (self.switch,), (self.ready, self.switch),
                       (self.switch, self.switch, self.ready),
                       (dict(self.switch, request_id='other'), self.ready)]:
            with self.subTest(events=events), self.assertRaises(ValueError):
                self.measure(*events)
        for fields in [dict(pid=7), dict(run_id='other'), dict(v=2), dict(received_ns=29),
                       dict(ready_ns=40), dict(storage_ns=-1), dict(projection_ns=101),
                       dict(rows=[]), dict(rows=self.rows[::-1]), dict(rows=self.rows * 2),
                       dict(rows=[self.rows[0], dict(self.rows[1], author='explore')]),
                       dict(rows=[self.rows[0], dict(self.rows[1], sha256='0' * 64)])]:
            with self.subTest(fields=fields), self.assertRaises(ValueError):
                self.measure(self.switch, dict(self.ready, **fields))
