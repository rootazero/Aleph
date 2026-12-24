#!/usr/bin/env python3
"""Compare Rust production lines in two Git trees (tree-sitter 0.25.2, rust 0.24.2)."""
import argparse
import json
from pathlib import PurePosixPath
import re
import subprocess

from tree_sitter import Language, Parser, Query, QueryCursor
import tree_sitter_rust


RUST = Language(tree_sitter_rust.language())
PARSER = Parser(RUST)
ITEMS = Query(RUST, '[(attribute_item) (line_comment) (block_comment)] @item')
TEST = re.compile(rb'#\[(?:cfg\(test\)|(?:\w+::)?test(?:\(.*\))?)\]$')


def production_line_numbers(source: bytes) -> set[int]:
    root = PARSER.parse(source).root_node
    code = bytearray(source)
    for item in QueryCursor(ITEMS).captures(root).get('item', []):
        end = item
        if item.type == 'attribute_item':
            if not TEST.fullmatch(b''.join(item.text.split())):
                continue
            while end.next_named_sibling:
                end = end.next_named_sibling
                if end.type not in ('attribute_item', 'line_comment', 'block_comment'):
                    break
        start, stop = item.start_byte, end.end_byte
        code[start:stop] = re.sub(rb'[^\n]', b' ', source[start:stop])
    return {number for number, line in enumerate(code.split(b'\n'), 1) if line.strip()}


def production_lines(source):
    return len(production_line_numbers(source))


def sources(revision):
    listing = subprocess.check_output(['git', 'ls-tree', '-r', '--full-tree', revision, '--', 'src', 'shared/protocol/src'])
    for entry in listing.decode().splitlines():
        header, name = entry.split('\t', 1)
        path = PurePosixPath(name)
        if path.suffix != '.rs' or {'tests', 'fixtures', 'generated', 'test_support'} & set(path.parts):
            continue
        if path.stem.endswith(('_tests', '_test')) or path.stem in ('tests', 'test', 'plugin_projection_probe'):
            continue
        yield name, header.split()[-1]


def compare(base, candidate):
    trees = [dict(sources(rev)) for rev in (base, candidate)]
    changed = {p for p in trees[0].keys() | trees[1].keys() if trees[0].get(p) != trees[1].get(p)}
    counts = {None: 0}
    with subprocess.Popen(['git', 'cat-file', '--batch'], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as git:
        for tree in trees:
            for sha in tree.values():
                if sha not in counts:
                    git.stdin.write(sha.encode() + b'\n')
                    git.stdin.flush()
                    size = int(git.stdout.readline().split()[-1])
                    counts[sha] = production_lines(git.stdout.read(size))
                    git.stdout.read(1)
        git.stdin.close()
    if git.returncode:
        raise RuntimeError('git cat-file failed')
    return {'changed_files': {p: [counts[t.get(p)] for t in trees] for p in sorted(changed)},
            'changed_total': [sum(counts[t.get(p)] for p in changed) for t in trees],
            'core_and_protocol': [sum(counts[sha] for sha in t.values()) for t in trees]}


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('base')
    parser.add_argument('candidate')
    args = parser.parse_args()
    print(json.dumps(compare(args.base, args.candidate), indent=2))
