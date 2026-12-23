"""Replay isolated ordinary and handoff paths or compare a rotating matrix."""

import argparse
from collections import Counter
from contextlib import contextmanager
import ctypes
import hashlib
import json
import multiprocessing
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time

from fixture_provider import install

ROOT = Path(__file__).resolve().parents[2]
BASE = 'a72b5e0df127868126eb384dfb79f1c4c47708e0'
COUNT_METHOD = 'handoff-core-v2'
LEGACY_SUFFIXES = ('.rs', '.py', '.ts', '.tsx', '.js', '.swift')
SOURCE_SUFFIXES = LEGACY_SUFFIXES + ('.mjs', '.cjs', '.sql', '.proto')
SCOPE = '''
src/session/projection.rs src/routing/session_key.rs src/bin/aleph-server/server_init.rs
src/bin/aleph-server/commands/start/builder/agent_init/mod.rs
src/bin/aleph-server/commands/start/builder/agent_init/common_handlers.rs
qa/nsh_s3_chat/handoff_bench.py qa/nsh_s3_chat/fixture_provider.py qa/nsh_s3_chat/test_handoff_live.py
'''.split() + ['src/gateway/' + name for name in '''
mod.rs handoff/mod.rs handoff/projection.rs handoff/admission.rs handoff/history.rs handoff/tests.rs
session_store/mod.rs session_store/types.rs session_store/file_backend/mod.rs session_store/file_backend/meta.rs
session_store/sqlite_backend/mod.rs session_store/handoff_cas.rs session_store/directory_cas.rs
session_manager/mod.rs router.rs execution_adapter.rs handlers/chat.rs handlers/agent.rs busy_queue/spawn.rs
continuation_lifecycle.rs method_census.rs method_visibility.rs lane.rs server/connection/mod.rs
server/connection/rpc/tests.rs execution_engine/history.rs execution_engine/run_loop/inner.rs
execution_engine/execute.rs handlers/session/db_handlers/modify.rs handlers/session/db_handlers/create.rs
inbound_router/agent_resolver.rs
'''.split()]


def legacy_inline_lines(lines):
    # Preserve the C1 heuristic verbatim for the published denominator and legacy deltas.
    counts = Counter()
    test_indent = None
    for line in lines:
        item = line.lstrip()
        indent = len(line) - len(item)
        if test_indent is None and item == '#[cfg(test)]':
            test_indent = indent
            block = False
        if test_indent is None:
            counts['production'] += 1
            continue
        counts['tests'] += 1
        if indent == test_indent and item.endswith('{'):
            block = True
        if (indent == test_indent and item == '}') or (not block and item.endswith((';', ','))):
            test_indent = None
    return dict(counts)


TEST_ATTRIBUTE = re.compile(
    r'#\[(?:cfg\(test\)|cfg\(all\(test, .*?\)\)|'
    r'cfg\(feature = "(?:handoff-bench|test-helpers)"\)|'
    r'cfg\(any\(test, feature = "test-helpers"\)\)|(?:tokio::)?test(?:\(.*?\))?)\]')


def rust_test_lines(lines):
    # Rustfmt aligns the closing delimiter with the item, including multiline signatures.
    total = 0
    start = None
    for index, line in enumerate(lines):
        item = line.lstrip()
        indent = len(line) - len(item)
        if start is None:
            attribute = TEST_ATTRIBUTE.match(item)
            if not attribute:
                continue
            start, level, block = index, indent, False
            item = item[attribute.end():].lstrip()
        if not item or item.startswith(('#[', '//')):
            continue
        if indent < level:
            # A tail expression can end without a semicolon.
            total += index - start
            start = None
            continue
        item = item.partition(' //')[0].rstrip()
        if indent == level and item.endswith('{'):
            block = True
        if block:
            finished = indent == level and item in ('}', '};', '},')
        else:
            finished = item.endswith(';') or (indent == level and item.endswith((',', '}')))
        if finished:
            total += index + 1 - start
            start = None
    return total if start is None else total + len(lines) - start


