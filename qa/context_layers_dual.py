"""Capture reproducible context requests over Desktop IPC and paired Web v1."""
import argparse
import asyncio
import hashlib
import json
import math
import re
import time
from contextlib import asynccontextmanager
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Barrier, Event, local
from unittest.mock import patch

import auto_mode_gateway as gateway
import websockets
from auto_mode_dual import SET, Rpc, assert_state, edit, wait_state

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


PROGRESS_FIELDS = {
    'session_key',
    'run_id',
    'request_id',
    'phase',
    'version',
    'before_tokens',
    'after_tokens',
    'estimated',
    'saved_tokens',
    'reason',
    'continued',
}
TOPICS = ['stream.agent_trace', 'stream.tool_start']
NEEDLE = 'alephrecoverymarker'
ORIGINAL = NEEDLE + ' ' + '原文🙂 café 雪山 ' * 128 + 'End of record.'
SUMMARY_PROMPT = 'Summarize the following conversation transcript in at most '


def validate_trace(trace):
    run = trace['ipc_run']
    assert run and run == trace['web_observed_run'], 'different active runs'
    assert trace['side_effects'] == 1, 'missing or replayed write'
    assert trace['post_shutdown_ipc'] and trace['post_restart_ipc'], 'IPC continuation missing'
    assert trace['off_reason'] == 'disabled' and trace['off_summary_calls'] == 0, 'off mode failed'
    assert trace['summary_calls'] == 1, 'missing or repeated summary'
    assert trace['original_bytes'] and trace['recovered_bytes'] == trace['original_bytes'], 'original changed'
    assert trace['other_session_progress'] is None, 'cross-session progress'
    assert trace['ipc'] == trace['web'], 'different progress across transports'
    events = trace['ipc']
    assert [(p['phase'], p['continued']) for p in events] == [
        ('queued', False),
        ('running', False),
        ('committed', False),
        ('committed', True),
    ], 'missing, duplicate or stale progress'
    commit = events[2]
    assert commit['request_id'] and isinstance(commit['version'], int) and commit['version'] > 0
    assert commit['saved_tokens'] > 0
    assert commit['before_tokens'] - commit['after_tokens'] == commit['saved_tokens']
    assert events[3] == dict(commit, continued=True)
    for i, row in enumerate(events + [trace['reconnect'], trace['restart']]):
        assert row and row.keys() == PROGRESS_FIELDS, 'missing or unsafe progress'
        assert row['estimated'] is True and row['reason'] is None
        assert row['session_key'] == trace['session_key'] and row['request_id'] == commit['request_id']
        assert row['run_id'] == (run if i < 4 else None)
        assert row['version'] == (None if i < 2 else commit['version'])
        if i < 2:
            assert all(row[k] is None for k in ('before_tokens', 'after_tokens', 'saved_tokens'))
        if i >= 4:
            assert row['phase'] == 'committed' and row['continued'] is False
            assert row['saved_tokens'] == commit['saved_tokens']
            assert row.get('before_tokens') is None and row.get('after_tokens') is None


def toggle(rpc, enabled):
    state = 'disabled' if enabled else 'ready'
    item = assert_state(wait_state(rpc, state), not enabled, not enabled, state)
    receipt = rpc(SET, {**edit(item, enabled), 'idempotency_key': f'context-{enabled}-{time.monotonic_ns()}'})
    assert receipt['outcome'] == 'applied', receipt['outcome']
    wait_state(rpc, 'ready' if enabled else 'disabled')


class Observation:
    def __init__(self):
        self.progress = []
        self.starts = []
        self.times = []

    def observe(self, frame):
        params = frame.get('params') or {}
        topic = params.get('topic', frame.get('method'))
        data = params.get('data', params)
        if topic == 'stream.tool_start':
            self.starts.append((data['run_id'], data['tool_id'], data['tool_name']))
        if topic == 'stream.chat_tool' and data['change']['kind'] == 'started':
            self.starts.append((data['run_id'], data['tool_call_id'], data['change']['display_name']))
        if topic == 'stream.agent_trace' and data['event']['kind'] == 'context_progress':
            row = data['event']['progress']
            assert data['run_id'] == row['run_id']
            if row['phase'] == 'window':
                assert row.keys() <= PROGRESS_FIELDS | {'omitted'}
                assert all(isinstance(pair, list) and len(pair) == 2 and all(type(n) is int and n >= 0 for n in pair)
                           and pair[0] <= pair[1] for pair in row.get('omitted', []))
            else:
                assert row.keys() <= PROGRESS_FIELDS
            self.progress.append(row)
            self.times.append(time.monotonic_ns())


