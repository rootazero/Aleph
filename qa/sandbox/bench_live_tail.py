"""Measure Ring::push in isolation using optimized Rust and two source revisions."""
import argparse
from pathlib import Path
import subprocess
import sys
import tempfile

SOURCE = Path('src/sandbox/live_tail.rs')
DRIVER = r'''
use std::{hint::black_box, time::Instant};
pub fn run(size: usize, iterations: usize) -> (u128, Vec<u8>, u64) {
    let mut ring = Ring::new(black_box(8192));
    let bytes: Vec<_> = (0..size).map(|i| (i % 251) as u8).collect();
    ring.push(&[123; 8192]);
    let start = Instant::now();
    for _ in 0..iterations {
        black_box(&mut ring).push(black_box(&bytes));
    }
    (start.elapsed().as_nanos(), ring.retained(), ring.total)
}
}
'''
MAIN = r'''
fn main() {
    for size in [1, 64, 1024, 4096, 8192, 16384] {
        let iterations = (4_194_304 / size).min(200_000);
        for i in 0..35 {
            let (a,b) = if i % 2 == 0 {
                (base::run(size, iterations), new::run(size, iterations))
            } else {
                let b = new::run(size, iterations);
                (base::run(size, iterations), b)
            };
            assert_eq!(a.1,b.1);
            assert_eq!(a.2,b.2);
            println!("{size},{iterations},{i},{},{}",a.0,b.0);
        }
    }
}
'''


def source_at(rev):
    return subprocess.check_output(
        ['git', 'show', f'{rev}:{SOURCE.as_posix()}'], encoding='utf8'
    ) if rev else SOURCE.read_text(encoding='utf8')


def module(name, rev):
    source = source_at(rev)
    start = source.index('struct Ring {')
    end = source.index('    /// Check the overlap', start)
    return 'mod ' + name + ' {\n' + source[start:end] + '}\n' + DRIVER


SHELL_DRIVER = r'''
pub fn run(size: usize, iterations: usize) -> (u128, Vec<u8>, u64) {
    let tail = LiveTail::for_shell();
    let mut line = vec![b'z'; size];
    line[size - 1] = b'\n';
    for _ in 0..8192 / size { tail.push(LiveStream::Stdout, &line); }
    let start = std::time::Instant::now();
    for _ in 0..iterations {
        tail.push(LiveStream::Stdout, std::hint::black_box(&line));
    }
    let elapsed = start.elapsed().as_nanos();
    let snapshot = tail.snapshot();
    assert!(!snapshot.withhold);
    (elapsed, snapshot.stdout, snapshot.stdout_total)
}
'''


def shell_bench(folder, args):
    # Use a fixed pattern catalog for both implementations and isolate the
    # write path from the rest of the gateway and process startup.
    (folder / 'Cargo.toml').write_text('''[workspace]
[package]
name = "bench-tail"
version = "0.1.0"
edition = "2021"
[dependencies]
tokio = { version = "1", features = ["sync"] }
regex = "1"
''', encoding='utf8')
    src = folder / 'src'
    (src / 'secrets').mkdir(parents=True)
    for name, rev in [('base', args.base), ('new', args.candidate)]:
        (src / f'{name}.rs').write_text(source_at(rev) + SHELL_DRIVER, encoding='utf8')
    catalog = Path('src/secrets/leak_detector.rs').read_text(encoding='utf8')
    start = catalog.index('pub const SECRET_PATTERN_SOURCES')
    end = catalog.index('\n}', catalog.index('pub fn default_patterns_bytes')) + 2
    (src / 'secrets/leak_detector.rs').write_text(catalog[start:end], encoding='utf8')
    (src / 'secrets/vendor_patterns.rs').write_bytes(Path('src/secrets/vendor_patterns.rs').read_bytes())
    driver = '''#![allow(unused)]
mod sync_primitives { pub use std::sync::Mutex; }
mod secrets { pub mod leak_detector; pub mod vendor_patterns; }
mod base;
mod new;
''' + MAIN.replace(', 16384', '').replace('(4_194_304 / size).min(200_000)', '2048')
    (src / 'main.rs').write_text(driver, encoding='utf8')
    return subprocess.check_output(['cargo', 'run', '--release', '--offline'], cwd=folder, text=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('base')
    parser.add_argument('candidate', nargs='?')
    parser.add_argument('--shell', action='store_true', help='include LiveTail checks, locks and notifications')
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as folder:
        if args.shell:
            result = shell_bench(Path(folder), args)
        else:
            path = Path(folder) / 'ring.rs'
            exe = path.with_suffix('.exe' if sys.platform == 'win32' else '')
            source = module('base', args.base) + module('new', args.candidate) + MAIN
            path.write_text(source, encoding='utf8')
            subprocess.run(['rustc', '--edition=2021', '-O', '-Adead_code', path, '-o', exe], check=True)
            result = subprocess.check_output([exe], text=True)
    print('bytes,iterations,round,base_ns,candidate_ns')
    print(result, end='')


if __name__ == '__main__':
    main()
