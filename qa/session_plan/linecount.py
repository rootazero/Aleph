"""Count fixed production paths and classify zero-context Git changes from the repository root."""
import argparse
from collections import Counter
from functools import lru_cache
from importlib.metadata import version
import json
from pathlib import Path
import re
from subprocess import check_output


def git(*args):
    return check_output(['git', *args])


def classify(path):
    if path.endswith('.patch') and path.startswith('qa/'):
        return 'probe'
    if path.startswith(('qa/', '.github/')):
        return 'qa'
    if path.startswith('docs/'):
        return 'docs'
    if '.test.' in path or path.endswith(('/tests.rs', '_tests.rs')):
        return 'tests'
    return 'production'


@lru_cache(maxsize=1)
def parser():
    from tree_sitter import Language, Parser
    import tree_sitter_rust
    return Parser(Language(tree_sitter_rust.language()))


def labels(rev, path):
    source = git('show', rev + ':' + path)
    kind = classify(path)
    result = [kind] * len(source.splitlines())
    if kind != 'production' or not path.endswith('.rs'):
        return result
    root = parser().parse(source).root_node
    if root.has_error:
        raise ValueError(f'Unparsed Rust source {rev}:{path}')

    # Keep the archived attribute set and sibling traversal for comparability.
    def walk(node):
        siblings = node.named_children
        for i, item in enumerate(siblings):
            if item.type == 'attribute_item' and item.text in (b'#[cfg(test)]', b'#[test]', b'#[tokio::test]'):
                j = i + 1
                while j < len(siblings) and siblings[j].type in ('line_comment', 'block_comment', 'attribute_item'):
                    j += 1
                if j < len(siblings):
                    for line in range(item.start_point.row, siblings[j].end_point.row + 1):
                        result[line] = 'tests'
            if item.type in ('impl_item', 'mod_item', 'declaration_list', 'trait_item'):
                walk(item)
    walk(root)
    return result


def existing(rev, paths):
    if not paths:
        raise ValueError('Empty paths')
    return set(git('ls-tree', '-r', '--name-only', rev, '--', *paths).decode().splitlines())


def recount(rev, paths, allowed_missing=()):
    if Path.cwd() != Path(git('rev-parse', '--show-toplevel').decode().strip()):
        raise ValueError('Run from the repository root')
    found = existing(rev, paths)
    if len(paths) != len(set(paths)) or set(paths) - found != set(allowed_missing):
        raise ValueError(f'Unexpected missing or duplicate paths at {rev}: {sorted(set(paths) - found)}')
    selected = sorted(p for p in found if classify(p) == 'production')
    if not selected:
        raise ValueError('No production files selected')
    return {p: Counter(labels(rev, p)) for p in selected}


def changes(base, head):
    paths = git('diff', '--no-renames', '--name-only', '-z', base, head).decode().split(chr(0))[:-1]
    if not paths:
        return {}
    before, after = (existing(rev, paths) for rev in (base, head))
    added, removed, moved = Counter(), Counter(), Counter()
    for path in paths:
        old = labels(base, path) if path in before else []
        new = labels(head, path) if path in after else []
        patch = git('diff', '--no-ext-diff', '--no-textconv', '--no-color', '-U0', base, head, '--', path)
        for m in re.finditer(rb'^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@', patch, re.M):
            for rows, counts, pos in ((old, removed, 1), (new, added, 3)):
                start = int(m[pos]) - 1
                for i in range(start, start + int(m[pos + 1] or 1)):
                    counts[rows[i]] += 1
                    rows[i] = None
        for a, b in zip(filter(None, old), filter(None, new), strict=True):
            if a != b:
                moved[a + '->' + b] += 1
    totals = [line.split(b'\t') for line in git('diff', '--no-renames', '--numstat', base, head).splitlines()]
    if [added.total(), removed.total()] != [sum(int(t[i]) for t in totals) for i in (0, 1)]:
        raise ValueError('Change count differs from Git')
    return dict(added=added, removed=removed, reclassified=moved, paths=paths)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    for flag in ('base', 'head', 'paths', 'out'):
        cli.add_argument('--' + flag, required=True)
    args = cli.parse_args()
    paths = Path(args.paths).read_text().splitlines()
    base, head = (git('rev-parse', '--verify', rev + '^{commit}').decode().strip() for rev in (args.base, args.head))
    historical = 'f43154b5c93a1e53175a041e216a4f9f40abd7a1'
    allowed = Path(__file__).with_name('historical-absent.txt').read_text().splitlines()
    missing = {rev: sorted(set(paths) & set(allowed)) if rev == historical else [] for rev in (base, head)}
    fixed = {rev: recount(rev, paths, missing[rev]) for rev in (base, head)}
    totals = {rev: sum(row['production'] for row in files.values()) for rev, files in fixed.items()}
    versions = {name: version(name) for name in ('tree-sitter', 'tree-sitter-rust')}
    report = dict(versions=versions, missing=missing, fixed=fixed, totals=totals, changes=changes(base, head))
    out = Path(args.out)
    out.mkdir(parents=True)
    (out / 'lines.json').write_text(json.dumps(report, indent=2))
    print(totals, {k: v for k, v in report['changes'].items() if k != 'paths'})


if __name__ == '__main__':
    main()
