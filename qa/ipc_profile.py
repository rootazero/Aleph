"""Keep automatic macOS socket paths short without moving the Core profile."""
from contextlib import contextmanager
from pathlib import Path
import sys
import tempfile


@contextmanager
def ipc_tmpdir(root):
    if sys.platform == 'darwin':
        with tempfile.TemporaryDirectory(prefix='al-sp-', dir='/tmp') as short:
            yield Path(short)
    else:
        yield Path(root)
