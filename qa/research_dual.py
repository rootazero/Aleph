"""Run scripted Research on one offline Core, then race Desktop IPC against paired Web."""
import argparse
import asyncio
import json
import socket
import time
from contextlib import asynccontextmanager
from functools import partial
from pathlib import Path
from threading import Event, local

import auto_mode_dual as dual
import auto_mode_gateway as gateway
import websockets
from mode_profiles_bench import sha256

BRIEF = 'Investigate the availability of the fixture product.'
QUESTION = 'Can the fixture establish a release date?'
FINDING = 'No release date can be established from the supplied evidence.'
REPORT = 'Fixture evidence gap'
HOLD = 'Research the pending fixture while I edit the plan.'


def one_commit(replies, events, expected):
    successes = [reply['result'] for reply in replies if 'result' in reply]
    conflicts = sum('conflict' in str(reply.get('error', '')).lower() for reply in replies)
    counts = len(successes), conflicts, events.count(expected)
    assert counts == (1, 1, 1), (replies, events, expected)
    assert all(successes[0][key] == value for key, value in expected.items()), successes
    return counts


def tool_result(messages, call_id):
    for message in reversed(messages):
        for block in message.get('content', []):
            if (isinstance(block, dict) and block.get('type') == 'tool_result'
                    and block.get('tool_use_id') == call_id):
                assert not block.get('is_error'), block
                content = block['content']
                if isinstance(content, list):
                    content = ''.join(item['text'] for item in content if item['type'] == 'text')
                return content
    raise AssertionError(f'missing tool_result for {call_id}')


class ResearchModel:
    """Use Core-issued IDs from inspect. Hold a second turn so IPC can pause it."""

    def __init__(self, receipt):
        self.held, self.release = Event(), Event()
        self.steps = receipt['steps'] = []
        self.sent = None
        self.question_id = None
        self.request = local()

    def reply(self, body):
        self.request.step = None
        if 'Usage mode: research' not in str(body.get('system')):
            return 'fixture answer'
        assert body['stream']
        messages = body['messages']
        if HOLD in str(messages):
            self.held.set()
            assert self.release.wait(20), 'pause never arrived'
            # Pausing cancels the held stream. Tell the fixture provider to close without writing.
            return None
        now = time.monotonic()
        if self.steps:
            result = tool_result(messages, self.steps[-1]['call_id'])
            self.steps[-1]['until_next_model_ms'] = (now - self.sent) * 1000
            if len(self.steps) == 3:
                snapshot = json.loads(result)
                if isinstance(snapshot, str):
                    snapshot = json.loads(snapshot)
                [self.question_id] = [q['id'] for q in snapshot['questions'] if q['text'] == QUESTION]
        actions = [{'kind': 'inspect'}, {'kind': 'question', 'text': QUESTION}, {'kind': 'inspect'},
                   {'kind': 'finding', 'question_id': self.question_id, 'text': FINDING,
                        'dependencies': [], 'counterevidence': [], 'classification': 'insufficient'},
                   {'kind': 'report', 'title': REPORT}]
        if len(self.steps) == len(actions):
            return FINDING
        assert 'research_contribute' in {tool['name'] for tool in body['tools']}
        action = actions[len(self.steps)]
        call_id = f'qa_research_{len(self.steps)}'
        self.request.step = (call_id, 'research_contribute', action)
        self.sent = now
        self.steps.append({'call_id': call_id, 'kind': action['kind'], 'request_bytes': gateway.json_bytes(body)})
        return ''

    def tool_turn(self, messages, tools):
        return self.request.step


def check_report(study, model):
    assert study['state'] == 'partial', study
    assert len(model.steps) == 5 and model.question_id
    [finding] = study['findings']
    assert finding['question_id'] == model.question_id and finding['text'] == FINDING
    assert finding['kind'] == 'insufficient' and not finding['stale'] and not finding['dependencies']
    [report] = study['reports']
    assert report['title'] == REPORT and FINDING in report['content'] and not report['stale']


async def start_study(local, message, *, settled):
    sent = await local('chat.send', {'message': message, 'stream': True, 'mode': 'research'})
    session = {'session_key': sent['session_key']}
    async with asyncio.timeout(30):
        # Wait once for completion. Polling both history and study lists at 20 Hz
        # exhausts the ordinary RPC budget before a five-tool turn finishes.
        delay = .1
        while True:
            if not settled or not (await local('chat.history', session))['active_run']:
                for study in (await local('research.list', session))['items']:
                    if study['run_id'] == sent['run_id']:
                        assert study['session_key'] == sent['session_key']
                        return await local('research.get', target(study))
            await asyncio.sleep(delay)
            delay = min(delay * 2, 1)


