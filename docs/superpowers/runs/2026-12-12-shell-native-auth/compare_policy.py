"""Compare the two checked-in CommandPolicy::evaluate implementations.
Run after cargo test -p alephcore --lib, with CARGO_TARGET_DIR set accordingly.
"""
import os
from pathlib import Path
import subprocess
import tempfile


def rust(rev, name):
    return subprocess.check_output(['git', 'show', f'{rev}:src/{name}.rs'], text=True)


def function(text, signature):
    start = text.index(signature)
    return text[start:text.index('\n}', start) + 2]


def policy(rev, name):
    root = 'sandbox/command_policy/'
    text = rust(rev, root + 'mod')
    body = text[text.index('pub use rules::'):text.index('pub fn command_text(')]
    body = body[:body.rindex('\n}') + 2]
    modules = ['rules', 'normalize']
    if 'mod credential;' in text:
        modules.append('credential')
    sources = ''.join('mod ' + m + ' {\n' + rust(rev, root + m) + '\n}\n' for m in modules)
    return 'mod ' + name + ' {use regex::{RegexSet, RegexSetBuilder};\n' + sources + body + '\n}\n'


base = '3bd72ddd2b'
head = os.environ.get('CANDIDATE', '053495cc74')
scrub = function(rust(head, 'sandbox/scrub'), 'pub fn strip_unsafe_invisible(')
assert scrub == function(rust(base, 'sandbox/scrub'), 'pub fn strip_unsafe_invisible(')
parser = function(rust(head, 'exec/parser'), 'pub(crate) fn tokenize_segment(')
safe_regex = subprocess.check_output(['git', 'show', head + ':crates/aleph-sandbox-provider-ipc/src/safe_regex.rs'], text=True)
source = ('mod exec {pub mod parser {' + parser + '}}\n'
          'mod security {pub mod safe_regex {\n' + safe_regex + '\n} pub mod unicode_guard {pub use aleph_skills_parser::unicode::is_invisible_char;}}\n'
          'mod sandbox {pub mod scrub {use std::borrow::Cow;' + scrub + '}}\n'
          + policy(base, 'old') + policy(head, 'new') + r'''
use std::{hint::black_box, time::Instant};
fn run<T>(count: usize, mut evaluate: impl FnMut() -> T) -> f64 {
    let started = Instant::now();
    for _ in 0..count { black_box(evaluate()); }
    started.elapsed().as_nanos() as f64 / count as f64
}
fn main() {
    let old = old::CommandPolicy::defaults(old::EnforcementMode::Block);
    let new = new::CommandPolicy::defaults(new::EnforcementMode::Block);
    println!("case,round,count,old_ns,new_ns");
    for (label, input, count) in [
        ("git", "git status --short".to_owned(), 100),
        ("help", "printf '%s' '--password=PLACEHOLDER'".to_owned(), 100),
        ("long", "echo ".to_owned() + &"x".repeat(16384), 2),
    ] {
        assert_eq!(format!("{:?}",old.evaluate(&input)), format!("{:?}",new.evaluate(&input)));
        let a = || run(count, || old.evaluate(black_box(&input)));
        let b = || run(count, || new.evaluate(black_box(&input)));
        for i in -5..30 {
            let (before, after) = if i % 2 == 0 { (a(), b()) } else { let n=b(); (a(),n) };
            println!("{label},{i},{count},{before},{after}");
        }
    }
}
''')
deps = Path(os.environ.get('CARGO_TARGET_DIR', 'target')) / 'debug/deps'
with tempfile.TemporaryDirectory() as d:
    src = Path(d) / 'scan.rs'
    src.write_text(source)
    cmd = ['rustc', '-O', '--edition=2021', '-A', 'warnings', '-L', f'dependency={deps}', str(src), '-o', str(src.with_suffix(''))]
    for dep in ['regex', 'base64', 'once_cell', 'serde', 'schemars', 'aleph_skills_parser']:
        cmd += ['--extern', f'{dep}={sorted(deps.glob("lib" + dep + "-*.rlib"))[0]}']
    subprocess.run(cmd, check=True)
    subprocess.run([str(src.with_suffix(''))], check=True)
