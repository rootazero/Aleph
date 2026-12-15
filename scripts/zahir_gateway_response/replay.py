"""Offline replay for the stopped A experiment. Python 3.11+, no launch or network."""
import argparse
from hashlib import file_digest
from pathlib import Path
import re
import subprocess
import sys

from diagnostic import census
from evidence import joint, mechanism
from mounts import FIXTURES, prove
from records import parse, require
from wire import encode, verify as verify_wire

A_SEAL = '9519a70074321ed42c6ff2a34f8a4b4fc8bf268c3007b55a1e98d78f8e87845f'
A_BINARY = 'd2954f2b26b1892586558b2b64472a247cbb1991fa28e0e17e59fd630be7b056'


def digest(path):
    with path.open('rb') as data:
        return file_digest(data,'sha256').hexdigest()


def verify(manifest):
    root = manifest.parent.resolve()
    require(not manifest.is_symlink() and manifest.is_file(), 'manifest')
    files = {}
    for line in manifest.read_text().splitlines():
        expected, sep, name = line.partition('  ')
        require(sep and re.fullmatch('[a-f0-9]{64}',expected), 'manifest row')
        file = root/name
        require(name and not Path(name).is_absolute() and '..' not in Path(name).parts
                and str(Path(name))==name and name not in files and file.resolve()==file
                and file.is_file() and digest(file)==expected, name)
        files[name] = expected
    require(files,'empty manifest')
    return files


def check_tables(expected, actual):
    def inventory(root):
        paths = {}
        for path in root.rglob('*'):
            require(not path.is_symlink(), 'table symlink')
            if path.is_file():
                paths[path.relative_to(root)] = path
        return paths

    left, right = inventory(expected), inventory(actual)
    require(left and left.keys() == right.keys(), 'table inventory')
    for name in left:
        require(digest(left[name]) == digest(right[name]), str(name))


def write(path, obj):
    path.write_text(encode(obj)+'\n')


def original(lab, output):
    seal = lab/'A-INVESTIGATION.sha256'
    require(digest(seal)==A_SEAL,'unrecognized A investigation')
    files = verify(seal)
    require(len(files)==632 and files['bin/A/aleph-server']==A_BINARY, 'A identity')
    # Run only the original, pinned replay scripts and ignore local Python paths.
    for script, dest in [('recount.py','processes'),('recount-quiet.py','no-write')]:
        require('tools/'+script in files, script)
        subprocess.run([sys.executable,'-I','-B','-S','-c',
                        'import sys,runpy;sys.path.append(sys.argv.pop(1));'
                        'sys.argv.pop(0);runpy.run_path(sys.argv[0],run_name="__main__")',
                        lab/'tools',lab/'tools'/script,output/dest],check=True,stdout=subprocess.DEVNULL)
        for table in (output/dest).iterdir():
            previous = 'recount0' if dest=='processes' else dest
            require(digest(table)==files['baseline/'+previous+'/'+table.name],table.name)
    write(output/'exit.json',census(lab/'baseline'))


def replay(root: Path, output: Path) -> None:
    root, output = root.resolve(), output.resolve()
    require(not output.is_relative_to(root.parent),'output must be outside the lab')
    files = verify(root/'RUN.sha256')
    inputs = root/'INPUTS.sha256'
    require(digest(inputs)=='798e9352ceb64f3bf546501c7647e8974f9867825d86d85d1aa910bef4f6c2b2',
            'unrecognized run')
    verify(inputs)
    output.mkdir()
    original(root.parent,output)
    for fixture in FIXTURES:
        require(not prove(root,fixture,output),'reassess admission')
        proof = f'mounts/{fixture}/proof.json'
        require(digest(output/proof)==files[proof],proof)
    for group in ('live','qa/combined9','patches/wire/tests'):
        require(any(k.startswith(group+'/') for k in files),group)
    script = Path(__file__).with_name('matrix_replay.py')
    data = subprocess.check_output([sys.executable,'-B',script,root/'live',A_BINARY])
    write(output/'stock.json',parse(data))
    write(output/'mechanism.json',mechanism(root))
    search = subprocess.check_output([sys.executable,'-B',script,'--joint',root])
    write(output/'joint.json',dict(search=parse(search),**joint(root)))
    write(output/'wire.json',verify_wire(root/'patches/wire/tests/stdout'))
    outcomes = {}
    for name in sorted(files):
        if Path(name).name=='exit' or name.endswith('.rc'):
            value = (root/name).read_text().strip()
            if re.fullmatch('-?[0-9]+',value):
                outcomes[name] = int(value)
    write(output/'outcomes.json',outcomes)
    partial = parse((output/'processes/partial-only.json').read_bytes())
    require(len(partial['ratios'][0])==4 and sum(partial['counts'])==2400,'partial A/A')
    # This stopped experiment is valid only after both fixture vetoes above.
    write(output/'decision.json',dict(qualified=[],candidate=None,retained='A',
          reason='Channel service binding',eligible_noise=None,primary_effects=None,
          exploratory_pairs=len(partial['ratios'][0]),incomplete='aaL-4-0-A'))
    check_tables(root/'tables', output)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--root',type=Path,required=True)
    parser.add_argument('--out',type=Path,required=True)
    args = parser.parse_args()
    replay(args.root,args.out)
