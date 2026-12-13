"""Compile each scanner against identical input and compare length-framed bytes."""
from pathlib import Path
import filecmp
import hashlib
import json
import os
import subprocess as sp
import sys
import tempfile

HERE = Path(__file__).resolve().parent


def build(source, corpus, out, deps, driver='probe.rs'):
    gateway = source / 'src/gateway'
    scanner = source / 'src/utils/source_scan.rs'
    methods = (gateway / 'method_census.rs').read_text()
    methods = methods.replace('#[cfg(test)]\npub(crate) mod tests', 'pub(crate) mod tests', 1)
    methods = methods.replace('    fn scan_rpc_methods(', '    pub(crate) fn scan_rpc_methods(', 1)
    methods = methods.replace('    use super::super::method_admin;', '', 1)
    out.mkdir()
    (out / 'method.rs').write_text(methods)
    preamble = f'''
#[path="{scanner}"] pub(crate) mod source_scan;
mod utils {{ pub(crate) use crate::source_scan; }}
#[path="{gateway}/source_census.rs"] pub(crate) mod source_census;
mod gateway {{ pub(crate) use crate::source_census; }}
#[path="method.rs"] mod method_census;
'''
    if 'struct ModuleDeclarations' in scanner.read_text():
        preamble += 'type Batch = source_scan::ModuleDeclarations;\n'
    else:
        preamble += '''#[derive(Default)] struct Batch;
impl Batch {
    fn production_text(&mut self, path: &Path, s: &str) -> String { production_text(path, s) }
    fn production_code_text(&mut self, path: &Path, s: &str) -> String { production_code_text(path, s) }
}
'''
    probe = out / 'main.rs'
    probe.write_text(preamble + (HERE / driver).read_text())
    exe = out / 'probe'
    args = ['rustc', '--edition=2021', '--cfg', 'test', '-Aexplicit_builtin_cfgs_in_flags',
            '-Adead_code', '-Aunused_imports', str(probe), '-o', exe]
    if 'struct ModuleDeclarations' not in scanner.read_text():
        args += ['--cfg', 'original']
    for name, path in deps.items():
        args += ['-L', f'dependency={path.parent}', '--extern', f'{name}={path}']
    sp.run(args, env=dict(os.environ, CARGO_MANIFEST_DIR=str(corpus), CARGO_PKG_NAME=('aleph-browser-provider' if corpus.name == 'aleph-browser-provider' else 'alephcore')), check=True)
    return exe


def dependencies(root):
    with (root / 'target/evidence/alephcore.jsonl').open() as stream:
        rows = [row for row in map(json.loads, stream) if row['reason'] == 'compiler-artifact']
    result = {}
    for name in ['syn', 'aleph_protocol']:
        paths = [Path(row['filenames'][0]) for row in rows if row['target']['name'] == name
                 and (name != 'syn' or ('#syn@3.' in row['package_id'] and 'default' not in row['features']))]
        path, = paths
        result[name] = path.resolve(strict=True)
    for name in ['tempfile', 'once_cell']:
        result[name] = next(Path(row['filenames'][0]) for row in rows if row['target']['name'] == name)
    return result


def fixtures(root):
    for name in ['bad', 'good/outer', 'empty', 'link']:
        (root / name).mkdir(parents=True)
    (root / 'bad/invalid.rs').write_bytes(b'\xff')
    (root / 'bad/valid.rs').write_text('fn ok() {}')
    (root / 'link/alias.rs').symlink_to(root / 'bad/valid.rs')
    (root / 'good/mod.rs').write_bytes(b'#[cfg(test)]\r\npub(crate) mod outer;\r\n')
    (root / 'good/outer/child.rs').write_text('fn test_only() {}')
    (root / 'good/mixed.rs').write_bytes((
        '\ufeff/* nested /* comment */ */ const S: &str = r#"// }"#;\r\n'
        '#[cfg(all(test, unix))]\r\nmod tests { fn nested() {} }\r\n'
        '#[cfg(any(test, unix))]\r\nfn conditional() {}\r\n'
        '#[cfg(test)]\r\nfn hidden() {}\r\nfn after() {}\r\n').encode())


def main(base, candidate):
    deps = dependencies(base)
    with tempfile.TemporaryDirectory(dir=candidate / 'target') as tmp:
        tmp = Path(tmp)
        fixtures(tmp)
        files = []
        for label, root in [('base', base), ('candidate', candidate)]:
            exe = build(root, base, tmp / label, deps)
            output = tmp / f'{label}.bin'
            with output.open('wb') as stream:
                sp.run([exe, tmp], stdout=stream, check=True)
            with output.open('rb') as stream:
                print(label, output.stat().st_size, hashlib.file_digest(stream, 'sha256').hexdigest(), flush=True)
            files.append(output)
        if not filecmp.cmp(*files, shallow=False):
            raise ValueError('source views, findings or errors differ')
        for root, label in [(base, 'base-repair'), (candidate, 'candidate-repair')]:
            corpus = tmp / label
            corpus.mkdir()
            exe = build(root, corpus, corpus / 'out', deps, 'repair.rs')
            sp.run([exe], check=True)


if __name__ == '__main__':
    main(*(Path(path).resolve() for path in sys.argv[1:]))
