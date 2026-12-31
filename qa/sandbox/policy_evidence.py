"""Single-owner, privacy-bounded Shell policy evidence and offline inspection."""

import asyncio
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import re
import time
import uuid

VERSION = 1
LOG = 'policy.events.jsonl'
RECEIPT = 'policy.json'
MAX_LINE = 4096
ORIGINS = ('desktop_ipc', 'gateway_panel')
TIERS = ('plan', 'ask', 'auto', 'full')
DIGESTS = ('server_sha256', 'provider_sha256', 'provider_manifest_sha256')
REFUSALS = ('github_login', 'install', 'unlock', 'unpublished_terminal')
TOOLS = ('missing_block', 'invalid_block', 'tool_error', 'missing_content', 'invalid_content',
         'oversized_content', 'invalid_json', 'non_object', 'missing_success', 'invalid_success',
         'failure', 'success')
STAGES = ('run', 'prepare', 'group', 'fixture', 'host', 'pipe', 'listen', 'connect', 'handshake',
          'pair', 'listeners', 'exercise', 'attempt', 'request', 'approval_query', 'approval_reply',
          'tool', 'tool_received', 'history', 'file_check', 'unbound', 'live_change', 'verify', 'cleanup')
STATES = ('start', 'complete', 'failed', 'cancelled')
CODES = set('''unknown timeout cancelled disconnected process_exit history_unsettled cleanup_failed
recording_failed incomplete provider_mismatch desktop_not_isolated desktop_ipc_unavailable
desktop_startup_failed desktop_shutdown_failed
shell_policy_command_too_long shell_policy_incomplete_or_listening shell_policy_unexpected_prompt_or_effect shell_policy_live_readback
shell_policy_live_effect unexpected_approval_session shell_policy_unexpected_approval approval_resolution_failed
shell_policy_missing_approval_receipt shell_policy_launch_failed shell_policy_stale_approval_reason
shell_policy_missing_refusal shell_policy_approval_effect panel_pairing_rejected FileNotFoundError
PermissionError TimeoutError OSError RuntimeError ValueError KeyError TypeError JSONDecodeError'''.split())
CODES.update(f'{origin}_{code}' for origin in ORIGINS for code in (
    'unbound_native_action_advertised', 'chat_send_receipt', 'chat_session_changed', 'git_canary_leaked',
    'turn_send_timeout', 'turn_tool_result_timeout', 'turn_model_timeout', 'turn_history_timeout',
    *(f'{name}_not_refused' for name in REFUSALS)))
ENUMS = {'origin': ORIGINS, 'tier': TIERS,
         'denied_by': ('global', 'agent', 'ingress', 'live', 'restored'),
         'scenario': ('policy', 'unbound', 'live', 'approval', 'restored')}
IDS = ('group', 'instance', 'attempt', 'request')
CONTEXT = (*IDS, *ENUMS)