def source_lines(path, text, *, legacy=False):
    lines = text.splitlines()
    if '@generated' in '\n'.join(lines[:5]) or 'generated' in Path(path).parts:
        return {'generated': len(lines)}
    if (path.startswith(('qa/', 'tests/')) or '/tests/' in path or
            path.endswith(('/tests.rs', '_tests.rs', '/handoff_cas.rs', '/directory_cas.rs'))):
        return {'tests': len(lines)}
    if legacy:
        return legacy_inline_lines(lines)
    file = Path(path)
    if (path == 'src/gateway/method_census.rs' or
            set(file.parts[:-1]) & {'__tests__', 'fixtures', 'benches'} or
            file.name in ('tests.rs', 'bench.rs') or file.name.endswith('_test.py') or
            file.name.startswith('test_') or file.stem.endswith(('.test', '.spec', '.fixture', '.bench'))):
        return {'tests': len(lines)}
    role = 'frontend' if path.startswith(('interfaces/', 'desktop/', 'shared/ui_logic/')) else 'production'
    tests = rust_test_lines(lines) if file.suffix == '.rs' else 0
    return {k: n for k, n in ((role, len(lines) - tests), ('tests', tests)) if n}


def summarize_sources(files, frozen=None):
    before = Counter(production=0, tests=0, generated=0) if frozen is None else Counter(frozen, frontend=0)
    net = Counter(dict.fromkeys(before, 0))
    for path, pair in files.items():
        if frozen is None and path in SCOPE:
            before.update(pair['before'])
        net.update(pair['after'])
        net.subtract(pair['before'])
    after = {key: before[key] + delta for key, delta in net.items()}
    return dict(before=dict(before), after=after, net=dict(net))


def count_sources(base_tree, extra):
    def git(root, *args):
        return subprocess.check_output(['git', '-C', root, *args], text=True)

    if git(base_tree, 'rev-parse', 'HEAD').strip() != BASE or git(base_tree, 'status', '--porcelain'):
        raise ValueError('expected a clean a72b5e0df1 checkout')
    if git(ROOT, 'status', '--porcelain'):
        raise ValueError('expected a clean candidate checkout')
    head = git(ROOT, 'rev-parse', 'HEAD').strip()
    changes = git(ROOT, 'diff', '--no-renames', '--numstat', '-z', BASE, head, '--')
    totals = Counter()
    legacy_paths = set(SCOPE) | set(extra)
    paths = legacy_paths.copy()
    for entry in changes.split('\0'):
        if entry:
            added, removed, name = entry.split('\t', 2)
            if added == '-':
                totals['binary_files'] += 1
            else:
                totals.update(added=int(added), removed=int(removed))
            if name.endswith(LEGACY_SUFFIXES):
                legacy_paths.add(name)
            if name.endswith(SOURCE_SUFFIXES):
                paths.add(name)
    totals['net'] = totals['added'] - totals['removed']
    files = {name: {} for name in sorted(paths)}
    legacy_files = {name: {} for name in legacy_paths}
    for label, root in [('before', base_tree), ('after', ROOT)]:
        tracked = set(git(root, 'ls-files', '-z').split('\0'))
        for name, pair in files.items():
            path = root / name
            text = path.read_text() if name in tracked and path.is_file() else None
            pair[label] = source_lines(name, text) if text is not None else {}
            if name in legacy_paths:
                legacy_files[name][label] = (source_lines(name, text, legacy=True)
                                             if text is not None else {})
    # Freeze C1 as published. Only the two sides of the delta use the new classifier.
    legacy = summarize_sources(legacy_files)
    return dict(base=BASE, head=head, method=COUNT_METHOD, whole_repo=dict(totals),
                files=files, legacy=legacy, **summarize_sources(files, legacy['before']))


def check_work(expected, observed, run_id, elapsed_ns):
    if not run_id or elapsed_ns < 0:
        raise ValueError('missing execution or invalid duration')
    ids = [row['id'] for row in observed]
    if not ids or not all(ids) or len(set(ids)) != len(ids) or observed != expected:
        raise ValueError('message identity, order, author or digest mismatch')


