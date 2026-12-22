import argparse
import asyncio
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
from contextlib import AsyncExitStack
from itertools import product
from pathlib import Path
from time import monotonic
from unittest.mock import patch

from baseline_evidence import (
    EXPECTED,
    PROTOCOL,
    blocks,
    business_result,
    collapsed_schema,
    same_record,
    snapshot,
    verify_case,
    verify_process,
)
from baseline_fixture import (
    DESCRIPTIONS,
    MESSAGE,
    Ingress,
    Model,
    ScenarioError,
    message_text,
    require,
    serve_model,
)

try:
    import drive
except ModuleNotFoundError as error:
    if error.name != 'websockets':
        raise
    drive = None

HERE = Path(__file__).resolve().parent


def matrix() -> list[dict]:
    groups = list(product((False, True), (True, False)))
    runs = [(d, c, k) for d, c in groups + groups[::-1] for k in ('cold', 'hot')]
    runs.extend((True, c, k) for c, k in product((True, False), ('miss', 'revoked')))
    return [{'id': f'pr-{i:02}', 'session': f'agent:main:qa-pr-{i:02}',
             'kind': kind, 'deferred': deferred, 'collapsed': collapsed}
            for i, (deferred, collapsed, kind) in enumerate(runs, 1)]


def fixture_config(root):
    return {'command': sys.executable, 'args': ['-B', str(HERE / 'baseline_fixture.py'),
                                                str(root / 'traffic.jsonl')],
            'enabled': True, 'timeout_seconds': 12}


def configure(root, port, provider, model_port, case):
    drive.configure(root, port, provider, model_port=model_port, expose=[])
    with (root / 'home/.aleph/config.toml').open('a') as stream:
        print('\n[tools]', 'truncate_tool_descriptions = false',
              f'defer_mcp_tools = {json.dumps(case["deferred"])}', sep='\n', file=stream)
        if not case['collapsed']:
            print('core = ["*"]', file=stream)


async def catalog(owner):
    source = f'mcp:{drive.SERVER_ID}'
    listing = await owner.result('tools.catalog', {'source': source})
    return [t for group in listing['groups'] if group['id'] == source for t in group['tools']]


def bridge_names(tools):
    by_description = {tool['description']: tool['name'] for tool in tools}
    require(len(tools) == len(set(by_description.values())) == len(DESCRIPTIONS)
            and set(by_description) == set(DESCRIPTIONS.values()), 'wrong PR directory')
    return {key: by_description[text] for key, text in DESCRIPTIONS.items()}


async def stop_provider(owner, tree, identities):
    result = await owner.result('mcp_config.provider_stop')
    require(result['state'] == 'stopped' and result['enabled'] is True and not result['error'],
            'provider did not stop')
    await drive.eventually(lambda: tree.settled(identities), 'provider generation survived')
    require(not await catalog(owner) and tree.cold(), 'stopped tools still available')
    return {key: result[key] for key in ('state', 'enabled', 'error')}


async def chat(port, model):
    async with drive.websockets.connect(f'ws://{drive.HOST}:{port}/ws', proxy=None) as ws:
        conn = drive.Conn(ws)
        hello = await conn.call('connect', {'client_type': 'cli'})
        require('result' in hello, 'agent connection refused')
        session = model.case['session']
        sent = await conn.call('chat.send', {'message': MESSAGE, 'session_key': session, 'stream': True})
        run_id = sent['result']['run_id']
        model.events.insert(0, {'type': 'chat.send', 'session_key': session, 'run_id': run_id})
        method, params = await conn.terminal(run_id, seconds=45)
        model.events.append({'type': method, 'run_id': (params or {}).get('run_id')})


def fingerprint(value):
    return hashlib.sha256(value.encode()).hexdigest()


def pr_result(output, target=None):
    data = business_result(output, target)
    known = {**EXPECTED, 'head': 'h1', 'run': 'r1'}
    for key, value in data.items():
        if value not in (EXPECTED[key], known[key]):
            data[key] = '[redacted]' if isinstance(value, str) else type(value)()
    text = json.dumps(data)
    if target is not None:
        header, _, footer = output['content'][0]['text'].split('\n')
        text = '\n'.join((header, text, footer))
    return {'content': [{'type': 'text', 'text': text}]}


def pr_schema(schema):
    if collapsed_schema(schema):
        return schema
    fields = {key: {'type': schema['properties'][key]['type']} for key in ('repository', 'pr')}
    return {'type': schema['type'], 'required': schema['required'], 'properties': fields}


def replay_result(name, content):
    output = json.loads(content)
    if name == 'tool_search':
        return {'query': output['query'], 'count': output['count'],
                'results': [{'name': hit['name'], 'parameters': pr_schema(hit['parameters'])}
                            for hit in output['results']]}
    if name == 'get_tool_schema':
        return {'name': output['name'], 'found': output['found'], 'parameters': pr_schema(output['parameters'])}
    return pr_result(output, name)


