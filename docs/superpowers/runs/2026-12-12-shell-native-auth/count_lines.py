"""Count changed Rust/TSX paths at both revisions, including comments and blank lines."""
from collections import Counter
from pathlib import PurePosixPath
import re
import subprocess
import sys

from tree_sitter import Language, Parser
import tree_sitter_rust

PARSER = Parser(Language(tree_sitter_rust.language()))
BASE = '3bd72ddd2b'
HEAD = sys.argv[1] if len(sys.argv) > 1 else 'HEAD'


def git(*args):
    return subprocess.check_output(['git', *args])


def tests(node, rows):
    if node.type == 'attribute_item' and re.fullmatch(
        rb'#\[(cfg\(test\)|(?:tokio::)?test(?:\(.*\))?)\]', re.sub(rb'\s+', b'', node.text)
    ):
        item = node.next_named_sibling
        while item and item.type in ('attribute_item', 'line_comment', 'block_comment'):
            item = item.next_named_sibling
        if item:
            rows.update(range(node.start_point.row, item.end_point.row + 1))
    for child in node.named_children:
        tests(child, rows)


def measure(rev, paths):
    present = set(git('ls-tree', '-r', '--name-only', rev).decode().splitlines())
    totals = Counter()
    for path in paths & present:
        p = PurePosixPath(path)
        source = git('show', f'{rev}:{path}')
        count = len(source.splitlines())
        if p.parts[0] == 'qa':
            totals['qa'] += count
        elif p.suffix in ('.rs', '.tsx'):
            if 'tests' in p.parts or p.name.endswith(('tests.rs', '.test.tsx')) or path == 'src/builtin_tools/bash_interaction/fixture.rs':
                totals['test'] += count
                continue
            rows = set()
            if p.suffix == '.rs':
                root = PARSER.parse(source).root_node
                if root.has_error:
                    raise ValueError(f'{rev}:{path}')
                tests(root, rows)
            totals['test'] += len(rows)
            totals['product'] += count - len(rows)
        elif p.parts[0] == 'docs':
            totals['docs_and_evidence'] += count
        else:
            totals['build_and_ci'] += count
    return totals


if __name__ == '__main__':
    paths = set(git('diff', '--name-only', '--no-renames', BASE, HEAD).decode().splitlines())
    for rev in (BASE, HEAD):
        print(rev, dict(measure(rev, paths)))
