import unittest
from pathlib import Path

from linecount import classify, recount


class LineCounts(unittest.TestCase):
    def test_recount_rejects_empty_selection(self):
        with self.assertRaises(ValueError):
            recount('HEAD', ['qa/session_plan/never-present-000.rs'])

    def test_categories(self):
        self.assertEqual(classify('qa/session_plan/probe.patch'), 'probe')
        self.assertEqual(classify('src/main.rs'), 'production')
        self.assertEqual(classify('docs/design.md'), 'docs')
        self.assertEqual(classify('src/tests.rs'), 'tests')
        self.assertEqual(classify('qa/session_plan/test_live.py'), 'qa')

    def test_frozen_paths(self):
        paths = Path(__file__).with_name('historical-paths.txt').read_text().splitlines()
        self.assertEqual(len(paths), 76)
        self.assertEqual(len(set(paths)), 76)
