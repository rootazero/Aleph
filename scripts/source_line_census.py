#!/usr/bin/env python3
# /// script
# requires-python = ">=3.10"
# dependencies = ["tree-sitter==0.25.2", "tree-sitter-rust==0.24.2"]
# ///
"""Count physical lines in changed Git paths with rename pairing.

Run `uv run scripts/source_line_census.py BASE [HEAD]`. Comments and blank
lines count. Rust test spans include stacked attributes and outer doc comments.
The outer test module owns nested items. Ordinary Rust module paths inherit
parent cfg gates. Macro expansion and #[path] overrides are not resolved.
Binary pairs are listed but excluded. Net = added - removed + reclassified,
where reclassified counts unchanged lines entering or leaving each category.
"""

import argparse
import json
import os
import re
import subprocess
from collections import Counter
from functools import cache
from pathlib import PurePosixPath as Path

import tree_sitter_rust
from tree_sitter import Language, Parser, Query, QueryCursor

if __package__:
    from .wiring_strip import _cfg_production
else:
    from wiring_strip import _cfg_production


RUST = Language(tree_sitter_rust.language())
ATTRIBUTES = Query(RUST, '[(attribute_item) (inner_attribute_item)] @attr')
CATEGORIES = ('production', 'inline_tests', 'module_tests', 'probes', 'scripts', 'docs', 'other')
HUNK = re.compile(rb'^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@', re.MULTILINE)


def git(*args):
    return subprocess.check_output(['git', *args])


def snapshot(commit):
    paths = set(os.fsdecode(git('ls-tree', '--full-tree', '-rz', '--name-only', commit)).split('\0'))

    @cache
    def read(path):
        if path in paths:
            return git('cat-file', 'blob', f'{commit}:{path}')
        return None

    return read


def probe(name):
    return name.split('_')[-1] in ('probe', 'probes')


@cache
def rust_spans(path, source):
    """Return half-open row ranges and names of externally declared test modules."""
    root = Parser(RUST).parse(source).root_node
    if root.has_error:
        raise ValueError(f'Rust syntax error in {path}, cannot classify spans')
    spans, modules = [], set()
    for attr in QueryCursor(ATTRIBUTES).captures(root).get('attr', []):
        meta = attr.named_children[0]
        name = meta.named_children[0].text.split(b'::')[-1]
        args = meta.child_by_field_name('arguments')
        if name == b'cfg' and args:
            if _cfg_production(args.text[1:-1].decode()):
                continue
        elif name not in (b'test', b'bench'):
            continue

        first = attr
        while (prev := first.prev_named_sibling) and (
            prev.type == 'attribute_item' or prev.child_by_field_name('outer')
        ):
            first = prev
        item = attr.next_named_sibling
        while item and item.type in ('attribute_item', 'line_comment', 'block_comment'):
            item = item.next_named_sibling
        if attr.type == 'inner_attribute_item':
            first = item = attr.parent
        if item is None:
            raise ValueError(f'Unattached test attribute in {path} at {attr.start_point}')
        kind = 'inline_tests'
        if item.type == 'mod_item':
            module = item.child_by_field_name('name').text.decode()
            if not item.child_by_field_name('body') and item.parent == root:
                modules.add(module)
            kind = 'probes' if probe(module) else 'module_tests'
        elif item.type in ('source_file', 'declaration_list'):
            kind = 'module_tests'
            if item == root:
                modules.add('*')
        stop = item.end_point.row + bool(item.end_point.column)
        spans.append((first.start_point.row, stop, kind))
    return spans, modules


def test_module(read, path):
    """Look for an out-of-line cfg(test) declaration, including unchanged parents."""
    child = path.parent if path.name == 'mod.rs' else path.with_suffix('')
    while child.name and child.name != 'src':
        base = child.parent
        parents = [base / 'mod.rs']
        if base.name == 'src':
            parents.extend([base / 'lib.rs', base / 'main.rs'])
        elif base.name:
            parents.append(base.with_suffix('.rs'))
        for parent in parents:
            source = read(str(parent))
            if source is not None and parent != path:
                _, modules = rust_spans(str(parent), source)
                if child.name in modules or '*' in modules:
                    return True
        child = base
    return False


