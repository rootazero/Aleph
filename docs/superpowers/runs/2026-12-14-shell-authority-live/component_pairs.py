"""Time the actual Rust permission predicate and release latch, plus macOS signature rejection."""
import argparse
import json
from pathlib import Path
import subprocess
import sys
import tempfile
from time import monotonic_ns

sys.path.insert(0, str(Path(__file__).resolve().parents[4] / 'qa/sandbox'))
from native_identity import probe
from shell_interaction import pair_sides, distribution, write_evidence


RUST = r'''
use std::{hint::black_box, time::{Instant, Duration}};
fn main() {
    use PermissionAction::*;
    let cases = [Allow, Deny, Ask];
    let expected = [0, 2, 1, 2, 2, 2, 1, 2, 1];
    for i in 0..9 {
        assert_eq!(check(cases[i / 3], cases[i % 3]), expected[i]);
    }
    let start = Instant::now();
    for _ in 0..10000 {
        for lhs in cases {
            for rhs in cases {
                black_box(check(black_box(lhs), black_box(rhs)));
            }
        }
    }
    let predicate = start.elapsed().as_nanos();
    let (mut permit, executor) = aleph_desktop::shell_auth::native_rendezvous();
    let deadline = Instant::now() + Duration::from_secs(2);
    let waiter = std::thread::spawn(move || executor.wait(Duration::from_secs(2)));
    while !permit.is_waiting() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    let start = Instant::now();
    let released = permit.try_release_before(deadline);
    let latch = start.elapsed().as_nanos();
    assert!(released && !permit.try_release_before(deadline) && waiter.join().unwrap());
    println!("{} {}", predicate, latch);
}
'''


def excerpt(root, file, marker):
    source = (root / file).read_text()
    start = source.index(marker)
    return source[start:source.index('\n}', start)+2] + '\n'


def build(root, out, target):
    source = '#[derive(Clone, Copy, PartialEq)]\n' + excerpt(
        root, 'src/extension/types/agents.rs', 'pub enum PermissionAction')
    source += excerpt(root, 'src/sandbox/shell_lifecycle.rs', 'pub(crate) enum ShellEffectDenied')
    policy = excerpt(root, 'src/gateway/execution_engine/shell_authority.rs', 'fn require_permission(')
    source += policy + 'fn check(a: PermissionAction,b: PermissionAction)->u8 { '
    if 'policies: [PermissionAction; 3]' in policy:
        source += 'match require_permission([a,b,PermissionAction::Allow]) {Ok(x)=>x as u8, Err(_)=>2} }'
    else:
        source += ('match require_permission(a,b,false) {Ok(())=>0, '
                   'Err(ShellEffectDenied::ApprovalRequired)=>1, Err(_)=>2} }')
    code = out.with_suffix('.rs')
    code.write_text(source + RUST)
    result = subprocess.run(['cargo', 'build', '--locked', '--release', '-p', 'aleph-desktop',
                             '--message-format=json', '--target-dir', str(target)],
                            cwd=root, check=True, stdout=subprocess.PIPE, text=True)
    artifacts = [json.loads(row) for row in result.stdout.splitlines()]
    library, = [f for a in artifacts if a.get('reason') == 'compiler-artifact'
                and a['target']['name'] == 'aleph_desktop' for f in a['filenames'] if f.endswith('.rlib')]
    subprocess.run(['rustc', '--edition=2021', '-O', '-Adead_code', '--extern', 'aleph_desktop=' + library,
                    '-L', 'dependency=' + str(target / 'release/deps'), code, '-o', out], check=True)


def run(args, result, tmp):
    for side in ('base', 'candidate'):
        root = getattr(args, side).resolve()
        rev = subprocess.check_output(['git', 'rev-parse', 'HEAD'], text=True, cwd=root).strip()
        result[side] = {'commit': rev, 'samples': []}
        build(root, tmp / side, args.target.resolve() / side)
    for i in range(args.count + 5):
        for side in pair_sides(i, 5):
            result['order'].append([i, side])
            times = subprocess.check_output([tmp / side], timeout=10, text=True)
            total, latch = map(int, times.split())
            result[side]['samples'].append({'policy_ns': total / 90000, 'release_ns': latch})
        if args.ad_hoc_app:
            start = monotonic_ns()
            observation = probe(args.ad_hoc_app)
            elapsed = monotonic_ns() - start
            if observation['release_eligible'] is not False or observation['native_signature'] != 'ad_hoc':
                raise ValueError('expected ad hoc rejection')
            result['ad_hoc_rejection_ms'].append(elapsed / 1e6)
    for side in ('base', 'candidate'):
        item = result[side]
        for metric in ('policy_ns', 'release_ns'):
            item[metric] = distribution([s[metric] for s in item['samples'][5:]])
    if args.ad_hoc_app:
        result['signature_ms'] = distribution(result['ad_hoc_rejection_ms'][5:])


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ('--base', '--candidate', '--target', '--out'):
        parser.add_argument(option, type=Path, required=True)
    parser.add_argument('--ad-hoc-app', type=Path)
    parser.add_argument('--count', type=int, default=30)
    args = parser.parse_args()
    if args.count < 1 or args.out.exists():
        parser.error('use a positive count and a new output file')
    result = {'status': 'failed', 'order': [], 'warmups': 5, 'count': args.count, 'ad_hoc_rejection_ms': []}
    try:
        with tempfile.TemporaryDirectory() as tmp:
            run(args, result, Path(tmp))
        result['status'] = 'complete'
    finally:
        write_evidence(args.out, result)