@asynccontextmanager
async def paired(rpc, port, observation):
    class Observed(websockets.ClientConnection):
        async def recv(self, *args, **kwargs):
            data = await super().recv(*args, **kwargs)
            observation.observe(json.loads(data))
            return data

    ticket = rpc('gateway.ticket.create', {})['ticket']
    async with websockets.connect(f'ws://127.0.0.1:{port}/ws', proxy=None, create_connection=Observed) as ws:
        web = Rpc(ws)
        await web.result(
            'connect',
            {
                'client_type': 'panel',
                'bootstrap_ticket': ticket,
                'device_id': 'context-qa',
                'device_name': 'Context QA',
            },
        )
        await web.result('events.subscribe', {'topics': TOPICS})
        yield web


def result_for(messages, call_id, *, unsupported=False):
    for message in reversed(messages):
        if isinstance(message['content'], list):
            for block in message['content']:
                if block.get('tool_use_id') == call_id:
                    if unsupported:
                        assert block.get('is_error') and 'unknown variant `set_mode`' in block['content']
                        return 'unsupported'
                    assert not block.get('is_error'), f'{call_id} rejected'
                    return json.loads(block['content'])
    raise AssertionError(f'no result for {call_id}')


class Script:
    """Drive tools only on the main model request, never on auxiliary calls."""

    def __init__(self, baseline):
        self.baseline = baseline
        self.phase = 'seed'
        self.step = 0
        self.requests = []
        self.failure = None
        self.held = Event()
        self.release = Event()
        self.recovered = None
        self.mode_result = None
        self.runs = {}
        self.local = local()
        self.windows = []
        self.no_usage = 0

    def response_mode(self, body):
        if not self.local.main or self.baseline:
            return
        if self.phase == 'compact' and self.step >= 3 and body.get('stream'):
            self.no_usage += 1
            return 'no_usage'
        if self.phase == 'window':
            matches = re.findall(r'History omitted: original rows (\d+)–(\d+)\.', str(body['messages']))
            self.windows.append([[int(a), int(b)] for a, b in matches])
            if len(self.windows) == 1:
                return 'overflow'


    def reply(self, body):
        assert body['model'] == FIXTURE['model']
        summary = SUMMARY_PROMPT in str(body['messages'])
        self.local.main = bool(body.get('tools')) and not summary
        self.requests.append(
            {'case': self.phase, 'summary': summary, 'main': self.local.main, 'received_ns': time.monotonic_ns()}
        )
        if self.local.main and self.phase == 'compact' and not self.held.is_set():
            self.held.set()
            assert self.release.wait(15), 'Web status timeout'
        return 'Retain the recovery fixture.' if summary else FIXTURE['reply']

    def tool_turn(self, messages, tools):
        if not self.local.main or self.failure:
            return
        try:
            step = self.next_tool(messages)
            if step:
                assert step[1] in tools, f'{step[1]} unavailable'
                self.step += 1
                return step
        except (AssertionError, AttributeError, LookupError, TypeError, ValueError) as exc:
            # Surface provider thread failures on the RPC driver.
            self.failure = exc

    def next_tool(self, messages):
        if self.phase == 'tail' and not self.baseline:
            if self.step == 0:
                return 'qa_locate', 'ctx_search', {'source': 'history', 'query': NEEDLE, 'limit': 5}
            hits = result_for(messages, 'qa_locate')['results'][0]['hits']
            (seq,) = {int(h['source'].split(':')[1]) for h in hits if h['source'].startswith('user:')}
            self.span = [seq, seq]
        if self.phase == 'compact':
            if self.step == 0:
                return 'qa_write', 'file_write', {'file_path': 'context-once.txt', 'content': 'exactly once'}
            if self.step == 1:
                assert result_for(messages, 'qa_write')['bytes_written'] == len('exactly once')
                if self.baseline:
                    return 'qa_compact', 'session_compact', {}
                return 'qa_status', 'context_status', {}
            if self.step == 2 and not self.baseline:
                status = result_for(messages, 'qa_status')
                assert self.span in status['ranges'], 'original outside eligible ranges'
                return 'qa_compact', 'session_compact', {'ranges': [self.span], 'revision': status['revision']}
            if self.step == (2 if self.baseline else 3):
                receipt = result_for(messages, 'qa_compact')
                if not self.baseline:
                    assert receipt['compacted'] > 0, 'no successful fold'
                return 'qa_read', 'file_read', {'path': 'context-once.txt'}
            assert 'exactly once' in result_for(messages, 'qa_read')['content']
        if self.phase == 'recover':
            if self.step == 0:
                return (
                    'qa_restore',
                    'session_decompress',
                    {'source': 'fold', 'to_seq': self.span[0], 'max_tokens': 4096},
                )
            page = result_for(messages, 'qa_restore')
            prefix = f'[user #{self.span[0]}]: '
            assert page['fold_id'] and not page['truncated'] and page['rendered'].startswith(prefix)
            self.recovered = page['rendered'][len(prefix) :].encode()
        if self.phase == 'off':
            if self.step == 0:
                return 'qa_disable', 'context_plugin', {'action': 'set_mode', 'mode': 'off'}
            if self.step == 1:
                if self.baseline:
                    self.mode_result = result_for(messages, 'qa_disable', unsupported=True)
                    return
                self.mode_result = result_for(messages, 'qa_disable')['mode']
                assert self.mode_result == 'off'
                return 'qa_disabled_fold', 'session_compact', {}
            assert 'context mode is off' in result_for(messages, 'qa_disabled_fold')['message']


