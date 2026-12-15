"""Count concurrent updater admissions using the two revisions' Rust run_check bodies."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]


def rust_deps():
    command = ['cargo', 'build', '--locked', '--lib', '-p', 'aleph-nsh-shell', '--message-format=json']
    result = subprocess.run(command, cwd=ROOT, text=True, stdout=subprocess.PIPE, check=True)
    libs = {}
    for line in result.stdout.splitlines():
        item = json.loads(line)
        if item['reason'] != 'compiler-artifact':
            continue
        name = item['target']['name']
        if name == 'nsh_updater' or (name == 'uuid' and 'v4' in item['features']):
            libs[name] = next(Path(p) for p in item['filenames'] if p.endswith('.rlib'))
    return ['-L', f'dependency={libs["nsh_updater"].parent}', '--extern',
            f'nsh_updater={libs["nsh_updater"]}', '--extern', f'uuid={libs["uuid"]}']


def probe(revision):
    def source(path):
        return subprocess.check_output(['git', 'show', f'{revision}:desktop/nsh-shell/src/{path}'],
                                       cwd=ROOT, text=True)

    app = source('app.rs')
    fields = app[app.index('struct Updates {'):app.index('\nimpl Updates {')]
    start = app.index('    async fn run_check(')
    check = app[start:app.index('\n    }', start) + 6]
    offer = ''
    if 'Offers' in fields:
        offer = 'mod offer {\n' + source('update/offer.rs') + '\n}\nuse offer::{Notice, Offers};'
    return '''#![allow(dead_code, unused_imports)]
use std::{cell::{Cell, RefCell}, rc::Rc, task::{Context, Waker}, future::{Future, pending}};
use nsh_updater::Available;
type Switch = ();
mod update { pub const NOTIFICATION: &str = ""; }
fn notify(_: &str, _: String, _: String) { unreachable!() }
#[derive(Clone, Default)] struct Updater(Rc<Cell<usize>>);
impl Updater {
    async fn check(&self) -> Result<Option<Available>, String> {
        self.0.set(self.0.get() + 1);
        pending().await
    }
    fn version(&self) -> &str { unreachable!() }
}
async fn background<T>(job: impl Future<Output = T>) -> Result<T, ()> { Ok(job.await) }
''' + offer + '\n#[derive(Default)]\n' + fields + '''
impl Updates {
    fn publish(&self) { unreachable!() }
''' + check + '''
}
fn main() {
    for n in [1, 2, 8, 32, 100, 256] {
        let mut counts = vec![];
        for _ in 0..5 {
            let u = Updates::default();
            let mut cx = Context::from_waker(Waker::noop());
            let mut jobs: Vec<_> = (0..n).map(|i| Box::pin(u.run_check(i != 0))).collect();
            for job in jobs.iter_mut() { let _ = job.as_mut().poll(&mut cx); }
            counts.push(u.updater.0.get());
        }
        println!("{n}: {counts:?}");
    }
}
'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--base', default='73d303f437')
    parser.add_argument('--candidate', default='HEAD')
    args = parser.parse_args()
    deps = rust_deps()
    with tempfile.TemporaryDirectory() as folder:
        path = Path(folder) / 'probe.rs'
        binary = path.with_suffix('.exe' if os.name == 'nt' else '')
        for revision in (args.base, args.candidate):
            print(revision, flush=True)
            path.write_text(probe(revision))
            subprocess.run(['rustc', '--edition=2021', *deps, path, '-o', binary], check=True)
            subprocess.run([binary], check=True)


if __name__ == '__main__':
    main()
