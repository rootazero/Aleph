"""Negative controls for the final cross-run decision."""
from pathlib import Path
import tempfile
import unittest

import experiment as ex
from paired import quantile


class SearchIdentity(unittest.TestCase):
    def test_search_log_is_bound_to_the_running_build(self):
        from audit import accept_search_identity
        seen = set()
        b = dict(revision='b', hashes={'aleph-server': 'server-b'})
        c = dict(revision='c', hashes={'aleph-server': 'server-c'})
        row = dict(run='a', revision='b', server_sha256='server-b', pid=1)
        self.assertTrue(accept_search_identity(row, b, seen))
        self.assertFalse(accept_search_identity(row, c, seen))
        self.assertFalse(accept_search_identity(row | dict(run='new'), c, seen))
        copied = row | dict(revision='c', server_sha256='server-c')
        self.assertFalse(accept_search_identity(copied, c, seen))
        self.assertTrue(accept_search_identity(copied | dict(run='new'), c, seen))


class AllocationBuild(unittest.TestCase):
    def test_allocation_rejects_foreign_tree(self):
        import provenance
        with tempfile.TemporaryDirectory() as temp:
            with self.assertRaises(ValueError):
                provenance.allocation_build(Path.cwd(), Path(temp), Path(__file__))

    def test_missing_allocation_counter(self):
        with tempfile.TemporaryDirectory() as temp:
            with self.assertRaises(FileNotFoundError):
                ex.counts(Path(temp), 1234)


class GridTests(unittest.TestCase):
    def test_zero_bound_is_not_a_precise_null(self):
        from paired import estimate, schedule_groups
        key = 'submit_to_row.bound95'
        unresolved = estimate([dict(group=g, launch=l, first=f, base={key: 0}, candidate={key: 100})
                               for g, l, f in schedule_groups()], key)
        self.assertFalse(unresolved['resolved'])
        self.assertIsNone(unresolved['interval'])
        valid = dict(interval=[-.2, -.1], consistent=True, relative=True)
        control = ex.freeze([{key: valid}, {key: unresolved}])
        self.assertIsNone(control[key]['margin'])
        self.assertFalse(ex.compare(control, [{key: valid}] * 2)[key]['gain'])

    def test_resource_missing_or_reordered(self):
        def cost(pair, side):
            a = dict(alloc_calls=1, alloc_bytes=20)
            return dict(pair=pair, side=side, pid=1 if side == 'base' else 2,
                        start=a, end=dict(alloc_calls=2, alloc_bytes=40), cost=a)
        rows = [cost(i, s) for i, (_, _, first) in enumerate(ex.schedule_groups())
                for s in (ex.SIDES if first == 'base' else ex.SIDES[::-1])]
        launches = [dict(pids=dict(base=1, candidate=2))] * 4
        self.assertEqual(len(ex.audit_costs(rows, launches, True)), 40)
        for bad in [rows[:-1], rows[::-1], [dict(rows[0], pid=99)] + rows[1:],
                    [dict(rows[0], cost={'alloc_calls': 1})] + rows[1:]]:
            with self.assertRaises(ValueError):
                ex.audit_costs(bad, launches, True)

    def test_receipt_route_and_evidence(self):
        write = dict(case='1000', workload='first', tool_id='qa_1000_-1_0', run_id='r', session='s',
                     terminal_plan=False, terminal_bytes=20, event_bytes=30, spill=True,
                     wire_bytes=10, history_calls=0)
        read = dict(write, history_calls=1, stamp=dict(instance_id='i', revision='1'), elapsed_ns=100,
                    history_timing=dict(connect_ns=5, receive_ns=20, decode_ns=5, close_ns=5, validate_ns=5))
        manifest = dict(phases=ex.RPC, case='1000', workload='first', recovery='first_read')
        ex.audit_history(None, manifest, [write, read])
        for change in [dict(spill=False, terminal_plan=True), dict(terminal_bytes=0), dict(event_bytes=0),
                       dict(tool_id='qa_1000_2_0'), dict(stamp=dict(instance_id='i', revision='2')),
                       dict(history_timing={}), dict(elapsed_ns=5)]:
            with self.subTest(change=change), self.assertRaises(ValueError):
                ex.audit_history(None, manifest, [write | change, read | change])

    def test_visible_commit_evidence(self):
        from unittest.mock import patch
        manifest = dict(phases=ex.PTY, case='6')
        def commit(tag, rev):
            return dict(tool_id=f'qa_{tag}-1_0', run_id=tag, terminal_plan=True, terminal_bytes=20,
                        event_bytes=30, spill=False, stamp=dict(instance_id='i', revision=rev))
        history = [dict(session='s', phase=p) for p in ex.PTY]
        history[0]['commit'] = commit('load', '1')
        history[2]['commit'] = commit('push', '2')
        history[3]['recovery_kind'] = 'new_tui'
        with patch.object(ex, 'audit_screen'):
            ex.audit_history(None, manifest, history)
            for change in [dict(event_bytes=0), dict(run_id='load'), dict(terminal_plan=False),
                           dict(stamp=dict(instance_id='j', revision='2'))]:
                with self.subTest(change=change), self.assertRaises(ValueError):
                    ex.audit_history(None, manifest, history[:2] + [dict(history[2],
                                     commit=history[2]['commit'] | change), history[3]])

    def test_exact_search_and_prefix_coverage(self):
        cells = ex.expected_cells(True, None)
        self.assertEqual({(c['workload'], c['recovery']) for c in cells if c['phases'] == ex.SEARCH},
                         {('search_' + k, p) for k in ('first', 'identical', 'changed')
                          for p in ('first', 'middle', 'last')})
        self.assertEqual(len({c['digest'] for c in cells if c['phases'] == ex.SEARCH}), 9)
        self.assertEqual(sum(c['workload'].startswith('matched_') for c in cells), 3)


