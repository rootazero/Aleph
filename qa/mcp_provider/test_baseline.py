import json
import unittest
from copy import deepcopy

from baseline_evidence import verify_case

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
        turn(TARGET, ARGS.copy(), result)
    events.append({'type': 'stream.run_complete', 'run_id': 'run-1'})
    return case, requests, traffic, events


def last_result(request):
    return request['messages'][-1]['content'][0]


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
                        self.assertEqual(result['model_requests'], len(evidence[1]))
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
        last_result(requests[-1])['content'] = json.dumps(output)
        with self.assertRaises(AssertionError):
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
