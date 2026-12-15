"""Alternate fresh servers for the same four-mode Auto workload. Requires websockets >= 15."""
import argparse
import json
import platform
import time
import traceback
from pathlib import Path

import auto_mode_gateway as gateway
import websockets
from mode_profiles_bench import distribution, sha256

# Each replay has one cold and four warm model-routed turns plus fallback and manual turns.
PAIRS = 8


def order_for(index):
    return ('before', 'after') if index % 2 == 0 else ('after', 'before')


def timing(rows):
    return {key: distribution(row[key] for row in rows if row.get(key) is not None)
            for key in ('first_ms', 'routing_ms', 'submit_to_router_ms', 'submit_to_execution_ms',
                        'prompt_bytes', 'routing_prompt_bytes', 'tool_bytes')}


def matched(pairs):
    complete = [pair for pair in pairs if not any(run['error'] for run in pair.values())]
    summary = {'complete_pairs': len(complete), 'failed_pairs': len(pairs) - len(complete)}
    for side in ('before', 'after'):
        runs = [pair[side] for pair in complete]
        cold = [run['turns'][0] for run in runs]
        warm = [row for run in runs for row in run['turns'][1:]]
        summary[side] = {
            'ready_ms': distribution(run['ready_ms'] for run in runs),
            'cold': timing(cold), 'warm': timing(warm),
            'warm_model': timing([row for row in warm if row['reason'] == 'model']),
            'warm_fallback': timing([row for row in warm if row['reason'] == 'invalid_output']),
            'warm_manual': timing([row for row in warm if not row['reason']]),
        }
    return summary


def replay(server, directory, run, web):
    turns, calls, chunks = run['turns'], [], {}
    timestamps = {}

    def reply(body):
        now = time.monotonic()
        messages = str(body['messages'])
        route = 'Available modes:' in messages and 'Context JSON:' in messages
        calls.append((route, body))
        if route:
            timestamps['router'] = now
            return gateway.TURNS[len(turns)][2]
        if 'Usage mode:' in str(body.get('system')):
            timestamps['execution'] = now
        return 'fixture answer'

    def observe(frame):
        params = frame.get('params', {})
        if frame['method'] == 'stream.response_chunk' and params.get('delta'):
            chunks.setdefault(params['run_id'], time.monotonic())

    started = time.monotonic()
    with gateway.desktop_core(server, directory, reply, observe, timed_turns=turns, web=web) as (rpc, *_):
        run['ready_ms'] = (time.monotonic() - started) * 1000

        def call(method, params):
            if method == 'chat.send':
                timestamps.clear()
                timestamps['submit'] = time.monotonic()
            return rpc(method, params)

        call.read_frame = rpc.read_frame
        for row in gateway.replay(call, chunks, calls, baseline=False):
            # Router request arrival and execution request arrival bracket Core's decision.
            for stage in (('router', 'execution') if row['eligible'] else ('execution',)):
                row[f'submit_to_{stage}_ms'] = (timestamps[stage] - timestamps['submit']) * 1000
            turns.append(row)
        assert len(turns) == len(gateway.TURNS)


def save(path, data):
    path.write_text(json.dumps(data, indent=2) + '\n', encoding='utf-8')


def benchmark(before, after, output, *, web=False):
    output.mkdir(parents=True, exist_ok=True)
    servers = {'before': before, 'after': after}
    metadata = {
        'platform': platform.platform(), 'python': platform.python_version(),
        'websockets': websockets.__version__, 'transport': 'web-v1' if web else 'desktop-ipc',
        'server_sha256': {side: sha256(server) for side, server in servers.items()},
        'fixture_sha256': {path.name: sha256(path) for path in (
            Path(__file__), Path(gateway.__file__), gateway.QA / 'mode_profiles_bench.py',
            gateway.QA / 'nsh_s3_chat/fixture_provider.py', gateway.QA / 'nsh_s2_shell/desktop_ipc.py',
            gateway.QA / 'gateway_network_access.py', gateway.QA / 'model_usage_gateway.py')},
        'workload': gateway.TURNS, 'model': 'scripted', 'pairs': PAIRS,
    }
    pairs = []
    for index in range(PAIRS):
        pair = {}
        for side in order_for(index):
            directory = output / f'{index:02}-{side}'
            directory.mkdir()
            run = pair[side] = {'index': index, 'side': side, 'turns': [], 'error': None}
            try:
                replay(servers[side], directory, run, web)
            except Exception as error:  # noqa: BLE001 - retain failures and finish the other side.
                trace = traceback.extract_tb(error.__traceback__)
                frames = [f'{Path(site.filename).name}:{site.lineno}' for site in trace]
                run.update(error=type(error).__name__, failure_site=frames[-1], failure_path=frames)
                if isinstance(error, ValueError) and trace[-1].name == 'attach_route_timings':
                    run['timer_failure'] = str(error)
            save(directory / 'run.json', run)
            print(directory.name, len(run['turns']), 'turns', run['error'] or 'ok', flush=True)
        pairs.append(pair)
        summary = {**metadata, **matched(pairs)}
        save(output / 'summary.json', summary)
    return summary


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('before', type=Path)
    parser.add_argument('after', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--web', action='store_true', help='Use paired Web v1 instead of Desktop IPC')
    args = parser.parse_args()
    if not __debug__:
        parser.error('replay requires Python assertions')
    result = benchmark(args.before.resolve(strict=True), args.after.resolve(strict=True),
                       args.output.resolve(), web=args.web)
    raise SystemExit(int(result['failed_pairs'] != 0 or result['complete_pairs'] != PAIRS))
