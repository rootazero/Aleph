#!/usr/bin/env python3
"""Capture reproducible context requests over Desktop IPC and paired Web v1."""
import argparse
import asyncio
import hashlib
import json
import os
from pathlib import Path
import sys
from threading import Barrier, Event, local
import time
from unittest.mock import patch

import websockets

import auto_mode_gateway as gateway
from auto_mode_dual import Rpc, SET, assert_state, edit, wait_state


FIXTURE = {
    'model': 'qa-s3-model', 'mode': 'work', 'reply': 'Fixture response.',
    'tools': [['qa_raw_write', 'file_write'], ['qa_raw_read', 'file_read']],
    'short': 'Context short probe.',
    'long': 'Context long probe.\n' + ''.join(f'Line {i}: keep this record.\n' for i in range(1800)),
    'unicode': 'Context Unicode probe. Write then read the fixture file.',
    'steering': 'Context steering probe. Wait for my correction.',
    'correction': 'Correction: keep the latest constraint.',
    'path': 'context-layers.txt', 'content': '原文🙂 café 雪山\n' * 1800,
}


def encode(value):
    return json.dumps(value, sort_keys=True, ensure_ascii=False, separators=(',', ':')).encode()


def rss_kib(pid):
    for line in Path(f'/proc/{pid}/status').read_text().splitlines():
        if line.startswith('VmHWM:'):
            return int(line.split()[1])
    raise RuntimeError('Core peak RSS unavailable')


async def exercise(rpc, port, timings, steering, release):
    async def desktop(method, params):
        return await asyncio.to_thread(rpc, method, params)

    def toggle(enabled):
        state = 'disabled' if enabled else 'ready'
        item = assert_state(wait_state(rpc, state), not enabled, not enabled, state)
        receipt = rpc(SET, {**edit(item, enabled), 'idempotency_key': f'context-{enabled}'})
        assert receipt['outcome'] == 'applied', receipt
        wait_state(rpc, 'ready' if enabled else 'disabled')

    async def send(client, case):
        timings[case] = {'start_ns': time.monotonic_ns(), 'transport': 'ipc' if client is desktop else 'web'}
        sent = await client('chat.send', {'message': FIXTURE[case], 'mode': FIXTURE['mode'], 'stream': True})
        key = sent['session_key']
        if case == 'steering':
            try:
                assert await asyncio.to_thread(steering.wait, 15), 'no live steering request'
                timings[case]['correction_ns'] = time.monotonic_ns()
                await client('chat.send', {'session_key': key, 'message': FIXTURE['correction'], 'stream': True})
            finally:
                release.set()
        async with asyncio.timeout(60):
            while True:
                history = await client('chat.history', {'session_key': key})
                if not history['active_run'] and any(
                    m['role'] == 'assistant' and m.get('run_id') == sent['run_id']
                    for m in history['messages']
                ):
                    break
                await asyncio.sleep(.1)
        timings[case]['end_ns'] = time.monotonic_ns()
        return key

    wait_state(rpc, 'disabled')
    await send(desktop, 'short')
    toggle(True)
    ticket = rpc('gateway.ticket.create', {})['ticket']
    async with websockets.connect(f'ws://127.0.0.1:{port}/ws', proxy=None) as ws:
        web = Rpc(ws).result
        await web('connect', {'client_type': 'panel', 'bootstrap_ticket': ticket,
                              'device_id': 'context-qa', 'device_name': 'Context QA'})
        keys = await asyncio.gather(send(desktop, 'long'), send(web, 'unicode'))
        assert keys[0] != keys[1]
        toggle(False)
        await asyncio.wait_for(ws.wait_closed(), timeout=5)
        assert ws.close_code == 1001
    await send(desktop, 'steering')


def run(binary, output, baseline):
    output.mkdir(parents=True, exist_ok=True)
    inputs = encode(FIXTURE)
    (output / 'fixture.json').write_bytes(inputs)
    requests, timings = [], {}
    steering, release, overlap = Event(), Event(), Barrier(2, timeout=15)
    first_pair = {'long', 'unicode'}
    current = local()
    install = gateway.install

    def provider(*args, **kwargs):
        server = install(*args, **kwargs, tool_turn=tool_turn)
        handler = server.RequestHandlerClass
        post = handler.do_POST

        def measure(request):
            current.size = int(request.headers['content-length'])
            post(request)

        handler.do_POST = measure
        return server

    def reply(body):
        received = time.monotonic_ns()
        messages = str(body['messages'])
        case = next((key for key in ('short', 'long', 'unicode', 'steering', 'correction')
                     if FIXTURE[key].splitlines()[0] in messages), 'auxiliary')
        current.case = case
        assert body['model'] == FIXTURE['model']
        requests.append({'case': case, 'received_ns': received, 'bytes': current.size, 'payload': body})
        if 'Usage mode:' in str(body.get('system')):
            if case in first_pair:
                first_pair.remove(case)
                overlap.wait()
            if case == 'steering' and not steering.is_set():
                steering.set()
                assert release.wait(20), 'steering timeout'
        return FIXTURE['reply']

    def tool_turn(messages, tools):
        write, read = FIXTURE['tools']
        if current.case == 'unicode' and {write[1], read[1]} <= tools:
            history = str(messages)
            if write[0] not in history:
                return *write, {'file_path': FIXTURE['path'], 'content': FIXTURE['content']}
            if read[0] not in history:
                return *read, {'path': FIXTURE['path']}

    with patch.object(gateway, 'install', provider), gateway.desktop_core(binary, output, reply) as fixture:
        rpc, home, process, port = fixture
        env = gateway.fixture_env(home)
        assert env['HOME'] == env['ALEPH_HOME'] == str(home)
        asyncio.run(exercise(rpc, port, timings, steering, release))
        peak = rss_kib(process.pid)
    (output / 'requests.json').write_bytes(encode(requests))
    assert set(timings) <= {r['case'] for r in requests}
    assert not first_pair, 'missing concurrent execution'
    assert any(b.get('tool_use_id') == FIXTURE['tools'][1][0] and '原文' in str(b.get('content'))
               for r in requests for m in r['payload']['messages'] if isinstance(m.get('content'), list)
               for b in m['content']), 'missing Unicode tool result'
    steering_seen = any(FIXTURE['correction'] in str(r['payload']['messages']) for r in requests)
    if not baseline:
        assert steering_seen, 'steering lost'
    report = {'baseline': baseline, 'command': [sys.executable, *sys.argv],
              'fixture_sha256': hashlib.sha256(inputs).hexdigest(), 'model': FIXTURE['model'],
              'profile': {'name': binary.parent.name, **{k: os.environ.get(k) for k in (
                  'CARGO_PROFILE_DEV_DEBUG', 'CARGO_INCREMENTAL', 'RUSTFLAGS')}},
              'peak_rss_kib': peak, 'timings': timings, 'requests': len(requests),
              'steering_seen': steering_seen, 'request_bytes': sum(r['bytes'] for r in requests),
              'token_source': 'scripted Anthropic fixture constants per response, not measured usage',
              'input_tokens': 100, 'output_tokens': 12, 'cache_read_tokens': 0, 'cache_write_tokens': 0}
    (output / 'results.json').write_text(json.dumps(report, indent=2))
    print(json.dumps(report))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--baseline', action='store_true')
    args = parser.parse_args()
    run(args.server.resolve(), args.output.resolve(), args.baseline)