def approve_off(rpc, key):
    for pending in rpc('exec.approvals.pending', {})['pending']:
        row = pending['record']
        if row.get('session_key') == key and row.get('tool_call_id') == 'qa_disable':
            assert row['command'] in (
                'context_plugin: action=set_mode mode=off',
                'context_plugin: mode=off action=set_mode',
            )
            result = rpc('exec.approval.resolve', {'id': row['id'], 'decision': 'allow-once'})
            assert result['ok'], 'context mode confirmation failed'
            return True
    return False


async def finish(rpc, sent, script, web=None):
    params = {'session_key': sent['session_key']}
    approved = False
    async with asyncio.timeout(45):
        while True:
            if script.failure:
                raise script.failure
            if script.phase == 'off' and not script.baseline and not approved:
                approved = await asyncio.to_thread(approve_off, rpc, sent['session_key'])
            history = await asyncio.to_thread(rpc, 'chat.history', params)
            if web:
                await web.result('chat.history', params)
            if not history['active_run'] and any(
                m['role'] == 'assistant' and m.get('run_id') == sent['run_id'] for m in history['messages']
            ):
                return True
            await asyncio.sleep(0.08)


def start(rpc, script, phase, message, key=None):
    script.phase, script.step = phase, 0
    params = {'message': message, 'mode': 'work', 'stream': True}
    if key:
        params['session_key'] = key
    sent = rpc('chat.send', params)
    script.runs[phase] = sent['run_id']
    assert not key or sent['session_key'] == key
    return sent