class JointAudit(unittest.TestCase):
    def setUp(self):
        from audit import decide, REQUIRED, targets
        self.result = dict(primary='both', primary_pass=True, qualified_timing=True,
                           failed=[], indicative=[], regressions=[])
        self.evidence = dict.fromkeys(REQUIRED, True)
        self.main, self.alloc = [{cell: {key: dict(gain=True, regression=False,
                                  relative=relative, resolved=True) for key, relative in metrics.items()}
                                  for cell, metrics in targets(alloc).items()} for alloc in (False, True)]
        self.retain = lambda: decide(self.result, self.main, self.alloc, self.evidence)['retain']
        self.assertTrue(self.retain())

    def test_short_visibility_and_unresolved_veto(self):
        key = 'submit_to_row.bound95'
        self.main['6-terminal-ui'][key]['resolved'] = False
        self.assertFalse(self.retain())
        positive = dict(relative=True, interval=[.15, .20], consistent=False)
        decision = ex.compare({key: dict(margin=.10, calibrated=True, relative=True)},
                              [{key: positive}] * 2)
        self.assertTrue(decision[key]['regression'])

    def test_rejects_forged_suite_success(self):
        from audit import raw_checks
        expected = ['first', 'retry']
        rows = [dict(case=k, revision='abc', suite='history', exit_code=0, errors=0, passed=True) for k in expected]
        self.assertTrue(raw_checks('history', 'abc', expected, rows))
        for bad in [rows[:1], rows[::-1], rows + rows, [rows[0], rows[0]]]:
            self.assertFalse(raw_checks('history', 'abc', expected, bad))
        for field, val in [('exit_code', 1), ('errors', 1), ('suite', 'other'), ('passed', False), ('revision', 'old')]:
            self.assertFalse(raw_checks('history', 'abc', expected, [rows[0], rows[1] | {field: val}]))

    def test_activity_needs_independent_logs(self):
        from audit import activity_checks, digest
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            record = dict(attempts=5, runs=[])
            for i in range(5):
                path = root / str(i)
                import json
                path.write_text(json.dumps(dict(baseline=False, direct_command=dict(result=dict(run_id=str(i))))))
                record['runs'].append(dict(log=str(i), sha256=digest(path), passed=True))
            self.assertTrue(activity_checks(root, record, set()))
            self.assertFalse(activity_checks(root, dict(attempts=1, runs=record['runs'][:1]), set()))
            self.assertFalse(activity_checks(root, dict(record, runs=record['runs'][:1] * 5), set()))
            record['runs'][1]['passed'] = False
            self.assertFalse(activity_checks(root, record, set()))

    def test_panel_needs_matching_observations(self):
        from audit import panel_checks
        from terminal_latency import screen_input
        data = [dict(phase=phase, case=case, client='native', session='s', start_ns=10,
                     input_sha256=screen_input(case)[2], captures=[[15,17,False],[20,25,True]],
                     lower_ns=5, upper_ns=15) for case in (6, 1000)
                for phase in ('empty_first','input_echo','submit_to_row','relaunch_to_row')]
        self.assertTrue(panel_checks('native', [data, data]))
        self.assertFalse(panel_checks('native', [data, data[:-1]]))
        self.assertFalse(panel_checks('native', [data[:1], data[:1]]))
        self.assertFalse(panel_checks('native', [data, data[:-1] + [dict(data[-1], delay_seconds=61)]]))
        slower = [dict(r, captures=[[30,31,False],[40,45,True]], lower_ns=20, upper_ns=35) for r in data]
        self.assertFalse(panel_checks('native', [data, slower]))

    def test_legacy_only_fails(self):
        self.assertEqual(quantile(range(1, 31), .99), 30)
        self.main['1000-first-first_read']['reconnect_history.p95']['gain'] = False
        self.assertFalse(self.retain())

    def test_search_veto(self):
        self.main['1000-search_changed-middle']['first_query.p95']['regression'] = True
        self.assertFalse(self.retain())

    def test_unresolved_poll_interval(self):
        self.main['1000-terminal-ui']['submit_to_row.bound95']['resolved'] = False
        self.assertFalse(self.retain())

    def test_resource_unit_change(self):
        self.main['1000-first-legacy']['disk_read_bytes']['relative'] = True
        self.assertFalse(self.retain())

    def test_missing_allocation_group(self):
        del self.alloc['1000-first-legacy']['alloc_calls']
        self.assertFalse(self.retain())

    def test_evidence_and_short_guard(self):
        self.evidence.pop(next(iter(self.evidence)))
        self.assertFalse(self.retain())

    def test_replication_preserves_original_batches(self):
        with tempfile.TemporaryDirectory() as temp:
            folder = Path(temp)
            signature = dict(mode='control', expected=[dict(batch=i) for i in (0, 1)])
            ex.save(folder / 'intent.json', signature)
            ex.save(folder / 'builds.json', {})
            ex.save(folder / 'result.json', dict(failed=[]))
            ex.seal_run(folder)
            before = ex.fingerprints(folder)
            ex.verify_original(folder, signature, {})
            self.assertEqual(before, ex.fingerprints(folder))
            (folder / 'result.json').write_text('{}')
            with self.assertRaises(ValueError):
                ex.verify_original(folder, signature, {})
