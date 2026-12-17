"""Run synthetic session-plan controls against an isolated release Gateway."""

import argparse
import hashlib
from collections import Counter, deque
from contextvars import ContextVar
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
def profile(root=None):
    directory = nullcontext(root) if root is not None else tempfile.TemporaryDirectory(prefix='qa-plan-')
    from ipc_profile import ipc_tmpdir
    with directory as folder, ipc_tmpdir(folder) as tmpdir:
        yield Path(folder), tmpdir


def stop_measured(process, path):
    if process.poll() is not None:
        raise RuntimeError('Core exited before measurement ended')
    process.terminate()
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        pid, status, stats = os.wait4(process.pid, os.WNOHANG)
        if pid:
            process.returncode = os.waitstatus_to_exitcode(status)
            unit = 1 if sys.platform == 'darwin' else 1024
            path.write_text(json.dumps(dict(pid=pid, peak_rss_bytes=stats.ru_maxrss * unit,
                                            exit_code=process.returncode)))
            return
        time.sleep(.02)
    raise TimeoutError('Core shutdown')


@contextmanager
def gateway(server, out, *, web=None, root=None, measure_peak=False, tool_turn=None):
    from gateway_network_access import boot, native_endpoint
    from nsh_s2_shell.run import fixture_port, write_config
    from nsh_s3_chat.fixture_provider import install
    os.environ.setdefault('RUSTUP_HOME', str(Path.home() / '.rustup'))
    os.environ.setdefault('CARGO_HOME', str(Path.home() / '.cargo'))
    script = Script()
    script.tool_turn = tool_turn

    def step(messages, tools):
        if script.tool_turn is not None:
            return script.tool_turn(messages, tools)
        if 'scratchpad' in tools and script and 'QA_SESSION_PLAN' in json.dumps(messages):
            return script.popleft()

    with profile(root) as (root, tmpdir):
        home = root / 'home'
        home.mkdir(mode=0o700, exist_ok=True)
        port = fixture_port()
        write_config(home, port, web, tls_enabled=False)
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
            options = ('--desktop-shutdown-stdin', '--desktop-ipc-auto', '--desktop-local')
            with boot(server, home, out, 'gateway', '--bind', '127.0.0.1', '--port', str(port), *options, tmpdir=tmpdir) as (process, log):
                deadline = time.monotonic() + 60
                while process.poll() is None and time.monotonic() < deadline:
                    try:
                        with urlopen(f'http://127.0.0.1:{port}/health', timeout=1):
                            break
                    except OSError:
                        time.sleep(.1)
                else:
                    raise RuntimeError(f'Gateway not ready, see {log}')
                endpoint = native_endpoint(server, home, process)
                (root / 'endpoint').write_text(str(endpoint))
                (out / 'pid').write_text(str(process.pid))
                if sys.platform == 'darwin' and not endpoint.resolve().is_relative_to(tmpdir.resolve()):
                    raise ValueError('IPC endpoint escaped its private directory')
                yield f'ws://127.0.0.1:{port}/ws', root, script
                if measure_peak and hasattr(os, 'wait4'):
                    stop_measured(process, out / 'peak.json')
        finally:
            provider.shutdown()
            provider.server_close()



class Script(deque):
    instance = None


_history = ContextVar('outgoing_history', default=None)


@contextmanager
def history_sends():
    counts = Counter()
    token = _history.set(counts)
    try:
        yield counts
    finally:
        _history.reset(token)


def rpc(ws, method, params, request, *, sizes=None, timing=None):
    sent = time.monotonic_ns()
    ws.send(json.dumps(dict(jsonrpc='2.0', method=method, params=params, id=request)))
    if method == 'chat.history' and (counts := _history.get()) is not None:
        counts[params['session_key']] += 1
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        raw = ws.recv(timeout=deadline - time.monotonic())
        received = time.monotonic_ns()
        msg = json.loads(raw)
        if msg.get('id') == request:
            if timing is not None:
                timing.update(receive_ns=received - sent, decode_ns=time.monotonic_ns() - received)
            if sizes is not None:
                sizes.append(raw)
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