def fingerprints(messages):
    result = []
    for message in messages:
        text = message['content']
        if isinstance(text, list):
            if not all(block.get('type') == 'text' for block in text):
                raise ValueError('unexpected model content block')
            text = ''.join(block['text'] for block in text)
        marker = text.partition(' ')[0]
        if not re.fullmatch(r'm-?\d+(?:-\d+)?', marker):
            raise ValueError('unexpected fixture message identifier')
        result.append({'id': marker, 'author': message['role'],
                       'sha256': hashlib.sha256(text.encode()).hexdigest()})
    return result


FIXTURE_TITLE = 'Fixture'
WORKSPACE = ('<system-reminder>\nSave any files you create or generate in the working directory named above '
             '(`cwd=` in Runtime Environment) — use a relative path, or that directory as the base for an '
             'absolute path. Only write to a different location when the user explicitly asks for one.'
             '\n</system-reminder>')
INTERJECTION = ('<system-reminder>\nThe user sent the following message:\n{}\n\n'
                'Please address this message and continue with your tasks.\n</system-reminder>')


def provider_input(body, root, fixture, index):
    messages = body['messages']
    if not body.get('stream') or not messages:
        raise ValueError('expected streaming fixture request')
    if body.get('tools'):
        if index >= len(fixture) or messages[-1] != {'role': 'user', 'content': WORKSPACE}:
            raise ValueError('unexpected chat request or workspace directive')
        rows = messages[:-1]
        if index:
            prefix, suffix = INTERJECTION.split('{}')
            wrapped = rows[-1]['content'] if rows else ''
            if not isinstance(wrapped, str) or not wrapped.startswith(prefix) or not wrapped.endswith(suffix):
                raise ValueError('unexpected user interjection')
            rows[-1] = dict(rows[-1], content=wrapped[len(prefix):-len(suffix)])
        observed = fingerprints(rows)
        if observed != fingerprints(fixture[:index + 1]):
            raise ValueError('unexpected fixture conversation')
        return 'chat', observed

    objective = fixture[0]['content']
    system = body.get('system', [])
    if len(system) != 1 or system[0].get('type') != 'text':
        raise ValueError('unknown auxiliary request')
    instruction = system[0]['text']
    if instruction.startswith('You are a strategist planning a long task before any work begins.'):
        kind = 'planner'
        os_name = 'macos' if sys.platform == 'darwin' else 'linux'
        prompt = (f'Task objective:\n{objective}\n\nEnvironment:\nos={os_name} cwd={root}\n\n'
                  'Available capabilities (the ONLY ones; do not assume others):\n'
                  '(capability surface not enumerated — keep guardrails about scope, not tools)\n\n'
                  'Return the Strategy JSON now.')
    elif instruction == 'You are a title generator. Output ONLY the title, nothing else.':
        kind = 'title'
        prompt = ('Generate a concise topic title (5-10 characters, same language as the message) '
                  f'for a conversation that starts with: {objective}')
    else:
        raise ValueError('unknown auxiliary instruction')
    if messages != [{'role': 'user', 'content': prompt}]:
        raise ValueError('unexpected auxiliary input')
    return kind, dict(fingerprints(fixture[:1])[0], prompt_sha256=hashlib.sha256(prompt.encode()).hexdigest(),
                      system_sha256=hashlib.sha256(instruction.encode()).hexdigest())


def serve_provider(aleph, pipe, fixture):
    auxiliary = {}
    index = 0
    lock = threading.Lock()

    def reply(body):
        nonlocal index
        received = time.monotonic_ns()
        with lock:
            try:
                kind, observed = provider_input(body, aleph.parent, fixture, index)
                if kind == 'chat':
                    pipe.send((received, observed))
                    index += 2
                    return fixture[index - 1]['content']
                if kind in auxiliary:
                    raise ValueError('duplicate auxiliary request')
                auxiliary[kind] = observed
                if kind == 'title':
                    return FIXTURE_TITLE
                return json.dumps(dict(objective='fixture', approach='reply', phases=[],
                                       guardrails=[], success_criteria='reply'))
            except (KeyError, TypeError, ValueError, IndexError, AttributeError):
                pipe.send((received, None))
                return 'invalid request'

    gate = aleph / 'unused'
    provider = install(aleph, gate, gate, gate, Path(os.devnull), reply_for=reply)
    try:
        pipe.send(provider.server_port)
        pipe.recv()
    finally:
        provider.shutdown()
        provider.server_close()
    pipe.send(auxiliary)


