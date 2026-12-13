"""Exercise the source census with Git's -z --numstat -U0 --patch format."""

import unittest

if __package__:
    from .source_line_census import account
else:
    from source_line_census import account


class SourceLineCensus(unittest.TestCase):
    def test_rust_spans_inherit_test_modules_and_preserve_production(self):
        files = {
            'src/lib.rs': b'#[cfg(test)]\nmod fixtures;\n#[cfg(test)]\nmod sample_probe;\n',
            'src/fixtures.rs': b'mod nested;\n',
            'src/fixtures/nested.rs': b'fn helper() {}\n',
            'src/sample_probe/mod.rs': b'fn measure() {}\n',
            'src/logic.rs': b'''fn live() { let _ = r#"#[cfg(test)] {"#; }
#[cfg(all(test, unix))]
#[allow(dead_code)]
impl Fixture { fn fake() { /* } */ } }
#[cfg(any(test, unix))]
fn shipped() {}
#[cfg(test)]
mod cases {
    #[tokio::test]
    async fn ok() {}
}
#[test]
fn another() {}
fn tail() {}''',
        }
        stats, patches = b'', b''
        for path, count in [('src/fixtures/nested.rs', 1), ('src/sample_probe/mod.rs', 1), ('src/logic.rs', 14)]:
            stats += f'{count}\t0\t{path}\0'.encode()
            patches += f'diff --git a/{path} b/{path}\n@@ -0,0 +1,{count} @@\n'.encode()
        report = account({}.get, files.get, stats + b'\0' + patches)
        self.assertEqual({k: v['added'] for k, v in report['categories'].items() if v['added']},
                         {'production': 4, 'inline_tests': 5, 'module_tests': 6, 'probes': 1})
        self.assertEqual(report['total']['net'], 16)

    def test_changed_gate_moves_unchanged_function_out_of_production(self):
        before = {'src/a.rs': b'fn keep() {}\n#[cfg(unix)]\nfn moved() {}\n'}
        after = {'src/a.rs': before['src/a.rs'].replace(b'unix', b'test')}
        diff = (b'1\t1\tsrc/a.rs\0\0diff --git a/src/a.rs b/src/a.rs\n'
                b'@@ -2 +2 @@\n-#[cfg(unix)]\n+#[cfg(test)]\n')
        counts = account(before.get, after.get, diff)['categories']
        self.assertEqual(counts['production']['removed'], 1)
        self.assertEqual(counts['production']['net'], -2)
        self.assertEqual(counts['inline_tests']['added'], 1)
        self.assertEqual(counts['inline_tests']['reclassified'], 1)

    def test_rename_reclassifies_unchanged_lines_and_checks_numstat(self):
        before = {'scripts/a\tb.py': b'one\ntwo\n', 'config': b'1\n'}
        after = {'docs/b.md': b'one\ntwo\nthree\n'}
        diff = (b'1\t0\t\0scripts/a\tb.py\0docs/b.md\x000\t1\tconfig\0\0'
                b'diff --git a/old b/new\n@@ -2,0 +3 @@\n+three\n'
                b'diff --git a/config b/config\n@@ -1 +0,0 @@\n-1\n')
        report = account(before.get, after.get, diff)
        self.assertEqual(report['total'], {
            'before': 3, 'after': 3, 'added': 1, 'removed': 1, 'net': 0, 'reclassified': 0,
        })
        self.assertEqual(report['categories']['docs']['reclassified'], 2)
        self.assertEqual(report['categories']['scripts']['reclassified'], -2)
        self.assertEqual(report['categories']['other']['removed'], 1)
        self.assertEqual(report['files'][0]['old'], 'scripts/a\tb.py')
        with self.assertRaises(ValueError):
            account(before.get, after.get, b'2' + diff[1:])


if __name__ == '__main__':
    unittest.main()
