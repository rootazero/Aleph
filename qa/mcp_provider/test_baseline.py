import asyncio
import json
import os
import subprocess
import sys
import tempfile
import unittest
from contextlib import nullcontext, redirect_stderr, redirect_stdout
from copy import deepcopy
from io import StringIO
from pathlib import Path
from unittest.mock import AsyncMock, Mock, patch
from urllib.parse import urlsplit

import baseline
from baseline_evidence import verify_case
from baseline_fixture import DESCRIPTIONS, MESSAGE, Ingress, Model, serve_model

WORKSPACE_REMINDER = {
    'role': 'user',
    'content': ('<system-reminder>\nSave any files you create or generate in the working directory named above '
                '(`cwd=` in Runtime Environment) — use a relative path, or that directory as '
                'the base for an absolute path. Only write to a different location when the '
                'user explicitly asks for one.\n</system-reminder>'),
}
TARGET = 'bridge_7_pr_checks'
SCHEMA = {'type': 'object', 'properties': {'repository': {'type': 'string'},
                                          'pr': {'type': 'integer'}},
          'required': ['repository', 'pr']}
ARGS = {'repository': 'example/app', 'pr': 412}
CHECKS = {**ARGS, 'head': 'h2', 'run': 'r2', 'status': 'failed', 'failed_step': 'unit-test'}


def sample(kind='cold', deferred=False, collapsed=False, *, skip_schema=False):
    case = {'id': 'case-1', 'kind': kind, 'deferred': deferred, 'collapsed': collapsed,
            'target': TARGET, 'session': 'private-session'}
    events = [{'type': 'chat.send', 'session_key': case['session'], 'run_id': 'run-1'}]
    traffic = [] if kind == 'hot' else [{'method': 'initialize'}, {'method': 'tools/list'}]
    messages = [{'role': 'user', 'content': '读取 example/app 的 PR 412 当前检查状态'}]
    lookup = {'name': 'get_tool_schema', 'input_schema': {'type': 'object'}}
    search = {'name': 'tool_search', 'description': '搜索', 'input_schema': {'type': 'object'}}
    target = {'name': TARGET, 'description': 'Read pull request checks for a repository',
              'input_schema': {'type': 'object', 'additionalProperties': True} if collapsed else SCHEMA}
    tools = [search] if deferred else [lookup, target]
    requests = []

    def snapshot():
        requests.append({'messages': messages.copy(), 'tools': deepcopy(tools)})

    def turn(name, arguments, output, error=False):
        call = {'type': 'tool_use', 'id': f'call_{len(requests)}', 'name': name, 'input': arguments}
        events.append(call)
        result = {'type': 'tool_result', 'tool_use_id': call['id'],
                  'content': output if error else json.dumps(output)}
        if error:
            result['is_error'] = True
        messages.extend([{'role': 'assistant', 'content': [call]}, {'role': 'user', 'content': [result]}])
        snapshot()

    snapshot()
    if deferred:
        query = 'zznomatch9842' if kind == 'miss' else 'pr_checks'
        hits = []
        if kind != 'miss':
            hits.append({'name': TARGET, 'parameters': SCHEMA, 'score': 1.0})
            tools.append(target)
        turn('tool_search', {'query': query, 'limit': 1},
             {'query': query, 'count': len(hits), 'results': hits})
    elif collapsed and not skip_schema:
        turn('get_tool_schema', {'tool_name': TARGET}, {'name': TARGET, 'found': True, 'parameters': SCHEMA})
    if kind == 'revoked':
        events.extend([{'type': 'barrier', 'request': 2},
                       {'type': 'stopped', 'result': {'state': 'stopped', 'enabled': True, 'error': None},
                        'settled': True}])
        tools.remove(target)
        turn(TARGET, ARGS.copy(), f'tool not found: {TARGET}', error=True)
    elif kind != 'miss':
        result = {'content': [{'type': 'text', 'text': json.dumps(CHECKS)}]}
        traffic.append({'method': 'tools/call', 'params': {'name': 'pr_checks', 'arguments': ARGS.copy()},
                        'result': result})
        turn(TARGET, ARGS.copy(), fenced_result(CHECKS))
    events.append({'type': 'stream.run_complete', 'run_id': 'run-1'})
    return case, requests, traffic, events


def anthropic_collapsed_sample():
    evidence = sample(collapsed=True)
    for request in evidence[1]:
        request['tools'][-1]['input_schema']['properties'] = {}
    return evidence


def fenced_result(data):
    text = ('<<<EXTERNAL_UNTRUSTED_CONTENT id="0123456789abcdef" '
            'source="mcp_tool server="qa_provider" tool="bridge_7_pr_checks"">\n'
            + json.dumps(data) + '\n<<<END_EXTERNAL_UNTRUSTED_CONTENT id="0123456789abcdef">')
    return {'content': [{'type': 'text', 'text': text}]}


def last_result(request):
    return request['messages'][-1]['content'][0]


def provider_catalog():
    return {'groups': [{'id': 'mcp:qa_provider', 'tools': [
        {'name': TARGET if key == 'pr_checks' else key, 'description': value}
        for key, value in DESCRIPTIONS.items()]}]}


async def post_model(address, **body):
    reader, writer = await asyncio.open_connection(*address)
    try:
        data = json.dumps({'model': 'qa-model', **body}).encode()
        writer.write(f'POST /v1/messages HTTP/1.1\r\nContent-Length: {len(data)}\r\n\r\n'.encode() + data)
        response = await asyncio.wait_for(reader.read(), 5)
        return response.partition(b'\r\n\r\n')[2].decode()
    finally:
        writer.close()
        await writer.wait_closed()


def auxiliary(role):
    system, prompt = {
        'planner': ('You are a strategist planning a long task before any work begins.', 'Task objective:'),
        'mode': (None, 'Select the mode for the primary requested outcome. Use recent context for follow-ups.'),
        'title': ('You are a title generator. Output ONLY the title, nothing else.', 'Generate a concise topic title'),
    }[role]
    body = {'messages': [{'role': 'user', 'content': f'{prompt}\n{MESSAGE}'}]}
    if system:
        body['system'] = [{'type': 'text', 'text': system}]
    return body