def process_usage(pid):
    if sys.platform == 'darwin':
        # Darwin sys/resource.h, rusage_info_v4. No per-direction call counts.
        usage = (ctypes.c_uint64 * 37)()
        if ctypes.CDLL(None).proc_pid_rusage(pid, 4, ctypes.byref(usage)):
            raise OSError('proc_pid_rusage failed')
        return dict(source='rusage_info_v4', peak_footprint_bytes=usage[30], read_bytes=usage[18],
                    write_bytes=usage[19], read_calls=None, write_calls=None)
    proc = Path('/proc') / str(pid)
    io = dict(line.split(': ') for line in (proc / 'io').read_text().splitlines())
    peak = re.search(r'VmHWM:\s+(\d+) kB', (proc / 'status').read_text())
    return dict(source='procfs', peak_rss_bytes=int(peak[1]) * 1024, read_bytes=int(io['read_bytes']),
                write_bytes=int(io['write_bytes']), read_calls=int(io['syscr']), write_calls=int(io['syscw']))


def machine(root):
    if sys.platform == 'darwin':
        cpu = subprocess.check_output(['sysctl', '-n', 'machdep.cpu.brand_string'], text=True).strip()
        device = subprocess.check_output(['df', root], text=True).splitlines()[-1].split()[0]
        info = subprocess.check_output(['diskutil', 'info', device], text=True)
        storage = [line.strip() for line in info.splitlines() if 'Solid State:' in line or 'Type (Bundle):' in line]
    else:
        cpu = platform.processor() or platform.machine()
        storage = subprocess.check_output(['stat', '-f', '-c', '%T', root], text=True).strip()
    return dict(cpu=cpu, cores=os.cpu_count(), storage=storage, platform=platform.platform(), load=os.getloadavg())


def run_panel_draft(server, root, session, history):
    source = server.parents[2] / 'interfaces/panel'
    panel = root / 'panel'
    shutil.copytree(source, panel, ignore=shutil.ignore_patterns('.nsh', 'out-*', 'target'))
    manifest = panel / 'nsh.json'
    config = json.loads(manifest.read_text())
    config['rust'] = os.path.relpath(source, panel)
    manifest.write_text(json.dumps(config))
    cache = ROOT / 'target/handoff-panel'
    cache.mkdir(parents=True, exist_ok=True)
    (panel / 'target').symlink_to(cache, target_is_directory=True)
    test = panel / 'App.test.tsx'
    with test.open('a') as file:
        fixture = json.dumps(dict(session=session, history=history))
        file.write(f'\nconst draftFixture = {fixture};\n')
        file.write(Path(__file__).with_name('handoff_draft.test.tsx').read_text())
    return subprocess.check_output(['nsh', 'test', test, '--filter', 'handoff baseline opens an empty draft'],
                                   stderr=subprocess.STDOUT, text=True)


class DraftChanged(ValueError):
    def __init__(self, changes):
        self.changes = changes
        super().__init__('empty draft changed stored conversations or history: ' + ', '.join(changes))


def wait_for_draft_session(list_sessions, key, messages):
    deadline = time.monotonic() + 20
    first_message = messages[0]['content']
    run_id = messages[-1].get('run_id')
    # Rust str::trim excludes four controls that Python treats as whitespace.
    file_title = re.sub(r'^[^\S\x1c-\x1f]+|[^\S\x1c-\x1f]+\Z', '', first_message)
    if len(file_title) > 60:
        file_title = file_title[:60] + '...'
    while time.monotonic() < deadline:
        sessions = list_sessions()
        if time.monotonic() >= deadline:
            break
        if key not in sessions:
            raise ValueError('missing stored conversation for draft')
        session = sessions[key]
        topic = session.get('topic')
        if not topic or topic not in (first_message, file_title, FIXTURE_TITLE):
            raise ValueError('unexpected draft title')
        last_run = session.get('last_run')
        if not run_id or not isinstance(last_run, dict) or last_run.get('run_id') != run_id:
            raise ValueError('unexpected draft run')
        usage = session.get('input_tokens'), session.get('output_tokens')
        if usage not in ((100, 12), (200, 24)):
            raise ValueError('unexpected draft usage')
        if topic == FIXTURE_TITLE and usage == (200, 24):
            return sessions
        time.sleep(0.05)
    raise TimeoutError('draft title or usage did not settle')