def target(study):
    return {key: study[key] for key in ('session_key', 'study_id')}


def command(study, name, **action):
    return dict(target(study), command_id=name, expected_revision=study['revision'], action=action)


class Changes:
    def __init__(self):
        self.events = []
        self.observed = {}

    def observe(self, frame):
        if frame.get('method') == 'event' and frame['params'].get('topic') == 'research.changed':
            params = frame['params']['data']
            assert set(params) == {'session_key', 'study_id', 'revision'}, params
            assert isinstance(params['revision'], str) and params['revision'].isdecimal()
            self.events.append(params)
            self.observed[(params['study_id'], params['revision'])] = time.monotonic()

    async def frames(self, ws):
        async for raw in ws:
            self.observe(json.loads(raw))
            yield raw


@asynccontextmanager
async def paired(local, port, changes):
    ticket = (await local('gateway.ticket.create', {}))['ticket']
    async with websockets.connect(f'ws://127.0.0.1:{port}/ws', proxy=None) as ws:
        # Let the shared Rpc reader consume responses and observe intervening notifications.
        class Socket:
            send = ws.send

            def __aiter__(self):
                return changes.frames(ws)

        web = dual.Rpc(Socket())
        await web.result('connect', {'client_type': 'panel', 'bootstrap_ticket': ticket,
                                         'device_id': 'research-qa', 'device_name': 'Research QA'})
        yield web, ws


async def race(local, web, study, channels, order, receipt):
    params = target(study)
    next_change = dict(params, revision=str(int(study['revision']) + 1))
    writes = {side: command(study, f'{order[0]}-first-{side}', kind='add_question',
                            text=f'{order[0]} first, {side} question') for side in order}

    async def write(side):
        if side == 'web':
            reply = await web.call('research.update', writes[side])
            return {key: reply[key] for key in ('result', 'error') if key in reply}
        try:
            return {'result': await local('research.update', writes[side])}
        except RuntimeError as error:
            return {'error': str(error)}

    start = time.monotonic()
    replies = await asyncio.gather(*(write(side) for side in order))
    elapsed = (time.monotonic() - start) * 1000
    winners = [side for side, reply in zip(order, replies) if 'result' in reply]
    assert len(winners) == 1, replies
    [winner] = winners
    committed = replies[order.index(winner)]['result']
    assert committed['state'] == 'paused'
    assert [q['text'] for q in committed['questions']] == [q['text'] for q in study['questions']] + [
        writes[winner]['action']['text']]

    async def refetch(call, channel):
        # The RPC readers drain notifications between replies. No UI rendering is timed here.
        async with asyncio.timeout(5):
            while next_change not in channel.events:
                assert await call('research.get', params) == committed
                if next_change not in channel.events:
                    await asyncio.sleep(.4)
        observed = channel.observed[(study['study_id'], next_change['revision'])]
        assert await call('research.get', params) == committed
        return (time.monotonic() - observed) * 1000

    ipc_ms, web_ms = await asyncio.gather(refetch(local, channels[0]), refetch(web.result, channels[1]))
    assert await write(winner) == replies[order.index(winner)]
    writes[winner]['action']['text'] = 'reused command must fail'
    assert 'conflict' in str((await write(winner))['error']).lower()
    loser = next(side for side in order if side != winner)
    assert 'conflict' in str((await write(loser))['error']).lower()
    views = await asyncio.gather(local('research.get', params), web.result('research.get', params))
    assert views == [committed, committed], views
    counts = [one_commit(replies, channel.events, next_change) for channel in channels]
    receipt['races'].append({'order': order, 'winner': winner, 'race_ms': elapsed,
                             'ipc_web_counts': counts, 'revision': next_change['revision'],
                             'ipc_notification_to_refetch_ms': ipc_ms, 'web_notification_to_refetch_ms': web_ms})
    return committed


def network(binary, home, process, rpc, port, item=None, enabled=False):
    if item is not None:
        result = rpc(dual.SET, dict(dual.edit(item, enabled), idempotency_key=f'research-qa-{enabled}'))
        assert result['outcome'] == 'applied', result
    state = 'ready' if enabled else 'disabled'
    item = dual.assert_state(dual.wait_state(rpc, state), enabled, enabled, state)
    record = dual.status(binary, home)
    assert record['pid'] == process.pid and bool(record.get('url')) == enabled
    with socket.socket() as sock:
        sock.settimeout(1)
        assert (sock.connect_ex(('127.0.0.1', port)) == 0) == enabled
    return item