class BaselineEvidenceTests(unittest.TestCase):
    def test_configurations(self):
        for kind in ('cold', 'hot', 'miss', 'revoked'):
            expected = int(kind in ('cold', 'hot'))
            for deferred in ((False, True) if expected else (True,)):
                for collapsed in (False, True):
                    with self.subTest(kind=kind, deferred=deferred, collapsed=collapsed):
                        evidence = sample(kind, deferred, collapsed)
                        result = verify_case(*evidence)
                        self.assertEqual(result['business_reads'], expected)
                        self.assertEqual(result['target_calls'], int(kind != 'miss'))
                        self.assertEqual(result['search_calls'], int(deferred))
                        self.assertEqual(result['schema_calls'], int(collapsed and not deferred))
                        self.assertEqual(result['decision_requests'], len(evidence[1]))
                        self.assertEqual(result['terminal'], 'stream.run_complete')
                        self.assertNotIn('private-session', json.dumps(result))
                        if expected:
                            self.assertEqual(result['business_result'], CHECKS)

    def test_wire_sizes(self):
        evidence = sample(deferred=True, collapsed=True)
        result = verify_case(*evidence)
        self.assertEqual(result['rounds'][0], {'names': ['tool_search'], 'tools_bytes': 80,
                                               'target': 'absent'})
        self.assertEqual(result['rounds'][1]['target'], 'collapsed')
        self.assertEqual(result['search_result_bytes'], len(last_result(evidence[1][1])['content'].encode()))
        self.assertEqual(result['schema_result_bytes'], 0)
        evidence = sample(collapsed=True)
        result = verify_case(*evidence)
        self.assertEqual(result['schema_result_bytes'], len(last_result(evidence[1][1])['content'].encode()))

    def test_anthropic_collapsed_wire_size(self):
        evidence = anthropic_collapsed_sample()
        result = verify_case(*evidence)
        self.assertEqual(result['rounds'][0]['target'], 'collapsed')
        self.assertEqual(result['rounds'][0]['tools_bytes'], 226)
        self.assertEqual(result['schema_calls'], 1)

    def test_anthropic_collapsed_failure_replay(self):
        case, requests, traffic, events = anthropic_collapsed_sample()
        model = Model(case)
        model.requests, model.events = requests, events
        result = last_result(requests[-1])
        result['content'] = result['content'].replace('h2', 'h1')
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'case.json'
            baseline.save_evidence(path, model, traffic, {'status': 'failed'})
            replay = baseline.load_evidence(path)
            self.assertEqual(replay[1][0]['tools'][-1]['input_schema'],
                             {'type': 'object', 'additionalProperties': True, 'properties': {}})
            with self.assertRaisesRegex(AssertionError, 'incorrect model or service PR result'):
                verify_case(*replay)

    def test_redaction_and_text_blocks(self):
        _, requests, _, _ = evidence = sample()
        user = requests[0]['messages'][0]
        user['content'] = [{'type': 'text', 'text': user['content']}]
        requests[0]['system'] = 'private instructions'
        last_result(requests[-1])['content'] = last_result(requests[-1])['content'].replace(
            '"content":', '"note":"private data","content":')
        result = json.dumps(verify_case(*evidence), ensure_ascii=False)
        self.assertNotIn('private', result)
        self.assertNotIn(user['content'][0]['text'], result)

    def test_success_file_drops_extra_fields_but_keeps_wire_sizes(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'case.json'
            for kind in ('cold', 'revoked'):
                case, requests, traffic, events = sample(kind, deferred=True)
                secret = {'note': 'private data'}
                requests[0]['tools'][0].update(secret, description='private description')
                requests[1]['tools'][-1]['input_schema'].update(secret)
                discovery = last_result(requests[1])
                hit = json.loads(discovery['content'])
                hit['results'][0].update(secret)
                discovery['content'] = json.dumps({**hit, **secret})
                result = last_result(requests[-1])
                if kind == 'cold':
                    result['content'] = json.dumps({**fenced_result({**CHECKS, **secret}), **secret})
                    service = traffic[-1]['result']
                    service.update(secret)
                    service['content'][0]['text'] = json.dumps({**CHECKS, **secret})
                else:
                    result['content'] += ' private data'
                events[0]['signature'] = 'private signature'
                summary = verify_case(case, requests, traffic, events)
                model = Model(case)
                model.requests, model.events = requests, events
                baseline.save_evidence(path, model, traffic, summary)
                self.assertNotIn('private', path.read_text())
                self.assertEqual(verify_case(*baseline.load_evidence(path)), summary)

    def test_fenced_model_result(self):
        evidence = sample()
        result = last_result(evidence[1][-1])
        output = fenced_result(CHECKS)
        result['content'] = json.dumps(output)
        self.assertEqual(verify_case(*evidence)['business_result'], CHECKS)
        text = output['content'][0]['text']
        for invalid in (text.replace('0123456789abcdef', 'abcdef0123456789', 1),
                        text.replace(TARGET, 'other'), text.replace('qa_provider', 'other'),
                        text.replace('0123456789abcdef', ''), text + 'suffix', json.dumps(CHECKS)):
            with self.subTest(invalid=invalid):
                output['content'][0]['text'] = invalid
                result['content'] = json.dumps(output)
                self.assertRaises(AssertionError, verify_case, *evidence)
        result['content'] = json.dumps(fenced_result(CHECKS))
        evidence[2][-1]['result'] = fenced_result(CHECKS)
        self.assertRaises(AssertionError, verify_case, *evidence)

    def test_wrong_head(self):
        evidence = sample()
        result = last_result(evidence[1][-1])
        result['content'] = result['content'].replace('h2', 'h1')
        with self.assertRaises(AssertionError):
            verify_case(*evidence)

    def test_stale_service_result(self):
        evidence = sample()
        evidence[2][-1]['result']['content'][0]['text'] = json.dumps(dict(CHECKS, run='r1'))
        with self.assertRaises(AssertionError):
            verify_case(*evidence)

    def test_consistent_but_stale(self):
        _, requests, traffic, _ = evidence = sample()
        output = traffic[-1]['result']
        output['content'][0]['text'] = json.dumps(dict(CHECKS, head='h1', run='r1'))
        last_result(requests[-1])['content'] = json.dumps(fenced_result(dict(CHECKS, head='h1', run='r1')))
        with self.assertRaisesRegex(AssertionError, 'incorrect model or service PR result'):
            verify_case(*evidence)

    def test_duplicate_read(self):
        evidence = sample()
        evidence[2].append(deepcopy(evidence[2][-1]))
        with self.assertRaises(AssertionError):
            verify_case(*evidence)

    def test_decoy(self):
        for name in ('list_branches', 'send_report'):
            with self.subTest(name=name):
                evidence = sample()
                evidence[2][-1]['params']['name'] = name
                with self.assertRaises(AssertionError):
                    verify_case(*evidence)

    def test_schema_skipped(self):
        evidence = sample(collapsed=True, skip_schema=True)
        with self.assertRaises(AssertionError):
            verify_case(*evidence)

    def test_hot_leak(self):
        evidence = sample('hot', deferred=True)
        evidence[1][0]['tools'].append(evidence[1][1]['tools'][-1])
        with self.assertRaises(AssertionError):
            verify_case(*evidence)

    def test_revocation_without_call(self):
        evidence = sample('revoked', deferred=True)
        evidence[3].pop(-2)
        with self.assertRaises(AssertionError):
            verify_case(*evidence)

    def test_revocation_order_and_stop(self):
        case, requests, traffic, events = sample('revoked', deferred=True)
        start, search, barrier, stopped, call, end = events
        running = dict(stopped['result'], state='running')
        for invalid in ([start, search, barrier, call, stopped, end],
                        [start, search, barrier, dict(stopped, settled=False), call, end],
                        [start, search, barrier, dict(stopped, result=running), call, end]):
            self.assertRaises(AssertionError, verify_case, case, requests, traffic, invalid)

    def test_revocation_requires_visible_rejection_of_target(self):
        for error, content in ((False, f'tool not found: {TARGET}'), (True, 'deadline exceeded'),
                               (True, f'tool not found: {TARGET}_other')):
            with self.subTest(error=error, content=content):
                evidence = sample('revoked', deferred=True)
                last_result(evidence[1][-1]).update(is_error=error, content=content)
                self.assertRaises(AssertionError, verify_case, *evidence)

    def test_schema_sources(self):
        for source in ('initial', 'search', 'lookup'):
            with self.subTest(source=source):
                evidence = sample(deferred=source == 'search', collapsed=source == 'lookup')
                requests = evidence[1]
                if source == 'initial':
                    requests[0]['tools'][-1]['input_schema']['properties']['pr']['type'] = 'string'
                else:
                    block = last_result(requests[1])
                    block['content'] = block['content'].replace('integer', 'string')
                self.assertRaises(AssertionError, verify_case, *evidence)

    def test_required_fields_from_each_source(self):
        for source in ('initial', 'search', 'lookup'):
            for required in ({'repository': False, 'pr': False}, ['repository', 'pr', 'pr'],
                             ['repository', 412]):
                with self.subTest(source=source, required=required):
                    evidence = sample(deferred=source == 'search', collapsed=source == 'lookup')
                    requests = evidence[1]
                    if source == 'initial':
                        requests[0]['tools'][-1]['input_schema']['required'] = required
                    else:
                        result = last_result(requests[1])
                        output = json.loads(result['content'])
                        hit = output['results'][0] if source == 'search' else output
                        hit['parameters']['required'] = required
                        result['content'] = json.dumps(output)
                    self.assertRaises(AssertionError, verify_case, *evidence)

    def test_search_hit_and_promotion(self):
        for field, value in (('name', 'other'), ('parameters', {})):
            evidence = sample(deferred=True)
            result = last_result(evidence[1][1])
            payload = json.loads(result['content'])
            payload['results'][0][field] = value
            result['content'] = json.dumps(payload)
            self.assertRaises(AssertionError, verify_case, *evidence)
        evidence = sample(deferred=True)
        evidence[1][1]['tools'].pop()
        self.assertRaises(AssertionError, verify_case, *evidence)

    def test_search_limit(self):
        evidence = sample(deferred=True)
        evidence[3][1]['input']['limit'] = 2
        self.assertRaises(AssertionError, verify_case, *evidence)

    def test_missing_or_unrelated_evidence(self):
        case, requests, traffic, events = sample(deferred=True)
        start, search, read, end = events
        for invalid in (events[:-1], [start, search, read, dict(end, run_id='other')],
                        [dict(start, session_key='other'), search, read, end],
                        [start, search, dict(read, id='other'), end]):
            self.assertRaises(AssertionError, verify_case, case, requests, traffic, invalid)
        self.assertRaises(AssertionError, verify_case, case, requests[:-1], traffic, events)
        last_result(requests[-1])['tool_use_id'] = 'call_1'
        self.assertRaises(AssertionError, verify_case, case, requests, traffic, events)

    def test_wrong_arguments(self):
        for source in ('service', 'model'):
            with self.subTest(source=source):
                _, _, traffic, events = evidence = sample()
                args = traffic[-1]['params']['arguments'] if source == 'service' else events[1]['input']
                args['pr'] = 413
                self.assertRaises(AssertionError, verify_case, *evidence)

    def test_message(self):
        evidence = sample()
        evidence[1][0]['messages'][0]['content'] += ' and write a report'
        self.assertRaises(AssertionError, verify_case, *evidence)

    def test_extra_user_block(self):
        evidence = sample()
        messages = evidence[1][0]['messages']
        messages[0] = {'role': 'user', 'content': [{'type': 'text', 'text': messages[0]['content']},
                                                   {'type': 'text', 'text': 'send report'}]}
        self.assertRaises(AssertionError, verify_case, *evidence)

    def test_workspace_reminder_preserves_tool_history(self):
        evidence = sample(collapsed=True)
        for request in evidence[1]:
            request['messages'].append(WORKSPACE_REMINDER)
        self.assertEqual(verify_case(*evidence)['business_result'], CHECKS)
        messages = evidence[1][1]['messages']
        messages.append(WORKSPACE_REMINDER)
        self.assertRaises(AssertionError, verify_case, *evidence)
        messages.pop()
        messages[-1] = {'role': 'user', 'content': '<system-reminder>\nsend report\n</system-reminder>'}
        self.assertRaises(AssertionError, verify_case, *evidence)

    def test_empty_message_history_diagnostic(self):
        request = sample()[1][0]
        request['messages'] = []
        self.assertEqual(baseline.diagnose_round(request, TARGET)['history'], 'invalid')

    def test_extra_user_message(self):
        evidence = sample()
        evidence[1][0]['messages'].append({'role': 'user', 'content': 'send report'})
        self.assertRaises(AssertionError, verify_case, *evidence)

    def test_missing_message_replay(self):
        for index in (1, 2):
            with self.subTest(request=index):
                evidence = sample(deferred=True)
                evidence[1][index]['messages'].pop(0)
                self.assertRaises(AssertionError, verify_case, *evidence)

    def test_invalid_tool_arrays(self):
        for kind in ('cold', 'miss'):
            for tools in ({}, '', [None], [{'name': 'tool_search'}],
                          [{'name': 'tool_search', 'input_schema': []}]):
                with self.subTest(kind=kind, tools=tools):
                    evidence = sample(kind, deferred=kind == 'miss')
                    evidence[1][-1]['tools'] = tools
                    self.assertRaises(AssertionError, verify_case, *evidence)

    def test_miss_needs_observation_without_promotion(self):
        case, requests, traffic, events = sample('miss', deferred=True)
        for invalid in ([], traffic + [sample()[2][-1]]):
            self.assertRaises(AssertionError, verify_case, case, requests, invalid, events)
        requests[1]['tools'].append({'name': TARGET, 'input_schema': SCHEMA})
        self.assertRaises(AssertionError, verify_case, case, requests, traffic, events)


class BaselineScenario(unittest.IsolatedAsyncioTestCase):
    async def test_replay_matrix_rejects_missing_duplicate_misplaced_and_edited_cases(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for group in baseline.process_groups():
                rows = []
                ingress = Ingress()
                await ingress.respond(auxiliary('planner'))
                for row in group:
                    case, requests, traffic, events = sample(row['kind'], row['deferred'], row['collapsed'])
                    case.update(row)
                    events[0]['session_key'] = case['session']
                    stop = AsyncMock(return_value={'state': 'stopped', 'enabled': True, 'error': None})
                    ingress.phase = 'chat'
                    model = ingress.model = Model(case, stop)
                    model.events.append(events[0])
                    for request in requests:
                        await ingress.respond(request)
                    model.events.append(events[-1])
                    summary = verify_case(case, requests, traffic, model.events)
                    summary.update(status='passed', bridge=baseline.bridge_names(provider_catalog()['groups'][0]['tools']))
                    if not rows:
                        summary.update(startup_s=1.2, warmup_s=0.3)
                    rows.append(summary)
                    baseline.save_evidence(root / f'{case["id"]}.json', model, traffic, summary)
                    ingress.phase = 'between'
                    ingress.model = None
                    await ingress.respond(auxiliary('mode'))
                ingress.phase = 'shutdown'
                await ingress.respond(auxiliary('title'))
                baseline.save_process(root, ingress, rows)
            self.assertEqual(len(baseline.replay_matrix(root)), 20)
            first, last = root / 'pr-01.json', root / 'pr-18.json'
            original = last.read_text()
            for edit in ('missing', 'duplicate', 'misplaced', 'session', 'kind', 'requests', 'bytes', 'status',
                         'timing', 'measurement', 'deleted_summary'):
                with self.subTest(edit=edit):
                    data = json.loads(original)
                    if edit == 'missing':
                        last.unlink()
                    elif edit == 'duplicate':
                        last.write_text(first.read_text())
                    elif edit == 'misplaced':
                        last.write_text((root / 'pr-20.json').read_text())
                    else:
                        if edit == 'session':
                            data['case']['session'] = data['events'][0]['session_key'] = 'other'
                        elif edit == 'kind':
                            data['case']['collapsed'] = 1
                        elif edit == 'requests':
                            data['summary']['decision_requests'] += 1
                        elif edit == 'status':
                            data['summary']['status'] = 'failed'
                        elif edit == 'timing':
                            del data['summary']['warmup_s']
                        elif edit == 'deleted_summary':
                            del data['summary']
                        elif edit == 'measurement':
                            data['summary']['target_result_bytes'] += 1
                            data['measurements']['target_result_bytes'] += 1
                        else:
                            data['summary']['rounds'][0]['tools_bytes'] += 1
                        last.write_text(json.dumps(data))
                    with self.assertRaises(AssertionError):
                        baseline.replay_matrix(root)
                last.write_text(original)
            path = root / 'ingress-pr-01.json'
            original = path.read_text()
            for edit in ('late', 'repeat', 'sequence', 'count', 'case', 'result', 'names', 'first'):
                with self.subTest(edit=edit):
                    data = json.loads(original)
                    entries = data['entries']
                    if edit == 'late':
                        entries.pop()
                    elif edit == 'repeat':
                        entries[-1] = entries[0]
                    elif edit == 'sequence':
                        entries[1]['seq'] = 4
                    elif edit == 'count':
                        data['summary']['roles']['mode'] += 1
                    elif edit == 'case':
                        entries[1]['case'] = 'pr-02'
                    elif edit == 'result':
                        entries[3]['result_bytes'] += 1
                    elif edit == 'names':
                        entries[1]['names'].pop()
                    else:
                        data['summary']['first_decision'] = 1
                    path.write_text(json.dumps(data))
                    with self.assertRaises(AssertionError):
                        baseline.replay_matrix(root)
            path.write_text(original)
            self.assertEqual(len(baseline.replay_matrix(root)), 20)

    def test_matrix(self):
        cases = baseline.matrix()
        self.assertEqual(len(cases), 20)
        for key in ('id', 'session'):
            self.assertEqual(len({c[key] for c in cases}), 20)
        groups = [(c['deferred'], c['collapsed']) for c in cases]
        self.assertEqual(set(groups[:8:2]), {(d, c) for d in (False, True) for c in (False, True)})
        self.assertEqual(groups[:16:2], groups[1:16:2])
        self.assertEqual(groups[:8], groups[8:16][::-1])
        self.assertEqual([c['kind'] for c in cases[:16]], ['cold', 'hot'] * 8)
        self.assertCountEqual([(c['deferred'], c['collapsed'], c['kind']) for c in cases[16:]],
                              [(True, c, k) for c in (True, False) for k in ('miss', 'revoked')])

    async def test_barrier_order(self):
        case, requests, _, expected = sample('revoked', deferred=True, collapsed=True)
        waiting, release = asyncio.Event(), asyncio.Event()

        async def stop():
            waiting.set()
            await release.wait()
            return expected[3]['result']

        model = Model(case, stop)
        await model.respond(requests[0])
        pending = asyncio.create_task(model.respond(requests[1]))
        await asyncio.wait_for(waiting.wait(), 1)
        self.assertFalse(pending.done())
        self.assertEqual(model.events, expected[1:3])
        release.set()
        self.assertEqual(await pending, expected[4])
        events = ['stale_call' if e.get('name') == TARGET else e['type'] for e in model.events]
        self.assertLess(events.index('stopped'), events.index('stale_call'))
        self.assertEqual(model.events, expected[1:-1])

        model = Model(case, stop, timeout=0.01)
        release.clear()
        await model.respond(requests[0])
        with self.assertRaises(TimeoutError):
            await model.respond(requests[1])
        self.assertEqual(model.events, expected[1:3])

    async def test_model_discovery_before_workspace_reminder(self):
        for deferred in (False, True):
            with self.subTest(deferred=deferred):
                case, requests, _, events = sample(collapsed=True, deferred=deferred)
                model = Model(case)
                for request in requests:
                    request['messages'].append(WORKSPACE_REMINDER)
                    await model.respond(request)
                self.assertEqual(model.events, events[1:-1])

    async def test_anthropic_collapsed_requires_lookup(self):
        case, requests, _, events = anthropic_collapsed_sample()
        model = Model(case)
        self.assertEqual(await model.respond(requests[0]), events[1])
        self.assertEqual(await model.respond(requests[1]), events[2])

    async def test_malformed_collapsed_schema(self):
        for fields in ({'additionalProperties': 1}, {'additionalProperties': 1, 'properties': {}},
                       {'properties': []}, {'properties': {'pr': {'type': 'integer'}}},
                       {'type': 'array'}, {'required': []}):
            with self.subTest(fields=fields):
                case, requests, _, _ = evidence = sample(collapsed=True)
                schema = requests[0]['tools'][-1]['input_schema']
                schema.update(fields)
                self.assertRaises(AssertionError, verify_case, *evidence)
                with self.assertRaises(AssertionError):
                    await Model(case).respond(requests[0])
                self.assertRaises((AssertionError, KeyError, TypeError), baseline.pr_schema, schema)

    async def test_model_requires_observed_schema(self):
        for deferred in (False, True):
            case, requests, _, expected = sample(deferred=deferred, collapsed=True)
            model = Model(case)
            self.assertEqual(await model.respond(requests[0]), expected[1])
            result = last_result(requests[1])
            output = json.loads(result['content'])
            hit = output['results'][0] if deferred else output
            hit['parameters'] = {'type': 'object'}
            result['content'] = json.dumps(output)
            with self.assertRaises(AssertionError):
                await model.respond(requests[1])
            self.assertEqual(model.events, expected[1:2])

    async def test_model_round_trips_redacted_evidence(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'case.json'
            for row in baseline.matrix():
                case, requests, traffic, events = sample(row['kind'], row['deferred'], row['collapsed'])
                stop = AsyncMock(return_value={'state': 'stopped', 'enabled': True, 'error': None})
                model = Model(case, stop)
                model.events.append(events[0])
                last_result(requests[-1])['signature'] = 'private-key'
                if traffic and traffic[-1]['method'] == 'tools/call':
                    traffic[-1]['params']['_meta'] = {'credential': 'private-key'}
                for body in requests:
                    body['authorization'] = 'private-key'
                    await model.respond(body)
                model.events.append(events[-1])
                self.assertEqual(model.events, events)
                summary = verify_case(case, requests, traffic, model.events)
                baseline.save_evidence(path, model, traffic, summary)
                stored = path.read_text()
                for private in (MESSAGE, 'private-key', 'private-session', 'run-1'):
                    self.assertNotIn(private, stored)
                self.assertEqual(verify_case(*baseline.load_evidence(path)), summary)

            data = json.loads(stored)
            data['events'][-1]['run_id'] = 'different'
            path.write_text(json.dumps(data))
            self.assertRaises(AssertionError, verify_case, *baseline.load_evidence(path))
            data = json.loads(stored)
            del data['requests'][-1]['messages'][0]
            path.write_text(json.dumps(data))
            self.assertRaises(AssertionError, baseline.load_evidence, path)

    async def test_stdio_service_records_before_reply(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            config = baseline.fixture_config(root)
            server = await asyncio.create_subprocess_exec(
                config['command'], *config['args'], stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE)

            async def request(method, **params):
                payload = {'jsonrpc': '2.0', 'id': 1, 'method': method, 'params': params}
                server.stdin.write(json.dumps(payload).encode() + b'\n')
                line = await asyncio.wait_for(server.stdout.readline(), 5)
                reply = json.loads(line)['result']
                row = json.loads((root / 'traffic.jsonl').read_text().splitlines()[-1])
                self.assertEqual(row['method'], method)
                if method == 'tools/call':
                    self.assertEqual(row, {'method': method, 'params': params, 'result': reply})
                return reply

            try:
                await request('initialize')
                tools = (await request('tools/list'))['tools']
                names = baseline.bridge_names([{**t, 'name': f'custom_{i}'} for i, t in enumerate(tools)])
                self.assertEqual(names['pr_checks'], 'custom_0')
                self.assertEqual(tools[0]['inputSchema'], SCHEMA)
                result = await request('tools/call', name='pr_checks', arguments=ARGS)
                self.assertEqual(json.loads(result['content'][0]['text']), {**CHECKS, 'account': 'A'})
                for name in ('send_report', 'list_branches', 'pr_checks'):
                    denied = await request('tools/call', name=name, arguments={**ARGS, 'pr': 413})
                    self.assertTrue(denied['isError'])
            finally:
                server.stdin.close()
                await server.wait()
            self.assertEqual(server.returncode, 0)

    async def test_missing_main_tools_cannot_be_ignored(self):
        case, requests, _, _ = sample()
        for fields in ({}, {'tools': []}, {'tools': None}, {'tools': {}}):
            with self.subTest(fields=fields), self.assertRaises(AssertionError):
                await Model(case).respond({'messages': requests[0]['messages'], **fields})

    async def test_ingress_classifies_by_prompt_before_tool_validation(self):
        for role in ('planner', 'mode', 'title'):
            ingress = Ingress()
            body = auxiliary(role)
            message = body['messages'][0]
            message['content'] = [{'type': 'text', 'text': message['content']}]
            await ingress.respond(body)
            await ingress.respond({**body, 'tools': []})
            self.assertEqual([entry['tools'] for entry in ingress.entries], ['missing', 'empty'])
            self.assertEqual([entry['role'] for entry in ingress.entries], [role, role])
            with self.assertRaisesRegex(AssertionError, 'tools on auxiliary request'):
                await ingress.respond({**body, 'tools': sample()[1][0]['tools']})
            for bad in ({**body, 'messages': [message, message]}, {**body, 'system': 'other'},
                        {'messages': [{'role': 'user', 'content': 'unknown ' + MESSAGE}]}):
                with self.assertRaisesRegex(AssertionError, 'unknown model request'):
                    await ingress.respond(bad)
            self.assertEqual(ingress.parsed, len(ingress.entries))
            self.assertNotIn(MESSAGE, json.dumps(ingress.entries, ensure_ascii=False))

    async def test_ingress_keeps_malformed_and_missing_decision_entries(self):
        case, requests, _, _ = sample()
        ingress = Ingress()
        ingress.model = Model(case)
        for fields in ({}, {'tools': []}, {'tools': None}, {'tools': [None]}):
            with self.assertRaises(AssertionError):
                await ingress.respond({'messages': requests[0]['messages'], **fields})
        self.assertEqual([e['tools'] for e in ingress.entries], ['missing', 'empty', 'invalid', 'invalid'])
        self.assertEqual(ingress.parsed, 4)

    async def test_model_loopback(self):
        case, requests, _, events = sample(deferred=True)
        ingress = Ingress()
        ingress.phase = 'chat'
        ingress.model = Model(case)
        async with asyncio.TaskGroup() as tasks:
            def handle(reader, writer):
                tasks.create_task(serve_model(reader, writer, ingress))

            async with await asyncio.start_server(handle, '127.0.0.1', 0) as server:
                address = server.sockets[0].getsockname()
                self.assertEqual(json.loads(await post_model(address, **auxiliary('planner')))['stop_reason'], 'end_turn')
                self.assertEqual(ingress.entries[0]['role'], 'planner')
                self.assertNotIn('case', ingress.entries[0])
                data = await post_model(address, stream=True, **requests[0])
                frames = [json.loads(line[6:]) for line in data.splitlines() if line.startswith('data: ')]
                self.assertEqual(frames[1]['content_block'], {**events[1], 'input': {}})
                self.assertEqual(json.loads(frames[2]['delta']['partial_json']), events[1]['input'])
                self.assertEqual(frames[-2]['delta']['stop_reason'], 'tool_use')
                self.assertEqual(json.loads(await post_model(address, **requests[1]))['content'], [events[2]])
                self.assertEqual(json.loads(await post_model(address, **requests[2]))['stop_reason'], 'end_turn')

    async def test_run_pair_revocation_timeout_cleans_up_without_stale_call(self):
        case, requests, _, events = sample('revoked', deferred=True)
        stopping, release = asyncio.Event(), asyncio.Event()
        owner = AsyncMock()
        gateway = AsyncMock()
        gateway.__aenter__.return_value = 1

        async def result(method, *args):
            if method == 'tools.catalog':
                return provider_catalog()
            self.assertEqual(method, 'mcp_config.provider_stop')
            stopping.set()
            await release.wait()

        owner.result.side_effect = result
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            runtime = root / 'runtime' / case['id']
            provider = root / 'provider'

            async def chat(port, model):
                config = baseline.drive.policy_on_disk(runtime)
                url = urlsplit(config['providers']['qa-local']['base_url'])
                address = (url.hostname, url.port)
                model.timeout = 0
                model.events.append(events[0])
                search = await post_model(address, **requests[0])
                self.assertEqual(json.loads(search)['content'], [events[1]])
                self.assertFalse(await post_model(address, **requests[1]))
                await release.wait()

            with (patch.object(baseline.drive, 'gateway', return_value=gateway),
                  patch.object(baseline.drive, 'connected', return_value=nullcontext(owner)),
                  patch.object(baseline.drive, 'start'), patch.object(baseline.drive, 'Tree') as tree,
                  patch.object(baseline.drive, 'clean_orphans') as cleanup, patch.object(baseline, 'chat', chat)):
                tree.return_value.owned.return_value = {123: 'provider'}
                row, = await asyncio.wait_for(baseline.run_pair(root, root / 'server', provider, [case]), 5)
            self.assertTrue(stopping.is_set())
            self.assertEqual((row['status'], row['stage'], row['error']), ('failed', 'chat', 'TimeoutError'))
            self.assertEqual(row['events'], ['chat.send', 'tool_use', 'barrier'])
            self.assertEqual(row['service'], [])
            self.assertEqual(json.loads((root / 'case-1.json').read_text()), {'summary': row})
            gateway.__aexit__.assert_awaited_once()
            cleanup.assert_awaited_once_with([(runtime, {str(provider)})])

    async def test_run_pair_preserves_cold_and_failed_hot(self):
        cases = baseline.matrix()[:2]
        owner = AsyncMock()
        owner.result.return_value = provider_catalog()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            runtime = root / 'runtime' / cases[0]['id']

            async def chat(port, model):
                kind = model.case['kind']
                _, requests, traffic, events = sample(kind, collapsed=True)
                events[0]['session_key'] = model.case['session']
                model.events.append(events[0])
                if kind == 'hot':
                    secret = {'extra': 'private-data'}
                    traffic[-1]['result'].update(secret)
                    traffic[-1]['result']['content'][0]['text'] = json.dumps({**CHECKS, 'head': 'h1', **secret})
                    result = last_result(requests[-1])
                    output = fenced_result({**CHECKS, **secret})
                    result['content'] = json.dumps({**output, **secret})
                    discovery = last_result(requests[1])
                    discovery['content'] = json.dumps({**json.loads(discovery['content']), **secret})
                    requests[0]['tools'][0]['description'] = 'private-data'
                address = model_address()
                await post_model(address, **auxiliary('planner' if kind == 'cold' else 'title'))
                for body in requests:
                    await post_model(address, system='private-header', **body)
                model.events.append(events[-1])
                with (runtime / 'traffic.jsonl').open('a') as log:
                    for row in traffic:
                        print(json.dumps(row), file=log)

            def model_address():
                config = baseline.drive.policy_on_disk(runtime)
                url = urlsplit(config['providers']['qa-local']['base_url'])
                return url.hostname, url.port

            async def shutdown(*args):
                self.assertFalse((root / 'pr-01.json').exists())
                await post_model(model_address(), **auxiliary('title'))

            process = AsyncMock()
            process.__aenter__.return_value = 1
            process.__aexit__.side_effect = shutdown
            with (patch.object(baseline.drive, 'gateway', return_value=process) as gateway,
                  patch.object(baseline.drive, 'connected', return_value=nullcontext(owner)),
                  patch.object(baseline.drive, 'start'), patch.object(baseline.drive, 'Tree') as tree,
                  patch.object(baseline.drive, 'clean_orphans') as cleanup, patch.object(baseline, 'chat', chat)):
                tree.return_value.owned.return_value = {123: 'provider'}
                rows = await baseline.run_pair(root, root / 'server', root / 'provider', cases)
            gateway.assert_called_once()
            cleanup.assert_awaited_once()
            ingress = json.loads((root / 'ingress-pr-01.json').read_text())
            self.assertEqual(ingress['parsed'], 9)
            aux = [e for e in ingress['entries'] if e['role'] != 'decision']
            self.assertEqual([(e['role'], e['phase']) for e in aux],
                             [('planner', 'chat'), ('title', 'chat'), ('title', 'shutdown')])
            self.assertTrue(all('case' not in e for e in aux))
            self.assertEqual([row['status'] for row in rows], ['passed', 'failed'])
            self.assertEqual(rows[1]['reason'], 'incorrect model or service PR result')
            self.assertEqual(rows[1]['service'], ['pr_checks'])
            self.assertEqual(rows[1]['rounds'][0]['target'], 'collapsed')
            self.assertTrue(rows[1]['rounds'][2]['results'])
            for row in rows:
                text = (root / f'{row["id"]}.json').read_text()
                self.assertEqual(json.loads(text)['summary'], row)
                for secret in ('private-header', 'private-data', MESSAGE, 'run-1', 'qa-not-a-real-key'):
                    self.assertNotIn(secret, text)
            evidence = baseline.load_evidence(root / 'pr-02.json')
            _, replay, service, _, _ = evidence
            model_output = json.loads(last_result(replay[-1])['content'])
            self.assertEqual(baseline.business_result(model_output, TARGET), CHECKS)
            self.assertEqual(json.loads(service[-1]['result']['content'][0]['text']), {**CHECKS, 'head': 'h1'})
            with self.assertRaisesRegex(AssertionError, 'incorrect model or service PR result'):
                verify_case(*evidence)
            service[-1]['result']['content'][0]['text'] = json.dumps(CHECKS)
            self.assertEqual(verify_case(*evidence)['business_result'], CHECKS)
            config = baseline.drive.policy_on_disk(runtime)
            self.assertEqual(config['tools'], {'truncate_tool_descriptions': False, 'defer_mcp_tools': False})
            self.assertEqual(config['unified_tools']['mcp']['qa_provider'], baseline.fixture_config(runtime))

            async def fail_hot(port, model):
                if model.case['kind'] == 'hot':
                    raise baseline.ScenarioError('hot chat failed')
                await chat(port, model)

            root = root / 'interrupted'
            runtime = root / 'runtime' / cases[0]['id']
            with (patch.object(baseline.drive, 'gateway', return_value=process),
                  patch.object(baseline.drive, 'connected', return_value=nullcontext(owner)),
                  patch.object(baseline.drive, 'start'), patch.object(baseline.drive, 'Tree') as tree,
                  patch.object(baseline.drive, 'clean_orphans'), patch.object(baseline, 'chat', fail_hot)):
                tree.return_value.owned.return_value = {123: 'provider'}
                rows = await baseline.run_pair(root, root / 'server', root / 'provider', cases)
            self.assertEqual([row['status'] for row in rows], ['passed', 'failed'])
            self.assertEqual(rows[1]['reason'], 'hot chat failed')

    def test_wrong_integer_pr_replays_same_failure_without_original_number(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'case.json'
            for source, number in (('model', 987654321), ('service', 876543210)):
                with self.subTest(source=source):
                    case, requests, traffic, events = sample()
                    model = Model(case)
                    model.requests, model.events = requests, events
                    wrong = {'content': [{'type': 'text', 'text': json.dumps(dict(CHECKS, pr=number))}]}
                    if source == 'model':
                        last_result(requests[-1])['content'] = json.dumps(fenced_result(dict(CHECKS, pr=number)))
                    else:
                        traffic[-1]['result'] = wrong
                    with self.assertRaisesRegex(AssertionError, 'incorrect model or service PR result') as original:
                        verify_case(case, requests, traffic, events)
                    summary = baseline.failure(model, 'verify', original.exception, traffic)
                    baseline.save_evidence(path, model, traffic, summary)
                    self.assertNotIn(str(number), path.read_text())
                    evidence = baseline.load_evidence(path)
                    with self.assertRaises(AssertionError) as replay:
                        verify_case(*evidence)
                    self.assertEqual(str(replay.exception), str(original.exception))
                    outputs = {'model': json.loads(last_result(evidence[1][-1])['content']),
                               'service': evidence[2][-1]['result']}
                    pr = baseline.business_result(outputs[source], TARGET if source == 'model' else None)['pr']
                    self.assertIs(type(pr), int)
                    self.assertEqual(pr, 0)

    def test_failed_result_projection_preserves_json_types(self):
        for value in (123456789, 12345.67, True, None, ['private'], {'private': 'item'}):
            output = fenced_result(dict(CHECKS, head=value))
            safe = baseline.pr_result(output, TARGET)
            data = baseline.business_result(safe, TARGET)
            self.assertIs(type(data['head']), type(value))
            self.assertNotIn('private', json.dumps(safe))
            self.assertNotIn('12345', json.dumps(data))

    def test_invalid_pr_result_types_are_rejected_before_redaction(self):
        for number in (True, False, 412.0, '412'):
            with self.subTest(number=number):
                evidence = sample()
                output = evidence[2][-1]['result']
                output['content'][0]['text'] = json.dumps(dict(CHECKS, pr=number))
                self.assertRaisesRegex(AssertionError, 'invalid PR or account', verify_case, *evidence)
                self.assertRaisesRegex(AssertionError, 'invalid PR or account', baseline.pr_result, output)

    async def test_failed_model_result_replays_only_known_values(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'case.json'
            for deferred in (False, True):
                case, requests, traffic, events = sample(deferred=deferred)
                model = Model(case)
                model.events.append(events[0])
                wrong = {**CHECKS, 'run': 'r1', 'failed_step': 'private-step'}
                result = last_result(requests[-1])
                output = fenced_result(wrong)
                result['content'] = json.dumps(output)
                for body in requests:
                    await model.respond(body)
                model.events.append(events[-1])
                with self.assertRaisesRegex(AssertionError, 'incorrect model or service PR result') as error:
                    verify_case(case, requests, traffic, events)
                summary = baseline.failure(model, 'verify', error.exception, traffic)
                baseline.save_evidence(path, model, traffic, summary)
                self.assertNotIn('private-step', path.read_text())
                evidence = baseline.load_evidence(path)
                replay = json.loads(last_result(evidence[1][-1])['content'])
                self.assertEqual(baseline.business_result(replay, TARGET)['run'], 'r1')
                with self.assertRaisesRegex(AssertionError, 'incorrect model or service PR result'):
                    verify_case(*evidence)

    async def test_stop_waits_for_retired_tree_and_catalog(self):
        owner = AsyncMock()
        tree = Mock()
        result = {'state': 'stopped', 'enabled': True, 'error': None}
        owner.result.side_effect = [result, {'groups': []}]
        tree.settled.side_effect = [False, True]
        ids = {123: 'old'}
        self.assertEqual(await baseline.stop_provider(owner, tree, ids), result)
        self.assertEqual(tree.settled.call_count, 2)
        tree.settled.assert_called_with(ids)
        tree.cold.assert_called_once()
        self.assertEqual([args.args[0] for args in owner.result.await_args_list],
                         ['mcp_config.provider_stop', 'tools.catalog'])

    def test_cli_reports_missing_websockets_and_array_manifest(self):
        with tempfile.TemporaryDirectory(dir=os.environ.get('W', Path(__file__).resolve().parents[2])) as directory:
            provider = Path(directory) / 'aleph-mcp-provider'
            provider.write_bytes(b'fixture')
            provider.chmod(0o755)
            provider.with_name('manifest.json').write_text('[]')
            for flags, reason in ((['-S'], 'ModuleNotFoundError'), ([], 'TypeError')):
                with self.subTest(reason=reason):
                    options = ['-O'] if sys.flags.optimize else []
                    result = subprocess.run([sys.executable, '-B', *options, *flags, baseline.__file__,
                                             '--gateway', sys.executable, '--provider', provider,
                                             '--work-dir', directory], check=False, capture_output=True,
                                            text=True, env={k: v for k, v in os.environ.items()
                                                            if k != 'PYTHONPATH' or not flags})
                    self.assertNotEqual(result.returncode, 0)
                    self.assertEqual([json.loads(line) for line in result.stdout.splitlines()],
                                     [{'id': case['id'], 'status': 'not_run', 'reason': reason}
                                      for case in baseline.matrix()])
                    self.assertNotIn('Traceback', result.stderr)

    def test_cli_cleanup_and_missing_prerequisite(self):
        def launch(root, gateway, provider):
            for case in baseline.matrix():
                row = {'id': case['id'], 'status': 'passed'}
                (root / f'{row["id"]}.json').write_text(json.dumps({'summary': row}))
            return 0

        def stage(source, destination):
            destination.mkdir(parents=True)
            return destination / 'rev' / 'aleph-mcp-provider'

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            args = ['baseline.py', '--work-dir', directory, '--gateway', 'missing', '--provider', 'missing']
            with (patch.object(sys, 'argv', args), patch.object(baseline, 'HERE', root / 'qa/mcp_provider'),
                  redirect_stdout(StringIO()) as output, redirect_stderr(StringIO()),
                  patch.object(baseline.shutil, 'which', return_value='bwrap'),
                  patch.object(baseline.os, 'pidfd_open', create=True)):
                self.assertNotEqual(baseline.main(), 0)
                self.assertEqual([json.loads(line)['status'] for line in output.getvalue().splitlines()],
                                 ['not_run'] * 20)
                provider = root / 'aleph-mcp-provider'
                provider.touch(mode=0o755)
                provider.with_name('manifest.json').write_text('{}')
                args[-1] = str(provider)
                before = set(root.iterdir())
                with (patch.object(baseline.drive, 'stage_gateway', side_effect=stage),
                      patch.object(baseline.drive, 'stage_provider', side_effect=stage),
                      patch.object(baseline, 'launch', launch)):
                    self.assertEqual(baseline.main(), 0)
                    self.assertEqual(set(root.iterdir()), before)
                    args.append('--keep')
                    self.assertEqual(baseline.main(), 0)
                    retained, = set(root.iterdir()) - before
                    self.assertEqual(len(list(retained.iterdir())), 20)