def turn(url, script, actions, marker, frames, key=None, *, meta=None):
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
            if isinstance(frames, list):
                frames.append(raw)
            elif frames:
                print(raw.decode(), file=frames, flush=True)
            if method == 'stream.tool_start' and p.get('tool_name') == 'scratchpad':
                started[p['tool_id']] = at
            if method == 'stream.tool_end' and p['tool_id'] in started:
                if meta is not None:
                    meta.update(run_id=sent['run_id'], tool_id=p['tool_id'])
                result = p['result']
                output = result
                if result.get('success') and not result['output'].startswith('[Full output persisted:'):
                    output = json.loads(result['output'])
                if meta is not None:
                    meta['end_decode_ns'] = time.monotonic_ns() - at
                receipts.append((output, at - started.pop(p['tool_id']), len(raw)))
            if method == 'stream.run_error':
                raise RuntimeError(p)
            if method == 'stream.run_complete':
                if script or len(receipts) != len(actions):
                    raise RuntimeError(f'Expected {len(actions)} scratchpad receipts, got {len(receipts)}')
                if meta is not None:
                    meta['terminal_bytes'] = len(raw)
                    summary = p['summary']
                    meta['terminal'] = {k: summary[k] for k in ('plan', 'plan_stamp') if k in summary}
                return sent['session_key'], receipts
        raise TimeoutError(marker)


def history(url, key):
    with session(url) as ws:
        return rpc(ws, 'chat.history', {'session_key': key}, 2).get('plan')


def verify_plan(expected, actual):
    if expected != actual:
        raise ValueError('Plan differs from the scripted objective, completion, numbers or items')


def check_restore(expected, revision, instance, history, prior_calls, expected_calls):
    if prior_calls != expected_calls:
        raise ValueError('Unexpected pre-read')
    if not instance or history.get('plan_stamp') != dict(instance_id=instance, revision=revision):
        raise ValueError('Unexpected instance or revision')
    if 'plan' not in history:
        raise ValueError('Missing history plan')
    verify_plan(expected, history['plan'])


def control_instance(url, script):
    if script.instance is None:
        key, _ = turn(url, script, [], 'instance_control', None)
        with session(url) as ws:
            h = rpc(ws, 'chat.history', dict(session_key=key), 2)
        instance = h['plan_stamp']['instance_id']
        check_restore(None, '0', instance, h, 0, 0)
        script.instance = instance
    return script.instance


def check_terminal(meta, expected, stamp, spill):
    from live import observe_plan
    terminal = meta.pop('terminal')
    meta['terminal_plan'] = bool(terminal)
    if spill and not terminal:
        return
    # A clear has no receipt snapshot but legacy terminals require an explicit empty one.
    if expected is None:
        expected = dict(items=[], complete=False)
    if observe_plan(None, terminal) != dict(plan=expected, plan_stamp=stamp):
        raise ValueError('Terminal differs from scripted snapshot and stamp')


def matched_prefix(messages, key):
    if [m['role'] for m in messages] != ['user', 'tool', 'tool', 'assistant']:
        raise ValueError('Missing or reordered prefix')
    user, invocation, result, reply = messages
    call = invocation['tool_call']
    answer = '会话主题已更新为: QA'
    if (user['content'] != '/rename QA' or invocation['content'] or call != result['tool_call']
            or call['name'] != 'session_rename' or call['status'] != 'succeeded'
            or not call['run_id'] or call['run_id'] != reply.get('run_id') or reply['content'] != answer
            or json.loads(result['content']) != dict(message=answer, session_key=key, topic='QA')):
        raise ValueError('Different prefix identity or content')
    size = len(json.dumps(messages, ensure_ascii=False, separators=(',', ':')).encode())
    if size != 970:
        raise ValueError(f'Prefix size drift: {size}')
    return dict(messages=4, bytes=size, content_bytes=sum(len(m['content'].encode()) for m in messages))


def wait_prefix_window():
    # Whole seconds lose four RFC3339 bytes per row. Schedule only the untimed
    # seed command away from rollover. Never retry or normalize a short row.
    phase = time.time_ns() % 1_000_000_000
    if not 50_000_000 <= phase < 800_000_000:
        time.sleep((50_000_000 - phase) % 1_000_000_000 / 1e9)


