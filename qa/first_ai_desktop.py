"""Exercise first AI over real Desktop IPC with an isolated home and loopback model."""

import argparse
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time
import tomllib
import uuid

from nsh_desktop_ipc_smoke import sha256
from nsh_s2_shell.desktop_ipc import desktop_rpc


class Model(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def send_json(self, value):
        body = json.dumps(value).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path != '/v1/models':
            return self.send_error(404)
        self.send_json({'data': [{'id': 'first-ai-test', 'object': 'model'}]})

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        print('Model request', self.path, request.get('model'), 'stream', request.get('stream'), flush=True)
        if self.path != '/v1/chat/completions' or request['model'] != 'first-ai-test':
            return self.send_error(404)
        self.server.calls += 1
        message = {'role': 'assistant', 'content': 'OK'}
        if self.server.tools and any(t['function']['name'] == 'verify_connection'
                                     for t in request.get('tools', [])):
            message = {'role': 'assistant', 'content': None, 'tool_calls': [{
                'id': 'call_test', 'type': 'function',
                'function': {'name': 'verify_connection', 'arguments': '{"ok":true}'}}]}
        finish = 'tool_calls' if 'tool_calls' in message else 'stop'
        if request.get('stream'):
            if 'tool_calls' in message:
                message['tool_calls'][0]['index'] = 0
            self.send_response(200)
            self.send_header('Content-Type', 'text/event-stream')
            self.end_headers()
            for delta, reason in [(message, None), ({}, finish)]:
                frame = {'id': 'chatcmpl-test', 'model': request['model'], 'created': 1,
                         'object': 'chat.completion.chunk', 'choices': [
                             {'index': 0, 'delta': delta, 'finish_reason': reason}]}
                self.wfile.write(f'data: {json.dumps(frame)}\n\n'.encode())
            self.wfile.write(b'data: [DONE]\n\n')
            return
        self.send_json({'id': 'chatcmpl-test', 'model': request['model'], 'created': 1,
                        'object': 'chat.completion', 'choices': [{'index': 0, 'message': message,
                        'finish_reason': finish}]})


def launch(server, root):
    endpoint = rf'\\.\pipe\aleph-first-ai-{uuid.uuid4()}' if os.name == 'nt' else root / f'gw-{uuid.uuid4().hex[:12]}.sock'
    env = {key: os.environ[key] for key in ('PATH', 'SystemRoot', 'WINDIR') if key in os.environ}
    env.update(HOME=str(root), USERPROFILE=str(root), ALEPH_HOME=str(root / '.aleph'),
               TEMP=str(root), TMP=str(root), NO_PROXY='127.0.0.1,localhost', RUST_LOG='info')
    args = [str(server), '--bundled-content-only', '--desktop-ipc', str(endpoint),
            '--desktop-ipc-only', '--desktop-shutdown-stdin', 'start']
    return endpoint, args, env


@contextmanager
def desktop(server, root, host, *, first=True):
    endpoint, args, env = launch(server, root)
    digest = sha256(server)
    start = time.monotonic()
    with tempfile.TemporaryFile() as log, subprocess.Popen(
            args, cwd=root, env=env, stdin=subprocess.PIPE, stdout=log, stderr=log) as child:
        try:
            if os.name != 'nt':
                while not endpoint.exists() and child.poll() is None and time.monotonic() - start < 30:
                    time.sleep(.05)
            with desktop_rpc(endpoint, name='first-ai-qa', child=child, expected=digest) as rpc:
                print('Desktop IPC ready (ms)', round((time.monotonic() - start) * 1000), flush=True)
                assert rpc.hello.get('first_ai_required', False) is first, rpc.hello
                if host:
                    subprocess.run([str(host), '--desktop-ipc-status', str(endpoint)], cwd=root,
                                   env=env, check=True, timeout=25)
                yield rpc
        except Exception:
            log.seek(0)
            print(log.read()[-2400:].decode(errors='replace'))
            raise
        finally:
            if child.poll() is None:
                child.stdin.write(b'\n')
                child.stdin.flush()
                try:
                    child.wait(timeout=30)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()
                    raise
    assert child.returncode == 0, child.returncode


def exercise(server, root, host, model):
    config = root / '.aleph' / 'config.toml'
    config.parent.mkdir(mode=0o700)
    with desktop(server, root, host) as rpc:
        state = rpc('wizard.firstAIStatus', {})
        assert state['status'] == 'Eligible', state
    assert not config.exists(), 'closing before setup created config.toml'
    with desktop(server, root, host) as rpc:
        state = rpc('wizard.firstAIStatus', {})
        assert state['status'] == 'Eligible', state
        services = rpc('wizard.discoverLocal', {})['services']
        assert any(s['service'] == 'lmstudio' and 'first-ai-test' in s['models'] for s in services), services
        draft = dict(service='lmstudio', model='first-ai-test', auth='local', version=state['version'])
        model.tools = False
        reply = rpc('wizard.connectFirstAI', draft)
        assert reply['status'] == 'ChatOnlyConfirmation', reply
        assert not config.exists()
        model.tools = True
        reply = rpc('wizard.connectFirstAI', draft)
        assert reply['status'] == 'Connected' and not reply['chatOnly'], reply
        assert model.calls >= 2
        assert rpc('wizard.firstAIStatus', {}).get('error') == 'restricted'
    saved = tomllib.loads(config.read_text(encoding='utf-8'))
    assert saved['general']['default_provider'] == 'lmstudio'
    assert saved['providers']['lmstudio']['verified']
    assert 'lm-studio' not in config.read_text(encoding='utf-8')
    with desktop(server, root, host, first=False) as rpc:
        assert rpc('wizard.firstAIStatus', {}).get('error') == 'restricted'
        providers = rpc('providers.list', {})['providers']
        default = next(provider for provider in providers if provider['is_default'])
        assert default['name'] == 'lmstudio' and default['model'] == 'first-ai-test'
        assert default['verified'] and default['has_api_key']
    config.unlink()
    with desktop(server, root, host) as rpc:
        assert rpc('wizard.firstAIStatus', {})['status'] == 'Eligible'
    assert not config.exists()
    config.write_bytes(b'[[agents.list]]\nid = "main"\nname = "Main"\n')
    with desktop(server, root, host, first=False) as rpc:
        assert rpc('wizard.firstAIStatus', {}).get('error') == 'restricted'
    broken = b'[invalid config'
    config.write_bytes(broken)
    _, args, env = launch(server, root)
    result = subprocess.run(args, cwd=root, env=env, input=b'\n', stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, timeout=45)
    assert result.returncode and b'Failed to parse config' in result.stdout, result.stdout[-500:]
    assert config.read_bytes() == broken
    print('PASS first AI setup, cancellation, verified save, restart, deletion and existing configs')


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('server', type=Path)
    parser.add_argument('--host', type=Path)
    options = parser.parse_args()
    with tempfile.TemporaryDirectory(dir=Path.cwd()) as home, ThreadingHTTPServer(
            ('127.0.0.1', 1234), Model) as fixture:
        fixture.calls = 0
        fixture.tools = False
        threading.Thread(target=fixture.serve_forever, daemon=True).start()
        try:
            exercise(options.server.resolve(), Path(home), options.host and options.host.resolve(), fixture)
        finally:
            fixture.shutdown()
