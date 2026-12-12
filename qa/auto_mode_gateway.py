#!/usr/bin/env python3
"""Replay over standalone Desktop IPC with a loopback Anthropic fixture. Requires websockets >= 15."""
import argparse
from contextlib import contextmanager
import json
from pathlib import Path
import sys
import tempfile
from threading import Event
import time

QA = Path(__file__).resolve().parent
sys.path.insert(0, str(QA / 'nsh_s2_shell'))
from desktop_ipc import desktop_rpc
from run import fixture_port, write_config
sys.path.insert(0, str(QA / 'nsh_s3_chat'))
from fixture_provider import install
from gateway_network_access import boot, native_endpoint
from gateway_network_live import stop_core, wait_state

# Text, explicit selection, scripted routing answer, expected execution, memory override.
TURNS = [
    ('Sketch a profile page', None, 'design', 'design', None),
    ('继续', None, 'design', 'design', 'on'),
    ('Implement the change in Rust', None, 'code', 'code', None),
    ('Write a report', None, 'work', 'work', None),
    ('Explain this', None, 'invalid', 'chat', 'off'),
    ('Fix the test', 'work', None, 'work', None),
    ('Continue', None, None, 'work', None),
    ('Explain mutexes', 'auto', 'chat', 'chat', None),
]


def replay(call, chunks, calls, baseline):
    key = None
    for index, (text, choice, response, expected, memory) in enumerate(TURNS):
        params = {'message': text, 'stream': True}
        if key:
            params['session_key'] = key
        if memory:
            params['memory'] = memory
        if choice and not (baseline and choice == 'auto'):
            params['mode'] = choice
        if baseline:
            response, expected = None, 'work'
        calls.clear()
        start = time.monotonic()
        result = call('chat.send', params)
        key = result['session_key']
        run_id = result['run_id']
        while run_id not in chunks:
            if time.monotonic() - start > 15:
                raise TimeoutError(f'No text for {text}')
            call.read_frame('stream.response_chunk')
        first_ms = round(1000 * (chunks[run_id] - start), 2)
        while time.monotonic() - start < 20:
            history = call('chat.history', {'session_key': key})
            if not history['active_run'] and any(
                row.get('run_id') == run_id and row['role'] == 'assistant'
                for row in history['messages']
            ):
                break
            time.sleep(0.1)
        else:
            raise TimeoutError(f'No completion for {text}')
        session = history['session']
        route = session.get('mode_route')
        decisions = [b for routed, b in calls if routed]
        executions = [b for _, b in calls if 'Usage mode:' in str(b.get('system'))]
        assert len(decisions) == int(response is not None), (text, len(decisions), route)
        assert len(executions) == 1 and 'Usage mode: ' + expected in str(executions[0]['system']), text
        if not baseline:
            assert session.get('default_mode') == 'auto', session.get('default_mode')
            assert session['last_run']['run_id'] == run_id
        if decisions:
            decision = decisions[0]
            assert not decision.get('tools') and decision['max_tokens'] == 128
            assert decision['tool_choice'] == {'type': 'none'}
            assert decision['model'] == executions[0]['model']
            reason = 'invalid_output' if response == 'invalid' else 'model'
            assert route == dict(mode=expected, reason=reason, run_id=run_id), route
            assert session.get('mode') == ('auto' if choice == 'auto' else None)
            context = json.loads(decision['messages'][0]['content'].split('Context JSON: ', 1)[1])
            assert context['current'] == text
            previous = (context['previous_user'], context['previous_answer'], context['previous_mode'])
            if 1 <= index <= 3:
                assert previous == (TURNS[index-1][0], 'fixture answer', TURNS[index-1][3]), previous
            else:
                assert previous == (None, None, None), previous
        else:
            assert route is None
            if index >= 5:
                assert session.get('mode') == expected
        tools = executions[0].get('tools', [])
        schema = json.dumps(tools, separators=(',', ':'), ensure_ascii=False).encode()
        yield dict(text=text, first_ms=first_ms, route=route, saved=session.get('mode'),
                   calls=len(decisions), tools=len(tools), tool_bytes=len(schema), mode=expected)