def measure_draft(call, aleph, server, history):
    def list_sessions():
        return {row['key']: row for row in call('sessions.list', {})['sessions']}

    def snapshot_files():
        store = aleph / 'data/sessions'
        return {p.relative_to(store): hashlib.sha256(p.read_bytes()).digest() if p.is_file() else None
                for p in store.rglob('*')}

    key = history['session_key']
    if not history['messages']:
        raise ValueError('missing stored conversation for draft')
    sessions = wait_for_draft_session(list_sessions, key, history['messages'])
    files = snapshot_files()
    if not any(files.values()):
        raise ValueError('missing stored conversation for draft')
    messages = json.dumps(history['messages'], sort_keys=True)
    output = run_panel_draft(server, aleph.parent, sessions[key], history)
    records = re.findall(r'^HANDOFF_DRAFT (.+)$', output, re.MULTILINE)
    if len(records) != 1:
        raise ValueError('missing measured Panel transition')
    result = json.loads(records[0])
    count = len(history['messages'])
    if result['ns'] <= 0 or result['visible'] != [count, 0, count]:
        raise ValueError('invalid Panel draft transition')
    after = list_sessions()
    persisted = snapshot_files()
    restored = call('chat.history', {'session_key': key, 'scrollback': {}})
    changes = []
    if sessions.keys() != after.keys():
        changes.append('session_keys')
    if persisted != files:
        if persisted.keys() - files.keys():
            changes.append('files_added')
        if files.keys() - persisted.keys():
            changes.append('files_removed')
        if any(files[p] != persisted[p] for p in files.keys() & persisted.keys()):
            changes.append('files_changed')
    if restored['session_key'] != key:
        changes.append('restored_key')
    if json.dumps(restored['messages'], sort_keys=True) != messages:
        changes.append('messages')
    if changes:
        raise DraftChanged(changes)
    return dict(panel_headless_ns=result['ns'], visible_messages=result['visible'],
                sessions=len(sessions), messages=count, session_entries=len(files), created=0)


def checked_history_ids(history, key, expected, turns, pinned_ids, elapsed_ns, *, final=False):
    if history['session_key'] != key or history['active_run'] or history['pending']:
        raise ValueError('history session mismatch or no longer idle')
    rows = history['messages']
    ids = [row.get('message_id') for row in rows]
    previous_ids = turns[-2]['history_ids'] if len(turns) > 1 else []
    if (len(ids) != len(expected) or not all(ids) or len(ids) != len(set(ids)) or
            ids[:-2] != previous_ids or (pinned_ids is not None and ids != pinned_ids)):
        raise ValueError('unstable history identity or unconfirmed execution')
    for reply, turn in zip(rows[1::2], turns, strict=True):
        if not final and reply is rows[-1] and 'run_id' not in reply:
            continue
        if reply.get('run_id') != turn['run_id']:
            raise ValueError('unstable history identity or unconfirmed execution')
    check_work(expected, fingerprints(rows), turns[-1]['run_id'], elapsed_ns)
    return ids


