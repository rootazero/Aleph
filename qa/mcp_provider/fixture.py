"""Extend the plugin MCP mock with Resources, Prompts and bounded fault control."""

import argparse
import json
import os
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'plugins'))
import mcp_mock_server as mock

LABEL = 'qa-mcp-provider'
RESOURCE_URI = 'qa://mcp-provider/resource'
RESOURCE_TEXT = 'qa-provider-resource-content'
PROMPT_NAME = 'provider_prompt'
PROMPT_PREFIX = 'qa-provider-prompt-content:'
SAMPLING_MARKER = 'qa-provider-sampling-roundtrip'
MEMORY_HOOK = 'memory.on_retrieve'
CATALOG_MARKER = 'qa-provider-catalog-change'
CATALOG_TOOL = 'qa_catalog_new'
CATALOG_RESOURCE = RESOURCE_URI + '/new'
CATALOG_PROMPT = PROMPT_NAME + '_new'


def answer(request, *, memory=False, changed=False):
    method = request.get('method')
    params = request.get('params', {})
    if 'id' not in request:
        return None
    response = {'jsonrpc': '2.0', 'id': request['id']}
    if method == 'resources/list':
        resources = [{'uri': RESOURCE_URI, 'name': 'QA provider resource'}]
        if changed:
            resources.append({'uri': CATALOG_RESOURCE, 'name': 'QA changed resource'})
        response['result'] = {'resources': resources}
    elif method == 'resources/templates/list':
        response['result'] = {'resourceTemplates': []}
    elif method == 'resources/read' and params.get('uri') == RESOURCE_URI:
        response['result'] = {'contents': [{'uri': RESOURCE_URI, 'text': RESOURCE_TEXT}]}
    elif method == 'prompts/list':
        arguments = [{'name': 'message', 'required': True}]
        prompts = [{'name': PROMPT_NAME, 'arguments': arguments}]
        if changed:
            prompts.append({'name': CATALOG_PROMPT, 'arguments': arguments})
        response['result'] = {'prompts': prompts}
    elif method == 'prompts/get' and params.get('name') == PROMPT_NAME:
        message = params.get('arguments', {}).get('message', '')
        response['result'] = {'messages': [{'role': 'user', 'content': {
            'type': 'text', 'text': PROMPT_PREFIX + message,
        }}]}
    elif memory and method == 'tools/call' and params.get('name') == MEMORY_HOOK:
        response['result'] = {'content': [{'type': 'text', 'text': '{"additions":[]}'}]}
    else:
        response = mock.answer(request, LABEL)
        if method == 'initialize':
            response['result']['capabilities'].update(resources={}, prompts={})
        elif method == 'tools/list':
            response['result']['tools'][0]['annotations'] = {'readOnlyHint': True}
            if changed:
                response['result']['tools'].append({
                    'name': CATALOG_TOOL, 'inputSchema': {'type': 'object'},
                    'annotations': {'readOnlyHint': True},
                })
            if memory:
                response['result']['tools'].append({
                    'name': MEMORY_HOOK, 'inputSchema': {'type': 'object'},
                })
    return response


def sampling_request(call_id):
    return {'jsonrpc': '2.0', 'id': f'sampling:{call_id}', 'method': 'sampling/createMessage',
            'params': {'messages': [{'role': 'user', 'content': {'type': 'text', 'text': SAMPLING_MARKER}}],
                       'maxTokens': 16000}}


def sampling_result(call_id, reply):
    content = (reply.get('result') or {}).get('content') or {}
    return {'jsonrpc': '2.0', 'id': call_id, 'result': {
        'isError': content.get('type') != 'text' or not content.get('text'),
        'content': [content] if content.get('text') else [{'type': 'text', 'text': 'Sampling failed'}],
    }}


def stdio(traffic, hold, *, memory=False):
    # Atomic append keeps the dispatch receipt readable across abrupt provider exit.
    pending_sampling = {}
    changed = False
    with traffic.open('ab', buffering=0) as stream:
        for line in sys.stdin:
            request = json.loads(line)
            method = request.get('method')
            params = request.get('params') or {}
            arguments = params.get('arguments') or {}
            marker = arguments.get('query') if params.get('name') == MEMORY_HOOK else arguments.get('marker')
            if method is None:
                call_id = pending_sampling.pop(request.get('id'), None)
                if call_id is not None:
                    print(json.dumps(sampling_result(call_id, request)), flush=True)
                continue
            record = {'pid': os.getpid(), 'method': method, 'marker': marker}
            stream.write((json.dumps(record) + '\n').encode())
            if method == 'tools/call' and marker == SAMPLING_MARKER:
                callback = sampling_request(request['id'])
                pending_sampling[callback['id']] = request['id']
                print(json.dumps(callback), flush=True)
                continue
            if method == 'tools/call' and marker == 'hold-for-provider-exit':
                deadline = time.monotonic() + 15
                while hold.exists() and time.monotonic() < deadline:
                    time.sleep(0.02)
            if (response := answer(request, memory=memory, changed=changed)) is not None:
                print(json.dumps(response), flush=True)
            if method == 'tools/call' and marker == CATALOG_MARKER:
                # Publishing a new catalog can invalidate an echo still awaiting output authorization.
                ack = traffic.with_name('catalog-ack')
                deadline = time.monotonic() + 10
                while not ack.exists():
                    if time.monotonic() >= deadline:
                        raise TimeoutError('catalog echo was not acknowledged')
                    time.sleep(0.02)
                ack.unlink()
                changed = True
                print(json.dumps({'jsonrpc': '2.0', 'method': 'notifications/resources/list_changed'}), flush=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('traffic', type=Path)
    parser.add_argument('hold', type=Path)
    parser.add_argument('--memory', action='store_true')
    args = parser.parse_args()
    stdio(args.traffic, args.hold, memory=args.memory)
