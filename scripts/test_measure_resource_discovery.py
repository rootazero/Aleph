from contextlib import redirect_stdout
from io import StringIO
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

    def test_distinct_pooled_and_round_statistics(self):
        import csv
        output = StringIO()
        pairs = [{'a': {'reader/window': values}, 'b': {'reader/window': [1, 1, 1]}}
                 for values in ([1, 1, 2], [2, 3, 3], [2, 4, 4])]
        with redirect_stdout(output):
            timing.compare(pairs)
        row = next(csv.DictReader(output.getvalue().splitlines()))
        self.assertEqual(float(row['a']), 2)
        self.assertEqual(float(row['a_round_median']), 3)
        self.assertEqual(int(row['ties']), 1)
        self.assertEqual(int(row['faster_pairs']), 2)
        self.assertEqual(float(row['b_reads_s']), 2e9)
        self.assertEqual(row['b_writes_s'], '')
        output = StringIO()
        with redirect_stdout(output):
            timing.compare([{arm: {'during_write/window': [1000]} for arm in 'ab'}])
        row = next(csv.DictReader(output.getvalue().splitlines()))
        self.assertEqual(float(row['b_reads_s']), 1e6)
        self.assertEqual(float(row['b_writes_s']), 1e6)

    def test_wrong_size_at_same_revision(self):
        with self.assertRaises(ValueError):
            timing.validate_wire_sizes([(9, 428866), (9, 429866), (10, 429866)])
        with self.assertRaises(ValueError):
            timing.validate_wire_sizes([(9, 428866), (10, 428866)])
        timing.validate_wire_sizes([(9, 428866), (9, 428866), (10, 429866)])

    def test_provider_matrix_requires_races_and_checks_turnover(self):
        rows = []
        for size in (1, 100, 1000):
            for mode in ('noop', 'single', 'all', 'concurrent'):
                n = size if mode == 'all' else int(mode != 'noop')
                rows.extend(f'DELTA,{size},{mode},{i},10,20,{n},{n},{int(n > 0)},0' for i in range(35))
        base = '\n'.join(run_log()).replace('2 passed', '3 passed')
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / 'providers'
            path.write_text('\n'.join(rows + [base]))
            with self.assertRaisesRegex(ValueError, 'missing race records'):
                timing.samples(path, providers=True, candidate=True)
            metrics = timing.samples(path, providers=True, candidate=True, legacy=True)
            self.assertEqual(metrics['providers/1000/single/builds'], [1] * 30)
            rows[0] = 'DELTA,1,noop,0,10,20,1,1,1,0'
            path.write_text('\n'.join(rows + [base]))
            with self.assertRaisesRegex(ValueError, 'turnover'):
                timing.samples(path, providers=True, candidate=True, legacy=True)

    def test_race_windows_and_revisions(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / 'run'
            lines = []
            for line in run_log():
                if line.startswith('WRITE,'):
                    i = int(line.split(',')[1])
                    lines.extend([f'RACE,reader,{i},1,1,2000001',
                                  f'RACE,during_write,{i},{i+2},{i+2},2000002'])
                if line.startswith('DISCOVERY,during_write,') and int(line.split(',')[2]) >= 8:
                    line = line.replace(',123,', ',1123,')
                lines.append(line)
            text = '\n'.join(lines)
            path.write_text(text)
            metrics = timing.samples(path)
            self.assertEqual(metrics['during_write/window'], [2000002] * 30)
            self.assertEqual(metrics['during_write/old_count'], [0] * 30)
            # The revision join must not depend on the order of log lines.
            reordered = list(lines)
            first, last = [j for j, row in enumerate(lines)
                           if row.startswith(('DISCOVERY,during_write,5,', 'DISCOVERY,during_write,34,'))]
            reordered[first], reordered[last] = reordered[last], reordered[first].replace(',2000000,', ',17,')
            path.write_text('\n'.join(reordered))
            observed = timing.samples(path)
            self.assertEqual(observed['during_write/describe'][0], 17)
            self.assertEqual(observed['during_write/bytes'], metrics['during_write/bytes'])
            old = text.replace('8,10,10,', '8,9,10,').replace(',8,1000,1123,', ',8,1000,123,')
            path.write_text(old)
            self.assertEqual(sum(timing.samples(path)['during_write/old_count']), 1)
            for before, after in [('during_write,5,1000,123,', 'during_write,5,1000,1123,'), ('8,10,10,', '8,9,10,'),
                                  ('5,7,7,', '5,5,7,'), ('5,7,7,', '5,6,6,'), ('2000002', '1'),
                                  ('RACE,reader,5', 'RACE,reader,6'), ('RACE,reader,5', 'MISSING')]:
                with self.subTest(before=before, after=after), self.assertRaises(ValueError):
                    path.write_text(text.replace(before, after))
                    timing.samples(path)

    def test_invalid_run(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / 'run'
            text = '\n'.join(run_log())
            path.write_text(text)
            with self.assertRaisesRegex(ValueError, 'missing.*race'):
                timing.samples(path)
            self.assertEqual(timing.samples(path, legacy=True)['during_write/replace'], [23] * 30)
            with self.assertRaisesRegex(ValueError, 'DISCOVERY,dense,5,999'):
                path.write_text(text.replace('dense,5,1000', 'dense,5,999'))
                timing.samples(path, legacy=True)
            with self.assertRaisesRegex(ValueError, "missing sample .*'dense', '5'"):
                path.write_text(text.replace('DISCOVERY,dense,5,1000,123,2000000,1', '')
                                .replace('WRITE,7,23', ''))
                timing.samples(path, legacy=True)
            for old, new in [('PROBES_OK', ''), ('WRITE,7,23', ''), ('WRITE,7,23', 'WRITE,8,23'),
                             ('ok. 2 passed', 'FAILED. 1 passed'), ('dense,6,1000', 'dense,6,999'),
                             ('1000,123,', '1000,0,'), ('dense,6,1000,123', 'dense,6,1000,121'), ('STAGE', 'STAGE'), ('LOCK', 'LOCK'),
                             ('ok. 2 passed', 'ok. 2 incomplete'),
                             ('test result: ok. 2 passed; 0 failed;', ''), ('0 failed;', '1 failed;'),
                             ('PROBES_OK', 'COST,wall_ns,1\nCOST,wall_ns,2\nPROBES_OK'),
                             ('PROBES_OK', 'COST,cpu_ns,0\nPROBES_OK')]:
                with self.subTest(old=old, new=new):
                    path.write_text(text.replace(old, new) if old != new else old + ',x\n' + text)
                    self.assertRaises(ValueError, timing.samples, path, legacy=True)

    def test_copied_round_cannot_count_twice(self):
        from argparse import Namespace
        with tempfile.TemporaryDirectory() as root:
            args = Namespace(directory=Path(root), pairs=5, mounted=False, binaries=None, legacy=True)
            for i in range(1, 6):
                for arm in 'ab':
                    ns = 100 * i + int(arm == 'b')
                    text = '\n'.join(run_log()).replace('2000000', str(ns))
                    (args.directory / f'{i}-{arm}.log').write_text(text)
            copied = (args.directory / '1-a.log').read_text()
            for metadata in ['', 'COST,wall_ns,42\n']:
                with self.subTest(metadata=metadata), redirect_stdout(StringIO()):
                    (args.directory / '5-b.log').write_text(copied.replace('PROBES_OK', metadata + 'PROBES_OK'))
                    with self.assertRaisesRegex(ValueError, 'duplicate run'):
                        timing.alternate(args, timing.samples)

    def test_diagnostic_matrix(self):
        from analyze_resource_contention import diagnostics
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / 'diag'
            lines = []
            for i in timing.SAMPLES:
                for case, count in timing.CASES.items():
                    if case == 'channels':
                        continue
                    lines.append(f'DISCOVERY,{case},{i},{1004 if count == 1000 else count},123,10,1')
                    lines.append(f'LOCK,{case},{i},r,0,scan,1,2,3,4,5,1,1004,0,0,0,6')
                    for name in 'scan read_lock ownership copy filter tree_lock sort channel wire schema json total entry_lock encode'.split():
                        lines.append(f'STAGE,{case},{i},{name},{int(name != "entry_lock")},1,0,0')
                lines.append(f'LOCK,writer,{i},w,0,write,1,4,6,8,9,2,2000,7,0,0,10')
                lines.append(f'WRITE,{i},11')
                for name in 'prepare write_lock preflight ownership_commit publish held tree_preflight tree_commit'.split():
                    lines.append(f'WRITER,{i},{name},1,0,0')
            text = '\n'.join(lines + ['test result: ok. 1 passed; 0 failed;', 'PROBES_OK'])
            path.write_text(text)
            a = diagnostics(path, True, legacy=True)
            self.assertEqual(a['during_write/old_count'], [1] * 30)
            path.write_text(text.replace('1004,123', '1004,456'))
            b = diagnostics(path, True, legacy=True)
            with self.subTest('diagnostic wire sizes'), redirect_stdout(StringIO()):
                with self.assertRaisesRegex(ValueError, 'bytes'):
                    timing.compare([{'a': a, 'b': b}])
            for old, new in [('held,1,0,0', 'held,999,0,0'), ('entry_lock,0', 'entry_lock,3'), ('1004,123', '1000,123'),
                             ('r,0,scan', 'w,0,scan'), ('5,1,1004', '5,2,1004'),
                             ('LOCK,dense,6', 'LOCK,dense,5'), ('WRITE,6,11', ''),
                             ('encode,1,1', 'encode,1,-1'), ('scan,1,2,3', 'scan,-1,2,3')]:
                with self.subTest(old=old):
                    path.write_text(text.replace(old, new))
                    self.assertRaises(ValueError, diagnostics, path, True, legacy=True)

    def test_modern_matrix_requires_real_cleanup(self):
        from analyze_resource_contention import diagnostics, HELD
        lines = []
        for i in timing.SAMPLES:
            for case, count in timing.CASES.items():
                rev = i + 2 if case == 'during_write' else 1
                size = 123 + 1000 * (len(str(rev)) - 1) if count == 1000 else 123
                thread = 'peer' if case == 'reader2' else 'r'
                inspected = 148 if case == 'channels' else 1000
                lines.extend([
                    f'DISCOVERY,{case},{i},{count},{size},10,1',
                    f'LOCK,{case},{i},1:{thread},0,browser,21,22,23,24,25,{rev},1,0,0,0,32',
                    f'LOCK,{case},{i},1:{thread},1,scan,21,26,27,28,29,{rev},{inspected},0,0,0,32',
                    f'SPAN,{case},{i},0,describe,21,31,0,0,0,0',
                    f'SPAN,{case},{i},1,encode,31,32,0,0,0,0',
                ])
            lines.extend([f'WRITE,{i},18', f'RACE,reader,{i},1,1,10',
                          f'RACE,during_write,{i},{i+2},{i+2},30',
                          f'LOCK,writer,{i},1:w,0,write,1,3,4,16,17,{i+2},2000,15,0,0,19'])
            phases = [('build', 0, 1), ('prepare', 1, 2)]
            phases.extend((name, t, t+1) for t, name in enumerate(HELD, 4))
            phases.extend([('notify', 17, 18), ('call', 1, 19), ('tokens', 33, 34)])
            for j, (name, a, b) in enumerate(phases):
                lines.append(f'SPAN,writer,{i},{j},{name},{a},{b},0,0,1,16')
        lines.extend(['test result: ok. 1 passed; 0 failed;', 'PROBES_OK'])
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / 'modern'
            text = '\n'.join(lines)
            path.write_text(text)
            self.assertEqual(diagnostics(path, False)['writer/stage_tokens_free_count'], [1]*30)
            path.write_text('\n'.join(line for line in lines if not line.startswith('RACE,')))
            with self.subTest('all races removed'), self.assertRaisesRegex(ValueError, 'missing.*race'):
                diagnostics(path, False)
            for before, after in [('1:peer,', '1:r,'),
                                  ('1:peer,1,scan,21,26,27,28,29,1,', '1:peer,1,scan,21,26,27,28,29,999,'),
                                  ('29,1,1000,', '29,1,0,'), ('29,1,148,', '29,1,128,'),
                                  ('RACE,during_write,5,7,7,30', 'RACE,during_write,5,7,7,18'),
                                  ('dense,5,1000,123,10,1', 'dense,5,1000,123,1,1'),
                                  ('dense,5,1000,123,10,1', 'dense,5,1000,123,10,0'),
                                  ('tokens,33,34,0,0,1,16', 'tokens,33,34,0,0,0,0'),
                                  ('0,build', '1,build'), ('1:w', '2:w'), ('1,scan,21', '2,scan,21')]:
                with self.subTest(before=before), self.assertRaises(ValueError):
                    mutant = text.replace(before, after, -1 if before == '1:peer,' else 1)
                    self.assertNotEqual(text, mutant)
                    path.write_text(mutant)
                    diagnostics(path, False)

    def test_impossible_writer_intervals(self):
        from analyze_resource_contention import validate_spans
        for bad in [(1, 1000, 1), (0, 1, 1), (3, 2, 1), (1, 2, 2)]:
            with self.subTest(span=bad), self.assertRaises(ValueError):
                validate_spans({'publish': bad}, 1, 3, ['publish'])
        with self.assertRaises(ValueError):
            validate_spans({'a': (1, 3, 1), 'b': (2, 3, 1)}, 1, 3, ['a', 'b'])

    def test_missing_publish_hit(self):
        from analyze_resource_contention import validate_spans
        for bad in [{}, {'publish': (1, 1, 0)}]:
            with self.assertRaises(ValueError):
                validate_spans(bad, 1, 3, ['publish'])
        validate_spans({'publish': (1, 1, 1)}, 1, 3, ['publish'])

    def test_disjoint_overlap_and_release(self):
        from analyze_resource_contention import add_intervals, HELD
        from collections import defaultdict
        writer = ('write', 'w', 1, 3, 4, 16, 18, 7, 2000, 15, 0, 0, 22)
        spans = dict(build=(0, 1, 1), call=(1, 22, 1), prepare=(1, 3, 1),
                     notify=(18, 20, 1), tokens=(22, 23, 1))
        spans.update({name: (i, i+1, 1) for i, name in enumerate(HELD, 4)})
        metrics = defaultdict(list)
        reads = [(7, 17, 25)]
        add_intervals(metrics, spans, writer, reads, 21)
        self.assertEqual(metrics['writer/hold_other'], [2])
        self.assertEqual(metrics['during_write/overlap_other'], [2])
        self.assertEqual(metrics['during_write/overlap_release'], [1])
        self.assertEqual(metrics['during_write/overlap_tree_wait'], [1])
        self.assertEqual(metrics['during_write/overlap_revision'], [0])
        self.assertEqual(metrics['writer/cleanup_return'], [2])
        for name, bad in [('publish', (13, 16, 1)), ('tree_release', (7, 9, 1)),
                          ('call', (0, 22, 1)), ('notify', (17, 19, 1))]:
            with self.subTest(name=name), self.assertRaises(ValueError):
                add_intervals(metrics, {**spans, name: bad}, writer, reads, 21)

    def test_delta_commit_happens_before_tree_release(self):
        from analyze_resource_contention import add_intervals, DELTA_HELD
        from collections import defaultdict
        spans = dict(build=(0, 1, 1), call=(1, 22, 1), prepare=(1, 3, 1),
                     notify=(18, 20, 1), tokens=(22, 23, 1))
        spans.update({name: (i, i+1, 1) for i, name in enumerate(DELTA_HELD, 4)})
        metrics = defaultdict(list)
        for commit in (14, 15):
            writer = ('write', 'w', 1, 3, 4, 16, 18, 7, 2000, commit, 0, 0, 22)
            if commit == 14:
                add_intervals(metrics, spans, writer, [(7, 17, 25)], 21)
                self.assertEqual(metrics['writer/tree_held'], [5])
            else:
                with self.assertRaisesRegex(ValueError, 'outside tree lock'):
                    add_intervals(metrics, spans, writer, [], 21)

    def test_writer_overlap(self):
        from analyze_resource_contention import writer_overlap
        reads = [(1, 2, 3), (8, 17, 21)]
        self.assertEqual(writer_overlap(reads, 5, 15), 7)
        self.assertEqual(writer_overlap(reads, 5, 8), 0)
        self.assertEqual(writer_overlap(reads, 9, 15), 6)
        self.assertRaises(ValueError, writer_overlap, reads, 15, 5)

    def test_waits_join_by_sample(self):
        from analyze_resource_contention import total_wait
        waits = [total_wait([(0, 1, 2), (3, 12, 13)]), total_wait([(0, 9, 10), (11, 12, 13)])]
        self.assertEqual(waits, [10, 10])
        self.assertRaises(ValueError, total_wait, [(0, 1, 3), (2, 3, 4)])
        self.assertRaises(ValueError, total_wait, [(4, 1, 5)])
