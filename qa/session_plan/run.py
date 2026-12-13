"""Run synthetic session-plan controls against an isolated release Gateway."""

import argparse
from collections import deque
from contextlib import contextmanager, nullcontext
import json
import os
from pathlib import Path
import sys
import tempfile
import time
from urllib.request import urlopen

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))


def snapshots():
    plans = {}
    for case in ('0', '1', '4', '5', '100', '1000', 'all_done', 'objective_only'):
        size = {'all_done': 1000, 'objective_only': 0}.get(case, case)
        items = [{'number': n + 1, 'text': f'QA step {n + 1}',
                  'status': 'completed' if case == 'all_done' else 'pending'}
                 for n in range(int(size))]
        if items and case != 'all_done':
            items[-1]['status'] = 'in_progress'
        plans[case] = dict(objective=None if case == '0' else 'QA objective', items=items,
                           complete=case == 'all_done')
    return plans


def parse_control(receipts, restored, before, after, injection, observed=None):
    latest = max(receipts, key=lambda r: r[1])[2]
    stale = None
    displayed = latest
    if observed is not None:
        stale = 0
        version = -1
        for (source, seq, _), visible in zip(receipts, observed, strict=True):
            if source not in ('tool', 'trace'):
                raise ValueError(source)
            if seq < version and visible != displayed:
                stale += 1
            displayed = visible
            version = max(seq, version)
    return dict(final_done=sum(i['status'] == 'completed' for i in displayed['items']),
                stale_overwrites=stale, clear_injection=injection,
                retained_after_failed_clear=(before == after and restored == latest) if injection == 'failed' else None)


@contextmanager
def gateway(server, out, *, dual=False, web=None, root=None):
    from gateway_network_access import boot, native_endpoint
    from nsh_s2_shell.run import fixture_port, write_config
    from nsh_s3_chat.fixture_provider import install
    os.environ.setdefault('RUSTUP_HOME', str(Path.home() / '.rustup'))
    os.environ.setdefault('CARGO_HOME', str(Path.home() / '.cargo'))
    script = deque()

    def step(messages, tools):
        if 'scratchpad' in tools and script and 'QA_SESSION_PLAN' in json.dumps(messages):
            return script.popleft()

    directory = nullcontext(root) if root is not None else tempfile.TemporaryDirectory(prefix='qa-plan-', dir='/tmp')
    with directory as folder:
        root = Path(folder)
        home = root / 'home'
        home.mkdir(mode=0o700, exist_ok=True)
        port = fixture_port()
        write_config(home, port, web, tls_enabled=False)
        if dual:
            config = home / 'config.toml'
            config.write_text(config.read_text().replace('[gateway]\n', '[gateway]\nnetwork_enabled = true\n', 1))
        provider = install(home, root / 'ready', root / 'release', root / 'release',
                           out / 'provider.log', tool_turn=step)
        normal_error = provider.handle_error

        def report_error(request, address):
            if not isinstance(sys.exc_info()[1], (ConnectionResetError, BrokenPipeError)):
                normal_error(request, address)

        provider.handle_error = report_error
        try:
            options = ('--desktop-shutdown-stdin', '--desktop-ipc-auto', '--desktop-local') if dual else ()
            with boot(server, home, out, 'gateway', '--bind', '127.0.0.1', '--port', str(port), *options) as (process, log):
                deadline = time.monotonic() + 60
                while process.poll() is None and time.monotonic() < deadline:
                    try:
                        with urlopen(f'http://127.0.0.1:{port}/health', timeout=1):
                            break
                    except OSError:
                        time.sleep(.1)
                else:
                    raise RuntimeError(f'Gateway not ready, see {log}')
                if dual:
                    endpoint = native_endpoint(server, home, process)
                    (root / 'endpoint').write_text(str(endpoint))
                yield f'ws://127.0.0.1:{port}/ws', root, script
        finally:
            provider.shutdown()
            provider.server_close()



def rpc(ws, method, params, request):
    ws.send(json.dumps(dict(jsonrpc='2.0', method=method, params=params, id=request)))
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        msg = json.loads(ws.recv(timeout=deadline - time.monotonic()))
        if msg.get('id') == request:
            if 'error' in msg:
                raise RuntimeError(msg['error'])
            return msg['result']
    raise TimeoutError(method)


@contextmanager
def session(url):
    from websockets.sync.client import connect
    with connect(url, proxy=None, max_size=None, open_timeout=8) as ws:
        rpc(ws, 'connect', {'client_info': {'name': 'qa-session-plan'}}, 1)
        yield ws