def projected_event(event):
    kind = event['type']
    fields = {
        'chat.send': ('session_key', 'run_id'),
        'stream.run_complete': ('run_id',),
        'tool_use': ('id', 'name', 'input'),
        'barrier': ('request',),
        'stopped': ('settled',),
    }[kind]
    projected = {'type': kind}
    for key in fields:
        projected[key] = fingerprint(event[key]) if key in ('session_key', 'run_id') else event[key]
    if kind == 'stopped':
        projected['result'] = {key: event['result'][key] for key in ('state', 'enabled', 'error')}
    return projected


def save_evidence(path, model, traffic, summary):
    calls = {event['id']: event['name'] for event in model.events if event['type'] == 'tool_use'}
    case = {**model.case, 'session': fingerprint(model.case['session'])}
    events = [projected_event(event) for event in model.events]
    rounds = []
    for body in model.requests:
        messages = [{'role': 'user', 'text_sha256': fingerprint(message_text(body))}]
        for block in blocks(body):
            role = 'assistant' if block['type'] == 'tool_use' else 'user'
            fields = ('type', 'id', 'name', 'input') if role == 'assistant' else (
                'type', 'tool_use_id', 'content', 'is_error')
            safe = {key: block[key] for key in fields if key in block}
            if role == 'user':
                name = calls[block['tool_use_id']]
                if block.get('is_error'):
                    safe['content'] = block['content'].partition(': ')[0] + ': ' + name
                else:
                    safe['content'] = json.dumps(replay_result(name, block['content']))
            messages.append({'role': role, 'content': [safe]})
        tools = [{'name': t['name'], 'input_schema': pr_schema(t['input_schema'])
                  if t['name'] == case['target'] else {}} for t in body['tools']]
        rounds.append({'tools': tools, 'messages': messages})
    service = []
    for row in traffic:
        item = {'method': row['method']}
        if row['method'] == 'tools/call':
            item['params'] = {key: row['params'][key] for key in ('name', 'arguments')}
            item['result'] = pr_result(row['result'])
        service.append(item)
    data = {'summary': summary, 'case': case, 'requests': rounds, 'traffic': service, 'events': events}
    if summary.get('status') != 'failed':
        fields = {'tool_search': 'search_result_bytes', 'get_tool_schema': 'schema_result_bytes',
                  case['target']: 'target_result_bytes'}
        measured = data['measurements'] = dict.fromkeys(fields.values(), 0)
        measured['tools_bytes'] = [snapshot(body['tools'], case['target'])['tools_bytes'] for body in model.requests]
        for block in blocks(model.requests[-1]):
            if block['type'] == 'tool_result':
                measured[fields[calls[block['tool_use_id']]]] = len(block['content'].encode())
    path.write_text(json.dumps(data, ensure_ascii=False))


def load_evidence(path):
    return unpack_evidence(json.loads(path.read_text()))


def unpack_evidence(data):
    for request in data['requests']:
        messages = request['messages']
        require(messages and messages[0] == {'role': 'user', 'text_sha256': fingerprint(MESSAGE)},
                'missing fixed message digest')
        messages[0] = {'role': 'user', 'content': MESSAGE}
    return data['case'], data['requests'], data['traffic'], data['events'], data.get('measurements')


def save_process(root, ingress, rows):
    first = rows[0]
    process = {'parsed': ingress.parsed, 'entries': ingress.entries,
               'summary': verify_process(ingress.entries, ingress.parsed, rows),
               **{key: first[key] for key in ('bridge', 'startup_s', 'warmup_s')}}
    (root / f'ingress-{first["id"]}.json').write_text(json.dumps(process))


def process_groups():
    cases = matrix()
    while cases:
        count = 2 if cases[0]['kind'] == 'cold' else 1
        yield cases[:count]
        cases = cases[count:]


def replay_matrix(root):
    try:
        return _replay_matrix(root)
    except (KeyError, IndexError, TypeError, ValueError, AttributeError) as error:
        raise AssertionError('missing or malformed matrix evidence') from error


