"""Supply an isolated loopback fixture to the provider's ignored Chromium test."""
import http.server
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
from urllib.parse import quote
from urllib.request import Request, urlopen


class Page(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = b'''<!doctype html><style>body{height:3000px}#pick{position:absolute;
        left:64px;top:72px;width:160px;height:80px;background:red;border:0}</style>
        <button id="pick">Pick</button>'''
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)
        self.server.loaded.set()


def run(chrome, binary):
    with tempfile.TemporaryDirectory(dir='target') as folder, \
            http.server.ThreadingHTTPServer(('127.0.0.1', 0), Page) as server:
        profile = Path(folder).resolve()
        loaded = threading.Event()
        server.loaded = loaded
        url = f'http://127.0.0.1:{server.server_port}/?probe=1'
        threading.Thread(target=server.serve_forever, daemon=True).start()
        proc = subprocess.Popen([chrome, f'--user-data-dir={profile}', '--headless=new',
                                 '--no-proxy-server', '--disable-background-timer-throttling',
                                 '--remote-debugging-port=0', '--no-first-run',
                                 '--disable-background-networking', 'about:blank'],
                                stdout=subprocess.DEVNULL)
        try:
            for _ in range(300):
                port_file = profile / 'DevToolsActivePort'
                if port_file.exists() and len(port_file.read_text().splitlines()) == 2:
                    break
                if proc.poll() is not None:
                    raise RuntimeError('Chrome exited before CDP became available')
                time.sleep(.1)
            else:
                raise RuntimeError('Chrome did not expose a debugging port')
            port, path = port_file.read_text().splitlines()
            endpoint = f'http://127.0.0.1:{port}/json/new?{quote(url, safe="")}'
            with urlopen(Request(endpoint, method='PUT'), timeout=30) as response:
                response.read()
            if not loaded.wait(60):
                raise RuntimeError('Chrome did not load the local page')
            env = dict(os.environ, ALEPH_DESIGN_TEST_CDP=f'ws://127.0.0.1:{port}{path}',
                       ALEPH_DESIGN_TEST_URL=url)
            result = subprocess.run([binary, '--ignored', '--exact', '--nocapture',
                                     'browser::live::selection::tests::chromium_selection_crops_the_painted_element_and_refuses_a_changed_page'],
                                    env=env, text=True, stdout=subprocess.PIPE, timeout=60)
            print(result.stdout)
            result.check_returncode()
            if 'test result: ok. 1 passed;' not in result.stdout:
                raise RuntimeError('Chromium test did not run')
        finally:
            proc.terminate()
            proc.wait(timeout=15)
            server.shutdown()


if __name__ == '__main__':
    run(*sys.argv[1:])