def exercise(gateway, pipe, aleph, fixture, report):
    from model_usage_gateway import paired_web_rpc

    first = {}

    def observe(frame):
        data = frame.get('params', {})
        if frame['method'] == 'stream.response_chunk' and data.get('delta'):
            first.setdefault(data['run_id'], time.monotonic_ns())

    key = None
    accepted_ids = set()
    with paired_web_rpc(gateway.server, gateway.root, gateway.env, aleph, gateway.port,
                        'u-owner', observe_event=observe) as call:
        for index in range(0, len(fixture), 2):
            target = {'session_key': key} if key else {'agent_id': 'main'}
            params = dict(target, message=fixture[index]['content'], stream=True, mode='chat')
            start = time.monotonic_ns()
            receipt = call('chat.send', params)
            ack = time.monotonic_ns()
            run = receipt['run_id']
            accepted = receipt['message_id']
            if (not run or not accepted or not receipt['streaming'] or not receipt['session_key'] or
                    accepted in accepted_ids or any(t['run_id'] == run for t in report['turns']) or
                    first.get(run, start) < start or (key and key != receipt['session_key'])):
                raise ValueError('invalid send receipt')
            accepted_ids.add(accepted)
            key = receipt['session_key']
            if not pipe.poll(15):
                raise TimeoutError('provider not reached')
            received, observed = pipe.recv()
            if observed is None:
                raise ValueError('provider rejected request')
            sample = dict(run_id=run, accepted_id_sha256=hashlib.sha256(accepted.encode()).hexdigest(),
                          cache='warm' if index else 'cold', ack_ns=ack - start,
                          provider_ns=received - start, model_input=observed)
            report['turns'].append(sample)
            check_work(fingerprints(fixture[:index + 1]), observed, run, received - start)
            deadline = time.monotonic() + 20
            while run not in first and time.monotonic() < deadline:
                call.read_frame('stream.response_chunk')
            sample['first_delta_ns'] = first[run] - start
            history_params = {'session_key': key, 'scrollback': {}}
            expected = fingerprints(fixture[:index + 2])
            pinned_ids = None
            while time.monotonic() < deadline:
                history = call('chat.history', history_params)
                if pinned_ids is not None or not (history['active_run'] or history['pending']):
                    rows = history['messages']
                    if pinned_ids is None:
                        last = rows[-1] if rows else {}
                        sample['first_idle'] = dict(
                            roles=[row.get('role') for row in rows], run_id_present='run_id' in last,
                            matches_current=last.get('run_id') == run,
                            matches_previous=any(last.get('run_id') == t['run_id'] for t in report['turns'][:-1]))
                    pinned_ids = checked_history_ids(history, key, expected, report['turns'], pinned_ids,
                                                     time.monotonic_ns() - start)
                    if 'run_id' in rows[-1]:
                        break
                time.sleep(0.05)
            else:
                raise TimeoutError('run did not settle')
            sample['settled_ns'] = time.monotonic_ns() - start
            read = time.monotonic_ns()
            history = call('chat.history', history_params)
            sample['history_ns'] = time.monotonic_ns() - read
            ids = checked_history_ids(history, key, expected, report['turns'], pinned_ids,
                                      sample['history_ns'], final=True)
            sample.update(history_ids=ids, author_agent_id=history['messages'][-1].get('author_agent_id'))
        report['draft'] = measure_draft(call, aleph, gateway.server, history)
        if pipe.poll():
            raise ValueError('extra provider request')


