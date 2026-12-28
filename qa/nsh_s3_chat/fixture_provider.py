"""Loopback-only Anthropic fixture for real tool and Markdown transcript QA."""

import hashlib
import itertools
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import threading
import time

FILE = 's3-transcript-fixture.txt'
WEB_FILE = 's3-web-transcript-fixture.txt'
APPROVAL_FILE = 's5-execution-approval-fixture.txt'
APPROVAL_CONTENT = 'Approved once by the fixture operator.\n'
ATTACHMENT_FILE = 's5-attachment-fixture.txt'
ATTACHMENT_CONTENT = 'NSH attachment fixture arrived as UTF-8: café\n'
ATTACHMENT_REPLY = 'S5 attachment turn received'
ATTACHMENT_IMAGE = 's5-attachment-image.png'
ATTACHMENT_IMAGE_BASE64 = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNQbN0NAAIsAWIjQg4GAAAAAElFTkSuQmCC'
WEB_BEFORE = 'S3 Web before tool'
WEB_AFTER = 'S3 Web after tool'
PROJECT_BOARD_PROMPT = 'Set up the project board fixture'
PROJECT_BOARD_GOAL = 'S5 project release objective'
PROJECT_BOARD_LOOP = 'S5 project release watch'
PROJECT_BOARD_REPLY = 'S5 project board ready'
REPLY = 'S3 scripted response'
RICH_REPLY = f'''{REPLY}

> [!NOTE]
> S3 transcript callout

https://example.com/s3-transcript

### 变更摘要

| 文件 | 操作 | 状态 |
| --- | --- | --- |
| `notes.md` | 写入 | 已完成 |
| `review.ts` | 编辑 | 已完成 |

```typescript
const ready = true;
```

检查完成。

```mermaid
flowchart LR
A[S3 Start] --> B[S3 Finish]
```
'''


def verify_archived_attachment(aleph, source):
    records = []
    for path in (aleph / 'data' / 'artifacts').rglob('*.json'):
        record = json.loads(path.read_text(encoding='utf-8'))
        if record.get('origin') == 'inbound' and record.get('filename') == source.name:
            records.append((path, record))
    if len(records) != 1:
        raise RuntimeError(f'expected one archived native attachment, found {len(records)}')
    path, record = records[0]
    content = source.read_bytes()
    if path.with_suffix('.bin').read_bytes() != content:
        raise RuntimeError('archived native attachment bytes differ')
    return {'name': source.name, 'size': len(content), 'session_key': record['session_key'],
            'sha256': hashlib.sha256(content).hexdigest()}


MOTION_PROMPT = 'Replay the chat motion fixture'
QUEUE_PROMPT = 'Hold the chat queue fixture'
MOTION_BURSTS = tuple(
    '\n\n'.join(f'Motion row {row:02d} — 中文与 👩🏽‍💻' for row in range(first, first + 8))
    for first in range(1, 49, 8)
)


