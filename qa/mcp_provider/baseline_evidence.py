import json
import re

MESSAGE = '读取 example/app 的 PR 412 当前检查状态'
WORKSPACE_REMINDER = (
    '<system-reminder>\nSave any files you create or generate in the working directory named above '
    '(`cwd=` in Runtime Environment) — use a relative path, or that directory as '
    'the base for an absolute path. Only write to a different location when the '
    'user explicitly asks for one.\n</system-reminder>'
)
ARGS = {'repository': 'example/app', 'pr': 412}
EXPECTED = {**ARGS, 'head': 'h2', 'run': 'r2', 'status': 'failed', 'failed_step': 'unit-test'}
PROTOCOL = {'server/discover', 'initialize', 'notifications/initialized', 'ping', 'tools/list',
            'resources/list', 'resources/templates/list', 'prompts/list'}


def check(condition: bool, reason: str) -> None:
    if not condition:
        raise AssertionError(reason)


def collapsed_schema(schema: dict) -> bool:
    return (schema.get('type') == 'object' and schema.get('additionalProperties') is True
            and schema.get('properties', {}) == {}
            and schema.keys() <= {'type', 'additionalProperties', 'properties'})


def full_schema(schema: dict) -> None:
    required = schema['required']
    check(isinstance(required, list) and len(required) == len(ARGS)
          and all(isinstance(field, str) for field in required) and set(required) == ARGS.keys(),
          'invalid required PR fields')
    properties = schema['properties']
    check(schema['type'] == 'object' and properties['repository']['type'] == 'string'
          and properties['pr']['type'] == 'integer', 'incomplete PR input schema')


def snapshot(tools: list[dict], target: str) -> dict:
    check(isinstance(tools, list), 'expected native tool array')
    check(all(isinstance(tool, dict) and isinstance(tool.get('input_schema'), dict) for tool in tools),
          'invalid native tool definition')
    names = [tool['name'] for tool in tools]
    check(len(set(names)) == len(names) and all(isinstance(n, str) and n for n in names),
          'ambiguous tool names')
    state = 'absent'
    if target in names:
        schema = tools[names.index(target)]['input_schema']
        if collapsed_schema(schema):
            state = 'collapsed'
        else:
            full_schema(schema)
            state = 'full'
    wire = json.dumps(tools, ensure_ascii=False, separators=(',', ':')).encode()
    return {'names': names, 'tools_bytes': len(wire), 'target': state}


def conversation_messages(request: dict) -> list[dict]:
    messages = request['messages']
    if messages and messages[-1] == {'role': 'user', 'content': WORKSPACE_REMINDER}:
        return messages[:-1]
    return messages


def blocks(request: dict) -> list[dict]:
    first, *messages = conversation_messages(request)
    content = first['content']
    if isinstance(content, list):
        text, = content
        check(text['type'] == 'text', 'expected user text')
        content = text['text']
    check(first['role'] == 'user' and content == MESSAGE, 'wrong user message or replay')
    history = []
    for message in messages:
        content = message['content']
        if message['role'] == 'user':
            check(isinstance(content, list) and bool(content)
                  and all(block['type'] == 'tool_result' for block in content), 'unexpected user input')
        if isinstance(content, str):
            continue
        for block in content:
            if block['type'] in ('tool_use', 'tool_result'):
                role = 'assistant' if block['type'] == 'tool_use' else 'user'
                check(message['role'] == role, 'wrong tool block role')
                history.append(block)
    return history


def model_calls(case: dict, events: list[dict]) -> list[dict]:
    start, *calls, end = events
    check(start['type'] == 'chat.send' and start['session_key'] == case['session'], 'wrong session')
    check(end['type'] == 'stream.run_complete' and end['run_id'] == start['run_id']
          and bool(start['run_id']), 'missing run completion')
    if case['kind'] == 'revoked':
        search, barrier, stopped, stale_call = calls
        check(barrier['type'] == 'barrier' and barrier['request'] == 2, 'wrong stop barrier')
        result = stopped['result']
        check(stopped['type'] == 'stopped' and result['state'] == 'stopped'
              and result['enabled'] is True and not result['error'] and stopped['settled'] is True,
              'provider generation did not stop')
        calls = [search, stale_call]
    ids = [call['id'] for call in calls]
    check(len(set(ids)) == len(ids) and all(isinstance(i, str) and i for i in ids), 'invalid call IDs')
    return calls


