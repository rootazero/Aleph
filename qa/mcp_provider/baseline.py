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

import drive
from baseline_evidence import blocks, snapshot, verify_case
from baseline_fixture import (
    DESCRIPTIONS,
    MESSAGE,
    Model,
    ScenarioError,
    message_text,
    require,
    serve_model,
)


def matrix() -> list[dict]:
    groups = list(product((False, True), (True, False)))
    runs = [(d, c, k) for d, c in groups + groups[::-1] for k in ('cold', 'hot')]
    runs.extend((True, c, k) for c, k in product((True, False), ('miss', 'revoked')))
    return [{'id': f'pr-{i:02}', 'session': f'agent:main:qa-pr-{i:02}',
             'kind': kind, 'deferred': deferred, 'collapsed': collapsed}
            for i, (deferred, collapsed, kind) in enumerate(runs, 1)]


def fixture_config(root):
    return {'command': sys.executable, 'args': ['-B', str(drive.HERE / 'baseline_fixture.py'),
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


def save_evidence(path, model, traffic, summary):
    case = {**model.case, 'session': fingerprint(model.case['session'])}
    events = [{k: fingerprint(v) if k in ('session_key', 'run_id') else v for k, v in event.items()}
              for event in model.events]
    rounds = []
    for body in model.requests:
        messages = [{'role': 'user', 'text_sha256': fingerprint(message_text(body))}]
        for block in blocks(body):
            role = 'assistant' if block['type'] == 'tool_use' else 'user'
            fields = ('type', 'id', 'name', 'input') if role == 'assistant' else (
                'type', 'tool_use_id', 'content', 'is_error')
            safe = {key: block[key] for key in fields if key in block}
            messages.append({'role': role, 'content': [safe]})
        rounds.append({'tools': body['tools'], 'messages': messages})
    service = []
    for row in traffic:
        item = {'method': row['method']}
        if row['method'] == 'tools/call':
            item['params'] = {key: row['params'][key] for key in ('name', 'arguments')}
            item['result'] = row['result']
        service.append(item)
    data = {'summary': summary, 'case': case, 'requests': rounds, 'traffic': service, 'events': events}
    path.write_text(json.dumps(data, ensure_ascii=False))


def load_evidence(path):
    data = json.loads(path.read_text())
    for request in data['requests']:
        messages = request['messages']
        require(messages and messages[0] == {'role': 'user', 'text_sha256': fingerprint(MESSAGE)},
                'missing fixed message digest')
        messages[0] = {'role': 'user', 'content': MESSAGE}
    return data['case'], data['requests'], data['traffic'], data['events']


def diagnose_round(body, target):
    try:
        row = snapshot(body['tools'], target)
    except (AssertionError, KeyError, TypeError, ValueError):
        row = {'target': 'invalid'}
    try:
        history = blocks(body)
    except (AssertionError, KeyError, TypeError, ValueError):
        return {**row, 'history': 'invalid'}
    row['results'] = [{'error': bool(block.get('is_error')), 'bytes': len(str(block.get('content')).encode())}
                      for block in history if block['type'] == 'tool_result']
    return row


def failure(model, stage, error, traffic):
    while isinstance(error, ExceptionGroup):
        error = error.exceptions[0]
    row = {k: v for k, v in model.case.items() if k != 'session'}
    row.update(status='failed', stage=stage, error=type(error).__name__,
               events=[event['type'] for event in model.events],
               rounds=[diagnose_round(body, row.get('target')) for body in model.requests],
               service=[t['params'].get('name') if t['method'] == 'tools/call' else t['method']
                        for t in traffic])
    if isinstance(error, ScenarioError) or (stage == 'verify' and isinstance(error, AssertionError)):
        row['reason'] = str(error)
    return row


async def run_pair(root, gateway, provider, cases) -> list[dict]:
    rows = []
    model = Model(cases[0])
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
                handlers.create_task(serve_model(reader, writer, model))

            server = await stack.enter_async_context(await asyncio.start_server(handle, drive.HOST, 0))
            port = drive.free_port()
            configure(runtime, port, provider, server.sockets[0].getsockname()[1], cases[0])
            pid = await stack.enter_async_context(drive.gateway(runtime, gateway, port, os.devnull))
            owner = await stack.enter_async_context(drive.connected(drive.HOST, port, {'client_type': 'cli'}))
            warmup = monotonic()
            stage = 'directory'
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
                stage = 'chat'
                model = Model({**case, 'target': names['pr_checks']}, stop)
                await chat(port, model)
                traffic = drive.read_traffic(runtime)[offset:]
                if case['kind'] == 'revoked':
                    require(tree.cold(), 'stale call reactivated provider')
                else:
                    require(tree.owned(provider) == identities, 'provider generation changed')
                stage = 'verify'
                summary = verify_case(model.case, model.requests, traffic, model.events)
                summary.update(status='passed', bridge=names)
                if not rows:
                    summary.update(startup_s=warmup - started, warmup_s=ready - warmup)
                stage = 'evidence'
                save_evidence(root / f'{case["id"]}.json', model, traffic, summary)
                rows.append(summary)
                offset += len(traffic)
            stage = 'shutdown'
        require(not any(t['method'] == 'tools/call' for t in drive.read_traffic(runtime)[offset:]),
                'business call after completion')
    except (ExceptionGroup, OSError, AssertionError) as error:
        if stage == 'shutdown':
            rows.pop()
        row = failure(model, stage, error, drive.read_traffic(runtime)[offset:])
        (root / f'{row["id"]}.json').write_text(json.dumps({'summary': row}))
        rows.append(row)
    return rows


async def run(root, gateway, provider):
    cases = matrix()
    while cases:
        count = 2 if cases[0]['kind'] == 'cold' else 1
        rows = await run_pair(root, gateway, provider, cases[:count])
        if rows[-1]['status'] != 'passed':
            return 1
        cases = cases[count:]
    return 0


def launch(root, gateway, provider):
    runtime = root / 'runtime'
    runtime.mkdir()
    command = ['bwrap', '--die-with-parent', '--unshare-net', '--ro-bind', '/', '/', '--dev', '/dev', '--proc', '/proc',
               '--bind', str(root), str(root), '--tmpfs', str(runtime), '--clearenv',
               '--setenv', 'HOME', str(runtime), '--setenv', 'TMPDIR', str(runtime),
               '--setenv', 'LANG', 'C.UTF-8', '--setenv', 'PATH', os.defpath,
               '--chdir', str(drive.HERE), '--', sys.executable, '-B', '-c',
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
    if not work.is_relative_to(drive.HERE.parents[1]):
        parser.error('--work-dir must be in the checkout')
    work.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix='pr-baseline-', dir=work))
    install = root / 'install'
    reason = 'prerequisite'
    try:
        if not shutil.which('bwrap') or not hasattr(os, 'pidfd_open'):
            raise RuntimeError('requires Linux pidfd and bubblewrap')
        gateway = drive.stage_gateway(args.gateway, install)
        provider_root = install / 'aleph-providers/mcp'
        provider = drive.stage_provider(args.provider, provider_root)
        (provider_root / 'default-revision').write_text(provider.parent.name + '\n')
        code = launch(root, gateway, provider)
        reason = 'earlier_failure' if any(root.glob('pr-*.json')) else 'sandbox'
    except (OSError, ValueError, RuntimeError) as error:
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
