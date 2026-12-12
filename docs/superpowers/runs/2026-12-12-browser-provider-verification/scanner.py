"""Run only in a clean disposable worktree used to compile both libtest binaries."""
import subprocess
import sys
from pathlib import Path

from compare import require


budget = Path('src/harness/tests/budget.rs')
original = budget.read_bytes()
require(original == subprocess.check_output(['git', 'show', f'HEAD:{budget}']), 'dirty budget file')
old = subprocess.check_output(['git', 'show', f'6d52966649^:{budget}'])
start = old.index(b'fn budgeted_lines(')
probe = original + b'\n' + old[start:old.index(b'\n}', start) + 2] + b'\n'
core, provider = sys.argv[1:]


def check(reintroduced):
    for binary, prefix in [(core, 'utils'), (provider, 'runtime')]:
        name = f'{prefix}::source_scan::tests::no_module_hand_rolls_the_cfg_test_prefix_cut'
        run = subprocess.run([binary, '--exact', name, '--test-threads=1'], text=True,
                             capture_output=True, timeout=90)
        print(name, 'cut' if reintroduced else 'restored', run.returncode)
        require('running 1 test\n' in run.stdout, 'expected one matching test')
        if reintroduced:
            require(run.returncode == 101 and f'{budget}:' in run.stdout and '0 passed; 1 failed;' in run.stdout,
                    'the historical cutoff did not trigger the expected failure')
        else:
            require(run.returncode == 0 and '1 passed; 0 failed;' in run.stdout, 'restored run failed')


try:
    budget.write_bytes(probe)
    check(True)
finally:
    require(budget.read_bytes() == probe, 'concurrent edit, cannot safely restore')
    budget.write_bytes(original)
check(False)