def _replay_matrix(root):
    rows = []
    require({p.stem for p in root.glob('pr-*.json')} == {case['id'] for case in matrix()},
            'missing or unexpected case file')
    require({p.stem for p in root.glob('ingress-*.json')} == {f'ingress-{g[0]["id"]}' for g in process_groups()},
            'missing or unexpected process file')
    for group in process_groups():
        process = json.loads((root / f'ingress-{group[0]["id"]}.json').read_text())
        bridge = process['bridge']
        require(bridge.keys() == DESCRIPTIONS.keys() and len(set(bridge.values())) == len(bridge),
                'invalid bridge names')
        for case in group:
            data = json.loads((root / f'{case["id"]}.json').read_text())
            expected = {**case, 'session': fingerprint(case['session']), 'target': bridge['pr_checks']}
            require(same_record(data['case'], expected), 'wrong matrix case or session')
            require(isinstance(data.get('measurements'), dict), 'missing wire measurements')
            row = verify_case(*unpack_evidence(data))
            row.update(status='passed', bridge=bridge)
            if case['kind'] != 'hot':
                row.update(startup_s=process['startup_s'], warmup_s=process['warmup_s'])
            require(same_record(row, data['summary']), 'wrong case summary')
            rows.append(row)
        totals = verify_process(process['entries'], process['parsed'], rows[-len(group):])
        require(same_record(totals, process['summary']), 'wrong process summary')
    return rows


def diagnose_round(body, target):
    try:
        row = snapshot(body['tools'], target)
        row['names'] = [n for n in row['names'] if n in (target, 'tool_search', 'get_tool_schema')]
    except (AssertionError, KeyError, TypeError, ValueError):
        row = {'target': 'invalid'}
    try:
        history = blocks(body)
    except (AssertionError, KeyError, TypeError, ValueError):
        return {**row, 'history': 'invalid'}
    row['results'] = [{'error': bool(block.get('is_error')), 'bytes': len(str(block.get('content')).encode())}
                      for block in history if block['type'] == 'tool_result']
    return row


def service_name(row):
    method = row['method']
    if method == 'tools/call':
        name = row['params'].get('name')
        return name if name in DESCRIPTIONS else '[redacted]'
    return method if method in PROTOCOL else '[redacted]'


def failure(model, stage, error, traffic):
    while isinstance(error, ExceptionGroup):
        error = error.exceptions[0]
    row = {k: v for k, v in model.case.items() if k != 'session'}
    row.update(status='failed', stage=stage, error=type(error).__name__,
               events=[event['type'] for event in model.events],
               rounds=[diagnose_round(body, row.get('target')) for body in model.requests],
               service=[service_name(t) for t in traffic])
    if isinstance(error, ScenarioError) or (stage == 'verify' and isinstance(error, AssertionError)):
        row['reason'] = str(error)
    return row


async def run_pair(root, gateway, provider, cases) -> list[dict]:
    rows = []
    model = Model(cases[0])
    ingress = Ingress()
    completed = []
    interrupted = None
    stage = 'startup'
    offset = 0
    runtime = root / 'runtime' / cases[0]['id']
    started = monotonic()
    try:
        async with AsyncExitStack() as stack:
            stack.enter_context(patch.object(drive, 'fixture_config', fixture_config))
            stack.push_async_callback(drive.clean_orphans, [(runtime, {str(provider)})])
            handlers = await stack.enter_async_context(asyncio.TaskGroup())

            def handle(reader, writer):
                handlers.create_task(serve_model(reader, writer, ingress))

            server = await stack.enter_async_context(await asyncio.start_server(handle, drive.HOST, 0))
            port = drive.free_port()
            configure(runtime, port, provider, server.sockets[0].getsockname()[1], cases[0])
            pid = await stack.enter_async_context(drive.gateway(runtime, gateway, port, os.devnull))
            owner = await stack.enter_async_context(drive.connected(drive.HOST, port, {'client_type': 'cli'}))
            warmup = monotonic()
            stage = ingress.phase = 'directory'
            tree = drive.Tree(runtime, pid, [provider])
            await drive.start(owner, provider)
            names = bridge_names(await catalog(owner))
            identities = await drive.eventually(lambda: tree.owned(provider), 'missing stdio tree')
            require(not any(t['method'] == 'tools/call' for t in drive.read_traffic(runtime)),
                    'business call during warmup')
            ready = monotonic()

            async def stop():
                return await stop_provider(owner, tree, identities)

            for case in cases:
                stage = ingress.phase = 'chat'
                model = ingress.model = Model({**case, 'target': names['pr_checks']}, stop)
                await chat(port, model)
                ingress.model = None
                ingress.phase = 'between'
                traffic = drive.read_traffic(runtime)[offset:]
                if case['kind'] == 'revoked':
                    require(tree.cold(), 'stale call reactivated provider')
                else:
                    require(tree.owned(provider) == identities, 'provider generation changed')
                completed.append((model, traffic))
                offset += len(traffic)
            stage = ingress.phase = 'shutdown'
        require(not any(t['method'] == 'tools/call' for t in drive.read_traffic(runtime)[offset:]),
                'business call after completion')
    except (ExceptionGroup, OSError, AssertionError) as error:
        traffic = drive.read_traffic(runtime)[offset:]
        if completed and completed[-1][0] is model:
            traffic = completed.pop()[1] + traffic
        interrupted = stage, model, traffic, error
    try:
        for model, traffic in completed:
            stage = 'verify'
            summary = verify_case(model.case, model.requests, traffic, model.events)
            summary.update(status='passed', bridge=names)
            if not rows:
                summary.update(startup_s=warmup - started, warmup_s=ready - warmup)
            stage = 'evidence'
            save_evidence(root / f'{model.case["id"]}.json', model, traffic, summary)
            rows.append(summary)
        if interrupted:
            stage, model, traffic, error = interrupted
            raise error
        stage = 'ingress'
        save_process(root, ingress, rows)
    except (ExceptionGroup, OSError, AssertionError) as error:
        if stage == 'ingress':
            rows.pop()
        (root / f'ingress-{cases[0]["id"]}.json').write_text(json.dumps({
            'parsed': ingress.parsed, 'entries': ingress.entries}))
        row = failure(model, stage, error, traffic)
        path = root / f'{row["id"]}.json'
        if stage == 'verify' and row.get('reason') == 'incorrect model or service PR result':
            save_evidence(path, model, traffic, row)
        else:
            path.write_text(json.dumps({'summary': row}))
        rows.append(row)
    return rows


