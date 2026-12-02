#!/usr/bin/env python3
import os
import subprocess
import sys
import time
from pathlib import Path

assert sys.argv[1:] == ['--version']
child = subprocess.Popen(
    [sys.executable, '-c', 'import time; time.sleep(90)'],
    stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    start_new_session=True,
)
marker = Path(os.environ['ALEPH_FIXTURE_RUNTIME_MARKER'])
temporary = marker.with_suffix('.tmp')
temporary.write_text(f'{os.getpid()} {child.pid}')
temporary.replace(marker)
mode = os.environ['ALEPH_FIXTURE_RUNTIME_MODE']
if mode == 'wait':
    time.sleep(90)
sys.exit(23 if mode == 'failure' else 0)