def exercise_interrupts(call, calls, chunks, started, release):
    for cancel in (True, False):
        calls.clear()
        started.clear()
        release.clear()
        start = time.monotonic()
        sent = call('chat.send', {'message': 'Hold this classification', 'mode': 'auto', 'stream': True})
        key, run_id = sent['session_key'], sent['run_id']
        try:
            assert started.wait(5), 'no routing request'
            if cancel:
                result = call('chat.abort', {'session_key': key, 'run_id': run_id})
                assert result['aborted'], result
            else:
                while run_id not in chunks and time.monotonic() - start < 12:
                    call.read_frame('stream.response_chunk')
            while time.monotonic() - start < 12:
                history = call('chat.history', {'session_key': key})
                if not history['active_run'] and (cancel or run_id in chunks):
                    break
                time.sleep(0.2)
            else:
                raise TimeoutError('run still active')
            assert sum(routed for routed, _ in calls) == 1
            executions = [body for _, body in calls if 'Usage mode:' in str(body.get('system'))]
            if cancel:
                assert not executions and run_id not in chunks
            else:
                assert len(executions) == 1 and 'Usage mode: chat' in str(executions[0]['system'])
                assert history['session']['mode_route'] == dict(mode='chat', reason='timeout', run_id=run_id)
            print(dict(case='cancel' if cancel else 'timeout', executions=len(executions),
                       elapsed_ms=round((time.monotonic() - start) * 1000, 2)), flush=True)
        finally:
            release.set()


@contextmanager
def desktop_profile(output, reply):
    output.mkdir(parents=True, exist_ok=True)
    failures = []

    def checked_reply(body):
        try:
            return reply(body)
        except Exception as error:
            # A request thread cannot fail the driver by raising directly.
            failures.append(error)
            return 'fixture error'

    with tempfile.TemporaryDirectory(prefix='aleph-auto-') as folder:
        root = Path(folder)
        home = root / 'home'
        home.mkdir(mode=0o700)
        port = fixture_port()
        write_config(home, port, None, tls_enabled=False)
        config = home / 'config.toml'
        config.write_text(config.read_text().replace('[gateway]\n', '[gateway]\nnetwork_enabled = false\n'))
        release = root / 'release'
        release.touch()
        provider = install(home, root / 'ready', release, release, output / 'provider.log', reply_for=checked_reply)
        try:
            yield home, port
        finally:
            provider.shutdown()
            provider.server_close()
            if failures:
                raise failures[0]


@contextmanager
def start_desktop(server, home, output, observe=None, *, name='desktop'):
    with boot(server, home, output, name, '--desktop-ipc-auto', '--desktop-local',
              '--desktop-shutdown-stdin') as (process, _):
        endpoint = native_endpoint(server, home, process)
        with desktop_rpc(endpoint, name='auto-mode-qa', observe_event=observe) as call:
            wait_state(call, 'disabled')
            yield call, process
        stop_core(process)


@contextmanager
def desktop_core(server, output, reply, observe=None):
    with desktop_profile(output, reply) as (home, port), \
            start_desktop(server, home, output, observe) as (call, process):
        yield call, home, process, port


def run(server, output, baseline, interrupts):
    calls, chunks, receipts = [], {}, []
    started, unblock = Event(), Event()

    def reply(body):
        serialized = json.dumps(body['messages'], ensure_ascii=False)
        route = 'Available modes:' in serialized and 'Context JSON:' in serialized
        calls.append((route, body))
        if route and len(receipts) == len(TURNS):
            started.set()
            return None if unblock.wait(12) else 'code'
        return TURNS[len(receipts)][2] if route else 'fixture answer'

    def observe(frame):
        data = frame.get('params', {})
        if frame['method'] == 'stream.response_chunk' and data.get('delta'):
            chunks.setdefault(data['run_id'], time.monotonic())

    with desktop_core(server, output, reply, observe) as (call, *_):
        for row in replay(call, chunks, calls, baseline):
            receipts.append(row)
            print(row, flush=True)
        if interrupts:
            exercise_interrupts(call, calls, chunks, started, unblock)
    (output / 'receipt.json').write_text(json.dumps(receipts, indent=2))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('output', type=Path)
    variants = parser.add_mutually_exclusive_group()
    variants.add_argument('--interrupts', action='store_true', help='Also hold classification during cancellation and timeout')
    variants.add_argument('--baseline', action='store_true', help='Expect the former Work default and omit unsupported Auto')
    args = parser.parse_args()
    run(args.server.resolve(), args.output, args.baseline, args.interrupts)
