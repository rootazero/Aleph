import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent


class Measurements(unittest.TestCase):
    def test_control(self):
        from run import parse_control
        first = {'items': [{'text': 'A', 'status': 'pending'}]}
        last = {'items': [{'text': 'A', 'status': 'completed'}]}
        with tempfile.TemporaryDirectory() as tmp:
            plan = Path(tmp) / 'scratchpad.md'
            plan.write_text('## Plan\n- [x] A\n')
            previous = plan.read_bytes()
            with self.assertRaises(OSError):
                Path(tmp).replace(plan)
            reversed_receipts = [('trace', 2, last), ('tool', 1, first)]
            result = parse_control(reversed_receipts, last, previous, plan.read_bytes(), 'failed', [last, last])
            self.assertEqual(result['final_done'], 1)
            self.assertEqual(result['stale_overwrites'], 0)
            self.assertTrue(result['retained_after_failed_clear'])
            broken = parse_control(reversed_receipts, last, previous, previous, 'failed', [last, first])
            self.assertEqual((broken['stale_overwrites'], broken['final_done']), (1, 0))
            self.assertIsNone(parse_control(reversed_receipts, last, previous, previous, 'failed')
                              ['stale_overwrites'])
            self.assertFalse(parse_control(reversed_receipts, None, previous, previous, 'failed')
                             ['retained_after_failed_clear'])
            self.assertIsNone(parse_control(reversed_receipts, last, previous, previous, 'unsupported')
                              ['retained_after_failed_clear'])

    @unittest.skipUnless(os.getenv('SESSION_PLAN_SERVER'), 'opt in to run the scripted Gateway')
    def test_gateway(self):
        from run import control
        with tempfile.TemporaryDirectory() as tmp:
            result = control(Path(os.environ['SESSION_PLAN_SERVER']).resolve(), Path(tmp))
            self.assertEqual(result['final_done'], 1)
            self.assertEqual(result['clear_injection'], 'failed')
            self.assertIs(result['retained_after_failed_clear'], True)
            self.assertTrue((Path(tmp) / 'frames.jsonl').stat().st_size)

    @unittest.skipUnless(os.getenv('SESSION_PLAN_SERVER'), 'opt in to run the scripted Gateway')
    def test_gateway_samples(self):
        from run import gateway, write_samples
        with tempfile.TemporaryDirectory() as tmp:
            with gateway(Path(os.environ['SESSION_PLAN_SERVER']).resolve(), Path(tmp)) as fixture:
                samples = list(write_samples(fixture, 1))
        self.assertEqual(len(samples), 8)
        for row in samples:
            self.assertIsNone(row['error'], row)
            self.assertGreater(row['elapsed_ns'], 0)
            self.assertGreater(row['wire_bytes'], 0)
            self.assertEqual(row['phase'], 'write_receipt')

    @unittest.skipUnless(os.getenv('SESSION_PLAN_RELEASE_TEST'), 'opt in to compile the TUI release test')
    def test_probe_runs_real_widget(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = subprocess.run([sys.executable, str(HERE / 'measure.py'), '--base', '.',
                                     '--candidate', '.', '--out', tmp, '--probe-only',
                                     '--pairs', '1', '--trials', '2'], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            fixed = json.loads((Path(tmp) / 'snapshots.json').read_text())
            self.assertEqual(fixed['1000']['items'][-1]['number'], 1000)
            rows = [json.loads(line) for line in (Path(tmp) / 'base.jsonl').read_text().splitlines()]
            self.assertEqual(set(rows[0]), {'revision', 'case', 'phase', 'trial', 'elapsed_ns', 'wire_bytes', 'error'})
            selected = [r for r in rows if r['phase'] == 'collapsed_selection']
            self.assertEqual({r['case'] for r in selected},
                             {'0', '1', '4', '5', '100', '1000', 'all_done', 'objective_only'})
            self.assertEqual(len(selected), 16)
            self.assertTrue(all(r['elapsed_ns'] > 0 and not r['error'] for r in selected))

    def test_paired_runs(self):
        from measure import schedule, compare
        self.assertEqual(list(schedule(2)), [(0, 'base'), (0, 'candidate'), (1, 'candidate'), (1, 'base')])
        rows = [dict(case='1', phase='write_receipt', elapsed_ns=ns, trial=i, wire_bytes=10, error=None)
                for i, ns in enumerate([5, 6, 2, 3])]
        result = compare({'base': rows, 'candidate': [dict(r, elapsed_ns=4) for r in rows]}, 2)
        self.assertEqual(result['1']['write_receipt']['candidate_p95_wins'], 1)
        self.assertEqual(result['1']['write_receipt']['candidate_p95_by_order'], {
            'base_first': {'wins': 1, 'valid_pairs': 1},
            'candidate_first': {'wins': 0, 'valid_pairs': 1}})
        failed = [dict(r, error='failed') if r['trial'] == 2 else r for r in rows]
        summary = compare({'base': rows, 'candidate': failed[::-1]}, 2)['1']['write_receipt']
        self.assertEqual(summary['valid_pairs'], 1)
        self.assertEqual(summary['candidate_p95_by_order']['candidate_first']['valid_pairs'], 0)
        self.assertEqual(summary['candidate_p95_wins'], 0)
        self.assertEqual(summary['candidate']['errors'], 1)
        self.assertEqual(compare({'base': rows, 'candidate': rows[::-1]}, 2)['1']['write_receipt']
                         ['candidate_p95_wins'], 0)
        with self.assertRaises(ValueError):
            compare({'base': rows, 'candidate': rows[:-1]}, 2)
        with self.assertRaises(ValueError):
            compare({'base': rows, 'candidate': []}, 2)
        builds = [dict(row, phase='build_rows') for row in rows]
        self.assertNotIn('valid_pairs', compare({'base': rows, 'candidate': rows + builds}, 2)['1']['build_rows'])

    def test_fixed_snapshots(self):
        from run import snapshots
        plans = snapshots()
        self.assertEqual(plans['0']['items'], [])
        self.assertIsNone(plans['0']['objective'])
        self.assertTrue(plans['objective_only']['objective'])
        self.assertEqual(plans['objective_only']['items'], [])
        self.assertEqual(len(plans['1000']['items']), 1000)
        self.assertEqual(plans['1000']['items'][-1]['status'], 'in_progress')
        self.assertTrue(all(i['status'] == 'completed' for i in plans['all_done']['items']))

    def test_percentiles_and_failures(self):
        from measure import p95, summarize
        self.assertEqual(p95(range(1, 101)), 95)
        self.assertEqual(p95([9, 2, 1]), 9)
        rows = [dict(elapsed_ns=ns, wire_bytes=20, error=error)
                for ns, error in [(5, None), (1000, 'timeout'), (1, None), (2, None)]]
        stats = summarize(rows)
        self.assertEqual((stats['p50_ns'], stats['p95_ns']), (2, 5))
        self.assertEqual((stats['errors'], stats['attempts'], stats['error_rate']), (1, 4, .25))
        self.assertEqual(stats['wire_bytes'], 80)
        self.assertIsNone(summarize([rows[1]])['p95_ns'])
        with self.assertRaises(ValueError):
            summarize([])
