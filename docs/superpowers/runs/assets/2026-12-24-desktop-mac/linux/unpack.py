"""Materialize the saved evidence in a fresh directory for replay.py."""
import gzip
from pathlib import Path
import shutil
import sys
import tarfile


source = Path(__file__).resolve().parent
target = Path(sys.argv[1])
target.mkdir(mode=0o700)
with tarfile.open(source / 'snapshots.tar.gz') as archive:
    archive.extractall(target, filter='data')
shutil.copyfile(source / 'exits.txt', target / 'exits')
for path in source.glob('*.gz'):
    if path.name == 'snapshots.tar.gz':
        continue
    name, kind = path.stem.split('.', 1)
    folder = target / name
    (folder / ('process.log' if kind == 'trace' else kind)).write_bytes(gzip.decompress(path.read_bytes()))
    if kind.endswith('.jsonl') and not (folder / 'process.log').exists():
        (folder / 'process.log').touch()