@contextmanager
def exclusive():
    import fcntl
    with open(f'/tmp/aleph-handoff-{os.getuid()}.lock', 'a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield


@exclusive()
def run_case(server: Path, case: str, seed: int, out: Path) -> dict:
    if case != 'baseline':
        raise ValueError('only the ordinary baseline is defined')
    sys.path.insert(0, str(ROOT / 'qa'))
    from motion_gateway import Gateway, write_config
    from run import fixture_port, sha256

    out = out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    report = dict(case=case, seed=seed, same_chat_switch='unsupported', backend='file',
                  transport='wss-v1', turns=[], exit_code=1)
    stage = 'server_path'
    try:
        server = server.resolve(strict=True)
        stage = 'server_sha256'
        report['server_sha256'] = sha256(server)
        stage = 'machine'
        report['machine'] = machine(out)
        stage = 'baseline'
        fixture = [{'role': role, 'content': f'm{seed}-{i} {role} turn {i // 2 + 1}'}
                   for i, role in enumerate(('user', 'assistant') * 2)]
        with tempfile.TemporaryDirectory(dir=out) as directory:
            root = Path(directory)
            home, aleph = root / 'home', root / 'aleph'
            home.mkdir()
            aleph.mkdir()
            port = fixture_port()
            write_config(aleph, port, None)
            with (aleph / 'config.toml').open('a') as config:
                config.write('\n[general]\nsession_store_backend = "file"\n')
            env = dict(PATH=os.environ['PATH'], HOME=str(home), ALEPH_HOME=str(aleph),
                       TMPDIR=str(root), NO_PROXY='127.0.0.1,localhost')
            ctx = multiprocessing.get_context('spawn')
            parent, child = ctx.Pipe()
            provider = ctx.Process(target=serve_provider, args=(aleph, child, fixture))
            provider.start()
            child.close()
            try:
                if not parent.poll(10):
                    raise TimeoutError('provider startup failed')
                report.update(provider_port=parent.recv(), gateway_port=port)
                with open(os.devnull, 'w') as log:
                    gateway = Gateway(server, root, env, port, log)
                    try:
                        gateway.start(graceful_shutdown=True)
                        report['before'] = process_usage(gateway.child.pid)
                        exercise(gateway, parent, aleph, fixture, report)
                        report['after'] = process_usage(gateway.child.pid)
                    finally:
                        if gateway.child:
                            report['gateway_exit'] = gateway.stop()
                files = (aleph / 'data/sessions').rglob('*')
                report['store_bytes'] = sum(p.stat().st_size for p in files if p.is_file())
            finally:
                if provider.is_alive():
                    parent.send('stop')
                provider.join(5)
                if provider.is_alive():
                    provider.terminate()
                    provider.join()
                report['provider_exit'] = provider.exitcode
                try:
                    if provider.exitcode == 0:
                        report['auxiliary'] = parent.recv()
                finally:
                    parent.close()
            if not isinstance(report.get('auxiliary'), dict) or set(report['auxiliary']) != {'planner', 'title'}:
                raise ValueError('missing auxiliary or extra provider request')
            if report['gateway_exit'] or report['provider_exit'] or not report['store_bytes']:
                raise RuntimeError('unsuccessful shutdown or empty session store')
            report['exit_code'] = 0
            return report
    except Exception as error:
        report['failure_stage'] = stage
        report['error'] = type(error).__name__
        if isinstance(error, DraftChanged):
            report['draft_changes'] = error.changes
        raise
    finally:
        (out / 'result.json').write_text(json.dumps(report, indent=2) + '\n')


def compare_runs(root: Path) -> dict:
    from handoff_matrix import compare_runs as compare
    return compare(root)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--baseline', action='store_true')
    mode.add_argument('--variant', choices=['base', *'ABCDE'], help='standalone runs cannot rank builds')
    mode.add_argument('--matrix', type=Path, help='JSON mapping base and A through E to release builds')
    mode.add_argument('--compare', type=Path, help='replay a matrix directory')
    mode.add_argument('--count', type=Path, metavar='BASE_TREE')
    parser.add_argument('--include', action='append', default=[], help='also count moved source paths')
    parser.add_argument('--server', type=Path)
    parser.add_argument('--seed', type=int, default=20261220)
    parser.add_argument('--out', type=Path)
    args = parser.parse_args()
    if not args.out and not args.compare:
        parser.error('--out is required for collection')
    if args.variant or args.matrix or args.compare:
        from handoff_matrix import run_matrix, save
        if args.seed != 20261220:
            parser.error('the handoff matrix uses seed 20261220')
        if args.compare:
            result = compare_runs(args.compare)
            output = args.out or args.compare
            output.mkdir(parents=True, exist_ok=True)
            save(output / 'comparison.json', result)
        else:
            if args.variant:
                if not args.server:
                    parser.error('--variant requires --server')
                builds = {args.variant: dict(server=str(args.server))}
            else:
                builds = json.loads(args.matrix.read_text())
                if set(builds) != {'base', *'ABCDE'}:
                    parser.error('--matrix needs base and A through E')
            result = run_matrix(builds, args.out.resolve(), [sys.executable, *sys.argv])
        print(result['source'], result['verdict'], result.get('winner') or result.get('preferred') or result.get('reason', ''))
        if result['verdict'] in ('failed', 'no_eligible', 'retest'):
            raise SystemExit(1)
    elif args.count:
        result = count_sources(args.count, args.include)
        args.out.mkdir(parents=True, exist_ok=True)
        (args.out / 'counts.json').write_text(json.dumps(result, indent=2) + '\n')
        print(result['before'], result['after'], result['whole_repo'])
    elif args.server:
        result = run_case(args.server, 'baseline', args.seed, args.out)
        print(f"{len(result['turns'])} verified turns, {result['draft']['created']} empty sessions")
    else:
        parser.error('--baseline requires --server')


if __name__ == '__main__':
    main()
