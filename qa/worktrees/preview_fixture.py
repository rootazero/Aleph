"""A same-host cookie probe and solid-colour page for real viewer frames."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
import time


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        marker, colour = json.loads(Path('marker.json').read_text())
        if self.path == '/' and self.headers.get('Cookie'):
            Path('incoming.log').write_text(self.headers['Cookie'])
        if self.path == '/poll':
            with Path('poll.log').open('a') as log:
                print(self.headers.get('Cookie', '-'), file=log)
        if self.path in ('/foreign-service', '/foreign-proxy', '/probed'):
            Path(self.path[1:] + '.log').touch()
        if self.path == '/' and Path('redirect').exists() and self.headers.get('User-Agent'):
            self.send_response(302)
            self.send_header('Location', '/unexpected')
            self.end_headers()
            return
        if self.path == '/unexpected' and self.headers.get('User-Agent'):
            Path('unexpected.log').touch()
        if self.path == '/check':
            with Path('cookies.log').open('a') as log:
                print(self.headers.get('Cookie', '-'), file=log)
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        if self.path == '/':
            self.send_header('Set-Cookie', f'tree={marker}; Path=/; SameSite=Lax')
        self.end_headers()
        probe = ''
        if self.path == '/check' and Path('probe-ports.json').exists():
            ports = json.loads(Path('probe-ports.json').read_text())
            requests = [f'fetch("http://127.0.0.1:{int(ports[kind])}/foreign-{kind}")'
                        for kind in ('service', 'proxy')]
            probe = f'Promise.allSettled([{",".join(requests)}]).then(() => fetch("/probed"));'
        if self.path == '/' and Path('supervise').exists():
            probe += 'setInterval(() => fetch("/poll", {cache:"no-store"}).catch(() => {}), 100);'
        self.wfile.write(f'<body style="background:rgb{tuple(colour)}">{marker}<script>{probe}fetch("/check")</script>'.encode())


if __name__ == '__main__':
    port = int(sys.argv[1] if len(sys.argv) > 1 else os.environ['PORT'])
    if Path('supervise').exists() and len(sys.argv) == 1:
        worker = subprocess.Popen([sys.executable, __file__, str(port)])
        while not Path('release').exists():
            time.sleep(.01)
        worker.terminate()
        worker.wait()
        Path('released').write_text(str(os.getpid()))
        time.sleep(60)
        sys.exit(0)
    with ThreadingHTTPServer(('127.0.0.1', port), Handler) as server:
        Path('process.json').write_text(json.dumps([os.getpid(), str(Path.cwd()), server.server_port]))
        server.serve_forever()
