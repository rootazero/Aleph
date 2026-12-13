"""Run actual source guards on disposable trees, with one violation per process."""
from pathlib import Path
import os
import shutil
import subprocess as sp
import sys
import tempfile
from diff import dependencies


def build(root, tmp, deps):
    gateway = root / 'src/gateway'
    method = (gateway / 'method_census.rs').read_text()
    start = method.index('    #[test]\n    fn every_dotless_registered_method')
    end = method.index('    #[test]\n    fn the_role_tables', start)
    # The lane test alone needs the runtime. The Cargo suite runs it intact.
    (tmp / 'method.rs').write_text(method[:start] + method[end:])
    life = (gateway / 'continuation_lifecycle.rs').read_text()
    start = life.index('    #[derive(Default)]\n    struct RetirementSites')
    end = life.index('\n    }', life.index('    fn every_epoch_bump_or_content_wipe', start)) + 6
    (tmp / 'entry.rs').write_text(f'''
#[path="{root}/src/utils/source_scan.rs"] pub(crate) mod source_scan;
mod utils {{ pub(crate) use crate::source_scan; }}
#[path="{gateway}/source_census.rs"] pub(crate) mod source_census;
mod gateway {{ pub(crate) use crate::source_census; }}
#[path="{gateway}/method_admin.rs"] mod method_admin;
#[path="method.rs"] mod method_census;
mod retirement {{ {life[start:end]} }}
''')
    exe = tmp / 'control'
    args = ['rustc', '--edition=2021', '--test', '-Adead_code', tmp / 'entry.rs', '-o', exe]
    for name, path in deps.items():
        args += ['-L', f'dependency={path.parent}', '--extern', f'{name}={path}']
    sp.run(args, env=dict(os.environ, CARGO_MANIFEST_DIR=str(tmp), CARGO_PKG_NAME='alephcore'), check=True)
    return exe


CASES = [
    ('method_census::tests::every_registered_rpc_method_has_a_recorded_ruling',
     '#[cfg(test)]\nfn hidden() {}\nfn go(registry: &mut HandlerRegistry) { registry.register("fixture.new", handler); }',
     ['newly registered RPC methods', 'fixture.new']),
    ('method_census::tests::the_scanner_classifies_every_receiver_it_meets',
     'fn go(registry: &mut HandlerRegistry) { let registry = another(); registry.register("fixture.shadow", handler); }',
     ['src/mutant.rs:', '.register("fixture.shadow") with an unrecognised receiver']),
    ('retirement::every_epoch_bump_or_content_wipe_reaches_a_side_session_retirement',
     'fn wipe() { store.reset_session(id); /* retire_side_session(id); */ }',
     ['without reaching a side-session retirement', 'src/mutant.rs::wipe (1 site(s))']),
    ('source_scan::tests::no_module_hand_rolls_the_cfg_test_prefix_cut',
     'fn cut() {\n    let _ = raw.split("#[cfg(test)]");\n}',
     ['hand-roll the production-prefix cut', 'src/mutant.rs:2'])]


def main(base, root):
    with tempfile.TemporaryDirectory(dir=root / 'target') as temp:
        tmp = Path(temp)
        for path in ['src', 'tests', 'shared/protocol/src']:
            shutil.copytree(root / path, tmp / path)
        exe = build(root, tmp, dependencies(base))
        mutant = tmp / 'src/mutant.rs'
        for name, source, expected in CASES:
            for phase in ['mutated', 'restored']:
                if phase == 'mutated':
                    mutant.write_text(source)
                else:
                    mutant.unlink()
                p = sp.run([exe, '--exact', name], cwd=tmp, stdout=sp.PIPE, stderr=sp.STDOUT, text=True)
                print(name, phase, p.returncode, expected, flush=True)
                if phase == 'mutated':
                    if p.returncode != 101 or not all(x in p.stdout for x in expected):
                        raise ValueError(p.stdout)
                elif p.returncode or '1 passed' not in p.stdout:
                    raise ValueError(p.stdout)


if __name__ == '__main__':
    main(*(Path(p).resolve() for p in sys.argv[1:]))