async def run(root, gateway, provider):
    for group in process_groups():
        rows = await run_pair(root, gateway, provider, group)
        if rows[-1]['status'] != 'passed':
            return 1
    replay_matrix(root)
    return 0


def launch(root, gateway, provider):
    runtime = root / 'runtime'
    runtime.mkdir()
    command = ['bwrap', '--die-with-parent', '--unshare-net', '--ro-bind', '/', '/', '--dev', '/dev', '--proc', '/proc',
               '--bind', str(root), str(root), '--tmpfs', str(runtime), '--clearenv',
               '--setenv', 'HOME', str(runtime), '--setenv', 'TMPDIR', str(runtime),
               '--setenv', 'LANG', 'C.UTF-8', '--setenv', 'PATH', os.defpath,
               '--chdir', str(HERE), '--', sys.executable, '-B', '-c',
               ('import asyncio, sys, baseline; from pathlib import Path; '
                'sys.exit(asyncio.run(baseline.run(*map(Path, sys.argv[1:]))))'),
               str(root), str(gateway), str(provider)]
    return subprocess.run(command, check=False).returncode


def main():
    parser = argparse.ArgumentParser(description='Run isolated Gateway PR checks against staged binaries.')
    parser.add_argument('--gateway', type=Path, required=True)
    parser.add_argument('--provider', type=Path, required=True, help='aleph-mcp-provider beside manifest.json')
    parser.add_argument('--work-dir', type=Path, required=True, help='trusted directory inside the checkout')
    parser.add_argument('--keep', action='store_true', help='retain redacted evidence after success')
    args = parser.parse_args()
    work = args.work_dir.resolve()
    if not work.is_relative_to(HERE.parents[1]):
        parser.error('--work-dir must be in the checkout')
    work.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix='pr-baseline-', dir=work))
    install = root / 'install'
    reason = 'prerequisite'
    try:
        if drive is None:
            raise ModuleNotFoundError('websockets')
        source = drive.executable(args.provider)
        if not isinstance(json.loads(source.with_name('manifest.json').read_text()), dict):
            raise TypeError('expected a provider manifest object')
        if not shutil.which('bwrap') or not hasattr(os, 'pidfd_open'):
            raise RuntimeError('requires Linux pidfd and bubblewrap')
        gateway = drive.stage_gateway(args.gateway, install)
        provider_root = install / 'aleph-providers/mcp'
        provider = drive.stage_provider(source, provider_root)
        (provider_root / 'default-revision').write_text(provider.parent.name + '\n')
        code = launch(root, gateway, provider)
        reason = 'earlier_failure' if any(root.glob('pr-*.json')) else 'sandbox'
    except (ModuleNotFoundError, OSError, TypeError, ValueError, RuntimeError) as error:
        reason = type(error).__name__
        code = 2
    finally:
        if install.exists():
            shutil.rmtree(install)
    for case in matrix():
        path = root / f'{case["id"]}.json'
        if path.exists():
            row = json.loads(path.read_text())['summary']
        else:
            row = {'id': case['id'], 'status': 'not_run', 'reason': reason}
        print(json.dumps(row, ensure_ascii=False), flush=True)
        if row['status'] != 'passed':
            code = code or 1
    if args.keep or code:
        print(f'Evidence: {root}', file=sys.stderr)
    else:
        shutil.rmtree(root)
    return code


if __name__ == '__main__':
    sys.exit(main())
