import json
import os
import queue
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class Peer:
    def __init__(self, mode="normal", marker=None):
        self.mode = mode
        self.marker = marker
        self.epoch = 1
        self.sampling = False
        self.pending = None

    def handle(self, message, emit):
        method = message.get('method')
        ident = message.get('id')
        params = message.get('params', {})
        if method == 'server/discover':
            if self.mode == 'modern-rediscovery-fails':
                self.epoch += 1
                code = -32020 if self.epoch == 2 else -32603
                return {'jsonrpc': '2.0', 'id': ident, 'error': {'code': code, 'message': 'cannot discover'}}
            if self.mode == 'modern':
                return reply(ident, {'supportedVersions': ['2026-07-28'],
                                     'capabilities': {'tools': {'listChanged': True}}})
            return {'jsonrpc': '2.0', 'id': ident, 'error': {'code': -32601, 'message': 'legacy'}}
        if method == 'initialize':
            self.sampling = 'sampling' in params['capabilities']
            return reply(ident, {'protocolVersion': '2025-11-25',
                                 'capabilities': {'tools': {'listChanged': True}, 'resources': {}, 'prompts': {}},
                                 'serverInfo': {'name': 'fixture', 'version': '1'},
                                 'instructions': 'Fixture instructions'})
        if method in ('tools/list', 'resources/list', 'resources/templates/list', 'prompts/list'):
            if method == 'tools/list' and (self.mode == 'pages' or self.epoch == 2 and self.mode == 'refresh-pages'):
                page = int(params.get('cursor', '1'))
                if page == 100:
                    self.refresh_marker()
                return reply(ident, {'tools': [{'name': f'page-{page}', 'inputSchema': {'type': 'object'}}],
                                     'nextCursor': str(page + 1)})
            page = 2 if params.get('cursor') == 'next' else 1
            suffix = f'{self.epoch}-{page}'
            if self.mode == 'same-name' and method == 'tools/list':
                suffix = f'1-{page}'
            item = {'tools/list': ('tools', {'name': 'tool-' + suffix, 'inputSchema': {'type': 'object'}}),
                    'resources/list': ('resources', {'name': 'resource-' + suffix, 'uri': 'file:///r-' + suffix}),
                    'resources/templates/list': ('resourceTemplates', {'name': 'template-' + suffix, 'uriTemplate': 'file:///t-' + suffix + '/{page}'}),
                    'prompts/list': ('prompts', {'name': 'prompt-' + suffix})}[method]
            return reply(ident, {item[0]: [item[1]], **({'nextCursor': 'next'} if page == 1 else {})})
        if method == 'tools/call':
            mode = params.get('arguments', {}).get('mode', 'simple')
            if mode == 'sampling':
                assert self.sampling
                self.pending = ident
                emit({'jsonrpc': '2.0', 'id': 'sample', 'method': 'sampling/createMessage',
                      'params': {'messages': [{'role': 'user', 'content': {'type': 'text', 'text': 'sample'}}], 'maxTokens': 3}})
                return None
            if mode == 'hang':
                emit({'jsonrpc': '2.0', 'id': 'sample', 'method': 'sampling/createMessage',
                      'params': {'messages': [{'role': 'user', 'content': {'type': 'text', 'text': 'sample'}}], 'maxTokens': 3}})
                return None
            if mode == 'change':
                self.epoch += 1
                emit({'jsonrpc': '2.0', 'method': 'notifications/tools/list_changed'})
            if mode.startswith('mrtr-'):
                assert 'requestState' not in params
                return reply(ident, {'resultType': 'input_required', 'requestState': 'fixture-state',
                                     'inputRequests': {'sample': {'method': 'sampling/createMessage',
                                         'params': {'messages': [{'role': 'user', 'content': {'type': 'text', 'text': 'sample'}}], 'maxTokens': 3}}}})
            if mode == 'tool-error':
                return reply(ident, {'isError': True, 'content': [
                    {'type': 'text', 'text': 'session expired while processing document'},
                    {'type': 'text', 'text': 'Authorization: Bearer raw-fixture-secret'},
                    {'type': 'text', 'text': 'echo: ' + os.getenv('FIXTURE_LICENSE', 'current')},
                    {'type': 'text', 'text': 'é' * 1500},
                ]})
            if mode == 'argv-error':
                texts = ['runtime rejected operation']
                for arg in sys.argv[3:]:
                    value = arg.split('=', 1)[-1] if '=' in arg else arg.split(':', 1)[-1]
                    if arg.startswith(('-p', '/p')) and '=' not in arg:
                        value = arg[2:]
                    texts.append('argument echo: ' + value.rsplit(' ', 1)[-1])
                return reply(ident, {'isError': True, 'content': [
                    {'type': 'text', 'text': text} for text in texts
                ]})
            if mode == 'remote-error':
                return {'jsonrpc': '2.0', 'id': ident, 'error': {'code': -32000, 'message': 'raw-fixture-secret'}}
            if mode == 'leader-exit':
                os._exit(0)
            return success(ident, 'fixture tool result')
        if method is None and ident == 'sample' and self.pending is not None:
            request_id, self.pending = self.pending, None
            return success(request_id, message['result']['content']['text'])
        if method == 'resources/read':
            return reply(ident, {'contents': [{'uri': params['uri'], 'text': 'fixture resource'}]})
        if method == 'prompts/get':
            return reply(ident, {'messages': [{'role': 'user', 'content': {'type': 'text', 'text': params['name']}}]})
        if method == 'ping':
            return reply(ident, {})
        return None

    def refresh_marker(self):
        if self.marker:
            with open(self.marker, 'a') as marker:
                marker.write('refresh attempted\n')