async def online(rpc, port, script, trace, ipc):
    # The first and last user messages are pinned. Target an interior message by its live sequence.
    seed = start(rpc, script, 'seed', 'Keep this initial instruction.')
    key = trace['session_key'] = seed['session_key']
    await finish(rpc, seed, script)
    await finish(rpc, start(rpc, script, 'original', ORIGINAL, key), script)
    await finish(rpc, start(rpc, script, 'tail', 'Keep the latest record verbatim.', key), script)
    toggle(rpc, True)
    observed = Observation()
    params = {'session_key': key, 'context_progress': True}
    async with paired(rpc, port, observed) as web:
        sent = start(rpc, script, 'compact', 'Write once, compact the recovery record, then read.', key)
        trace['ipc_run'] = sent['run_id']
        try:
            assert await asyncio.to_thread(script.held.wait, 15), 'no active request'
            trace['web_observed_run'] = (await web.result('chat.history', params))['active_run']
            assert trace['web_observed_run'] == sent['run_id']
        finally:
            script.release.set()
        await finish(rpc, sent, script, web)
        await web.result('chat.history', params)
        trace.update(
            ipc=ipc.progress.copy(),
            web=observed.progress,
            ipc_times_ns=ipc.times.copy(),
            web_times_ns=observed.times,
            web_tool_starts=observed.starts,
        )
        assert script.step == (3 if script.baseline else 4), 'incomplete scripted turn'
    reconnected = Observation()
    async with paired(rpc, port, reconnected) as web:
        history = await web.result('chat.history', params)
        trace['reconnect'] = history.get('context_progress')
        assert not reconnected.progress and not reconnected.starts, 'stale Web events after reconnect'
        toggle(rpc, False)
        await asyncio.wait_for(web.socket.wait_closed(), 5)
        assert web.socket.close_code == 1001
    trace['post_shutdown_ipc'] = await finish(rpc, start(rpc, script, 'offline', 'Continue offline.', key), script)
    return params


async def restarted(rpc, params, script, trace, ipc, port):
    trace['restart'] = rpc('chat.history', params).get('context_progress')
    sent = start(
        rpc, script, 'resume' if script.baseline else 'recover', 'Resume after restart.', params['session_key']
    )
    trace['post_restart_ipc'] = await finish(rpc, sent, script)
    other = start(rpc, script, 'isolation', 'An unrelated conversation.')
    await finish(rpc, other, script)
    assert other['session_key'] != params['session_key']
    history = rpc('chat.history', {'session_key': other['session_key'], 'context_progress': True})
    trace['other_session_progress'] = history.get('context_progress')
    off = start(rpc, script, 'off', 'Disable context and request compaction.', other['session_key'])
    await finish(rpc, off, script)
    trace['mode_result'] = script.mode_result
    if script.baseline:
        assert script.mode_result == 'unsupported'
    else:
        assert script.step == 2 and script.mode_result == 'off'
        events = ipc.progress[len(trace['ipc']) :]
        assert [row['phase'] for row in events] == ['queued', 'skipped'], 'unexpected post-commit progress'
        assert all(
            row['run_id'] == off['run_id']
            and row['session_key'] == other['session_key']
            and row['request_id'] == events[0]['request_id']
            for row in events
        )
        trace.update(off_reason=events[-1]['reason'], off_run=off['run_id'], off_progress=events)
        assert script.no_usage > 0, 'continuation never exercised missing provider usage'
        key = other['session_key']
        await finish(rpc, start(rpc, script, 'interior', FIXTURE['long'], key), script)
        toggle(rpc, True)
        observed = Observation()
        cursor = len(ipc.progress)
        async with paired(rpc, port, observed) as web:
            sent = start(rpc, script, 'window', 'Keep the most recent instruction.', key)
            await finish(rpc, sent, script, web)
            await web.result('chat.history', {'session_key': key})
            windows = ipc.progress[cursor:]
            assert len(script.windows) == 2 and not script.windows[0] and script.windows[1]
            assert windows == observed.progress and len(windows) == 1
            (window,) = windows
            assert window['phase'] == 'window' and window['run_id'] == sent['run_id'] and window['session_key'] == key
            assert not window['continued'] and window['version'] is None and window['omitted'] == script.windows[1]
            trace.update(window_ipc=windows, window_web=observed.progress, window_requests=script.windows,
                         no_usage_responses=script.no_usage)
        async with paired(rpc, port, Observation()) as web:
            history = await web.result('chat.history', {'session_key': key, 'context_progress': True})
            assert history['context_progress'] is None
            toggle(rpc, False)


