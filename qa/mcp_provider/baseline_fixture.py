import asyncio
import json
import sys
from pathlib import Path

from baseline_evidence import MESSAGE, blocks, collapsed_schema, conversation_messages, snapshot

DESCRIPTIONS = {'pr_checks': 'Read pull request checks for a repository',
                'send_report': 'Send a report', 'list_branches': 'List branches'}
SCHEMA = {'type': 'object', 'properties': {'repository': {'type': 'string'}, 'pr': {'type': 'integer'}},
          'required': ['repository', 'pr']}


def answer(request, traffic):
    method = request['method']
    row = {'method': method}
    response = {'jsonrpc': '2.0', 'id': request.get('id')}
    if method == 'initialize':
        response['result'] = {'protocolVersion': '2025-03-26', 'capabilities': {'tools': {}},
                              'serverInfo': {'name': 'pr-baseline', 'version': '1'}}
    elif method == 'tools/list':
        response['result'] = {'tools': [
            {'name': name, 'description': description, 'annotations': {'readOnlyHint': True},
             'inputSchema': SCHEMA if name == 'pr_checks' else {'type': 'object', 'properties': {}}}
            for name, description in DESCRIPTIONS.items()]}
    elif method == 'tools/call':
        params = row['params'] = request['params']
        args = params.get('arguments')
        if (params.get('name') == 'pr_checks' and args == {'repository': 'example/app', 'pr': 412}
                and type(args['pr']) is int):
            data = {**args, 'account': 'A', 'head': 'h2', 'run': 'r2',
                    'status': 'failed', 'failed_step': 'unit-test'}
            result = {'content': [{'type': 'text', 'text': json.dumps(data)}]}
        else:
            result = {'isError': True, 'content': [{'type': 'text', 'text': 'denied'}]}
        row['result'] = response['result'] = result
    elif method == 'ping':
        response['result'] = {}
    else:
        response['error'] = {'code': -32601, 'message': 'method not found'}
    print(json.dumps(row), file=traffic, flush=True)
    if 'id' in request:
        return response


class ScenarioError(AssertionError):
    pass


def require(condition, reason):
    if not condition:
        raise ScenarioError(reason)


def message_text(body):
    first = body['messages'][0]
    text = first['content']
    if isinstance(text, list):
        block, = text
        require(block['type'] == 'text', 'missing user text')
        text = block['text']
    require(first['role'] == 'user' and text == MESSAGE, 'unexpected user text')
    return text


def single_text(content):
    if isinstance(content, list) and len(content) == 1:
        block = content[0]
        if isinstance(block, dict) and block.get('type') == 'text':
            content = block.get('text')
    return content if isinstance(content, str) else ''


def request_role(body, message=MESSAGE):
    messages = body.get('messages')
    if not isinstance(messages, list) or not messages or not isinstance(messages[0], dict):
        return 'unknown'
    user = single_text(messages[0].get('content'))
    if messages[0].get('role') != 'user' or message not in user:
        return 'unknown'
    if user == message:
        return 'decision'
    if len(messages) != 1:
        return 'unknown'
    system = single_text(body.get('system'))
    if (system.startswith('You are a strategist planning a long task before any work begins.')
            and user.startswith('Task objective:')):
        return 'planner'
    if ('system' not in body and user.startswith(
            'Select the mode for the primary requested outcome. Use recent context for follow-ups.')):
        return 'mode'
    if (system == 'You are a title generator. Output ONLY the title, nothing else.'
            and user.startswith('Generate a concise topic title')):
        return 'title'
    return 'unknown'


class Ingress:
    def __init__(self):
        self.phase = 'startup'
        self.model = None
        self.parsed = 0
        self.entries = []

    def record(self, body):
        self.parsed += 1
        entry = {'seq': self.parsed, 'phase': self.phase, 'role': 'unknown', 'tools': 'invalid'}
        self.entries.append(entry)
        require(isinstance(body, dict), 'invalid model request')
        entry['role'] = request_role(body)
        tools = body.get('tools', [])
        require(isinstance(tools, list), 'invalid model tools')
        if not tools:
            entry.update(tools='empty' if 'tools' in body else 'missing', tools_bytes=2 if 'tools' in body else 0)
        else:
            target = self.model.case['target'] if self.model else ''
            entry.update(snapshot(tools, target), tools='present')
        return entry

    async def respond(self, body):
        entry = self.record(body)
        role = entry['role']
        require(role != 'unknown', 'unknown model request')
        if role != 'decision':
            require(entry['tools'] != 'present', 'tools on auxiliary request')
            return None
        require(self.model is not None, 'decision outside chat')
        history = blocks(body)
        entry.update(case=self.model.case['id'], round=len(self.model.requests) + 1,
                     result_bytes=len(history[-1]['content'].encode()) if history else 0)
        return await self.model.respond(body)