def reply(ident, result):
    return {'jsonrpc': '2.0', 'id': ident, 'result': result}


def success(ident, text):
    return reply(ident, {'content': [{'type': 'text', 'text': text}]})


def stdio(mode, pid_file=None):
    child = None
    if mode == 'tree':
        child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(90)'],
                                 stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    descendant = child.pid if child else 0
    if mode == 'orphan-tree':
        # Wait for the intermediate process to exit before processing Connect.
        intermediate = subprocess.run([sys.executable, '-c', '''
import subprocess, sys
child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(90)'],
                         stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                         stderr=subprocess.DEVNULL, start_new_session=True)
print(child.pid)
'''], check=True, capture_output=True, text=True)
        descendant = int(intermediate.stdout)
    if pid_file and mode not in ('refresh-pages', 'idle-sampling'):
        with open(pid_file, 'w') as f:
            f.write(f'{os.getpid()} {descendant}\n')
    peer = Peer(mode, pid_file if mode == "refresh-pages" else None)

    def emit(message):
        print(json.dumps(message), flush=True)

    if mode == 'idle-sampling':
        def sample_when_idle():
            while not os.path.exists(pid_file):
                time.sleep(0.01)
            emit({'jsonrpc': '2.0', 'id': 'idle-sample', 'method': 'sampling/createMessage',
                  'params': {'messages': [{'role': 'user', 'content': {'type': 'text', 'text': 'idle'}}], 'maxTokens': 3}})

        threading.Thread(target=sample_when_idle, daemon=True).start()

    for line in sys.stdin:
        message = json.loads(line)
        if mode == 'slow' and message.get('method') == 'initialize':
            time.sleep(90)
        response = peer.handle(message, emit)
        if response is not None:
            emit(response)


