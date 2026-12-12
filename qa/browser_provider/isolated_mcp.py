"""Run the four opt-in MCP cases against one disposable headless Chrome."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time


def run(chrome, binary):
    with tempfile.TemporaryDirectory() as root:
        profile = Path(root).resolve()
        port_file = profile / 'DevToolsActivePort'
        child = subprocess.Popen([
            chrome, f'--user-data-dir={profile}', '--headless=new', '--no-first-run',
            '--disable-background-networking', '--remote-debugging-port=0',
            'data:text/html,<title>Aleph MCP</title><button>Aleph fixture</button>',
        ], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            for _ in range(300):
                if child.poll() is not None:
                    raise RuntimeError('isolated Chrome exited')
                if port_file.exists() and len(port_file.read_text().splitlines()) == 2:
                    break
                time.sleep(.1)
            else:
                raise TimeoutError('Chrome did not publish a debugger endpoint')
            port, _ = port_file.read_text().splitlines()
            env = dict(os.environ, ALEPH_TEST_CHROME_MCP_PORT=port, RUST_MIN_STACK='33554432')
            result = subprocess.run([
                binary, '--ignored', '--test-threads=1', 'browser::chrome_mcp::integration_tests::',
            ], env=env, capture_output=True, text=True, timeout=240)
            print(result.stdout)
            if result.returncode or 'test result: ok. 4 passed; 0 failed;' not in result.stdout:
                raise RuntimeError(f'MCP integration incomplete: {result.stderr[-1000:]}')
        finally:
            child.terminate()
            try:
                child.wait(timeout=15)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()


if __name__ == '__main__':
    run(*sys.argv[1:])