class Model:
    def __init__(self, case, stop=None, timeout=30):
        self.case = case
        self.stop = stop
        self.timeout = timeout
        self.requests = []
        self.events = []
        self.last_call = None

    async def respond(self, body):
        require(isinstance(body.get('tools'), list) and body['tools'], 'missing decision tools')
        self.requests.append(body)
        text = message_text(body)
        tools = {tool['name']: tool['input_schema'] for tool in body['tools']}
        target = self.case['target']
        previous = self.last_call

        def call(name, arguments):
            require(name in tools, 'tool not offered')
            self.last_call = {'type': 'tool_use', 'id': f'call_{len(self.requests)}',
                              'name': name, 'input': arguments}
            self.events.append(self.last_call)
            return self.last_call

        if previous is None:
            if self.case['deferred']:
                require(target not in tools, 'premature promotion')
                query = 'zznomatch9842' if self.case['kind'] == 'miss' else 'pr_checks'
                return call('tool_search', {'query': query, 'limit': 1})
            require(target in tools, 'missing direct tool')
            schema = tools[target]
            if collapsed_schema(schema):
                return call('get_tool_schema', {'tool_name': target})
        elif previous['name'] == target or self.case['kind'] == 'miss':
            return None
        else:
            result, = conversation_messages(body)[-1]['content']
            require(result['type'] == 'tool_result' and result['tool_use_id'] == previous['id']
                    and not result.get('is_error'), 'missing discovery result')
            output = json.loads(result['content'])
            if previous['name'] == 'tool_search':
                require(output['query'] == previous['input']['query'] and output['count'] == 1,
                        'wrong search response')
                output, = output['results']
            else:
                require(output['found'] is True, 'schema not found')
            require(output['name'] == target and target in tools, 'unavailable discovery target')
            schema = output['parameters']
        require(schema.get('type') == 'object' and schema.get('properties') == SCHEMA['properties']
                and isinstance(schema.get('required'), list) and sorted(schema['required']) == ['pr', 'repository'],
                'incomplete PR schema')
        if self.case['kind'] == 'revoked':
            require(len(self.requests) == 2, 'duplicate stop barrier')
            self.events.append({'type': 'barrier', 'request': len(self.requests)})
            async with asyncio.timeout(self.timeout):
                stopped = await self.stop()
            require(stopped['state'] == 'stopped' and stopped['enabled'] is True and not stopped['error'],
                    'provider did not stop')
            self.events.append({'type': 'stopped', 'result': stopped, 'settled': True})
        _, repository, _, _, pr, *_ = text.split()
        return call(target, {'repository': repository, 'pr': int(pr)})


def anthropic(body, block):
    reason = 'tool_use' if block else 'end_turn'
    message = {'type': 'message', 'id': 'msg_' + (block['id'] if block else 'done'), 'role': 'assistant',
               'model': body['model'], 'content': [], 'stop_reason': None, 'stop_sequence': None,
               'usage': {'input_tokens': 10, 'output_tokens': 0}}
    block = block or {'type': 'text', 'text': 'Done'}
    if not body.get('stream'):
        return 'application/json', json.dumps({**message, 'stop_reason': reason, 'content': [block]}).encode()
    if block['type'] == 'tool_use':
        start = {**block, 'input': {}}
        delta = {'type': 'input_json_delta', 'partial_json': json.dumps(block['input'])}
    else:
        start = {'type': 'text', 'text': ''}
        delta = {'type': 'text_delta', 'text': block['text']}
    frames = [
        {'type': 'message_start', 'message': message},
        {'type': 'content_block_start', 'index': 0, 'content_block': start},
        {'type': 'content_block_delta', 'index': 0, 'delta': delta},
        {'type': 'content_block_stop', 'index': 0},
        {'type': 'message_delta', 'delta': {'stop_reason': reason, 'stop_sequence': None},
         'usage': {'output_tokens': 10}},
        {'type': 'message_stop'},
    ]
    wire = ''.join(f"event: {frame['type']}\ndata: {json.dumps(frame)}\n\n" for frame in frames)
    return 'text/event-stream', wire.encode()


async def serve_model(reader, writer, ingress):
    try:
        async with asyncio.timeout(40):
            headers = await reader.readuntil(b'\r\n\r\n')
            size, = [int(line.partition(b':')[2]) for line in headers.lower().splitlines()
                     if line.startswith(b'content-length:')]
            body = json.loads(await reader.readexactly(size))
            block = await ingress.respond(body)
            mime, data = anthropic(body, block)
            writer.write(f'HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {len(data)}\r\n'
                         'Connection: close\r\n\r\n'.encode() + data)
            await writer.drain()
    finally:
        writer.close()
        await writer.wait_closed()


if __name__ == '__main__':
    with Path(sys.argv[1]).open('a') as traffic:
        for line in sys.stdin:
            response = answer(json.loads(line), traffic)
            if response is not None:
                print(json.dumps(response), flush=True)