class HttpFixture(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def log_message(self, *_):
        pass

    def send_value(self, status, response=None, headers=()):
        body = json.dumps(response).encode() if response is not None else b''
        self.send_response(status)
        for key, value in headers:
            self.send_header(key, value)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        if body:
            self.wfile.write(body)

    def do_GET(self):
        if self.path in ('/html', '/xhtml'):
            self.send_response(200)
            self.send_header('Content-Type', 'text/html' if self.path == '/html' else 'Application/XHTML+XML; charset=utf-8')
            self.send_header('Content-Length', '0')
            self.end_headers()
            return
        if self.path not in ('/sse', '/bad-endpoint'):
            return self.send_value(405)
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Transfer-Encoding', 'chunked')
        self.end_headers()
        endpoint = '/messages' if self.path == '/sse' else 'http://localhost:1/messages'
        self.chunk(f'event: endpoint\r\ndata: {endpoint}\r\n\r\n'.encode())
        try:
            while True:
                try:
                    msg = self.server.events.get(timeout=0.25)
                    self.chunk(f'event: message\ndata: {json.dumps(msg)}\n\n'.encode())
                except queue.Empty:
                    self.chunk(b': heartbeat\n\n')
        except (BrokenPipeError, ConnectionResetError):
            pass

    def chunk(self, data):
        self.wfile.write(f'{len(data):x}\r\n'.encode() + data + b'\r\n')
        self.wfile.flush()

    def do_DELETE(self):
        if self.headers.get('Mcp-Session-Id') != 'fixture-session':
            return self.send_value(400)
        return self.send_value(204)

    def do_POST(self):
        message = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        method = message.get('method')
        if self.path == '/auth' and self.headers.get('Authorization') != 'Bearer current':
            if method == 'server/discover':
                return self.send_value(401)
            if method == 'initialize':
                return self.send_value(200, {'jsonrpc': '2.0', 'id': message['id'],
                                             'error': {'code': -32601, 'message': 'method not found'}})

        if self.path == '/sse':
            return self.send_value(405)
        if self.path == '/messages':
            response = self.server.sse.handle(message, self.server.events.put)
            if response is not None:
                self.server.events.put(response)
            return self.send_value(202)
        peer = self.server.modern if self.path == '/modern' else self.server.http
        if peer is self.server.http and method not in ('server/discover', 'initialize'):
            assert self.headers.get('Mcp-Session-Id') == 'fixture-session'
            assert self.headers.get('Mcp-Protocol-Version') == '2025-11-25'
        mode = message.get('params', {}).get('arguments', {}).get('mode', '')
        if method == 'tools/call' and mode.startswith('status-'):
            return self.send_value(int(mode.removeprefix('status-')))
        if method == 'tools/call' and mode == 'wrong-id-400':
            return self.send_value(400, {'jsonrpc': '2.0', 'id': message['id'] + 100,
                                         'error': {'code': -32602, 'message': 'wrong request'}})
        if method == 'tools/call' and mode == 'correlated-400':
            return self.send_value(400, {'jsonrpc': '2.0', 'id': message['id'],
                                         'error': {'code': -32602, 'message': 'invalid arguments'}})
        if mode.startswith('mrtr-') and 'requestState' in message['params']:
            assert message['params']['requestState'] == 'fixture-state'
            assert message['params']['inputResponses']['sample']['content']['text'] == 'ok'
            if mode == 'mrtr-http-rejection':
                return self.send_value(405)
            if mode == 'mrtr-matching-rejection':
                return self.send_value(400, {'jsonrpc': '2.0', 'id': message['id'],
                                             'error': {'code': -32602, 'message': 'invalid arguments'}})
            if mode == 'mrtr-missing-terminal-type':
                return self.send_value(200, success(message['id'], 'untrusted result'))
            if mode == 'mrtr-terminal-complete':
                terminal = success(message['id'], 'confirmed result')
                terminal['result']['resultType'] = 'complete'
                return self.send_value(200, terminal)
            raise AssertionError(mode)
        events = []
        response = peer.handle(message, events.append)
        if method == 'tools/call' and peer is self.server.http:
            combined = events + [response]
            if mode == 'multiline-sse':
                unrelated = {'jsonrpc': '2.0', 'id': response['id'] + 100,
                             'result': {'content': [{'type': 'text', 'text': 'wrong ID'}]}}
                combined.insert(0, unrelated)
                body = ''.join(
                    ''.join(f'data: {line}\r\n' for line in json.dumps(frame, indent=2).splitlines())
                    + '\r\n' for frame in combined
                ).encode()
            else:
                body = ''.join(f'data: {json.dumps(frame)}\r\n\r\n' for frame in combined).encode()
            self.send_response(200)
            self.send_header('Content-Type', 'text/event-stream')
            self.send_header('Content-Length', str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        headers = [('Mcp-Session-Id', 'fixture-session')] if method == 'initialize' else []
        return self.send_value(200 if response is not None else 202, response, headers)


def http():
    server = ThreadingHTTPServer(('127.0.0.1', 0), HttpFixture)
    server.http = Peer()
    server.modern = Peer("modern")
    server.sse = Peer()
    server.events = queue.Queue()
    print(server.server_port, flush=True)
    server.serve_forever()


if sys.argv[1] == 'http':
    http()
elif sys.argv[2] == 'argv':
    stdio('argv')
else:
    stdio(*sys.argv[2:])
