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

    def test_incomplete_capture(self):
        with TemporaryDirectory() as directory:
            path = Path(directory) / 'V0-rows-first-01'
            path.mkdir()
            (path / 'report.json').write_text(json.dumps({'complete': False}))
            with self.assertRaises(ValueError):
                read_run(path)
