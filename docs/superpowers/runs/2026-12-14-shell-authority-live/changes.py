"""Count added and removed lines by role using the original Rust test classifier."""
from collections import Counter
from pathlib import Path, PurePosixPath
import re
import runpy
import sys

previous = Path(__file__).resolve().parent.parent / '2026-12-12-shell-native-auth/count_lines.py'
helpers = runpy.run_path(str(previous))
git = helpers['git']


def category(path, rev):
    p = PurePosixPath(path)
    if p.parts[0] == 'docs':
        return 'documentation_and_evidence', set()
    if p.parts[0] in ('qa', 'scripts'):
        return 'automation', set()
    if p.suffix not in ('.rs', '.tsx'):
        return 'build', set()
    if 'tests' in p.parts or p.name.endswith(('tests.rs', '.test.tsx')):
        return 'test', set()
    rows = set()
    if p.suffix == '.rs':
        tree = helpers['PARSER'].parse(git('show', f'{rev}:{path}'))
        if tree.root_node.has_error:
            raise ValueError(path)
        helpers['tests'](tree.root_node, rows)
    return 'product', rows


def changes(base, head):
    delta = [Counter(), Counter()]
    path = None
    seen = {}
    for line in git('diff', '--no-renames', '--no-color', '-U0', base, head).splitlines():
        if line.startswith(b'diff --git '):
            path = line.split(b' b/', 1)[1].decode()
        elif line.startswith(b'@@ '):
            spans = re.match(rb'@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@', line).groups()
            for index, rev in enumerate((base, head)):
                start, size = spans[2*index:2*index+2]
                n = int(size or b'1')
                if not n:
                    continue
                if (path, rev) not in seen:
                    seen[path, rev] = category(path, rev)
                kind, tests = seen[path, rev]
                offset = int(start) - 1
                for row in range(offset, offset + n):
                    delta[index]['test' if row in tests else kind] += 1
    removed, added = delta
    for name in sorted(removed.keys() | added.keys()):
        print(name, added[name], removed[name], added[name] - removed[name])
    print('total', sum(added.values()), sum(removed.values()))


if __name__ == '__main__':
    changes('91e22d2a7b', sys.argv[1] if len(sys.argv) > 1 else 'HEAD')
