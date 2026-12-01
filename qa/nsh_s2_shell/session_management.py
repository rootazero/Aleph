#!/usr/bin/env python3
"""Exercise the shared NSH conversation list against a disposable Gateway."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from run import Gateway, fixture_port, write_config


def main():
    server, assets, evidence = (Path(arg).resolve() for arg in sys.argv[1:])
    evidence.mkdir(mode=0o700, parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory(prefix='aleph-nsh-sessions-') as temp:
        root = Path(temp)
        home = root / 'home'
        aleph = home / '.aleph'
        aleph.mkdir(mode=0o700, parents=True)
        env = os.environ | {'HOME': str(home), 'ALEPH_HOME': str(aleph), 'NO_PROXY': '127.0.0.1'}
        port = fixture_port()
        write_config(aleph, port, assets)
        config = aleph / 'config.toml'
        config.write_text(config.read_text().replace('[gateway.tls]\nenabled = true', '[gateway.tls]\nenabled = false'))
        with (evidence / 'gateway.log').open('w') as log:
            gateway = Gateway(server, root, env, port, log)
            try:
                gateway.start()
                with (evidence / 'browser.json').open('w') as browser_log:
                    subprocess.run(['node', str(Path(__file__).with_suffix('.cjs'))], check=True, text=True,
                                   input=json.dumps({'origin': f'http://127.0.0.1:{port}'}),
                                   stdout=browser_log, timeout=120)
            finally:
                code = gateway.stop() if gateway.child is not None else None
                (evidence / 'core.exit').write_text(f'{code}\n')
        assert code == 0, code


if __name__ == '__main__':
    main()
