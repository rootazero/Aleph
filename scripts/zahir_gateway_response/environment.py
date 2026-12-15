"""Private, append-only command records for local synthetic experiments."""

import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess
import time
import uuid


def create_run(root: Path, tag: str, source: str) -> Path:
    if root.resolve(strict=True) != root.absolute() or not re.fullmatch(r'[\w-][\w.-]*', tag):
        raise ValueError('use a real root and a single run name')
    out = root / tag
    out.mkdir(mode=0o700)
    (out / 'source').write_text(source + '\n')
    return out


def record(out: Path, argv: list[str], env: dict[str, str], cwd: Path) -> int:
    """Use only synthetic arguments. Never persist the inherited environment."""
    name = shutil.which(argv[0], path=env['PATH']) if '/' not in argv[0] else argv[0]
    if not name:
        raise FileNotFoundError(argv[0])
    entry = cwd / name
    executable = entry.resolve(strict=True)
    with executable.open('rb') as data:
        digest = hashlib.file_digest(data, 'sha256').hexdigest()
    with (out / 'stdout').open('xb') as stdout, (out / 'stderr').open('xb') as stderr:
        launch = dict(launch=uuid.uuid4().hex, argv=argv, cwd=str(cwd), binary=str(executable),
                      sha256=digest, start_ns=time.monotonic_ns(), utc_ns=time.time_ns())
        launch['entry'] = str(entry)
        with subprocess.Popen([str(entry), *argv[1:]], env=env, cwd=cwd,
                              stdout=stdout, stderr=stderr, stdin=subprocess.DEVNULL) as child:
            launch.update(pid=child.pid, spawned_ns=time.monotonic_ns())
            (out / 'launch.json').write_text(json.dumps(launch) + '\n')
            code = child.wait()
    (out / 'end_ns').write_text(f'{time.monotonic_ns()}\n')
    (out / 'exit').write_text(f'{code}\n')
    return code