def prepare_prefix(url, root, key):
    # Only the new disposable session is eligible. Do not pre-read chat.history.
    path = root / 'home/data/sessions' / key / 'transcript.jsonl'
    if not path.resolve().is_relative_to(root.resolve()) or not path.is_file():
        raise ValueError('Missing isolated seed transcript')
    with session(url) as ws:
        cleared = rpc(ws, 'chat.clear', dict(session_key=key), 2)
        if cleared['session_key'] != key or not cleared['cleared'] or not cleared['events_retired']:
            raise ValueError('Failed to retire seed messages')
        wait_prefix_window()
        sent = rpc(ws, 'chat.send', dict(session_key=key, message='/rename QA', stream=True, mode='work'), 3)
        if sent['session_key'] != key:
            raise ValueError('Wrong prefix session')
        deadline = time.monotonic() + 10
        while (remaining := deadline - time.monotonic()) > 0:
            frame = json.loads(ws.recv(timeout=remaining))
            payload = frame.get('params', {})
            if payload.get('run_id') == sent['run_id'] and frame['method'] == 'stream.run_complete':
                if payload['summary']['final_response'] != '会话主题已更新为: QA':
                    raise ValueError('Unexpected prefix response')
                break
        else:
            raise TimeoutError('Prefix command')
    # Completion can precede the transcript. This barrier belongs only to untimed setup.
    while time.monotonic() < deadline:
        lines = path.read_bytes().splitlines()
        if len(lines) == 4 and lines[-1].endswith(b'}'):
            rows = list(map(json.loads, lines))
            if rows[-1]['role'] == 'assistant' and rows[-1]['content'] == '会话主题已更新为: QA':
                return cleared['events_retired']
        time.sleep(.005)
    raise TimeoutError('Incomplete prefix on disk')


def sample_input(case, workload):
    if workload.startswith('matched_'):
        kind = workload.removeprefix('matched_')
        if case != '1000' or kind not in ('first', 'changed', 'identical'):
            raise ValueError(workload)
        prefix, action, plan, _ = sample_input(case, kind)
        prefix = prefix or dict(action='set_plan', items=[])
        inputs = [prefix, 'chat.clear', '/rename QA', action]
        return prefix, action, plan, hashlib.sha256(json.dumps(inputs, sort_keys=True).encode()).hexdigest()
    plan = snapshots()[case]
    action = dict(action='set_plan', value=plan['objective'],
                  items=[dict(text=i['text'], status=i['status']) for i in plan['items']])
    prefix = None if workload == 'first' else action.copy()
    if workload == 'changed':
        prefix['value'] = 'QB objective'
    elif workload == 'clear':
        action, plan = dict(action='clear'), snapshots()['0']
    elif workload not in ('identical', 'first'):
        raise ValueError(workload)
    if not plan['objective']:
        del plan['objective']
    digest = hashlib.sha256(json.dumps([prefix, action], sort_keys=True).encode()).hexdigest()
    return prefix, action, plan, digest


def write_samples(fixture, trials, *, only=None, restore=False, workload='first', recovery='legacy', offset=0):
    if recovery not in ('legacy', 'first_read') or (recovery == 'first_read' and not restore):
        raise ValueError(recovery)
    url, root, script = fixture
    instance = control_instance(url, script)
    for case in ([only] if only else snapshots()):
        prefix, action, expected, digest = sample_input(case, workload)
        visible = None if not expected['items'] and not expected.get('objective') else expected
        for trial in range(offset, offset + trials):
            meta = dict(case=case, trial=trial, digest=digest, workload=workload, recovery=recovery,
                        history_calls=0, spill=False)
            with history_sends() as counts:
                yield from measure_turn(url, script, meta, prefix, action, expected, visible,
                                        instance, counts, restore, root)