async def exercise(binary, home, process, rpc, port, model, ipc, receipt):
    async def local(method, params):
        return await asyncio.to_thread(rpc, method, params)

    toggle = partial(network, binary, home, process, rpc, port)
    disabled = toggle()
    start = time.monotonic()
    report = await start_study(local, BRIEF, settled=True)
    receipt.update(report_ms=(time.monotonic() - start) * 1000, budget=report['budget'])
    check_report(report, model)
    receipt['report'] = dict(target(report), revision=report['revision'], state=report['state'])
    # Linux high-water mark covers Core startup and the first study, before pairing.
    status = Path(f'/proc/{process.pid}/status')
    if status.is_file():
        for line in status.read_text().splitlines():
            if line.startswith('VmHWM:'):
                receipt['core_peak_through_report_kib'] = int(line.split()[1])
    receipt['study_store_bytes'] = sum(p.stat().st_size for p in home.rglob('research.sqlite*'))
    study = await start_study(local, HOLD, settled=False)
    params = target(study)
    receipt['study'] = params
    assert params['session_key'] != report['session_key']
    assert await asyncio.to_thread(model.held.wait, 10), 'second research request never reached fixture'
    study = await local('research.get', params)
    await local('research.update', command(study, 'pause', kind='pause'))
    model.release.set()
    async with asyncio.timeout(10):
        while (study := await local('research.get', params))['state'] != 'paused':
            await asyncio.sleep(.05)
    ready = toggle(disabled, True)
    remote = Changes()
    channels = ipc, remote
    async with paired(local, port, remote) as (web, _):
        assert await web.result('research.get', params) == study
        receipt['reopened'] = dict(params, revision=study['revision'])
        wrong = dict(params, session_key=report['session_key'])
        for method, payload in [('research.get', wrong), ('research.update', dict(
                command(study, 'wrong', kind='add_question', text='unrelated'), **wrong))]:
            reply = await web.call(method, payload)
            assert 'error' in reply and HOLD not in str(reply), reply
        receipt['wrong_session'] = wrong
        assert await local('research.get', params) == study
        study = await race(local, web, study, channels, ('ipc', 'web'), receipt)
    study = await local('research.update', command(study, 'gap', kind='add_question', text='offline edit'))
    async with paired(local, port, remote) as (web, ws):
        assert await web.result('research.get', params) == study
        receipt['reconnected'] = dict(params, revision=study['revision'])
        study = await race(local, web, study, channels, ('web', 'ipc'), receipt)
        assert ws.close_code is None
        toggle(ready, False)
        await asyncio.wait_for(ws.wait_closed(), timeout=5)
        assert ws.close_code == 1001, ws.close_code
        receipt['close_code'] = ws.close_code
    stopped = await local('research.update', command(study, 'offline-stop', kind='stop'))
    assert stopped['state'] == 'stopped'
    assert await local('research.get', params) == stopped
    assert await local('research.get', target(report)) == report
    for row in receipt['races']:
        changed = dict(params, revision=row['revision'])
        assert all(channel.events.count(changed) == 1 for channel in channels)
    receipt.update(offline_state=stopped['state'], reconnect=True, cross_session_rejections=2)


def run(binary, output):
    output.mkdir(parents=True, exist_ok=True)
    receipt = {'server_sha256': sha256(binary), 'model': 'scripted', 'races': [], 'passed': False}
    model, ipc = ResearchModel(receipt), Changes()
    try:
        with dual.desktop_core(
                binary, output, model.reply, ipc.observe, tool_turn=model.tool_turn) as (rpc, home, process, port):
            try:
                asyncio.run(exercise(binary, home, process, rpc, port, model, ipc, receipt))
            finally:
                model.release.set()
        receipt['passed'] = True
    except Exception as error:
        receipt['error'] = repr(error)
        raise
    finally:
        (output / 'receipt.json').write_text(json.dumps(receipt, indent=2) + '\n', encoding='utf-8')
    print(json.dumps(receipt))


if __name__ == '__main__':
    if not __debug__:
        raise RuntimeError('Research checks require Python assertions')
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('output', type=Path)
    args = parser.parse_args()
    run(args.server.resolve(strict=True), args.output.resolve())