def turn(url, script, actions, marker, frames, key=None):
    with session(url) as ws:
        script.extend((f'qa_{marker}_{n}', 'scratchpad', action) for n, action in enumerate(actions))
        params = dict(message=f'QA_SESSION_PLAN {marker}', stream=True, mode='work')
        if key:
            params['session_key'] = key
        sent = rpc(ws, 'chat.send', params, 2)
        started, receipts = {}, []
        deadline = time.monotonic() + 40
        while time.monotonic() < deadline:
            raw = ws.recv(timeout=deadline - time.monotonic(), decode=False)
            at = time.monotonic_ns()
            frame = json.loads(raw)
            method, p = frame.get('method'), frame.get('params', {})
            if p.get('run_id') != sent['run_id']:
                continue
            if frames:
                print(raw.decode(), file=frames, flush=True)
            if method == 'stream.tool_start' and p.get('tool_name') == 'scratchpad':
                started[p['tool_id']] = at
            if method == 'stream.tool_end' and p['tool_id'] in started:
                result = p['result']
                output = result
                if result.get('success') and not result['output'].startswith('[Full output persisted:'):
                    output = json.loads(result['output'])
                receipts.append((output, at - started.pop(p['tool_id']), len(raw)))
            if method == 'stream.run_error':
                raise RuntimeError(p)
            if method == 'stream.run_complete':
                if script or len(receipts) != len(actions):
                    raise RuntimeError(f'Expected {len(actions)} scratchpad receipts, got {len(receipts)}')
                return sent['session_key'], receipts
        raise TimeoutError(marker)


def history(url, key):
    with session(url) as ws:
        return rpc(ws, 'chat.history', {'session_key': key}, 2).get('plan')


def write_samples(fixture, trials, *, only=None, restore=False):
    url, _, script = fixture
    for case, plan in snapshots().items():
        if only is not None and case != only:
            continue
        expected = [{'text': i['text'], 'status': i['status']} for i in plan['items']]
        action = dict(action='set_plan', items=expected, value=plan['objective'])
        for trial in range(trials):
            start = time.monotonic_ns()
            elapsed, size, error = None, 0, None
            try:
                key, results = turn(url, script, [action], f'{case}_{trial}', None)
                receipt, elapsed, size = results[0]
                if not receipt.get('success'):
                    raise ValueError(receipt.get('error', 'Rejected tool call'))
                snapshot = receipt.get('snapshot')
                if snapshot is None and receipt.get('output', '').startswith('[Full output persisted:'):
                    snapshot = history(url, key)
                items = [{'text': i['text'], 'status': i['status']} for i in snapshot['items']]
                if items != expected or snapshot.get('objective') != plan['objective']:
                    raise ValueError('Committed snapshot differs from scripted input')
            except Exception as exc:
                error = f'{type(exc).__name__}: {exc}'
                script.clear()
            yield dict(case=case, phase='write_receipt', trial=trial, elapsed_ns=elapsed or time.monotonic_ns() - start,
                       wire_bytes=size, error=error)
            if restore:
                start = time.monotonic_ns()
                if not error:
                    try:
                        loaded = history(url, key)
                        if loaded != (snapshot if expected or plan['objective'] else None):
                            raise ValueError('Restored plan differs from receipt')
                    except Exception as exc:
                        error = f'{type(exc).__name__}: {exc}'
                yield dict(case=case, phase='reconnect_history', trial=trial,
                           elapsed_ns=time.monotonic_ns() - start, wire_bytes=0, error=error)


def control(server, out):
    out.mkdir(exist_ok=True, parents=True)
    actions = [dict(action='set_plan', value='QA objective', items=['QA step 1']),
               dict(action='complete_item', item_index=0)]
    with gateway(server, out, dual=True) as (url, root, script), (out / 'frames.jsonl').open('w') as frames:
        key, results = turn(url, script, actions, 'write', frames)
        initial, final = (row[0]['snapshot'] for row in results)
        if history(url, key) != final:
            raise ValueError('History did not restore the receipt')
        path, = root.rglob('scratchpad.md')
        before = path.read_bytes()
        (out / 'before.md').write_bytes(before)
        mode = path.parent.stat().st_mode
        try:
            path.parent.chmod(0o500)
            _, clear = turn(url, script, [dict(action='clear')], 'clear', frames, key)
        finally:
            path.parent.chmod(mode)
        after = path.read_bytes()
        (out / 'after.md').write_bytes(after)
        error = clear[0][0].get('error') or ''
        rejected = not clear[0][0]['success']
        injection = 'failed' if rejected and 'permission denied' in error.lower() else 'unsupported'
        if rejected and injection == 'unsupported':
            raise RuntimeError(f'Unexpected clear failure: {error}')
        restored = history(url, key)
        (out / 'restored.json').write_text(json.dumps(restored))
        reversed_receipts = [('trace', 2, final), ('tool', 1, initial)]
        (out / 'reversed.json').write_text(json.dumps(reversed_receipts, indent=2))
        result = parse_control(reversed_receipts, restored, before, after, injection)
        result['ordering_source'] = 'synthetic reversed fixture, client injection unsupported'
        if result['final_done'] != 1 or len(final['items']) != 1 or initial['items'][0]['status'] != 'pending':
            raise ValueError('Expected one task changing from pending to completed')
        result['clear_receipt'] = clear[0][0]
        (out / 'control.json').write_text(json.dumps(result, indent=2) + '\n')
        return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--case', required=True, choices=('control', 'live', 'views'))
    parser.add_argument('--root', required=True, type=Path)
    parser.add_argument('--out', required=True, type=Path)
    args = parser.parse_args()
    server = args.root.resolve() / 'target/release/aleph-server'
    if args.case == 'live':
        from live import verify
        result = verify(server, args.out)
    elif args.case == 'views':
        from views import verify
        result = verify(args.root.resolve(), args.out)
    else:
        result = control(server, args.out)
    print(json.dumps(result, indent=2))


if __name__ == '__main__':
    main()
