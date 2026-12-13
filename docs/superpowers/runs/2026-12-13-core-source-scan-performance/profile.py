"""Run the same instrumented code paths over one checkout. Times are inclusive."""
from pathlib import Path
import re
import subprocess as sp
import sys
import tempfile

import diff


def instrument(source, dest):
    for file, functions in {
        'utils/source_scan.rs': ['cfg_test_item_heads', 'partition_on_cfg_test', 'code_text',
                                 'code_keeping_literals', 'production_prefix', 'rust_sources_under',
                                 'rust_sources_under_root'],
        'gateway/source_census.rs': ['absorb', 'topic_event_first_args'],
        'gateway/method_census.rs': ['visit_expr_method_call'],
    }.items():
        text = (source / 'src' / file).read_text()
        if 'source_scan' in file and 'fn sources(' in text:
            functions[functions.index('rust_sources_under')] = 'sources'
        for fn in functions:
            start = text.index('{', text.index(f'fn {fn}(')) + 1
            text = text[:start] + f'let _time = crate::Clock("{fn}", std::time::Instant::now());' + text[start:]
        if 'source_scan' in file:
            text = re.sub(r'std::fs::read_to_string\((entry.key\(\)|parent|&file)\)',
                          lambda m: f'crate::read({m[1]}, "{"input" if m[1] == "&file" else "parent"}")', text)
            assert '"parent"' in text and '"input"' in text
        if 'method_census' in file:
            assert 'match syn::parse_file(source)' in text
            text = text.replace('match syn::parse_file(source)',
                                'match {let _parse = crate::Clock("syn", std::time::Instant::now()); syn::parse_file(source)}')
        path = dest / 'src' / file
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)


def main(base, *others):
    deps = diff.dependencies(base)
    with tempfile.TemporaryDirectory(dir=Path.cwd() / 'target') as temp:
        for root in [base, *others]:
            dest = Path(temp) / root.name
            instrument(root, dest)
            for label, corpus in [('provider', base / 'crates/aleph-browser-provider'), ('core', base)]:
                exe = diff.build(dest, corpus, dest / label, deps, 'profile.rs')
                for i in range(2):
                    print(root.name, label, i, flush=True)
                    sp.run([exe, label], check=True)


if __name__ == '__main__':
    main(*(Path(path).resolve() for path in sys.argv[1:]))
