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

    def test_wrong_size_at_same_revision(self):
        with self.assertRaises(ValueError):
            timing.validate_wire_sizes([(9, 428866), (9, 429866), (10, 429866)])
        with self.assertRaises(ValueError):
            timing.validate_wire_sizes([(9, 428866), (10, 428866)])
        timing.validate_wire_sizes([(9, 428866), (9, 428866), (10, 429866)])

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
            self.assertEqual(timing.samples(path)['during_write/replace'], [23] * 30)
            for old, new in [('PROBES_OK', ''), ('WRITE,7,23', ''), ('WRITE,7,23', 'WRITE,8,23'),
                             ('ok. 2 passed', 'FAILED. 1 passed'), ('dense,6,1000', 'dense,6,999'),
                             ('1000,123,', '1000,0,'), ('dense,6,1000,123', 'dense,6,1000,121'), ('STAGE', 'STAGE'), ('LOCK', 'LOCK'),
                             ('ok. 2 passed', 'ok. 2 incomplete'),
                             ('test result: ok. 2 passed; 0 failed;', ''), ('0 failed;', '1 failed;'),
                             ('PROBES_OK', 'COST,wall_ns,1\nCOST,wall_ns,2\nPROBES_OK'),
                             ('PROBES_OK', 'COST,cpu_ns,0\nPROBES_OK')]:
                with self.subTest(old=old, new=new):
                    path.write_text(text.replace(old, new) if old != new else old + ',x\n' + text)
                    self.assertRaises(ValueError, timing.samples, path)

    def test_copied_round_cannot_count_twice(self):
        from argparse import Namespace
        with tempfile.TemporaryDirectory() as root:
            args = Namespace(directory=Path(root), pairs=5, mounted=False, binaries=None)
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
            a = diagnostics(path, True)
            self.assertEqual(a['during_write/old_count'], [1] * 30)
            path.write_text(text.replace('1004,123', '1004,456'))
            b = diagnostics(path, True)
            with self.subTest('diagnostic wire sizes'), redirect_stdout(StringIO()):
                with self.assertRaisesRegex(ValueError, 'bytes'):
                    timing.compare([{'a': a, 'b': b}])
            for old, new in [('held,1,0,0', 'held,999,0,0'), ('entry_lock,0', 'entry_lock,3'), ('1004,123', '1000,123'),
                             ('r,0,scan', 'w,0,scan'), ('5,1,1004', '5,2,1004'),
                             ('LOCK,dense,6', 'LOCK,dense,5'), ('WRITE,6,11', ''),
                             ('encode,1,1', 'encode,1,-1'), ('scan,1,2,3', 'scan,-1,2,3')]:
                with self.subTest(old=old):
                    path.write_text(text.replace(old, new))
                    self.assertRaises(ValueError, diagnostics, path, True)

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