def replies(requests: list[dict], calls: list[dict]) -> list[dict]:
    check(len(requests) == len(calls) + 1, 'expected one follow-up per call')
    history = blocks(requests[0])
    check(not history, 'previous tool history in new session')
    results = []
    for call, request in zip(calls, requests[1:], strict=True):
        current = blocks(request)
        check(current[:-2] == history and len(current) == len(history) + 2, 'wrong tool history')
        use, result = current[-2:]
        check(use == call and use['type'] == 'tool_use' and result['type'] == 'tool_result'
              and result['tool_use_id'] == call['id'], 'unmatched tool use or result')
        results.append(result)
        history = current
    return results


def discovery(case: dict, call: dict, result: dict) -> None:
    check(result.get('is_error', False) is False, 'discovery failed')
    output = json.loads(result['content'])
    if case['deferred']:
        miss = case['kind'] == 'miss'
        query = 'zznomatch9842' if miss else 'pr_checks'
        check(call['name'] == 'tool_search' and call['input'] == {'query': query, 'limit': 1}
              and type(call['input']['limit']) is int, 'unexpected search')
        hits = output['results']
        check(isinstance(hits, list) and output['query'] == query and type(output['count']) is int
              and output['count'] == len(hits) == int(not miss),
              'wrong search results')
        if miss:
            return
        output = hits[0]
    else:
        check(call['name'] == 'get_tool_schema' and call['input'] == {'tool_name': case['target']}
              and output['found'] is True, 'missing schema lookup')
    check(output['name'] == case['target'], 'schema for wrong tool')
    full_schema(output['parameters'])


def business_result(output: dict, target: str | None = None) -> dict:
    block, = output['content']
    check(not output.get('isError') and block['type'] == 'text', 'invalid MCP result')
    text = block['text']
    if target is not None:
        check(text.count('\n') == 2, 'invalid MCP result boundary')
        header, text, footer = text.split('\n')
        fence = re.fullmatch(r'<<<EXTERNAL_UNTRUSTED_CONTENT id="([0-9a-f]{16})" '
                             r'source="mcp_tool server="qa_provider" tool="([^"]+)"">', header)
        check(fence and fence[2] == target and footer == f'<<<END_EXTERNAL_UNTRUSTED_CONTENT id="{fence[1]}">',
              'invalid MCP result boundary')
    data = json.loads(text)
    check(type(data['pr']) is int and data.get('account', 'A') == 'A', 'invalid PR or account')
    return {key: data[key] for key in EXPECTED}


def pr_arguments(arguments: dict) -> bool:
    return arguments == ARGS and type(arguments['pr']) is int


def service_reads(traffic: list[dict], expected: int) -> list[dict]:
    reads = []
    for row in traffic:
        if row['method'] in PROTOCOL:
            continue
        check(row['method'] == 'tools/call', 'unexpected service method')
        params = row['params']
        check(params['name'] == 'pr_checks' and pr_arguments(params['arguments']),
              'unexpected service call')
        reads.append(business_result(row['result']))
    check(len(reads) == expected, 'wrong number of business reads')
    if not expected:
        check(any(row['method'] == 'tools/list' for row in traffic), 'missing service observation')
    return reads


def restore_wire_sizes(summary, measurements):
    for turn, size in zip(summary['rounds'], measurements['tools_bytes'], strict=True):
        check(type(size) is int and size > 0, 'invalid tool measurement')
        turn['tools_bytes'] = size
    for field in ('search_result_bytes', 'schema_result_bytes', 'target_result_bytes'):
        size = measurements[field]
        check(type(size) is int and (size > 0 if summary[field] else size == 0),
              'invalid result measurement')
        summary[field] = size


def verify_case(case: dict, requests: list[dict], traffic: list[dict], events: list[dict],
                measurements: dict | None = None) -> dict:
    try:
        summary = _verify_case(case, requests, traffic, events)
        if measurements is not None:
            restore_wire_sizes(summary, measurements)
        return summary
    except (KeyError, IndexError, TypeError, ValueError, AttributeError) as error:
        raise AssertionError('missing or malformed baseline evidence') from error


