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


def answer(request):
    method = request.get('method')
    params = request.get('params', {})
    if 'id' not in request:
        return None
    response = {'jsonrpc': '2.0', 'id': request['id']}
    if method == 'resources/list':
        response['result'] = {'resources': [{'uri': RESOURCE_URI, 'name': 'QA provider resource'}]}
    elif method == 'resources/templates/list':
        response['result'] = {'resourceTemplates': []}
    elif method == 'resources/read' and params.get('uri') == RESOURCE_URI:
        response['result'] = {'contents': [{'uri': RESOURCE_URI, 'text': RESOURCE_TEXT}]}
    elif method == 'prompts/list':
        response['result'] = {'prompts': [{'name': PROMPT_NAME, 'arguments': [
            {'name': 'message', 'required': True},
        ]}]}
    elif method == 'prompts/get' and params.get('name') == PROMPT_NAME:
        message = params.get('arguments', {}).get('message', '')
        response['result'] = {'messages': [{'role': 'user', 'content': {
            'type': 'text', 'text': PROMPT_PREFIX + message,
        }}]}
    else:
        response = mock.answer(request, LABEL)
        if method == 'initialize':
            response['result']['capabilities'].update(resources={}, prompts={})
        elif method == 'tools/list':
            response['result']['tools'][0]['annotations'] = {'readOnlyHint': True}
    return response


def stdio(traffic, hold):
    # Atomic append keeps the dispatch receipt readable across abrupt provider exit.
    with traffic.open('ab', buffering=0) as stream:
        for line in sys.stdin:
            request = json.loads(line)
            params = request.get('params') or {}
            arguments = params.get('arguments') or {}
            marker = arguments.get('marker')
            record = {'pid': os.getpid(), 'method': request['method'], 'marker': marker}
            stream.write((json.dumps(record) + '\n').encode())
            if request['method'] == 'tools/call' and marker == 'hold-for-provider-exit':
                deadline = time.monotonic() + 15
                while hold.exists() and time.monotonic() < deadline:
                    time.sleep(0.02)
            if (response := answer(request)) is not None:
                print(json.dumps(response), flush=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('traffic', type=Path)
    parser.add_argument('hold', type=Path)
    args = parser.parse_args()
    stdio(args.traffic, args.hold)