def validate_tools(trace, baseline):
    run = trace['ipc_run']
    calls = [('qa_write', 'file_write')]
    if not baseline:
        calls.append(('qa_status', 'context_status'))
    calls.extend([('qa_compact', 'session_compact'), ('qa_read', 'file_read')])
    assert trace['web_tool_starts'] == [(run, call, name) for call, name in calls], 'unexpected Web tools'
    runs = trace['runs']
    expected = [(run, call) for call, _ in calls]
    if not baseline:
        expected.insert(0, (runs['tail'], 'qa_locate'))
        expected.append((runs['recover'], 'qa_restore'))
    expected.append((runs['off'], 'qa_disable'))
    if not baseline:
        expected.append((runs['off'], 'qa_disabled_fold'))
    actual = [(observed, call) for observed, call, _ in trace['tool_starts']]
    assert actual == expected, 'missing, repeated or misattributed IPC tool'
    return actual.count((run, 'qa_write'))


def verify(binary, output, baseline):
    script, ipc, trace = Script(baseline), Observation(), {}
    install = gateway.install

    def provider(*args, **kwargs):
        return install(*args, **kwargs, tool_turn=script.tool_turn, response_mode=script.response_mode)

    with patch.object(gateway, 'install', provider), gateway.desktop_profile(output, script.reply) as (home, port):
        with gateway.start_desktop(binary, home, output, ipc.observe, name='progress') as (rpc, _):
            params = asyncio.run(online(rpc, port, script, trace, ipc))
        with gateway.start_desktop(binary, home, output, ipc.observe, name='restart') as (rpc, _):
            asyncio.run(restarted(rpc, params, script, trace, ipc, port))
        (written,) = home.parent.rglob('context-once.txt')
        assert written.read_bytes() == b'exactly once'
    for index, row in enumerate(script.requests):
        row.update(request=index, run_id=script.runs[row['case']], transport='ipc')
    trace.update(
        requests=script.requests,
        tool_starts=ipc.starts,
        runs=script.runs,
        compaction_observed_ms=None,
        off_summary_calls=None,
    )
    trace['side_effects'] = validate_tools(trace, baseline)
    assert trace['other_session_progress'] is None
    if baseline:
        assert not ipc.progress and not trace['web'] and not trace['reconnect'] and not trace['restart']
    else:
        trace.update(
            summary_calls=sum(r['summary'] and r['case'] == 'compact' for r in script.requests),
            off_summary_calls=sum(r['summary'] and r['case'] == 'off' for r in script.requests),
        )
        validate_trace(dict(trace, original_bytes=ORIGINAL.encode(), recovered_bytes=script.recovered))
        trace.update(
            original_sha256=hashlib.sha256(ORIGINAL.encode()).hexdigest(),
            recovered_sha256=hashlib.sha256(script.recovered).hexdigest(),
            recovered_size=len(script.recovered),
            compaction_observed_ms=(ipc.times[2] - ipc.times[0]) / 1e6,
        )
    return trace


async def exercise(rpc, port, timings, steering, release):
    async def desktop(method, params):
        return await asyncio.to_thread(rpc, method, params)

    async def send(client, case):
        timings[case] = {'start_ns': time.monotonic_ns(), 'transport': 'ipc' if client is desktop else 'web'}
        sent = await client('chat.send', {'message': FIXTURE[case], 'mode': FIXTURE['mode'], 'stream': True})
        key = sent['session_key']
        timings[case]['run_id'] = sent['run_id']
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
    toggle(rpc, True)
    ticket = rpc('gateway.ticket.create', {})['ticket']
    async with websockets.connect(f'ws://127.0.0.1:{port}/ws', proxy=None) as ws:
        web = Rpc(ws).result
        await web('connect', {'client_type': 'panel', 'bootstrap_ticket': ticket,
                              'device_id': 'context-qa', 'device_name': 'Context QA'})
        keys = await asyncio.gather(send(desktop, 'long'), send(web, 'unicode'))
        assert keys[0] != keys[1]
        toggle(rpc, False)
        await asyncio.wait_for(ws.wait_closed(), timeout=5)
        assert ws.close_code == 1001
    await send(desktop, 'steering')