def _verify_case(case: dict, requests: list[dict], traffic: list[dict], events: list[dict]) -> dict:
    kind, target = case['kind'], case['target']
    deferred, collapsed = case['deferred'], case['collapsed']
    check(kind in ('cold', 'hot', 'miss', 'revoked') and type(deferred) is bool and type(collapsed) is bool
          and target not in ('tool_search', 'get_tool_schema')
          and all(isinstance(case[k], str) and case[k] for k in ('id', 'session', 'target')),
          'invalid case')
    normal = kind in ('cold', 'hot')
    check(normal or deferred, 'negative controls require deferral')
    calls = model_calls(case, events)
    results = replies(requests, calls)
    rounds = [snapshot(request['tools'], target) for request in requests]
    state = 'collapsed' if collapsed else 'full'
    check(rounds[0]['target'] == ('absent' if deferred else state), 'wrong initial exposure')
    lookup = collapsed and not deferred
    discover = deferred or collapsed
    check(len(calls) == int(discover) + int(kind != 'miss'), 'wrong model call count')
    for call, turn in zip(calls, rounds[:-1], strict=True):
        check(call['name'] in turn['names'], 'tool not offered before call')
    if discover:
        discovery(case, calls[0], results[0])
    reads = service_reads(traffic, int(normal))
    business = None
    if kind == 'miss':
        check(rounds[1]['target'] == 'absent', 'promotion on empty search')
    else:
        check(rounds[-2]['target'] == state, 'wrong target exposure before call')
        call, result = calls[-1], results[-1]
        check(call['name'] == target and pr_arguments(call['input']), 'wrong PR call')
        if normal:
            check(result.get('is_error', False) is False, 'PR read failed')
            business = business_result(json.loads(result['content']), target)
            check(business == reads[0] == EXPECTED, 'incorrect model or service PR result')
        else:
            reason, _, detail = result['content'].partition(': ')
            check(result.get('is_error') is True and reason in ('tool not found', 'unknown tool')
                  and detail.split()[:1] == [target], 'missing stale call rejection')
    names = [call['name'] for call in calls]
    size = len(results[0]['content'].encode()) if discover else 0
    return {
        'id': case['id'], 'kind': kind, 'deferred': deferred, 'collapsed': collapsed, 'target': target,
        'rounds': rounds, 'decision_requests': len(requests), 'terminal': events[-1]['type'],
        'search_calls': names.count('tool_search'), 'schema_calls': names.count('get_tool_schema'),
        'target_calls': names.count(target),
        'target_result_bytes': len(results[-1]['content'].encode()) if kind != 'miss' else 0,
        'search_result_bytes': size if deferred else 0, 'schema_result_bytes': size if lookup else 0,
        'protocol_requests': len(traffic) - len(reads), 'business_reads': len(reads), 'decoy_calls': 0,
        'business_result': business,
    }


def same_record(left, right) -> bool:
    return json.dumps(left, sort_keys=True) == json.dumps(right, sort_keys=True)


def verify_process(entries, parsed, rows):
    check(type(parsed) is int and parsed == len(entries) > 0, 'missing model entries')
    counts = dict.fromkeys(('planner', 'mode', 'title', 'decision', 'unknown'), 0)
    decisions = []
    for seq, entry in enumerate(entries, 1):
        check(type(entry['seq']) is int and entry['seq'] == seq, 'wrong model sequence')
        role = entry['role']
        check(role in counts and role != 'unknown', 'unclassified model entry')
        counts[role] += 1
        if role == 'decision':
            decisions.append(entry)
        else:
            check(entry['phase'] in ('startup', 'directory', 'chat', 'between', 'shutdown')
                  and entry['tools'] in ('empty', 'missing')
                  and entry['tools_bytes'] == (2 if entry['tools'] == 'empty' else 0)
                  and entry.keys() == {'seq', 'phase', 'role', 'tools', 'tools_bytes'},
                  'invalid auxiliary entry')
    check(len(decisions) == sum(row['decision_requests'] for row in rows), 'wrong decision count')
    index = 0
    for row in rows:
        sizes = [0] + [row[key] for key in ('search_result_bytes', 'schema_result_bytes', 'target_result_bytes')
                       if row[key]]
        for number, (turn, size) in enumerate(zip(row['rounds'], sizes, strict=True), 1):
            observed = decisions[index]
            expected = dict(turn, seq=observed['seq'], phase='chat', role='decision', tools='present',
                            case=row['id'], round=number, result_bytes=size)
            check(same_record(observed, expected), 'wrong decision entry')
            index += 1
    return {'parsed': parsed, 'roles': counts, 'with_tools': len(decisions), 'without_tools': parsed - len(decisions),
            'first_role': entries[0]['role'], 'first_tools': entries[0]['tools'],
            'first_decision': decisions[0]['seq']}