def labels(read, name):
    source = read(name)
    if not source:
        return []
    count = source.count(b'\n') + int(not source.endswith(b'\n'))
    path = Path(name)
    if path.parts[0] in ('scripts', 'qa'):
        return ['scripts'] * count
    if path.parts[0] == 'docs' or path.suffix.lower() in ('.md', '.mdx', '.rst'):
        return ['docs'] * count
    if path.suffix != '.rs':
        return ['other'] * count
    is_probe = any(probe(part) for part in (*path.parts[:-1], path.stem))
    if 'benches' in path.parts or ('examples' in path.parts and is_probe):
        return ['probes'] * count
    if ('tests' in path.parts or path.stem == 'tests' or path.stem.endswith('_tests')
            or test_module(read, path)):
        return ['probes' if is_probe else 'module_tests'] * count
    rows = ['production'] * count
    spans, _ = rust_spans(name, source)
    # Assign outer spans last so nested #[test] functions remain module tests.
    for start, stop, kind in sorted(spans, key=lambda s: s[1] - s[0]):
        rows[start:stop] = [kind] * (stop - start)
    return rows


def changes(diff):
    """Pair NUL-delimited numstat paths with zero-context patches in Git order."""
    if not diff:
        return
    stats, patches = diff.split(b'\0\0', 1)
    fields = iter(os.fsdecode(stats).split('\0'))
    pairs = []
    for field in fields:
        added, removed, path = field.split('\t', 2)
        old, new = (path, path) if path else (next(fields), next(fields))
        pairs.append((old, new, added, removed))
    sections = re.split(rb'^diff --git ', patches, flags=re.MULTILINE)[1:]
    yield from zip(pairs, sections, strict=True)


def summarize(before=0, after=0, added=0, removed=0):
    net = after - before
    return {
        'before': before, 'after': after, 'added': added, 'removed': removed,
        'net': net, 'reclassified': net - added + removed,
    }


def account(base, head, diff):
    files, binary = [], []
    totals = {kind: Counter(summarize()) for kind in CATEGORIES}
    git_totals = Counter(summarize())
    for (old, new, added, removed), patch in changes(diff):
        if added == removed == '-':
            binary.append({'old': old, 'new': new})
            continue
        before, after = labels(base, old), labels(head, new)
        deleted, inserted = [], []
        for a, n, b, m in HUNK.findall(patch):
            i, j = int(a) - 1, int(b) - 1
            deleted.extend(before[i:i + int(n or 1)])
            inserted.extend(after[j:j + int(m or 1)])
        counts = summarize(len(before), len(after), int(added), int(removed))
        if counts['reclassified'] or len(inserted) != int(added) or len(deleted) != int(removed):
            raise ValueError(f'Line counts disagree with Git numstat for {old} -> {new}')
        git_totals.update(counts)
        sides = [Counter(lines) for lines in (before, after, inserted, deleted)]
        categories = {}
        for kind in CATEGORIES:
            if any(side[kind] for side in sides):
                categories[kind] = summarize(*(side[kind] for side in sides))
                totals[kind].update(categories[kind])
        files.append({'old': old, 'new': new, 'categories': categories, **counts})
    for key, value in git_totals.items():
        if sum(row[key] for row in totals.values()) != value:
            raise ValueError(f'Category total disagrees with Git for {key}')
    return {'total': git_totals, 'categories': totals, 'files': files, 'binary': binary}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('base')
    parser.add_argument('head', nargs='?', default='HEAD')
    args = parser.parse_args()
    base, head = (git('rev-parse', '--verify', '--end-of-options', rev + '^{commit}').decode().strip()
                  for rev in (args.base, args.head))
    diff = git('diff', '-M', '--numstat', '-z', '--patch', '-U0', '--inter-hunk-context=0',
               '--no-color', '--no-relative', '--no-ext-diff', '--no-textconv', base, head, '--')
    result = account(snapshot(base), snapshot(head), diff)
    print(json.dumps({'base': base, 'head': head, **result}, indent=2))


if __name__ == '__main__':
    main()
