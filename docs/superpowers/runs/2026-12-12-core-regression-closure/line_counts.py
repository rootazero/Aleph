"""Count physical Git diff lines at the two revisions, including comments and blanks."""
import collections
import json
import re
import subprocess
import sys
from pathlib import PurePosixPath

import tree_sitter as ts
import tree_sitter_rust

parser = ts.Parser(ts.Language(tree_sitter_rust.language()))
base, candidate = sys.argv[1:]


def git(*args):
    return subprocess.check_output(['git', *args])


def test_lines(source):
    tree = parser.parse(source)
    assert not tree.root_node.has_error
    lines = set()

    def visit(node):
        start = None
        is_test = False
        for child in node.named_children:
            if child.type in ('attribute_item', 'line_comment', 'block_comment'):
                if start is None:
                    start = child.start_point.row
                if child.type == 'attribute_item':
                    attr = re.sub(rb'\s+', b'', child.text)
                    is_test |= attr.startswith((b'#[test]', b'#[tokio::test', b'#[cfg(test)',
                                                b'#[cfg(all(test,', b'#[cfg(any(test,feature="test-helpers"'))
                continue
            if is_test:
                lines.update(range(start + 1, child.end_point.row + 2))
            elif child.named_child_count:
                visit(child)
            start = None
            is_test = False
    visit(tree.root_node)
    return lines


def classify(name, rev, indexes):
    if not indexes:
        return {}
    path = PurePosixPath(name)
    if name == 'skills':
        return {'gitlink': len(indexes)}
    if name.startswith('docs/'):
        return {'docs': len(indexes)}
    if path.suffix != '.rs':
        return {'ci_qa': len(indexes)}
    if ('tests' in path.parts or path.stem.endswith('_tests') or path.stem in {
        'testkit', 'method_census', 'source_census', 'source_guards', 'isolation_acceptance',
        'test_support', 'test_process', 'scratch', 'tests',
    }):
        return {'test_rs': len(indexes)}
    try:
        inside = test_lines(git('show', f'{rev}:{name}'))
    except AssertionError as e:
        raise RuntimeError(f'parse error: {rev}:{name}') from e
    tests = sum(i in inside for i in indexes)
    return {'test_rs': tests, 'other_rs': len(indexes) - tests}


totals = [collections.Counter(), collections.Counter()]
files = {}
for row in git('diff', '--no-renames', '--numstat', base, candidate).decode().splitlines():
    added, removed, name = row.split('\t')
    diff = git('diff', '--no-renames', '-U0', base, candidate, '--', name)
    groups = re.findall(rb'^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@', diff, re.M)
    files[name] = {}
    for side, rev, count, kind in [(0, base, removed, 'removed'), (1, candidate, added, 'added')]:
        indexes = []
        for group in groups:
            pos, length = group[side * 2:side * 2 + 2]
            indexes.extend(range(int(pos), int(pos) + int(length or 1)))
        assert len(indexes) == int(count), name
        classified = classify(name, rev, indexes)
        totals[side].update(classified)
        files[name][kind] = classified
print(json.dumps(dict(base=base, candidate=candidate, added=totals[1], removed=totals[0],
                      files=files), indent=2))
