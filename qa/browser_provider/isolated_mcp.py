"""Run the four opt-in MCP cases against one disposable headless Chrome."""
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time


def run(chrome, binary):
    with tempfile.TemporaryDirectory() as root, socket.socket() as reserved:
        reserved.bind(('127.0.0.1', 0))
        operator_port = reserved.getsockname()[1]
        operator_profile = Path(root).resolve() / 'operator'
        profile = Path(root).resolve() / 'managed'
        profile.mkdir(mode=0o700)
        port_file = profile / 'DevToolsActivePort'
        mac_flags = ['--disable-breakpad', '--disable-crash-reporter'] if sys.platform == 'darwin' else []
        child = subprocess.Popen([
            chrome, '--disable-gpu', f'--user-data-dir={operator_profile}',
            f'--remote-debugging-port={operator_port}', '--headless=old', '--disable-background-networking',
            '--no-first-run', '--no-default-browser-check', '--use-mock-keychain',
            '--password-store=basic', *mac_flags, '--headless=new', '--proxy-server=direct://',
            f'--user-data-dir={profile}', '--remote-debugging-port=0',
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
            if int(port) == operator_port or operator_profile.exists():
                raise RuntimeError('operator arguments overrode the managed endpoint or profile')
            print('Managed profile and ephemeral port verified with conflicting arguments')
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