def _unique_object(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError('duplicate_field')
    return obj


def _reject_constant(_):
    raise ValueError('nonfinite_number')


def decode_json(data):
    return json.loads(data, object_pairs_hook=_unique_object, parse_constant=_reject_constant)


def classify_tool(block: object) -> str:
    """Classify a diagnostic copy only. Never use it to authorize an action."""
    if block is None:
        return 'missing_block'
    if type(block) is not dict or type(block.get('is_error', False)) is not bool:
        return 'invalid_block'
    if block.get('is_error'):
        return 'tool_error'
    content = block.get('content')
    if content is None:
        return 'missing_content'
    if type(content) is not str:
        return 'invalid_content'
    if len(content) > 65536 or len(content.encode('utf-8', 'replace')) > 65536:
        return 'oversized_content'
    try:
        value = decode_json(content)
    except (ValueError, RecursionError):
        return 'invalid_json'
    if type(value) is not dict:
        return 'non_object'
    if 'success' not in value:
        return 'missing_success'
    if type(value['success']) is not bool:
        return 'invalid_success'
    return 'success' if value['success'] else 'failure'


def _enum(value, choices):
    return value if type(value) is str and value in choices else None


def _number(value):
    return type(value) is int and 0 <= value < 2**63


def _hex(value, size=64):
    return type(value) is str and len(value) == size and re.fullmatch('[a-f0-9]+', value) is not None


def _build(value):
    if type(value) is dict and all(_hex(value.get(key)) for key in DIGESTS):
        return {key: value[key] for key in DIGESTS}


def _turns(rows):
    result = []
    for row in rows if type(rows) is list else []:
        if type(row) is not dict:
            continue
        clean = {key: _enum(row.get(key), ENUMS[key]) for key in ('origin', 'tier', 'denied_by')}
        for key in ('effects', 'prompts'):
            if _number(row.get(key)):
                clean[key] = row[key]
        for key in ('tool_sent', 'slash_requested'):
            if type(row.get(key)) is bool:
                clean[key] = row[key]
        run = row.get('run_id')
        clean['run_id'] = run if type(run) is str and re.fullmatch(
            r'(?:slash-)?[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}', run) else None
        result.append(clean)
    return result


def _legacy(data):
    clean = {'turns': _turns(data.get('turns'))}
    for key, choices in [('scope', ('gateway_only', 'dual_transport')), ('native_consent', ('not_measured',)),
                         ('shortcut_dispatch', ('not_observed',))]:
        if _enum(data.get(key), choices):
            clean[key] = data[key]
    for key in ('effects', 'prompts', 'denied_effects', 'desktop_network_listeners'):
        if _number(data.get(key)):
            clean[key] = data[key]
    samples = data.get('desktop_tcp_samples')
    if type(samples) is list:
        clean['desktop_tcp_samples'] = [n for n in samples if _number(n)]
    for key in ('unbound_refusals', 'live_changes', 'approval_checks'):
        mapping = data.get(key)
        if type(mapping) is dict:
            clean[key] = {}
            for origin in ORIGINS:
                rows = mapping.get(origin)
                if type(rows) is list:
                    clean[key][origin] = ([_enum(name, REFUSALS) for name in rows]
                                          if key == 'unbound_refusals' else _turns(rows))
    return clean


def _exception_code(error):
    if isinstance(error, TimeoutError):
        return 'timeout'
    if isinstance(error, asyncio.CancelledError):
        return 'cancelled'
    if isinstance(error, (ConnectionError, EOFError)):
        return 'disconnected'
    if isinstance(error, RuntimeError) and len(error.args) == 1:
        message = error.args[0]
        if type(message) is str and (message.startswith('Gateway disconnected while handling ')
                                     or message == 'short pipe read'):
            return 'disconnected'
        return _enum(message, CODES) or 'unknown'
    return _enum(type(error).__name__, CODES) or 'unknown'


def _errors(error, seen, seq, budget):
    codes = []
    propagated = {}
    truncated = False
    # Also bound visits to repeated objects and deeply nested groups.
    remaining = 64

    def visit(item, depth):
        nonlocal truncated, remaining
        remaining -= 1
        if not isinstance(item, BaseException):
            return
        if id(item) in seen:
            _, first_seq, code = seen[id(item)]
            if first_seq != seq:
                propagated.setdefault(first_seq, code)
            return
        if depth > 4 or remaining < 0:
            truncated = True
            return
        previous = len(codes)
        if isinstance(item, BaseExceptionGroup):
            for child in item.exceptions:
                if remaining <= 0:
                    truncated = True
                    break
                visit(child, depth + 1)
        else:
            if len(codes) >= budget:
                truncated = True
                return
            codes.append(_exception_code(item))
        # Keep the object and its own classification, even if all leaves were truncated.
        if len(codes) > previous or truncated:
            code = codes[previous] if len(codes) > previous else 'unknown'
            seen[id(item)] = (item, seq, code)
        visit(item.__cause__ or (None if item.__suppress_context__ else item.__context__), depth + 1)

    visit(error, 1)
    return codes, truncated or len(propagated) > 16, propagated


def _encode(data):
    return (json.dumps(data, sort_keys=True, separators=(',', ':'), allow_nan=False) + '\n').encode()


def _require(ok):
    if not ok:
        raise ValueError('invalid_evidence')


def _context(fields):
    ctx = {key: fields.get(key) if _number(fields.get(key)) and fields[key] else None for key in IDS}
    ctx.update({key: _enum(fields.get(key), choices) for key, choices in ENUMS.items()})
    ctx['temperature'] = None if not ctx['request'] else ('cold' if ctx['request'] == 1 else 'warm')
    return ctx


def _key(row):
    return row['group'], row['origin'], row['attempt']


def check_shell_policy(rows, listeners, *, gateway_only=False):
    origins = ('gateway_panel',) if gateway_only else ORIGINS
    expected = {(origin, layer, tier) for origin in origins
                for layer in (None, 'global', 'agent', 'ingress')
                for tier in (('full',) if layer else TIERS)}
    if (listeners != ([] if gateway_only else [0] * 8) or len(rows) != len(expected)
            or {(row['origin'], row['denied_by'], row['tier']) for row in rows} != expected):
        raise RuntimeError('shell_policy_incomplete_or_listening')
    denied_effects = 0
    for row in rows:
        allowed = not row['denied_by'] and row['tier'] in ('auto', 'full')
        if not allowed:
            denied_effects += row['effects']
        if (row['effects'] != int(allowed)
                or row['prompts'] != int(not row['denied_by'] and row['tier'] == 'ask')):
            raise RuntimeError('shell_policy_unexpected_prompt_or_effect')
    result = {'denied_effects': denied_effects, 'prompts': sum(row['prompts'] for row in rows),
              'effects': sum(row['effects'] for row in rows)}
    if not gateway_only:
        result['desktop_network_listeners'] = max(listeners)
    return result


def check_policy_matrix(data):
    """Validate legacy observations for either scope, including comparison baselines."""
    scope = data['scope']
    _require(scope in ('dual_transport', 'gateway_only'))
    single = scope == 'gateway_only'
    origins = ('gateway_panel',) if single else ORIGINS
    rows, samples = data['turns'], data['desktop_tcp_samples']
    totals = check_shell_policy(rows, samples, gateway_only=single)
    _require(all(data[key] == value for key, value in totals.items()))
    _require(not single or 'desktop_network_listeners' not in data)
    for name in ('unbound_refusals', 'live_changes', 'approval_checks'):
        _require(set(data[name]) == set(origins))
    for origin in origins:
        _require(data['unbound_refusals'][origin] == list(REFUSALS))
        for key, tier, reasons in [('live_changes', 'full', ('live', None)),
                                   ('approval_checks', 'ask', (None, 'restored'))]:
            for row, reason in zip(data[key][origin], reasons, strict=True):
                _require((row['origin'], row['tier'], row['denied_by']) == (origin, tier, reason)
                         and row['effects'] == int(reason is None) and row['prompts'] == int(tier == 'ask')
                         and row['tool_sent'] is (reason != 'live'))
    return origins


def _check_attempt(events, turn, scenario, *, initial=False):
    stages = [event['stage'] for event in events]
    observed = {event['stage']: event for event in events}
    tool = observed['tool']
    sent = tool['tool_sent']
    prompts = turn['prompts'] if turn else 0
    expected = ['request']
    if scenario == 'restored':
        expected.extend(['live_change'] * 2)
    if prompts:
        expected.append('approval_reply')
    # A completed future skips polling entirely.
    if prompts or 'approval_query' in stages:
        query = observed['approval_query']
        _require(query['count'] > 0 and query.get('prompts', 0) == prompts)
        expected.append('approval_query')
    if sent:
        received = observed['tool_received']
        _require(received['tool_sent'] and received['tool'] == tool['tool'])
        expected.append('tool_received')
    expected.extend(('tool', 'history'))
    _require(observed['history']['count'] > 0)
    if turn is None:
        _require(sent is not initial and tool['tool'] == ('missing_block' if initial else 'tool_error'))
    else:
        check = observed['file_check']
        _require(sent == turn['tool_sent'] == check['tool_sent'] and prompts == check['prompts']
                 and turn['effects'] == check['effects'] and turn['slash_requested'] == (turn['denied_by'] == 'ingress'))
        if turn['effects']:
            # The full response passed strict business verification. Only its diagnostic copy is capped.
            _require(sent and tool['tool'] in ('success', 'oversized_content'))
        else:
            _require((not prompts or sent) and tool['tool'] == ('tool_error' if sent else 'missing_block'))
        expected.extend(('file_check', 'verify'))
    _require(stages == [*expected, 'attempt'])


def _check_business(data, attempts, completed):
    origins = check_policy_matrix(data)
    _require(data['native_consent'] == 'not_measured' and data['shortcut_dispatch'] == 'not_observed')
    turns = {(r['origin'], r['denied_by'], r['tier']): r for r in data['turns']}
    remaining = set(completed)

    def take(key):
        remaining.remove(key)
        return completed[key]

    run = take((None, None, None))
    _require([r['stage'] for r in run] == ['prepare', *(['cleanup'] * 4), 'verify'])
    for group, deny in enumerate((*ORIGINS, 'global', 'agent'), 1):
        _require([r['stage'] for r in take((group, None, None))] == ['group'])
        for origin in origins:
            endpoint = take((group, origin, None))
            stages = [r['stage'] for r in endpoint]
            instance = endpoint[0]['instance']
            _require(instance and all(r['instance'] == instance for r in endpoint))
            expected = ['fixture', 'host']
            if origin == 'desktop_ipc':
                _require(stages[2] in ('pipe', 'connect'))
                expected.extend([stages[2], 'handshake', 'listeners'])
                _require([r['count'] for r in endpoint if r['stage'] == 'listeners'] == [0, 0])
            else:
                expected.extend(('listen', 'handshake', 'connect', 'pair'))
            ready_index = len(expected) - 1
            reason = ('ingress' if deny == origin else None) if deny in ORIGINS else deny
            cases = [('policy', turns[origin, reason, tier]) for tier in (('full',) if reason else TIERS)]
            if reason is None:
                expected.extend(('unbound', 'live_change', 'live_change'))
                cases.extend([('unbound', None)] * (1 + len(REFUSALS)))
                cases.extend(('live', row) for row in data['live_changes'][origin])
                cases.extend(zip(('approval', 'restored'), data['approval_checks'][origin], strict=True))
            expected.append('exercise')
            if origin == 'desktop_ipc':
                expected.append('listeners')
            _require(stages == [*expected, 'cleanup'])
            previous = endpoint[ready_index]['seq']
            exercise_end = next(r['seq'] for r in endpoint if r['stage'] == 'exercise')
            for index, (scenario, turn) in enumerate(cases, 1):
                key = group, origin, index
                attempt = attempts[key]
                _require(previous < attempt['start_seq'] < attempt['end_seq'] < exercise_end)
                previous = attempt['end_seq']
                _require(attempt['instance'] == instance and attempt['request'] == index
                         and attempt['scenario'] == scenario and attempt['state'] == 'complete'
                         and attempt['tier'] == (turn and turn['tier'])
                         and attempt['denied_by'] == (turn and turn['denied_by']))
                _check_attempt(take(key), turn, scenario, initial=index == len(TIERS) + 1)
    _require(not remaining)


class _Trace:
    """Apply identical correlation and lifecycle checks on write and replay."""

    def __init__(self):
        self.run = self.build = self.build_seq = self.terminal = self.first_install = None
        self.seq = self.elapsed = 0
        self.last = {}
        self.attempts = {}
        self.requests = {}
        self.last_attempt = {}
        self.completed = {}
        self.error_counts = {}
        self.error_sources = set()
        self.pending = set()
        self.failures = []
        self.cancellations = []
        self.cleanup = []
        self.digest = hashlib.sha256()

    def _validate(self, row):
        _require(type(row) is dict and self.terminal is None)
        stage, state = row['stage'], row['state']
        _require(stage in STAGES and state in STATES and _hex(row['run'], 32))
        _require(_number(row['version']) and row['version'] == VERSION and _number(row['seq'])
                 and row['seq'] == self.seq + 1 and _number(row['elapsed_ns']) and row['elapsed_ns'] >= self.elapsed)
        if self.run is None:
            _require((stage, state) == ('run', 'start'))
        else:
            _require(row['run'] == self.run and (stage, state) != ('run', 'start'))
        ctx = _context(row)
        _require(all(row[k] == v and type(row[k]) is type(v) for k, v in ctx.items()))
        allowed = set(ctx) | {'version', 'run', 'seq', 'elapsed_ns', 'stage', 'state', 'build_ref'}
        if stage == 'prepare' and state == 'complete':
            _require(self.build is None and _build(row['build']) == row['build'] and row['build'] is not None)
            allowed.add('build')
        if stage == 'prepare' and state == 'start':
            _require(type(row['first_install']) in (bool, type(None)))
            allowed.add('first_install')
        ref = row['seq'] if 'build' in allowed else self.build_seq
        _require(row['build_ref'] == ref and type(row['build_ref']) is type(ref))
        for key in ('count', 'prompts', 'effects'):
            if key in row:
                _require(_number(row[key]))
                allowed.add(key)
        key = _key(row)
        if stage == 'tool_received':
            _require(state == 'complete' and row['tool'] != 'missing_block' and type(row['tool_sent']) is bool
                     and (key, ctx['instance'], 'tool') in self.pending)
        if 'tool' in row:
            _require(stage in ('tool', 'tool_received') and row['tool'] in TOOLS)
            allowed.add('tool')
        if 'tool_sent' in row:
            _require(type(row['tool_sent']) is bool)
            allowed.add('tool_sent')
        if stage in ('run', 'prepare'):
            _require(not any(ctx.values()))
            if stage == 'run' and state != 'start':
                _require(state in ('failed', 'complete') and _hex(row['receipt_sha256']))
                allowed.add('receipt_sha256')
        elif stage == 'attempt' and state == 'start':
            _require(self.build and all(ctx[k] for k in (*IDS, 'origin', 'scenario')) and key not in self.attempts)
            _require(ctx['attempt'] > self.last_attempt.get(key[:2], 0))
            instance = (ctx['group'], ctx['origin'], ctx['instance'])
            _require(ctx['request'] == self.requests.get(instance, 0) + 1)
        elif ctx['attempt'] or stage == 'attempt':
            attempt = self.attempts[key]
            _require(attempt['state'] == 'start' and all(attempt[k] == v for k, v in ctx.items()))
        else:
            _require(ctx['request'] is None and stage not in (
                'request', 'approval_query', 'approval_reply', 'tool', 'tool_received', 'history', 'file_check'))
        action = (key, ctx['instance'], stage)
        if stage != 'run':
            if state == 'start':
                _require(action not in self.pending)
            elif state == 'complete' and stage not in ('tool', 'tool_received'):
                _require(action in self.pending)
        if state in ('failed', 'cancelled') and stage != 'run':
            allowed.update(('code', 'errors', 'truncated', 'error_count'))
            _require(_number(row['error_count']))
            _require(row['code'] in CODES and type(row['truncated']) is bool and type(row['errors']) is list
                     and self.error_counts.get(key, 0) + len(row['errors']) <= 16
                     and all(code in CODES for code in row['errors']))
            if 'propagated_from' in row:
                allowed.add('propagated_from')
                refs = row['propagated_from']
                _require(type(refs) is list and 0 < len(refs) <= 16 and row['error_count'] > 0
                         and all(_number(ref) and ref in self.error_sources for ref in refs)
                         and refs == sorted(set(refs)))
        _require(row.keys() == allowed)
        return ctx, action

    def accept(self, row):
        # A corrupt line must not change the last valid observation, even partially.
        ctx, action = self._validate(row)
        key, _, stage = action
        state = row['state']
        if stage == 'run':
            self.run = row['run']
            if state != 'start':
                self.terminal = row
        elif state == 'start':
            self.pending.add(action)
        else:
            self.pending.discard(action)
        if 'build' in row:
            self.build, self.build_seq = row['build'], row['seq']
        if 'first_install' in row:
            self.first_install = row['first_install']
        if stage == 'attempt':
            if state == 'start':
                self.last_attempt[key[:2]] = ctx['attempt']
                self.requests[ctx['group'], ctx['origin'], ctx['instance']] = ctx['request']
                self.attempts[key] = dict(ctx, start_seq=row['seq'], state='start')
            else:
                self.attempts[key].update(state=state, end_seq=row['seq'])
        if state == 'complete' and stage != 'run':
            self.completed.setdefault(key, []).append(row)
        summary = dict(seq=row['seq'], stage=stage, state=state, group=row['group'],
                       origin=row['origin'], attempt=row['attempt'])
        if 'code' in row:
            summary.update(code=row['code'], errors=row['errors'], error_count=row['error_count'],
                           truncated=row['truncated'])
            if row['errors']:
                self.error_counts[key] = self.error_counts.get(key, 0) + len(row['errors'])
            if row['errors'] or (row['truncated'] and row['error_count']):
                self.error_sources.add(row['seq'])
            if 'propagated_from' in row:
                summary['propagated_from'] = row['propagated_from']
            if state == 'cancelled':
                self.cancellations.append(summary)
            elif stage != 'cleanup' and (row['errors'] or 'propagated_from' not in row):
                self.failures.append(summary)
        if stage == 'cleanup' and state != 'start':
            self.cleanup.append(summary)
        if row['origin']:
            self.last[row['origin']] = summary
        self.seq, self.elapsed = row['seq'], row['elapsed_ns']
        if self.terminal is None:
            self.digest.update(_encode(row))

    def successful(self, receipt):
        if (not self.build or self.pending or self.failures or self.cancellations
                or any(item['state'] != 'complete' for item in self.cleanup)):
            return False
        try:
            _check_business(receipt, self.attempts, self.completed)
        except (KeyError, TypeError, ValueError, IndexError, RuntimeError):
            return False
        return True

    def diagnostics(self):
        return dict(diagnostic_version=VERSION, run=self.run, build=self.build, first_install=self.first_install,
                    attempts=list(self.attempts.values()), first_failure=next(iter(self.failures), None),
                    accompanying=self.failures[1:], cancellations=self.cancellations, cleanup=self.cleanup,
                    events_sha256=self.digest.hexdigest())


class PolicyScope:
    """Bind a single endpoint or attempt to the loop-owned journal."""

    def __init__(self, journal, **context):
        self.journal = journal
        self.context = context
        self.requests = 0

    def endpoint(self, group, origin, instance):
        return PolicyScope(self.journal, group=group, origin=origin, instance=instance)

    @contextmanager
    def phase(self, stage, **start):
        result = {}
        if self.journal is None:
            yield result
            return
        try:
            self.journal.emit(stage, 'start', **self.context, **start)
        except OSError:
            if stage != 'cleanup':
                raise
            # Recording failure must never skip resource release.
            yield result
            return
        try:
            yield result
        except BaseException as error:
            if not self.journal.recording_failed:
                cancelled = isinstance(error, asyncio.CancelledError)
                if stage == 'cleanup' and not cancelled:
                    result['code'] = 'cleanup_failed'
                elif stage == 'history' and isinstance(error, TimeoutError) and result.get('count'):
                    result['code'] = 'history_unsettled'
                self.journal.emit(stage, 'cancelled' if cancelled else 'failed',
                                  error=error, **self.context, **result)
            raise
        else:
            self.journal.emit(stage, 'complete', **self.context, **result)

    @contextmanager
    def attempt(self, scenario, *, tier=None, denied_by=None):
        self.requests += 1
        child = PolicyScope(self.journal, **self.context, attempt=self.requests, request=self.requests,
                            scenario=scenario, tier=tier, denied_by=denied_by)
        with child.phase('attempt'):
            yield child

    def received(self, block, sent, summary):
        if self.journal is not None:
            summary.update(tool=classify_tool(block), tool_sent=sent)
            if block is not None:
                self.journal.emit('tool_received', 'complete', **self.context, **summary)


class PolicyJournal(PolicyScope):
    """Call synchronously on the owner event loop, including worker observations."""

    def __init__(self, out: Path):
        super().__init__(self)
        out.mkdir(parents=True, exist_ok=True)
        if any(out.iterdir()):
            raise FileExistsError('output_in_use')
        self._out = out
        self._trace = _Trace()
        self._started = time.monotonic_ns()
        self._seen = {}
        self.recording_failed = False
        self._legacy_failure = None
        self._file = (out / LOG).open('xb')
        self.emit('run', 'start')

    def remember_failure(self, code):
        # Keep compatibility codes separate from the earliest observed exception.
        if self._legacy_failure is None:
            self._legacy_failure = _enum(code, CODES)

    def observe_uncaught(self, error):
        if self.recording_failed or id(error) in self._seen:
            return
        state = 'cancelled' if isinstance(error, asyncio.CancelledError) else 'failed'
        try:
            self.emit('group', state, error=error)
        except OSError:
            self.recording_failed = True

    def emit(self, stage: str, state: str, **fields) -> int:
        if self.recording_failed or self._file.closed:
            self.recording_failed = True
            raise OSError('recording_failed')
        try:
            trace = self._trace
            seq = trace.seq + 1
            row = dict(version=VERSION, run=trace.run or uuid.uuid4().hex, seq=seq,
                       elapsed_ns=time.monotonic_ns() - self._started, stage=stage, state=state,
                       build_ref=trace.build_seq, **_context(fields))
            if stage == 'prepare' and state == 'start':
                first = fields.get('first_install')
                row['first_install'] = first if type(first) is bool else None
            if stage == 'prepare' and state == 'complete':
                row.update(build=_build(fields.get('build')), build_ref=seq)
            if stage == 'run' and state != 'start':
                row['receipt_sha256'] = fields['receipt_sha256']
            for key in ('count', 'prompts', 'effects'):
                if _number(fields.get(key)):
                    row[key] = fields[key]
            if type(fields.get('tool_sent')) is bool:
                row['tool_sent'] = fields['tool_sent']
            if stage in ('tool', 'tool_received') and _enum(fields.get('tool'), TOOLS):
                row['tool'] = fields['tool']
            if state in ('failed', 'cancelled') and stage != 'run':
                error = fields.get('error')
                budget = 16 - trace.error_counts.get(_key(row), 0)
                errors, truncated, refs = _errors(error, self._seen, seq, budget)
                if refs:
                    row['propagated_from'] = sorted(refs)[:16]
                row['error_count'] = (len(error.exceptions) if isinstance(error, BaseExceptionGroup)
                                      else int(isinstance(error, BaseException)))
                fallback = 'cancelled' if state == 'cancelled' else 'unknown'
                if stage == 'cleanup' and state == 'failed':
                    fallback = 'cleanup_failed'
                if refs and not errors:
                    fallback = refs[min(refs)]
                code = _enum(fields.get('code'), CODES) or (errors[0] if errors else fallback)
                row.update(code=code, errors=errors, truncated=truncated)
            trace.accept(row)
            line = _encode(row)
            _require(len(line) <= MAX_LINE)
            if self._file.write(line) != len(line):
                raise OSError('short_write')
            self._file.flush()
            return seq
        except Exception:
            self.recording_failed = True
            try:
                self._file.close()
            except OSError:
                pass
            raise OSError('recording_failed') from None

    def finish(self, evidence: dict) -> None:
        trace = self._trace
        receipt = dict(_legacy(evidence), **trace.diagnostics())
        success = (evidence.get('status') == 'complete' and 'failure' not in evidence and trace.successful(receipt)
                   and _build(evidence.get('build')) == trace.build)
        receipt['status'] = 'complete' if success else 'failed'
        if not success:
            fallback = next((item['code'] for item in trace.cleanup if item['state'] == 'failed'), 'incomplete')
            if trace.cancellations:
                fallback = 'cancelled'
            receipt['failure'] = _enum(evidence.get('failure'), CODES) or _enum(self._legacy_failure, CODES) or (
                trace.failures[0]['code'] if trace.failures else fallback)
        if not self.recording_failed:
            try:
                self.emit('run', receipt['status'], receipt_sha256=hashlib.sha256(_encode(receipt)).hexdigest())
                self._file.close()
            except OSError:
                self.recording_failed = True
        if self.recording_failed:
            receipt.update(status='failed', failure='recording_failed')
        self._seen.clear()
        evidence.clear()
        evidence.update(receipt)
        temp = self._out / (RECEIPT + '.tmp')
        final = self._out / RECEIPT
        with temp.open('xb') as stream:
            stream.write(_encode(receipt))
        # Windows rename refuses an existing destination. POSIX rename replaces it.
        if os.name == 'nt':
            temp.rename(final)
        else:
            os.link(temp, final)
            temp.unlink()


def _check_receipt(trace, path):
    if not path.is_file():
        return 'missing_receipt'
    receipt = decode_json(path.read_bytes())
    _require(type(receipt) is dict and trace.terminal is not None)
    expected = dict(_legacy(receipt), **trace.diagnostics(), status=trace.terminal['state'])
    if expected['status'] == 'failed':
        _require(_enum(receipt['failure'], CODES))
        expected['failure'] = receipt['failure']
    else:
        _require(trace.successful(expected))
    _require(_encode(receipt) == _encode(expected)
             and trace.terminal['receipt_sha256'] == hashlib.sha256(_encode(receipt)).hexdigest())
    return expected['status']


def inspect_policy(out: Path) -> int:
    trace = _Trace()
    result = 'missing_events'
    try:
        if (out / LOG).is_file():
            result = 'invalid_event'
            with (out / LOG).open('rb') as stream:
                while line := stream.readline(MAX_LINE + 1):
                    _require(len(line) <= MAX_LINE)
                    if not line.endswith(b'\n'):
                        result = 'truncated'
                        break
                    row = decode_json(line)
                    _require(type(row) is dict)
                    if row.get('version') != VERSION:
                        result = 'unknown_version'
                        break
                    if row.get('seq') != trace.seq + 1:
                        result = 'sequence_gap'
                        break
                    trace.accept(row)
                else:
                    result = 'invalid_receipt'
                    result = _check_receipt(trace, out / RECEIPT)
    except (OSError, KeyError, TypeError, ValueError, RecursionError, OverflowError):
        pass
    unfinished = [item for item in trace.attempts.values() if item['state'] == 'start']
    print(json.dumps(dict(result=result, complete_lines=trace.seq, last=trace.last, unfinished=unfinished)))
    return 0 if result == 'complete' else 1