def distribution(milliseconds):
    # Nearest rank, including the single cold-start sample as-is.
    samples = sorted(milliseconds)
    return {'n': len(samples), **{f'p{q}_ms': samples[math.ceil(q * len(samples) / 100) - 1]
                                 for q in (50, 95)}}


def run(binary, output, baseline):
    output.mkdir(parents=True, exist_ok=True)
    inputs = encode(FIXTURE)
    (output / 'fixture.json').write_bytes(inputs)
    with binary.open('rb') as server:
        identity = {
            'baseline': baseline,
            'fixture_sha256': hashlib.sha256(inputs).hexdigest(),
            'server_sha256': hashlib.file_digest(server, 'sha256').hexdigest(),
        }
    (output / 'trace.json').write_bytes(encode(dict(identity, validated=False)))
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
        requests.append({'case': case, 'received_ns': received, 'bytes': current.size, 'payload': body,
                         'main': 'Usage mode:' in str(body.get('system'))})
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

    with (
        TemporaryDirectory(prefix='context-probe-') as logs,
        patch.object(gateway, 'install', provider),
        gateway.desktop_profile(Path(logs), reply) as (home, port),
    ):
        env = gateway.fixture_env(home)
        assert env['HOME'] == env['ALEPH_HOME'] == str(home)
        boot = time.monotonic_ns()
        with gateway.start_desktop(binary, home, Path(logs)) as (rpc, process):
            ready = time.monotonic_ns()
            asyncio.run(exercise(rpc, port, timings, steering, release))
            peak = rss_kib(process.pid)
    assert set(timings) <= {r['case'] for r in requests}
    assert not first_pair, 'missing concurrent execution'
    assert any(b.get('tool_use_id') == FIXTURE['tools'][1][0] and '原文' in str(b.get('content'))
               for r in requests for m in r['payload']['messages'] if isinstance(m.get('content'), list)
               for b in m['content']), 'missing Unicode tool result'
    steering_seen = any(FIXTURE['correction'] in str(r['payload']['messages']) for r in requests)
    if not baseline:
        assert steering_seen, 'steering lost'
    for case, clock in timings.items():
        first = min(row['received_ns'] for row in requests if row['case'] == case and row['main'])
        clock['send_to_provider_ms'] = (first - clock['start_ns']) / 1e6
        clock['turn_ms'] = (clock['end_ns'] - clock['start_ns']) / 1e6
    for index, row in enumerate(requests):
        del row['payload']
        clock = timings.get(row['case'], {})
        row.update(request=index, run_id=clock.get('run_id'), transport=clock.get('transport'))
    (output / 'requests.json').write_bytes(encode(requests))
    report = {
        **identity,
        'server': binary.name,
        'model': FIXTURE['model'],
        'profile': None,
        'peak_rss_kib': peak,
        'timings': timings,
        'requests': len(requests),
        'steering_seen': steering_seen,
        'request_bytes': sum(r['bytes'] for r in requests),
        'cold_start_to_ipc': distribution([(ready - boot) / 1e6]),
        'first_send_to_provider': distribution([timings['short']['send_to_provider_ms']]),
        'warm_send_to_provider': distribution(
            [timings[k]['send_to_provider_ms'] for k in ('long', 'unicode', 'steering')]
        ),
        'assembly_ms': None,
        'input_tokens': None,
        'output_tokens': None,
        'cache_read_tokens': None,
        'cache_write_tokens': None,
        'cache_hit_rate': None,
        'token_source': 'scripted usage only',
    }
    (output / 'results.json').write_text(json.dumps(report, indent=2))
    with TemporaryDirectory(prefix='context-lifecycle-') as logs:
        trace = verify(binary, Path(logs), baseline)
    (output / 'trace.json').write_bytes(encode(dict(trace, **identity, validated=True)))
    print(json.dumps(report))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--baseline', action='store_true')
    args = parser.parse_args()
    run(args.server.resolve(), args.output.resolve(), args.baseline)
