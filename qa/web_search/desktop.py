"""Drive the Desktop host example over private stdin/stdout for local QA."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile


class DesktopError(RuntimeError):
    def __init__(self, method, error):
        self.code = error['code']
        super().__init__(f'{method}: {error}')


@contextmanager
def desktop_rpc():
    # The production launcher looks for aleph-server next to its own executable.
    server = Path(os.environ['QA_CORE_BINARY']).resolve(strict=True)
    example = Path(os.environ['QA_DESKTOP_HOST']).resolve(strict=True)
    config = Path(os.environ['ALEPH_HOME']) / 'config.toml'
    with tempfile.TemporaryDirectory(prefix='search-ipc-', dir=server.parent) as folder:
        host = Path(folder) / example.name
        shutil.copy2(example, host)
        os.link(server, Path(folder) / server.name)
        env = os.environ.copy()
        if os.name == 'nt':
            for key, name in [('APPDATA', 'Roaming'), ('LOCALAPPDATA', 'Local')]:
                directory = Path(folder) / 'AppData' / name
                directory.mkdir(parents=True)
                env[key] = str(directory)
        with subprocess.Popen([host, config], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              text=True, encoding='utf-8', env=env) as process:
            def call(method, params):
                print(json.dumps([method, params]), file=process.stdin, flush=True)
                line = process.stdout.readline()
                if not line:
                    raise RuntimeError(f'Desktop host exited before answering {method}')
                reply = json.loads(line)
                if 'error' in reply:
                    raise DesktopError(method, reply['error'])
                return reply['result']

            try:
                network = next(row for row in call('capabilities.settings.list', {})['items']
                               if row['id'] == 'gateway:network')
                assert not network['effective_enabled'] and network['runtime_state'] == 'disabled', network
                yield call
            finally:
                # EOF makes the owner stop the child through its private shutdown pipe.
                process.stdin.close()
                code = process.wait(timeout=45)
            if code != 0:
                raise RuntimeError(f'Desktop host exited with code {code}')
            print('PASS Desktop host stopped its owned Core', flush=True)