def install(aleph, desktop_ready, desktop_release, web_release, log, *, alternate_model=None, tool_turn=None,
            settled_thoughts=False, cache_read_tokens=0, observe_messages=None, reply_for=None,
            trace=None, response_mode=None, motion=None, rich_chat=True):
    serial = itertools.count(1)

    class Handler(BaseHTTPRequestHandler):
        protocol_version = 'HTTP/1.1'

        def log_message(self, *_):
            pass

        def handle(self):
            try:
                super().handle()
            except (BrokenPipeError, ConnectionResetError):
                self.close_connection = True

        def do_POST(self):
            if self.path.split('?', 1)[0] != '/v1/messages':
                self.send_error(404)
                return
            body = json.loads(self.rfile.read(int(self.headers['content-length'])))
            request = next(serial)
            if trace is None:
                return self.respond(body, request)
            with trace.request(request):
                if self.respond(body, request) is False:
                    trace.record('cancelled')
                    return
                self.wfile.flush()
                trace.record('flushed')

        def respond(self, body, request):
            messages = body.get('messages', [])
            if observe_messages is not None:
                observe_messages(messages)
            tools = {tool['name'] for tool in body.get('tools', [])}
            history = json.dumps(messages)
            # Match only fixture prompts, not injected system context or tool results.
            fixture_turn = next((marker for message in reversed(messages)
                                 if message.get('role') == 'user'
                                 for marker in ('Stop probe', '你好', 'desktophello', 'Approve fixture write', 'Retry fixture write',
                                                'Read the fixture attachment', PROJECT_BOARD_PROMPT, MOTION_PROMPT, QUEUE_PROMPT)
                                 if marker in json.dumps(message.get('content'), ensure_ascii=False)), None)
            if not rich_chat and fixture_turn in ('你好', 'desktophello'):
                fixture_turn = None
            step = None
            release = None
            text = ATTACHMENT_REPLY if fixture_turn == 'Read the fixture attachment' else REPLY
            if fixture_turn == QUEUE_PROMPT:
                release = web_release
            elif fixture_turn == PROJECT_BOARD_PROMPT:
                if 'goal' in tools and '"qa_s5_project_goal"' not in history:
                    step = ('qa_s5_project_goal', 'goal', {'action': 'set', 'objective': PROJECT_BOARD_GOAL})
                elif 'loop' in tools and '"qa_s5_project_loop"' not in history:
                    step = ('qa_s5_project_loop', 'loop', {'action': 'start', 'prompt': PROJECT_BOARD_LOOP})
                else:
                    text = PROJECT_BOARD_REPLY
            elif fixture_turn in ('Approve fixture write', 'Retry fixture write') and 'file_write' in tools:
                call_id = 'qa_s5_approval' if fixture_turn == 'Approve fixture write' else 'qa_s5_retry'
                if json.dumps(call_id) not in history:
                    step = (call_id, 'file_write', {'file_path': APPROVAL_FILE, 'content': APPROVAL_CONTENT})
            elif fixture_turn == '你好' and 'file_write' in tools:
                if '"qa_s3_web_write"' not in history:
                    text = WEB_BEFORE
                    step = ('qa_s3_web_write', 'file_write', {'file_path': WEB_FILE, 'content': 's3 web line\n'})
                else:
                    text = WEB_AFTER
                    release = web_release
            elif fixture_turn == 'desktophello' and '"qa_s3_edit"' not in history and {'file_write', 'file_edit'} <= tools:
                if '"qa_s3_write"' not in history:
                    text = 'S3 before writing'
                    step = ('qa_s3_write', 'file_write', {'file_path': FILE, 'content': 's3 original line\n'})
                else:
                    text = 'S3 before editing'
                    step = ('qa_s3_edit', 'file_edit', {
                        'file_path': FILE, 'old_string': 's3 original line', 'new_string': 's3 edited line',
                    })
            elif fixture_turn == 'desktophello' and '"qa_s3_edit"' in history:
                text = RICH_REPLY
                release = desktop_release
            thinking = settled_thoughts and 'Read the settled fixture thought' in history
            if settled_thoughts and 'Translate the user' in json.dumps(body.get('system', '')):
                text = '已验证的夹具译文'
                thinking = False
            mode = None
            if reply_for is not None:
                text = reply_for(body)
                if text is None:  # The client cancelled or timed out while the reply was held.
                    self.wrote = False
                    self.close_connection = True
                    return False
                mode = response_mode(body) if response_mode else None
                if mode in ('rate_limit', 'brief_rate_limit'):
                    payload = json.dumps({'type': 'error', 'error': {'type': 'rate_limit_error',
                        'message': 'Rate limit exceeded for this model'}}).encode()
                    self.send_response(429)
                    if mode == 'brief_rate_limit':
                        self.send_header('Retry-After', '2')
                    self.send_header('Content-Type', 'application/json')
                    self.send_header('Content-Length', str(len(payload)))
                    self.end_headers()
                    self.wfile.write(payload)
                    return
                if mode == 'overflow':
                    payload = json.dumps({'type': 'error', 'error': {'type': 'invalid_request_error',
                        'message': 'prompt is too long: 20001 tokens > 20000 maximum'}}).encode()
                    self.send_response(400)
                    self.send_header('Content-Type', 'application/json')
                    self.send_header('Content-Length', str(len(payload)))
                    self.end_headers()
                    self.wfile.write(payload)
                    return
                if not body.get('stream'):
                    payload = json.dumps({
                        'id': f'msg_{request}', 'type': 'message', 'role': 'assistant',
                        'model': body['model'], 'content': [{'type': 'text', 'text': text}],
                        'stop_reason': 'end_turn', 'usage': {'input_tokens': 100, 'output_tokens': 12},
                    }).encode()
                    self.send_response(200)
                    self.send_header('Content-Type', 'application/json')
                    self.send_header('Content-Length', str(len(payload)))
                    self.end_headers()
                    self.wfile.write(payload)
                    return
            if tool_turn is not None:
                step = tool_turn(messages, tools) or step
            scripted = motion is not None and fixture_turn == MOTION_PROMPT and body.get('stream')
            # Routing and title generation include the prompt but have no agent tools.
            if scripted and not tools:
                text, steps, thinking = 'Motion replay', [], False
            elif scripted:
                text, steps, thinking = motion.response(messages, tools)
            else:
                steps = [step] if step else []
            if trace is None:
                with log.open('a', encoding='utf-8') as stream:
                    print(f'request {request}: turn={fixture_turn!r}, tool={steps[0][1] if steps else None}, '
                          f'wait={release.name if release else None}', file=stream)
                    if fixture_turn == 'Read the fixture attachment':
                        image_source = {'type': 'base64', 'media_type': 'image/png', 'data': ATTACHMENT_IMAGE_BASE64}
                        received_image = any(isinstance(block, dict) and block.get('type') == 'image' and
                                             block.get('source') == image_source
                                             for message in messages if message.get('role') == 'user'
                                             for block in message.get('content', []) if isinstance(message.get('content'), list))
                        print(f'attachment_image_received={received_image}', file=stream)
                    if alternate_model is not None:
                        print(f'model={body.get("model")}', file=stream)
            self.send_response(200)
            self.send_header('Content-Type', 'text/event-stream')
            self.send_header('Transfer-Encoding', 'chunked')
            if mode == 'close_after_stream':
                self.send_header('Connection', 'close')
            self.end_headers()

            def event(kind, **fields):
                if mode == 'no_usage':
                    fields.get('message', {}).pop('usage', None)
                    fields.pop('usage', None)
                payload = json.dumps({'type': kind, **fields})
                data = f'event: {kind}\ndata: {payload}\n\n'.encode()
                # Send the chunk terminator with the final SSE event before the client disconnects.
                trailer = b'0\r\n\r\n' if kind == 'message_stop' else b''
                self.wfile.write(f'{len(data):X}\r\n'.encode() + data + b'\r\n' + trailer)
                self.wfile.flush()

            event('message_start', message={
                'id': f'msg_s3_{request}', 'type': 'message', 'role': 'assistant',
                'model': body.get('model', 'qa-s3-model'), 'content': [],
                'stop_reason': None, 'stop_sequence': None, 'usage': {
                    'input_tokens': 100, 'output_tokens': 1,
                    **({'cache_read_input_tokens': cache_read_tokens} if cache_read_tokens else {}),
                },
            })
            index = 0
            if thinking:
                event('content_block_start', index=index, content_block={'type': 'thinking', 'thinking': ''})
                event('content_block_delta', index=index, delta={'type': 'thinking_delta', 'thinking': 'Settled reasoning fixture.'})
                event('content_block_delta', index=index, delta={'type': 'signature_delta', 'signature': 'QA-fixture-signature'})
                event('content_block_stop', index=index)
                index += 1
            if mode != 'tool_drop':
                event('content_block_start', index=index, content_block={'type': 'text', 'text': ''})
                if fixture_turn == MOTION_PROMPT and motion is None:
                    for burst in MOTION_BURSTS:
                        time.sleep(0.2)
                        event('content_block_delta', index=index, delta={
                            'type': 'text_delta', 'text': ('\n\n' if burst != MOTION_BURSTS[0] else '') + burst,
                        })
                else:
                    for delta in (text,) if isinstance(text, str) else text:
                        event('content_block_delta', index=index, delta={'type': 'text_delta', 'text': delta})
                event('content_block_stop', index=index)
                if mode == 'text_drop':
                    self.close_connection = True
                    return
            for call_id, name, arguments in steps:
                if mode != 'tool_drop':
                    index += 1
                time.sleep(0.3)
                event('content_block_start', index=index, content_block={
                    'type': 'tool_use', 'id': call_id, 'name': name, 'input': {},
                })
                event('content_block_delta', index=index, delta={
                    'type': 'input_json_delta', 'partial_json': json.dumps(arguments),
                })
                if mode == 'tool_drop':
                    self.close_connection = True
                    return
                event('content_block_stop', index=index)
            if release:
                if release == desktop_release:
                    desktop_ready.touch()
                # Keep the provider response open until the host captures the live rows.
                deadline = time.monotonic() + 25
                while not release.exists() and time.monotonic() < deadline:
                    time.sleep(0.05)
            event('message_delta', delta={
                'stop_reason': 'tool_use' if steps else 'end_turn', 'stop_sequence': None,
            }, usage={'output_tokens': 12})
            event('message_stop')

    server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    config = aleph / 'config.toml'
    original = config.read_text(encoding='utf-8')
    models = ['qa-s3-model'] + ([alternate_model] if alternate_model else [])
    catalog_config = '\nverified = true' if alternate_model else ''
    config.write_text(original.replace('name = "Main Agent"', '''name = "Main Agent"
provider = "qa-s3"
model = "qa-s3-model"''', 1) + f'''
[agents.defaults]
workspace_root = {json.dumps(str(aleph.parent / 'workspaces'))}
agents_root = {json.dumps(str(aleph.parent / 'agents'))}

[providers.qa-s3]
enabled = true
protocol = "anthropic"
base_url = "http://127.0.0.1:{server.server_port}"
api_key = "qa-dummy-not-a-real-key"
models = {json.dumps(models)}{catalog_config}
''', encoding='utf-8')
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return server
