"""Check saved and draft Voice probes against two disposable loopback endpoints."""
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import os
from pathlib import Path
import socket
import sys
import tempfile
from threading import Thread

from nsh_s2_shell.desktop_ipc import desktop_rpc
from standalone_desktop_ipc import CONFIG, await_socket, launch


@contextmanager
def endpoint():
    seen = []

    class Local(BaseHTTPRequestHandler):
        def do_GET(self):
            seen.append((self.path, self.headers.get('Authorization')))
            self.send_response(200)
            self.send_header('Content-Length', '0')
            self.end_headers()

        def log_message(self, *_):
            pass

    with ThreadingHTTPServer(('127.0.0.1', 0), Local) as http:
        thread = Thread(target=http.serve_forever, daemon=True)
        thread.start()
        try:
            yield f'http://127.0.0.1:{http.server_port}', seen
        finally:
            http.shutdown()
            thread.join()


def check(rpc):
    with endpoint() as (saved, live), endpoint() as (draft, other):
        name = 'qa-voice'
        config = dict(provider_type='openai_tts', base_url=saved, api_key='fixture-saved',
                      capabilities=['speech'], enabled=True, models=['fixture'], defaults={})
        rpc('generation_providers.create', dict(name=name, generation_type='speech', config=config))

        def probe(**fields):
            return rpc('generation_providers.test', dict(name=name, **fields))['success']

        def verified():
            return next(row for row in rpc('generation_providers.list', {}) if row['name'] == name)['config']['verified']

        assert not verified()
        mismatch = probe(provider_type='openai_tts', base_url=draft)
        print('URL mismatch:', mismatch, 'draft requests:', len(other))
        wrong_type = probe(provider_type='whisper', base_url=saved)
        print('Type mismatch:', wrong_type, 'saved requests:', len(live))
        blocked = not mismatch and not wrong_type and not live and not other
        live.clear()
        other.clear()
        assert probe(provider_type='openai_tts', base_url=draft, api_key='fixture-inline')
        assert other == [('/v1/models', 'Bearer fixture-inline')] and not verified()
        assert probe(provider_type='tts', base_url=saved)
        print('Alias verified:', verified(), 'saved requests:', len(live))
        assert live == [('/v1/models', 'Bearer fixture-saved')] and verified()
        assert probe(provider_type='tts')
        assert live == [('/v1/models', 'Bearer fixture-saved')] * 2 and verified()
        assert blocked


with tempfile.TemporaryDirectory(prefix='voice-') as temp:
    root = Path(temp)
    ipc, log = root / 'gateway.sock', root / 'gateway.log'
    env = dict(PATH=os.environ['PATH'], HOME=temp, ALEPH_HOME=temp, TMPDIR=temp, NO_PROXY='127.0.0.1')
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        (root / 'config.toml').write_text(CONFIG.format(port=sock.getsockname()[1]))
    with launch(Path(sys.argv[1]).resolve(), ipc, env, log, ipc_only=False) as (server, _):
        assert await_socket(server, ipc, log)
        with desktop_rpc(ipc, name='voice-probe-qa') as rpc:
            check(rpc)
