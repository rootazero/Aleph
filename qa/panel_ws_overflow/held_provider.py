"""Isolated Anthropic fixture with separate in-flight and terminal releases."""
import argparse
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from nsh_panel_provider import Handler, response

class HeldHandler(Handler):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['content-length'])))
        tools = len(body.get('tools') or [])
        tag = (self.server.out / 'primary-tag').read_text() if tools else 'OTHER'
        if tag not in ('SEED', 'RUNNING', 'FINISHED', 'OTHER'):
            raise ValueError('unknown fixture scenario')
        answer = response(body) | {'stop_reason': 'end_turn'}
        chunks = [f'TASK4_{tag}_PREFIX ', f'TASK4_{tag}_SUFFIX']
        if tag == 'RUNNING':
            chunks.insert(1, 'TASK4_RUNNING_DURING_HISTORY ')
        answer['content'] = [{'type': 'text', 'text': ''.join(chunks)}]
        with self.server.record.open('a') as file:
            file.write(json.dumps({'tag': tag, 'stream': body.get('stream'), 'model': body.get('model'), 'tools': tools}) + '\n')
        if not body.get('stream'):
            payload = json.dumps(answer).encode()
            self.send_response(200)
            self.send_header('Content-Type', 'application/json')
            self.send_header('Content-Length', str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
            return
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Transfer-Encoding', 'chunked')
        self.end_headers()

        def event(kind, **fields):
            payload = json.dumps({'type': kind, **fields})
            data = f'event: {kind}\ndata: {payload}\n\n'.encode()
            self.wfile.write(f'{len(data):x}\r\n'.encode() + data + b'\r\n')
            self.wfile.flush()

        event('message_start', message=answer | {'content': [], 'stop_reason': None})
        event('content_block_start', index=0, content_block={'type': 'text', 'text': ''})
        event('content_block_delta', index=0, delta={'type': 'text_delta', 'text': chunks[0]})

        def wait_for_release(name):
            (self.server.out / f'{name}.ready').touch()
            deadline = time.monotonic() + 35
            while not (self.server.out / f'{name}.release').exists():
                if time.monotonic() >= deadline:
                    raise TimeoutError(f'QA did not release {name}')
                time.sleep(.015)

        if tag == 'RUNNING':
            wait_for_release('RUNNING.during-history')
            event('content_block_delta', index=0, delta={'type': 'text_delta', 'text': chunks[1]})
        if tag in ('RUNNING', 'FINISHED'):
            wait_for_release(tag)
        event('content_block_delta', index=0, delta={'type': 'text_delta', 'text': chunks[-1]})
        event('content_block_stop', index=0)
        event('message_delta', delta={'stop_reason': 'end_turn', 'stop_sequence': None}, usage={'output_tokens': 8})
        event('message_stop')
        self.wfile.write(b'0\r\n\r\n')
        self.wfile.flush()

parser = argparse.ArgumentParser()
parser.add_argument('--port', type=int, required=True)
parser.add_argument('--out', type=Path, required=True)
args = parser.parse_args()
server = ThreadingHTTPServer(('127.0.0.1', args.port), HeldHandler)
server.out = args.out
server.record = args.out / 'model-requests.jsonl'
server.serve_forever()