def measure_turn(url, script, meta, prefix, action, expected, visible, instance, counts, restore, root):
    from live import TOPIC, data
    elapsed, size, error, key = None, 0, None, None
    case, trial, workload = (meta[k] for k in ('case', 'trial', 'workload'))
    matched = workload.startswith('matched_')
    workload = workload.removeprefix('matched_')
    revision = '2' if workload in ('clear', 'changed') or (matched and workload == 'first') else '1'
    stamp = dict(instance_id=instance, revision=revision)
    start = time.monotonic_ns()
    try:
        with session(url) as feed:
            rpc(feed, 'events.subscribe', {'topics': [TOPIC]}, 2)
            if prefix:
                target = f'agent:main:pre{trial:04d}' if matched else None
                if matched and (root / 'home/data/sessions' / target).exists():
                    raise ValueError('Seed session already exists')
                key, seed = turn(url, script, [prefix], f'seed_{case}_{trial}', None, target)
                if not seed[0][0].get('success'):
                    raise ValueError('Seed write failed')
                initial = dict(snapshots()[case], objective=prefix['value']) if prefix['items'] else None
                receive_change(feed, key, initial, dict(stamp, revision='1'), data)
                if matched:
                    from payload import bindings
                    bound = bindings(root)
                    if key != target or key not in bound:
                        raise ValueError('Missing prefix binding')
                    meta['binding_count'] = len(bound)
                    meta['retired'] = prepare_prefix(url, root, key)
            actual, results = turn(url, script, [action], f'{case}_{trial}', None, key, meta=meta)
            if key and actual != key:
                raise ValueError('Session changed during edit')
            key = meta['session'] = actual
            receipt, elapsed, size = results[0]
            verify_start = time.monotonic_ns()
            if not receipt.get('success'):
                raise ValueError(receipt.get('error', 'Rejected tool call'))
            meta['spill'] = receipt.get('output', '').startswith('[Full output persisted:')
            snapshot = None if workload == 'clear' else expected
            if not meta['spill']:
                verify_plan(snapshot, receipt.get('snapshot'))
                if receipt['plan_stamp'] != stamp:
                    raise ValueError('Unexpected receipt stamp')
            check_terminal(meta, snapshot, stamp, meta['spill'])
            meta['validate_ns'] = time.monotonic_ns() - verify_start
            if workload != 'identical':
                meta['event_bytes'] = receive_change(feed, key, visible, stamp, data)
        prior = int(meta['spill'] and meta['recovery'] == 'legacy')
        if prior:
            with session(url) as ws:
                before = rpc(ws, 'chat.history', {'session_key': key}, 2)
            check_restore(visible, revision, instance, before, counts[key] - 1, 0)
        if counts[key] != prior:
            raise ValueError('Unexpected pre-read')
    except Exception as exc:
        error = f'{type(exc).__name__}: {exc}'
        script.clear()
    yield dict(meta, phase='write_receipt', elapsed_ns=elapsed or time.monotonic_ns() - start,
               wire_bytes=size, history_calls=counts[key], error=error)
    if restore:
        sizes, timing = [], {}
        start = time.monotonic_ns()
        if not error:
            try:
                with session(url) as ws:
                    timing['connect_ns'] = time.monotonic_ns() - start
                    loaded = rpc(ws, 'chat.history', {'session_key': key}, 2, sizes=sizes, timing=timing)
                    closing = time.monotonic_ns()
                validating = time.monotonic_ns()
                timing['close_ns'] = validating - closing
                check_restore(visible, revision, instance, loaded, counts[key] - 1, prior)
                if matched:
                    meta['prefix_shape'] = matched_prefix(loaded['messages'][:4], key)
                meta['stamp'] = loaded['plan_stamp']
                timing['validate_ns'] = time.monotonic_ns() - validating
            except Exception as exc:
                error = f'{type(exc).__name__}: {exc}'
        yield dict(meta, phase='reconnect_history', elapsed_ns=time.monotonic_ns() - start,
                   wire_bytes=sum(len(raw.encode()) for raw in sizes), history_calls=counts[key],
                   history_timing=timing, error=error)


def receive_change(feed, key, plan, stamp, data):
    deadline = time.monotonic() + 10
    while (remaining := deadline - time.monotonic()) > 0:
        raw = feed.recv(timeout=remaining, decode=False)
        if (event := data(json.loads(raw))) is not None:
            if event != dict(session_key=key, plan=plan, plan_stamp=stamp):
                raise ValueError('Wrong session, plan or event stamp')
            return len(raw)
    raise TimeoutError('Missing plan event')


def control(server, out):
    out.mkdir(exist_ok=True, parents=True)
    actions = [dict(action='set_plan', value='QA objective', items=['QA step 1']),
               dict(action='complete_item', item_index=0)]
    with gateway(server, out) as (url, root, script), (out / 'frames.jsonl').open('w') as frames:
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
    parser.add_argument('--case', required=True, choices=('control', 'live', 'views', 'web-tui', 'panel-timing', 'in-process'))
    parser.add_argument('--client', choices=('native', 'web'))
    parser.add_argument('--relaunch-delay', type=int, choices=(0, 61), default=0)
    parser.add_argument('--items', choices=(6, 1000), type=int)
    parser.add_argument('--root', required=True, type=Path)
    parser.add_argument('--out', required=True, type=Path)
    args = parser.parse_args()
    server = args.root.resolve() / 'target/release/aleph-server'
    if args.case == 'live':
        from live import verify
        result = verify(server, args.out)
    elif args.case == 'in-process':
        from terminal_latency import in_process
        if not args.items:
            parser.error('in-process requires --items')
        result = in_process(server, server.with_name('aleph-tui'), args.items, args.out.resolve())
    elif args.case == 'panel-timing':
        from views import panel_timing
        if not args.client or not args.items:
            parser.error('panel-timing requires --client and --items')
        result = panel_timing(args.root.resolve(), args.out, args.items, args.client, args.relaunch_delay)
    elif args.case in ('views', 'web-tui'):
        from views import verify
        result = verify(args.root.resolve(), args.out, native=args.case == 'views')
    else:
        result = control(server, args.out)
    print(json.dumps(result, indent=2))


if __name__ == '__main__':
    main()
