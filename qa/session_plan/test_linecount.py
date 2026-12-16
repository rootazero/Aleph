import unittest
from pathlib import Path

from linecount import classify, recount


class LineCounts(unittest.TestCase):
    def test_recount_rejects_empty_selection(self):
        with self.assertRaises(ValueError):
            recount('HEAD', ['qa/session_plan/never-present-000.rs'])

    def test_recount_rejects_partial_selection(self):
        with self.assertRaises(ValueError):
            recount('HEAD', ['src/tools/result_store.rs', 'src/tools/missing-in-review.rs'])

    def test_embedded_test_lines(self):
        from types import SimpleNamespace as Node
        from unittest.mock import Mock, patch
        from linecount import labels
        parser = Mock()
        parser.parse.return_value.root_node = Node(has_error=False, named_children=[
            Node(type='attribute_item', text=b'#[cfg(test)]', start_point=Node(row=1)),
            Node(type='mod_item', end_point=Node(row=4), named_children=[]),
        ])
        with patch('linecount.parser', return_value=parser), patch('linecount.git', return_value=b'x\n'*5):
            self.assertEqual(labels('HEAD', 'src/lib.rs'), ['production'] + ['tests'] * 4)

    def test_rust_parser_integration(self):
        try:
            import tree_sitter_rust
        except ImportError:
            self.skipTest('Rust parser is exercised by the historical recount')
        from linecount import labels
        from unittest.mock import patch
        with patch('linecount.git', return_value=b'fn f() {}\n#[cfg(test)]\nmod test {\n fn check() {}\n}\n'):
            self.assertEqual(labels('HEAD', 'src/lib.rs'), ['production'] + ['tests'] * 4)

    def test_reclassified_unchanged_lines(self):
        from linecount import changes
        from unittest.mock import patch
        def git(*args):
            if '--name-only' in args:
                return b'src/testcase.rs\0'
            if '--numstat' in args:
                return b'1\t0\tsrc/testcase.rs\n'
            return b'@@ -0,0 +1 @@\n+#[cfg(test)]\n'
        with patch('linecount.git', git), patch('linecount.existing', return_value={'src/testcase.rs'}), \
                patch('linecount.labels', side_effect=[['production'], ['tests', 'tests']]):
            counts = changes('base', 'head')
        self.assertEqual(counts['reclassified'], {'production->tests': 1})
        self.assertEqual(counts['added'], {'tests': 1})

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
