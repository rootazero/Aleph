"""Compare independent Core profiles over native IPC and paired WebSocket RPC."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, closing, contextmanager
from dataclasses import dataclass, field
import ast
import json
import math
from pathlib import Path
import sqlite3
import sys
import tempfile
from threading import Barrier, Event
import time
from uuid import uuid4

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from auto_mode_gateway import Gateway, fixture_env, fixture_port, install, start_desktop, write_config
from fixture_provider import ATTACHMENT_IMAGE_BASE64
from model_usage_gateway import paired_web_rpc, Refused
from team_coordination.lifecycle import stage_gateway

PRIMARY = 'gpt-4o'
BACKUP = 'gpt-4o-mini'
PROVIDER = 'qa-s3'
REMOTE = 'qa-other'
OTHER = 'gpt-4.1'
REMOTE_TARGET = {'provider': REMOTE, 'model': OTHER}
IMAGE = {'data': ATTACHMENT_IMAGE_BASE64, 'mime_type': 'image/png', 'name': 'pixel.png'}
RATES = {PRIMARY: (1, 2), BACKUP: (3, 4), OTHER: (5, 6)}


def target(model):
    return {'provider': PROVIDER, 'model': model}


@dataclass
class Trace:
    case: str = 'routing'
    data: Path = field(init=False, repr=False)
    targets: list = field(default_factory=list)
    readers: list = field(default_factory=list)
    errors: list = field(default_factory=list)
    routes: list = field(default_factory=list)
    usage: list = field(default_factory=list)
    runs: list = field(default_factory=list, repr=False)
    child_dials: list = field(default_factory=list, repr=False)
    overlap: Barrier = field(default_factory=lambda: Barrier(2), repr=False)
    completed: list = field(default_factory=list, repr=False)
    charges: list = field(default_factory=list)
    failure: str | None = None
    tool: tuple | None = None
    tool_results: dict = field(default_factory=dict, repr=False)
    failed: list = field(default_factory=list, repr=False)
    chunks: list = field(default_factory=list, repr=False)
    started: Event = field(default_factory=Event, repr=False)
    release: Event = field(default_factory=Event, repr=False)

    def tool_turn(self, messages, tools):
        if self.tool and tools:
            step, self.tool = self.tool, None
            assert step[1] in tools, tools
            return step

    def check_charges(self, expected):
        with closing(sqlite3.connect((self.data / 'state.db').as_uri() + '?mode=ro', uri=True)) as db:
            rows = list(db.execute("SELECT task_id, usage_attempt_id, event_json FROM task_traces "
                                   "WHERE event_kind='provider_usage' ORDER BY id"))
        with closing(sqlite3.connect((self.data / 'security.db').as_uri() + '?mode=ro', uri=True)) as db:
            ledger = list(db.execute('SELECT principal_id, usd, unpriced_calls, partial_calls FROM spend_ledger'))
        assert len(rows) == len(expected) == len({row[1] for row in rows}), rows
        assert len(ledger) == 1, ledger
        payer, usd, unpriced, partial = ledger[0]
        assert (payer, unpriced, partial) == ('u-owner', 0, 0), ledger
        # Only the two child attempts may finish in either order.
        if self.case in BATCH_CASES:
            rows[-3:-1] = sorted(rows[-3:-1], key=lambda row: json.loads(row[2])['facts']['provider'])
        for (task, attempt, raw), (index, model, *child_agent) in zip(rows, expected):
            event = json.loads(raw)
            facts = event['facts']
            assert attempt and task == self.runs[index], (task, self.runs)
            output = 1 if self.case in ('text_drop', 'tool_drop') and index == 1 else 12
            agent = child_agent[0] if child_agent else 'main'
            assert (event['agent_id'], event['input_tokens'], event['output_tokens']) == (agent, 100, output), event
            rate_in, rate_out = RATES[model]
            micro_usd = 100 * rate_in + output * rate_out
            provider = REMOTE if model == OTHER else PROVIDER
            assert (facts['provider'], facts['dispatched_model'], facts['reported_model']) == (provider, model, model), facts
            assert facts['cost']['rate_basis'] == 'configured' and facts['cost']['status'] == 'complete', facts
            assert math.isclose(facts['cost']['usd'], micro_usd / 1e6), facts
            self.charges.append((payer, provider, model, micro_usd))
        assert math.isclose(usd, sum(charge[-1] for charge in self.charges) / 1e6), ledger

    def reply(self, body, endpoint):
        model = body['model']
        self.targets.append(model if (endpoint == REMOTE) == (model == OTHER) else f'{endpoint}/{model}')
        for message in body['messages']:
            if not isinstance(message['content'], list):
                continue
            for block in message['content']:
                if isinstance(block, dict) and block.get('type') == 'tool_result':
                    self.tool_results[block['tool_use_id']] = block['content']
        if ATTACHMENT_IMAGE_BASE64 in json.dumps(body['messages']):
            self.readers.append(body['model'])
        prompt = body['messages'][-1]['content']
        if self.case in BATCH_CASES and prompt in ('QA red child', 'QA blue child'):
            self.child_dials.append((prompt, endpoint, model))
            self.overlap.wait(timeout=10)
            return prompt
        if self.case == 'cancel' and prompt == 'QA cancelled child':
            self.started.set()
            self.release.wait(15)
            return None
        if self.case == 'revoke' and self.failure and body.get('tools') and body['model'] == PRIMARY:
            self.started.set()
            if not self.release.wait(15):
                return None
        return 'fixture answer'

    def response_mode(self, body):
        if self.failure and body['model'] == PRIMARY and body.get('tools'):
            return self.failure
        return 'close_after_stream'

    def observe(self, frame):
        method, data = frame['method'], frame.get('params', {})
        if method == 'stream.model_resolved':
            model = data['model_info']
            self.routes.append((model['provider'], model['model'], model['is_fallback'], model.get('fallback_reason')))
        elif method == 'stream.run_error':
            self.failed.append(data['run_id'])
            self.errors.append(data.get('error_code'))
        elif method == 'stream.response_chunk' and data.get('delta'):
            self.chunks.append(data['run_id'])
        elif method == 'stream.run_complete':
            summary = data['summary']
            self.completed.append(data['run_id'])
            self.usage.append(summary['total_tokens'])


@contextmanager
def web_host(server, root, home, port, trace, out):
    env = fixture_env(home)
    with (out / 'web.log').open('wb') as log:
        gateway = Gateway(server, root, env, port, log)
        try:
            gateway.start(graceful_shutdown=True, certificate=home / 'data/tls/cert.pem')
            member = 'u-policy-member'
            with closing(sqlite3.connect(home / 'data/security.db')) as db, db:
                db.execute("INSERT INTO users (user_id, display_name, role, status, created_at) "
                           "VALUES (?, 'Policy QA member', 'member', 'active', 1700000000)", (member,))
            with paired_web_rpc(server, root, env, home, port, member) as call:
                try:
                    call('providers.model_policy.get', {})
                except Refused as error:
                    assert error.args[0]['code'] == -32000 and 'operator privileges' in error.args[0]['message'], error
                else:
                    raise AssertionError('member read admin policy')
            with paired_web_rpc(server, root, env, home, port, 'u-owner', observe_event=trace.observe) as call:
                yield call
        finally:
            if gateway.child is not None:
                code = gateway.stop()
                assert code == 0, code


@contextmanager
def host(server, out, web, trace):
    with tempfile.TemporaryDirectory(dir=out) as folder, ExitStack() as stack:
        root = Path(folder)
        home = root / 'home'
        home.mkdir(mode=0o700)
        port = fixture_port()
        write_config(home, port, None, tls_enabled=web)
        release = root / 'release'
        release.touch()
        name = 'web' if web else 'ipc'
        trace.data = home / 'data'

        def serve(profile, label):
            provider = install(profile, root / 'ready', release, release, out / f'{name}-{label}.log',
                               alternate_model=BACKUP, reply_for=lambda body: trace.reply(body, label),
                               response_mode=trace.response_mode,
                               tool_turn=trace.tool_turn)
            stack.callback(provider.server_close)
            stack.callback(provider.shutdown)
            return provider.server_port

        serve(home, PROVIDER)
        config = home / 'config.toml'
        contents = config.read_text().replace('qa-s3-model', PRIMARY).replace(
            '[gateway]\n', f'[gateway]\nnetwork_enabled = {str(web).lower()}\n')
        contents += '\nmodel_defs = [{id="gpt-4o",cost={input=1,output=2}},{id="gpt-4o-mini",cost={input=3,output=4}}]\n'
        if trace.case in ('cross', 'invalid', 'revoke', 'delegation_only', *BATCH_CASES):
            remote = root / REMOTE
            remote.mkdir()
            (remote / 'config.toml').touch()
            remote_port = serve(remote, REMOTE)
            contents += f'''
[providers.{REMOTE}]
enabled = true
verified = true
protocol = "anthropic"
base_url = "http://127.0.0.1:{remote_port}"
api_key = "qa-other-fixture"
models = ["{OTHER}"]
model_defs = [{{id="{OTHER}",cost={{input=5,output=6}}}}]
'''
        if trace.case == 'invalid':
            contents += '\n[fallback_provider]\nselection.ordered = [{provider="gone",model="missing"}]\n'
        limit = 0.0001 if trace.case == 'budget' else 5.0
        config.write_text(contents + '\n[general]\ndefault_provider = "qa-s3"\n'
                          f'\n[policies.spend]\nper_user_usd = {limit}\n'
                          '\n[gateway.rate_limit.rpc_default]\nmax_requests = 1000\n')
        if web:
            with web_host(server, root, home, port, trace, out) as call:
                yield call
        else:
            with tempfile.TemporaryDirectory() as sockets, start_desktop(
                    server, home, out, trace.observe, tmpdir=sockets) as (call, _):
                yield call


def turn(call, trace, label, *, session=None, pin=None, on_send=None, **params):
    sent = call('chat.send', {'message': label, 'stream': True, 'mode': 'chat',
                              'session_key': session, **params})
    trace.runs.append(sent['run_id'])
    key = sent['session_key']
    assert not session or key == session
    if on_send:
        on_send(sent)
    end = time.monotonic() + 25
    while time.monotonic() < end:
        history = call('chat.history', {'session_key': key})
        if not history['active_run'] and sent['run_id'] in trace.failed:
            if trace.errors[-1] == 'SPEND_EXHAUSTED':
                return key
            if trace.errors[-1] == 'CANCELLED':
                last = history['session']['last_run']
                # The cancellation event can precede the durable finish marker.
                if last['run_id'] == sent['run_id'] and last['disposition'] == 'clean':
                    return key
                time.sleep(.15)
                continue
        if not history['active_run'] and sent['run_id'] in trace.completed:
            state = history['session']
            assert state['last_run']['run_id'] == sent['run_id'], state
            assert state.get('model_pin') == pin and state.get('model_pin_provider') == (PROVIDER if pin else None), state
            return key
        time.sleep(.15)
    raise TimeoutError((label, trace, history['session']))


def wait_for_title(trace):
    # First turn also sends the strategy and title prompts without attachments.
    end = time.monotonic() + 10
    while len(trace.targets) < 3 and time.monotonic() < end:
        time.sleep(.05)
    assert trace.targets == [PRIMARY] * 3, trace


def policy(call, mode='auto', **changes):
    view = call('providers.model_policy.get', {})
    assert view['primary'] == target(PRIMARY), view
    return call('providers.model_policy.update', dict(view, mode=mode, **changes, idempotency_key=str(uuid4())))


def exercise_routing(call, trace):
    order = {'ordered': [target(BACKUP)]}
    saved = policy(call, 'default', selection=order)
    assert saved['mode'] == 'default' and saved['selection'] == order, saved
    session = turn(call, trace, 'Describe the sample', attachments=[IMAGE])
    wait_for_title(trace)
    turn(call, trace, 'Direct choice', session=session, model_override={'kind': 'qualified', **target(BACKUP)})
    turn(call, trace, 'Back to primary', session=session)
    trace.failure = 'rate_limit'
    saved = policy(call, selection=order)
    assert saved['candidates'] == [target(BACKUP)], saved
    turn(call, trace, 'Automatic recovery', session=session)
    policy(call, 'default', selection=order)
    turn(call, trace, 'Default must stop', session=session)
    assert call('providers.model_policy.get', {})['primary'] == target(PRIMARY)
    trace.check_charges([(0, PRIMARY), (1, BACKUP), (2, PRIMARY), (3, BACKUP)])

    assert trace.readers == [PRIMARY, BACKUP, PRIMARY, PRIMARY, BACKUP], trace
    assert trace.usage == [112, 112, 112, 112, 0], trace
    assert trace.errors == ['FAILED'], trace
    primary = (PROVIDER, PRIMARY, False, None)
    direct = (PROVIDER, BACKUP, False, None)
    fallback = (PROVIDER, BACKUP, True, 'rate_limited')
    assert trace.routes == [primary, direct, primary, primary, fallback, primary], trace


def resolve(call, approval, decision, *, stale=False):
    try:
        result = call('exec.approval.resolve', {'id': approval, 'decision': decision})
    except (RuntimeError, Refused) as error:
        payload = error.args[0] if isinstance(error, Refused) else ast.literal_eval(str(error).split(' failed: ')[1])
        assert stale and payload['code'] == -32602 and 'already resolved' in payload['message'], payload
    else:
        assert not stale and result['ok'], result


def propose_models(call, trace, key, decisions):
    for decision in decisions:
        tool_id = 'qa_' + decision
        trace.tool = (tool_id, 'select_model', dict(provider=PROVIDER, model=BACKUP, reason='Fixture proposal'))

        def answer(sent):
            deadline = time.monotonic() + 12
            while time.monotonic() < deadline:
                for pending in call('exec.approvals.pending', {})['pending']:
                    row = pending['record']
                    if row['tool_call_id'] != tool_id:
                        continue
                    assert row['session_key'] == sent['session_key'] and row['operator_only'], row
                    assert BACKUP in row['command'] and set(row['allowed_decisions']) == {'deny', 'allow-once'}, row
                    if decision == 'expire':
                        time.sleep(pending['remaining_ms'] / 1000 + .5)
                    else:
                        resolve(call, row['id'], decision)
                    resolve(call, row['id'], 'allow-once', stale=True)
                    return
                time.sleep(.1)
            raise TimeoutError((tool_id, trace))

        accepted = decision == 'allow-once'
        turn(call, trace, f'Proposal {decision}', session=key, pin=BACKUP if accepted else None, on_send=answer)
        assert json.loads(trace.tool_results[tool_id])['ok'] is accepted, trace.tool_results


def exercise_approval(call, trace, key):
    propose_models(call, trace, key, ['deny', 'expire', 'allow-once'])
    turn(call, trace, 'Use confirmed model', session=key, pin=BACKUP)
    assert not trace.errors, trace
    assert trace.usage == [112, 224, 224, 224, 112], trace
    trace.check_charges([(0, PRIMARY)] + [(i, PRIMARY) for i in (1, 2, 3) for _ in range(2)] + [(4, BACKUP)])


def exercise_exact_children(call, trace, key):
    policy(call, delegation_grants=[REMOTE_TARGET])
    charges = [(0, PRIMARY)]
    if trace.case == 'pinned':
        propose_models(call, trace, key, ['allow-once'])
        charges.extend([(1, PRIMARY)] * 2)
        exercise_batch(call, trace, key, pin=BACKUP)
    else:
        exercise_batch(call, trace, key, model_override={'kind': 'qualified', **target(BACKUP)})
    index = len(trace.runs) - 1
    assert not trace.errors and trace.usage == [112] + [224] * index, trace
    assert trace.routes[-1] == (PROVIDER, BACKUP, False, None), trace.routes
    trace.check_charges(charges + [(index, BACKUP), (index, OTHER, 'default'),
                                   (index, BACKUP, 'default'), (index, BACKUP)])


def exercise_batch(call, trace, key, **params):
    child = {'task': 'QA blue child', 'model': f'{REMOTE}/{OTHER}'}
    trace.tool = ('batch', 'subagent', {'batch_tasks': [{'task': 'QA red child'}, child]})
    turn(call, trace, 'Run together', session=key, **params)
    result = trace.tool_results['batch']
    assert result.startswith('{'), result
    batch = json.loads(result)
    assert batch['count'] == 2 and [row['result'] for row in batch['results']] == ['QA red child', 'QA blue child'], batch
    assert all(row['status'] == 'completed' and row['total_tokens'] == 112 for row in batch['results']), batch
    assert sorted(trace.child_dials) == [('QA blue child', REMOTE, OTHER), ('QA red child', PROVIDER, BACKUP)], trace.child_dials


def exercise_children(call, trace, key):
    child = {'task': 'QA blue child', 'model': f'{REMOTE}/{OTHER}'}
    approved = policy(call, selection='automatic', excluded=[target(BACKUP)], automatic_grants=[REMOTE_TARGET])
    assert approved['candidates'] == [REMOTE_TARGET] and not approved['delegation_grants'], approved
    trace.tool = ('refused', 'subagent', child)
    turn(call, trace, 'Try delegation', session=key)
    refusal, = (json.loads(line) for line in trace.tool_results['refused'].splitlines() if line.startswith('{'))
    assert refusal == {'kind': 'unauthorized', 'retryable': False, 'target': REMOTE_TARGET}, refusal
    assert OTHER not in trace.targets, trace
    updated = policy(call, automatic_grants=[], delegation_grants=[REMOTE_TARGET])
    assert not updated['candidates'] and updated['delegation_grants'] == [REMOTE_TARGET], updated
    policy(call, selection={'ordered': [target(BACKUP)]})
    trace.failure = 'rate_limit'
    exercise_batch(call, trace, key)
    assert not trace.errors and trace.usage == [112, 224, 224], trace
    # After the batch, the parent resumes while its original model is still cooling.
    assert trace.routes[-1] == (PROVIDER, BACKUP, True, 'cooling'), trace.routes
    trace.check_charges([(0, PRIMARY), (1, PRIMARY), (1, PRIMARY), (2, BACKUP),
                         (2, OTHER, 'default'), (2, BACKUP, 'default'), (2, BACKUP)])


def exercise_cancel(call, trace, key):
    trace.tool = ('cancel', 'subagent', {'task': 'QA cancelled child'})

    def abort(sent):
        assert trace.started.wait(12), trace
        result = call('chat.abort', {'session_key': key, 'run_id': sent['run_id']})
        assert result['aborted'] and result['run_id'] == sent['run_id'], result

    try:
        turn(call, trace, 'Cancel delegation', session=key, on_send=abort)
    finally:
        trace.release.set()
    assert trace.errors == ['CANCELLED'] and trace.usage == [112], trace
    with closing(sqlite3.connect((trace.data / 'sessions.db').as_uri() + '?mode=ro', uri=True)) as db:
        finishes = db.execute("SELECT json_extract(payload_json, '$.outcome') FROM session_events "
                              "WHERE event_type='run_finished' AND json_extract(payload_json, '$.run_id')=?",
                              (trace.runs[-1],)).fetchall()
    assert finishes == [('cancelled',)], finishes
    trace.check_charges([(0, PRIMARY), (1, PRIMARY)])


def exercise(call, trace):
    case = trace.case
    if case == 'routing':
        return exercise_routing(call, trace)
    key = turn(call, trace, 'Start fixture')
    wait_for_title(trace)
    if case == 'cancel':
        return exercise_cancel(call, trace, key)
    if case == 'children':
        return exercise_children(call, trace, key)
    if case == 'approval':
        return exercise_approval(call, trace, key)
    if case in ('override', 'pinned'):
        return exercise_exact_children(call, trace, key)
    if case == 'budget':
        turn(call, trace, 'No budget left', session=key)
        assert trace.errors == ['SPEND_EXHAUSTED'] and trace.usage == [112], trace
        trace.check_charges([(0, PRIMARY)])
        return
    if case in ('text_drop', 'tool_drop'):
        if case == 'tool_drop':
            trace.tool = ('qa_delta', 'list_models', {})
        trace.failure = case
        turn(call, trace, 'Break stream', session=key)
        assert trace.errors == ['PROVIDERS_UNREACHABLE'], trace
        assert trace.usage == [112, 101] and not trace.tool_results and trace.tool is None, trace
        assert (trace.completed[-1] in trace.chunks) == (case == 'text_drop'), trace
        trace.check_charges([(0, PRIMARY), (1, PRIMARY)])
        return
    if case == 'delegation_only':
        view = policy(call, selection='automatic', excluded=[target(BACKUP)], delegation_grants=[REMOTE_TARGET])
        assert view['delegation_grants'] == [REMOTE_TARGET] and not view['candidates'], view
    elif case == 'invalid':
        view = call('providers.model_policy.get', {})
        assert view['selection'] == {'ordered': [{'provider': 'gone', 'model': 'missing'}]}, view
        assert not view['candidates'] and view['invalid'][0]['reason'] == 'unknown', view
    else:
        view = policy(call, selection='automatic', excluded=[target(BACKUP)], automatic_grants=[REMOTE_TARGET])
        assert view['candidates'] == [REMOTE_TARGET] and not view['delegation_grants'], view

    def revoke(sent):
        try:
            assert trace.started.wait(12), sent
            revoked = policy(call, automatic_grants=[])
            assert not revoked['automatic_grants'] and not revoked['candidates'], revoked
        finally:
            trace.release.set()

    trace.failure = 'brief_rate_limit' if case == 'cross' else 'rate_limit'
    turn(call, trace, 'Rate limit', session=key, attachments=[IMAGE], on_send=revoke if case == 'revoke' else None)
    assert trace.readers == ([PRIMARY, OTHER] if case == 'cross' else [PRIMARY]), trace
    if case == 'cross':
        assert not trace.errors, trace
        assert trace.routes[-1] == (REMOTE, OTHER, True, 'rate_limited'), trace
        trace.failure = None
        time.sleep(3)  # The fixture's Retry-After is two seconds.
        turn(call, trace, 'Primary recovered', session=key)
        assert trace.targets[-1] == PRIMARY and trace.routes[-1] == (PROVIDER, PRIMARY, False, None), trace
        trace.check_charges([(0, PRIMARY), (1, OTHER), (2, PRIMARY)])
    else:
        assert trace.errors == ['FAILED'] and trace.usage == [112, 0], trace
        trace.check_charges([(0, PRIMARY)])


BATCH_CASES = ('children', 'override', 'pinned')
EXPECTED_TARGETS = {
    'override': [PRIMARY] * 3 + [BACKUP, OTHER, BACKUP, BACKUP],
    'routing': [PRIMARY] * 3 + [BACKUP, PRIMARY, PRIMARY, BACKUP],
    'budget': [PRIMARY] * 3,
    'text_drop': [PRIMARY] * 4,
    'tool_drop': [PRIMARY] * 4,
    'invalid': [PRIMARY] * 4,
    'revoke': [PRIMARY] * 4,
    'cross': [PRIMARY] * 4 + [OTHER, PRIMARY],
    'children': [PRIMARY] * 6 + [BACKUP, OTHER, BACKUP, BACKUP],
    'delegation_only': [PRIMARY] * 4,
    'cancel': [PRIMARY] * 5,
    'approval': [PRIMARY] * 9 + [BACKUP],
    'pinned': [PRIMARY] * 5 + [BACKUP, OTHER, BACKUP, BACKUP],
}


def test_transport_parity(server, out):
    if not __debug__:
        raise RuntimeError('Assertions must be enabled')
    with tempfile.TemporaryDirectory() as folder:
        staged = stage_gateway(server, Path(folder).resolve() / 'install')
        for case in EXPECTED_TARGETS:
            compare(staged, out, case)


def compare(server, out, case):
    print('START', case, flush=True)
    out = out / case
    out.mkdir(exist_ok=True)
    ipc, web = Trace(case), Trace(case)
    with host(server, out, False, ipc) as local:
        assert local('providers.model_policy.get', {})['primary'] == target(PRIMARY)
        with host(server, out, True, web) as remote, ThreadPoolExecutor(max_workers=2) as pool:
            first = pool.submit(exercise, local, ipc)
            second = pool.submit(exercise, remote, web)
            first.result()
            second.result()
    expected = EXPECTED_TARGETS[case]
    if case in BATCH_CASES:
        # The barrier proves overlap. Compare the batch by task, preserving all other wire order.
        for trace in (ipc, web):
            trace.targets[-3:-1] = sorted(trace.targets[-3:-1])
    assert ipc.targets == web.targets == expected, (ipc, web)
    assert ipc.readers == web.readers and ipc.usage == web.usage and ipc.errors == web.errors, (ipc, web)
    assert ipc.routes == web.routes and ipc.charges == web.charges, (ipc, web)
    print('PASS', ipc, flush=True)
