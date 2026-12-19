import unittest

from motion_compare import compare, read_run
from tempfile import TemporaryDirectory
from pathlib import Path
import json


class CompareTests(unittest.TestCase):
    def test_reordered_pairs(self):
        rows = []
        for i in range(5):
            for group in ['noise', 'first', 'repeat']:
                for v, delta in [('V0', 0), ('V0' if group == 'noise' else 'V2', 1 if group == 'noise' else 4)]:
                    rows.append(dict(version=v, scenario='rows', group=group, pair=i, digest='abc',
                                     metrics={'shell.cpu_ms': 10 * i + delta}))
        result = compare(rows[::-1])['rows']['V2']['shell.cpu_ms']
        self.assertEqual(result['decision'], 'regressed')
        self.assertEqual(result['median_delta'], [4, 4])
        rows.pop()
        self.assertEqual(compare(rows)['rows']['V2']['shell.cpu_ms']['decision'], 'incomplete')
        rows[0]['digest'] = 'wrong'
        with self.assertRaises(ValueError):
            compare(rows)

    def test_different_tail_cannot_be_paired(self):
        with TemporaryDirectory() as directory:
            path = Path(directory) / 'V0-rows-first-01'
            path.mkdir()
            report = dict(complete=True, scenario='rows', version='V0', input_sha256='input',
                          expected_sha256='abc', reply_sha256='abc', capture_fps_limit=0)
            (path / 'resources.jsonl').write_text('')
            def capture(tail):
                (path / 'report.json').write_text(json.dumps(dict(report, tail_seconds=tail)))
                (path / 'events.jsonl').write_text('\n'.join(json.dumps(dict(event=event, ms=ms)) for
                    event, ms in [('tail_start', 0), ('tail_end', tail * 1000)]))
                return read_run(path)
            with self.assertRaises(ValueError):
                compare([capture(3), capture(15)])

    def test_incomplete_capture(self):
        with TemporaryDirectory() as directory:
            path = Path(directory) / 'V0-rows-first-01'
            path.mkdir()
            (path / 'report.json').write_text(json.dumps({'complete': False}))
            with self.assertRaises(ValueError):
                read_run(path)
