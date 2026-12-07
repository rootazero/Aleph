#!/usr/bin/env python3
"""Replay the native Agents workspace against a private macOS Desktop IPC Gateway."""

import argparse
from collections import Counter
from contextlib import ExitStack
import json
from math import ceil
import os
from pathlib import Path
import platform
import re
import ssl
from statistics import median
import sys
import tempfile
import time
from urllib.request import urlopen

from run import sha256
from session_restart import (Gateway, NoAccessibilityTree, desktop_rpc, fixture_port, launch_shell,
                             native, stop_shell, wait_for, write_config, write_json)

MAIN = 'Open agent Main Agent'
QUALITY = 'Open agent Quality Agent'
ROSTER = {MAIN, QUALITY}
BACK = {'All agents', '全部智能体', '返回目录'}
OVERVIEW = {'Agent overview', '智能体概览'}
FILES = {'Agent workspace files', '智能体工作区文件'}
ALL = {'All', '全部'}
CHANNEL = {'Channel', '通道', '渠道'}
IDENTITY_FILES = {f'Open file {name}.md' for name in ('AGENTS', 'SOUL', 'TOOLS', 'IDENTITY', 'HEARTBEAT')}
MENUS = {'Chat tools and pages', '聊天工具与页面', 'More', '更多'}
ENTRIES = {'Open Agents', 'Open 智能体', '打开智能体', 'More: Agents', '更多：智能体'}
RPC_OBSERVATION_SECONDS = 0.150


def press(args, pid, visible, names):
    matches = visible & names
    if not matches:
        raise RuntimeError(f'Cannot find {sorted(names)} in {sorted(visible)}')
    native(args.helper, 'press', pid, min(matches))


def expect(args, pid, name, matches):
    return wait_for(args.helper, pid, args.out / f'{name}.json', matches)


def show_agents(args, pid, stage):
    visible = expect(args, pid, f'{stage}-landing', lambda current: current & (MENUS | ENTRIES))
    if not visible & ENTRIES:
        press(args, pid, visible, MENUS)
        visible = expect(args, pid, f'{stage}-navigation', lambda current: current & ENTRIES)
    press(args, pid, visible, ENTRIES)
    visible = expect(args, pid, f'{stage}-agents', lambda current: ROSTER <= current or current & BACK)
    if not ROSTER <= visible:
        press(args, pid, visible, BACK)
        visible = expect(args, pid, f'{stage}-roster', lambda current: ROSTER <= current)
    return visible


def seed_roster(gateway, out):
    with desktop_rpc(gateway.endpoint) as call:
        created = call('agents.create', {'id': 'quality', 'name': 'Quality Agent', 'archetype': 'expert'})
        assert created['success'], created
        roster = call('agents.list', {})['agents']
        assert {agent['id'] for agent in roster} == {'main', 'quality'}, roster
        details = {agent['id']: call('agents.get', {'id': agent['id']})['definition']['id'] for agent in roster}
        write_json(out / 'roster-fixture.json', {'roster': roster, 'definition_ids': details})
        assert all(agent_id == definition_id for agent_id, definition_id in details.items()), details


def seed_sessions(gateway):
    # The Gateway loads assistant runtimes from the persisted roster at startup.
    gateway.stop()
    gateway.start('agents-runtime.sock')
    keys = {}
    with desktop_rpc(gateway.endpoint) as call:
        for agent, title in (('main', 'Main fixture conversation'), ('quality', 'Quality fixture conversation')):
            key = call('chat.send', {'message': title, 'mode': 'chat', 'agent_id': agent})['session_key']
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline:
                rows = call('sessions.list', {'agent_id': agent})['sessions']
                if any(row['key'] == key for row in rows):
                    call('sessions.set_topic', {'session_key': key, 'topic': title})
                    keys[agent] = key
                    break
                time.sleep(0.2)
            if agent not in keys:
                raise RuntimeError(f'Missing fixture conversation for {agent}')
    return keys


def verify_cron_save(args, pid, gateway):
    name = 'QA Quality schedule'
    prompt = 'Prepare a Quality summary.'
    for label, value in (('Job name', name), ('Scheduled job prompt', prompt), ('Schedule value', '0 0 3 * * *')):
        native(args.helper, 'replace-text', pid, label, value)
        expect(args, pid, f'cron-{label.lower().replace(" ", "-")}', lambda current: value in current)
    visible = expect(args, pid, 'cron-save-ready', lambda current: 'Create scheduled job' in current)
    press(args, pid, visible, {'Create scheduled job'})
    expect(args, pid, 'cron-saved', lambda current: {'Scheduled job created.', f'Open scheduled job {name}'} <= current)
    with desktop_rpc(gateway.endpoint) as call:
        jobs = call('cron.list', {})['jobs']
    stored, = [job for job in jobs if job['name'] == name]
    assert stored['agent_id'] == 'quality' and stored['prompt'] == prompt and stored['enabled'] is False, stored
    assert stored['schedule_kind']['kind'] == 'cron' and stored['schedule_kind']['expr'] == '0 0 3 * * *', stored
    write_json(args.out / 'cron-readback.json', stored)


def verify_workflows(args, pid, gateway, trace_fixture):
    steps = [
        ('sessions', {'Agent sessions', '智能体会话'}, lambda current:
         'Open chat Quality fixture conversation' in current and 'Open chat Main fixture conversation' not in current),
        ('cron', {'Agent scheduled jobs', '智能体计划任务'}, lambda current:
         {'Scheduled job Agent ID', 'quality'} <= current),
        ('trace', {'Agent trace', '智能体追踪'}, lambda current:
         {'Trace task ID', 'Agent · quality'} <= current),
    ]
    for name, action, landed in steps:
        show_agents(args, pid, name)
        native(args.helper, 'press', pid, QUALITY)
        ready = expect(args, pid, f'{name}-agent', lambda current: current & action)
        press(args, pid, ready, action)
        expect(args, pid, f'{name}-verified', landed)
        if name == 'cron':
            verify_cron_save(args, pid, gateway)
    show_agents(args, pid, 'trace-main-directory')
    native(args.helper, 'press', pid, MAIN)
    action = {'Agent trace', '智能体追踪'}
    visible = expect(args, pid, 'trace-main-agent', lambda current: current & action)
    press(args, pid, visible, action)
    expect(args, pid, 'trace-main-start', lambda current:
           {'Agent · main', 'Waiting for agent trace events…'} <= current)
    ready, release = trace_fixture
    with desktop_rpc(gateway.endpoint) as call:
        run = call('chat.send', {'message': 'desktophello', 'mode': 'code', 'agent_id': 'main',
                                 'channel': 'gui:chat', 'stream': True})
        trace_task = run['run_id']
        deadline = time.monotonic() + 20
        while not ready.is_file() and time.monotonic() < deadline:
            time.sleep(0.1)
        assert ready.is_file(), 'Loopback provider did not reach the held final reply'
        replay = call('trace.get', {'task_id': trace_task})
    completed = {row['event']['call']['tool_name'] for row in replay['traces']
                 if row['event']['kind'] == 'tool_call_completed'}
    assert replay['task']['agent_id'] == 'main' and {'file_write', 'file_edit'} <= completed, replay
    write_json(args.out / 'trace-readback.json', replay)

    def has_completed_edit(current):
        return any(label.startswith('Tool done: file_edit') for label in current)

    expect(args, pid, 'trace-live-tool-completed', has_completed_edit)
    native(args.helper, 'replace-text', pid, 'Trace task ID', trace_task)
    visible = expect(args, pid, 'trace-input', lambda current: {trace_task, 'Load replay'} <= current)
    press(args, pid, visible, {'Load replay'})
    final_step = re.compile(r'Step ([1-9][0-9]*) of \1')
    visible = expect(args, pid, 'trace-replay-complete', lambda current:
                     any(final_step.fullmatch(label) for label in current)
                     and any(label.startswith('Tool done: file_write') for label in current))
    count = next(int(match[1]) for label in visible if (match := final_step.fullmatch(label)))
    assert count > 1, visible
    press(args, pid, visible, {'Previous step'})
    expect(args, pid, 'trace-replay-previous', lambda current: f'Step {count - 1} of {count}' in current)
    release.touch()
    native(args.helper, 'replace-text', pid, 'Trace task ID', 'qa-missing-trace')
    visible = expect(args, pid, 'trace-missing-input', lambda current: {'qa-missing-trace', 'Load replay'} <= current)
    press(args, pid, visible, {'Load replay'})
    expect(args, pid, 'trace-replay-error', lambda current: 'This trace could not be loaded.' in current)


def observe(args, pid, matches):
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        rows = json.loads(native(args.helper, 'list', pid))
        labels = {label for row in rows for label in row['labels']}
        if matches(labels):
            return labels
        time.sleep(0.01)
    write_json(args.out / 'benchmark-timeout.json', rows)
    raise TimeoutError(f'Benchmark view absent. See {args.out / "benchmark-timeout.json"}')


def gateway_request_count(port):
    # The ephemeral Gateway listens on loopback and uses a self-signed certificate.
    context = ssl._create_unverified_context()
    with urlopen(f'https://127.0.0.1:{port}/metrics', context=context, timeout=5) as response:
        metric = 'aleph_gateway_request_duration_ms_count '
        return next(int(line.removeprefix(metric)) for line in response.read().decode().splitlines()
                    if line.startswith(metric))


def benchmark(args, pid, port, viewport):
    category = {'Agent category'}
    channels = {'Agent channels'}

    def choose_category(args, pid, visible, choice):
        if visible & category:
            press(args, pid, visible, category)
            observe(args, pid, lambda current: current & choice)
            native(args.helper, 'choose', pid, min(choice))
        else:
            press(args, pid, visible, choice)

    def measure(visible, action, completed, activate=press):
        # Let reads from setup finish before establishing the action's counter.
        time.sleep(RPC_OBSERVATION_SECONDS)
        before = gateway_request_count(port)
        start = time.perf_counter_ns()
        try:
            activate(args, pid, visible, action)
        except RuntimeError:
            write_json(args.out / 'benchmark-press-failure.json', json.loads(native(args.helper, 'list', pid)))
            raise
        observed = observe(args, pid, completed)
        elapsed = (time.perf_counter_ns() - start) / 1e6
        # Count follow-up reads started by the rendered page before the next input.
        time.sleep(RPC_OBSERVATION_SECONDS)
        return observed, {'ms': elapsed, 'rpc': gateway_request_count(port) - before}

    def directory(visible):
        if QUALITY not in visible:
            press(args, pid, visible, BACK)
            return observe(args, pid, lambda current: QUALITY in current)
        return visible

    width, height = viewport
    visible = directory(observe(args, pid, lambda current: QUALITY in current or current & BACK))
    observations = []
    for index in range(args.warmups + args.samples):
        visible, filtered = measure(visible, CHANNEL, lambda current:
                                    'No agents in this category' in current and ROSTER.isdisjoint(current),
                                    activate=choose_category)
        choose_category(args, pid, visible, ALL)
        visible = observe(args, pid, lambda current: ROSTER <= current)

        press(args, pid, visible, {MAIN})
        visible = observe(args, pid, lambda current: current & OVERVIEW and 'main' in current)
        visible = directory(visible)
        visible, selection = measure(visible, {QUALITY}, lambda current:
                                     current & OVERVIEW and 'Quality Agent' in current and 'quality' in current)
        visible, files = measure(visible, FILES, lambda current: 'Open file SOUL.md' in current)
        visible, bindings = measure(visible, channels, lambda current: current & {'Not Bound', 'No channels bound'})
        visible = directory(visible)
        observations.append({'width': width, 'height': height, 'index': index, 'warmup': index < args.warmups,
                             'filter': filtered, 'selection': selection, 'files': files, 'channels': bindings})
    write_json(args.out / 'benchmark.json', observations)
    measured = observations[args.warmups:]
    summary = {}
    for action in ('filter', 'selection', 'files', 'channels'):
        times = sorted(row[action]['ms'] for row in measured)
        counts = Counter(row[action]['rpc'] for row in measured)
        summary[action] = {
            'median_ms': median(times), 'p95_ms': times[ceil(0.95 * len(times)) - 1],
            'samples': len(times), 'rpc_histogram': dict(sorted(counts.items())),
        }
    write_json(args.out / 'benchmark-summary.json', {str(width): summary})


def verify_layout(args, pid, visible):
    def has_quality_files(current):
        return 'Quality Agent' in current and 'Open file SOUL.md' in current

    def matches_viewport(current, width):
        if not has_quality_files(current):
            return False
        if width == 390:
            return ROSTER.isdisjoint(current) and bool(BACK & current)
        return ROSTER <= current and BACK.isdisjoint(current)

    def check_split(current, width, stage):
        if width == 390:
            return
        roster = tuple(map(float, native(args.helper, 'bounds', pid, QUALITY).split()))
        files_tab = tuple(map(float, native(args.helper, 'bounds', pid, min(current & FILES)).split()))
        write_json(args.out / f'{stage}-split-bounds.json', {'roster': roster, 'files_tab': files_tab})
        if roster[0] + roster[2] > files_tab[0]:
            raise RuntimeError(f'Agents roster overlaps detail at {width} points')

    if not matches_viewport(visible, args.width):
        raise RuntimeError(f'Unexpected Agents directory or detail at {args.width} points')
    check_split(visible, args.width, 'initial')
    other_width = 390 if args.width == 1200 else 1200
    for width in (other_width, args.width):
        resize(args, pid, width)
        visible = expect(args, pid, f'layout-{width}', lambda current: matches_viewport(current, width))
        check_split(visible, width, f'layout-{width}')
    return visible


def resize(args, pid, width):
    size = native(args.helper, 'size', pid, width, 800)
    viewport = tuple(map(float, size.split()))
    if abs(viewport[0] - width) > 10:
        raise RuntimeError(f'Requested {width} points, native window is {viewport[0]} points')
    return viewport


def verify_file_save(args, pid, gateway, visible):
    filename = 'SOUL.md'
    content = '# Native Agents verification\n\nSaved through Desktop IPC.\n'
    press(args, pid, visible, {f'Open file {filename}'})
    visible = expect(args, pid, 'file-content-ready', lambda current: {'Workspace file contents', 'Edit'} & current)
    if 'Workspace file contents' not in visible:
        press(args, pid, visible, {'Edit'})
        expect(args, pid, 'file-editor', lambda current: 'Workspace file contents' in current)
    native(args.helper, 'replace-text', pid, 'Workspace file contents', content)
    visible = expect(args, pid, 'file-save-ready', lambda current: 'Save' in current and content in current)
    press(args, pid, visible, {'Save'})
    expect(args, pid, 'file-saved', lambda current: 'File saved.' in current)
    with desktop_rpc(gateway.endpoint) as call:
        stored = call('agents.files.get', {'agent_id': 'quality', 'filename': filename})
    assert stored['content'] == content, stored
    write_json(args.out / 'file-readback.json', stored)


def verify_agent_catalog(args, pid, visible):
    for page, labels, messages in (
        ('skills', {'Agent skills', '智能体技能'}, {'The Skills provider is disabled.'}),
        ('channels', {'Agent channels', '智能体通道'}, {'Not Bound', 'No channels bound'}),
        ('teams', {'Agent teams', '智能体团队'}, {'No team memberships'}),
    ):
        press(args, pid, visible, labels)
        visible = expect(args, pid, f'agent-{page}', lambda current: messages & current)
    return visible


def verify_agent_settings(args, pid, gateway, visible):
    press(args, pid, visible, OVERVIEW)
    visible = expect(args, pid, 'settings-overview', lambda current:
                     {'Agent name', 'Agent description'} <= current)
    assert 'Edit Agent settings' not in visible, visible
    description = 'QA verified the native Agent settings.'
    native(args.helper, 'replace-text', pid, 'Agent description', description)
    visible = expect(args, pid, 'settings-draft', lambda current: description in current)
    press(args, pid, visible, {'Save Agent settings'})
    visible = expect(args, pid, 'settings-confirmed', lambda current:
                     any(label.startswith('Agent settings saved.') for label in current))
    with desktop_rpc(gateway.endpoint) as call:
        stored = call('agents.get', {'id': 'quality'})['definition']
    assert stored['identity']['description'] == description, stored
    assert {'Agent name', description} <= visible, visible
    write_json(args.out / 'settings-readback.json', stored)


def verify_agent_lifecycle(args, pid, gateway):
    agent_id, name = 'qa-created', 'QA Created Agent'
    entry = f'Open agent {name}'
    default_control = {'Change default agent', '更改默认智能体'}
    default_badge = {'Default agent', '默认智能体'}

    def show_directory(stage):
        visible = expect(args, pid, f'{stage}-before', lambda current: ROSTER <= current or current & BACK)
        if not ROSTER <= visible:
            press(args, pid, visible, BACK)
        return expect(args, pid, stage, ROSTER.issubset)

    visible = show_directory('create-roster')
    press(args, pid, visible, {'New Agent', '新建智能体'})
    expect(args, pid, 'create-form', lambda current:
           {'New Agent ID', 'Agent name'} <= current and
           ('Agent template' in current or {'assistant', 'expert', 'maker', 'companion'} <= current))
    native(args.helper, 'replace-text', pid, 'New Agent ID', agent_id)
    native(args.helper, 'replace-text', pid, 'Agent name', name)
    visible = expect(args, pid, 'create-draft', lambda current: {name, agent_id, 'Create Agent'} <= current)
    press(args, pid, visible, {'Create Agent'})
    expect(args, pid, 'create-committed', lambda current: 'New Agent ID' not in current and bool(current & (ROSTER | BACK)))
    show_directory('created-directory')
    expect(args, pid, 'create-confirmed', lambda current: entry in current)
    with desktop_rpc(gateway.endpoint) as call:
        created = call('agents.get', {'id': agent_id})['definition']
    assert created['id'] == agent_id and created['name'] == name and created['archetype'] == 'assistant', created
    write_json(args.out / 'create-readback.json', created)

    for expected_id, default_name in ((agent_id, name), ('main', 'Main Agent')):
        visible = show_directory(f'default-{expected_id}-directory')
        press(args, pid, visible, default_control)
        legacy_option = f'Set {default_name} as default'
        visible = expect(args, pid, f'default-{expected_id}-choice', lambda current: {legacy_option, default_name} & current)
        if legacy_option in visible:
            press(args, pid, visible, {legacy_option})
        else:
            native(args.helper, 'choose', pid, default_name)
        expect(args, pid, f'default-{expected_id}-done', lambda current:
               bool(default_badge & current))
        with desktop_rpc(gateway.endpoint) as call:
            deadline = time.monotonic() + 5
            while True:
                roster = call('agents.list', {})
                if roster['default_id'] == expected_id or time.monotonic() >= deadline:
                    break
                time.sleep(0.1)
        assert roster['default_id'] == expected_id, roster
        assert [agent['id'] for agent in roster['agents'] if agent['is_default']] == [expected_id], roster
        write_json(args.out / f'default-{expected_id}-readback.json', roster)

    visible = show_directory('delete-directory')
    press(args, pid, visible, {entry})
    visible = expect(args, pid, 'delete-detail', lambda current: 'Delete Agent' in current)
    press(args, pid, visible, {'Delete Agent'})
    visible = expect(args, pid, 'delete-confirm', lambda current: 'Confirm deletion' in current)
    with desktop_rpc(gateway.endpoint) as call:
        assert call('agents.get', {'id': agent_id})['definition']['id'] == agent_id
    press(args, pid, visible, {'Confirm deletion'})
    expect(args, pid, 'delete-confirmed', lambda current:
           'Confirm deletion' not in current and entry not in current and ROSTER <= current and BACK.isdisjoint(current))
    with desktop_rpc(gateway.endpoint) as call:
        roster = call('agents.list', {})
    assert {agent['id'] for agent in roster['agents']} == {'main', 'quality'}, roster
    write_json(args.out / 'delete-readback.json', roster)


def prepare_workflows(args, root, gateway, cleanup):
    session_keys = seed_sessions(gateway)
    write_json(args.out / 'session-keys.json', session_keys)
    gateway.stop()

    # The real Trace handler is mounted when the configured runtime starts.
    sys.path.insert(0, str(Path(__file__).resolve().parent.parent / 'nsh_s3_chat'))
    from fixture_provider import install

    aleph = root / 'aleph'
    ready, release = root / 'desktop-ready', root / 'desktop-release'
    provider = install(aleph, ready, release, root / 'web-release', args.out / 'provider.log')
    cleanup.callback(provider.server_close)
    cleanup.callback(provider.shutdown)
    cleanup.callback(release.touch)
    gateway.start('agents-trace.sock')
    return ready, release


def run(args, root, gateway, cleanup):
    seed_roster(gateway, args.out)
    trace_fixture = prepare_workflows(args, root, gateway, cleanup) if args.workflows else None

    for attempt in ('initial', 'retry'):
        pid = launch_shell(args.helper, args.shell, f'agents-{attempt}', root, gateway.env, gateway.endpoint)
        try:
            show_agents(args, pid, attempt)
            break
        except NoAccessibilityTree:
            stop_shell(pid)
            if attempt == 'retry':
                raise
        except Exception:
            stop_shell(pid)
            raise

    try:
        viewport = resize(args, pid, args.width) if args.width else None
        visible = expect(args, pid, 'viewport-agents', lambda current: QUALITY in current or current & BACK)
        if QUALITY not in visible:
            press(args, pid, visible, BACK)
            visible = expect(args, pid, 'viewport-roster', lambda current: QUALITY in current)
        press(args, pid, visible, {QUALITY})
        visible = expect(args, pid, 'detail', lambda current: current & FILES and 'Quality Agent' in current)
        press(args, pid, visible, FILES)
        visible = expect(args, pid, 'files', lambda current: 'Open file SOUL.md' in current)
        if args.layout:
            visible = verify_layout(args, pid, visible)
        if args.mutations:
            visible = expect(args, pid, 'identity-files', IDENTITY_FILES.issubset)
            verify_file_save(args, pid, gateway, visible)
            visible = expect(args, pid, 'file-after-save', lambda current: current & OVERVIEW)
            visible = verify_agent_catalog(args, pid, visible)
            verify_agent_settings(args, pid, gateway, visible)
            verify_agent_lifecycle(args, pid, gateway)
        if args.benchmark and viewport is not None:
            benchmark(args, pid, gateway.port, viewport)
        if trace_fixture is not None:
            verify_workflows(args, pid, gateway, trace_fixture)
    finally:
        stop_shell(pid)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('server', 'shell', 'helper', 'out'):
        parser.add_argument(f'--{name}', type=lambda path: Path(path).resolve(), required=True)
    parser.add_argument('--source-sha', required=True, help='Checkout used to build these binaries')
    parser.add_argument('--width', type=int, help='Native window width in points')
    parser.add_argument('--benchmark', action='store_true', help='measure filtering, Agent selection, and entry to Files and Channels')
    parser.add_argument('--layout', action='store_true', help='Verify the restored roster and detail through native resize')
    parser.add_argument('--warmups', type=int, default=10)
    parser.add_argument('--samples', type=int, default=30)
    parser.add_argument('--workflows', action='store_true', help='Verify restored Sessions, Cron, and Trace handoffs')
    parser.add_argument('--mutations', action='store_true', help='Save through Agents and read back via Desktop IPC')
    args = parser.parse_args()
    if args.benchmark and args.width is None:
        parser.error('--benchmark requires --width')
    if args.layout and args.width not in (1200, 390):
        parser.error('--layout requires --width 1200 or 390')
    if args.warmups < 0 or args.samples < 1 or (args.width is not None and args.width < 1):
        parser.error('Expected nonnegative warmups, positive samples, and a positive width')
    args.out.mkdir(parents=True, exist_ok=False)
    write_json(args.out / 'run.json', {
        'source_sha': args.source_sha, 'runtime': platform.platform(),
        'server_sha256': sha256(args.server), 'shell_sha256': sha256(args.shell),
        'ax_helper_sha256': sha256(args.helper), 'width': args.width,
        'layout': args.layout, 'benchmark': args.benchmark,
        'workflows': args.workflows, 'mutations': args.mutations,
        'warmups': args.warmups, 'samples': args.samples,
        'rpc_observation_ms': int(1000 * RPC_OBSERVATION_SECONDS),
    })
    with ExitStack() as cleanup:
        directory = cleanup.enter_context(tempfile.TemporaryDirectory(prefix='aleph-agents-', dir='/tmp'))
        root = Path(directory)
        home, aleph = root / 'home', root / 'aleph'
        for path in (home, aleph):
            path.mkdir(mode=0o700)
        port = fixture_port()
        write_config(aleph, port, None, cron_enabled=True)
        with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
            config.write('\n[general]\nlanguage = "en"\n')
            if args.benchmark:
                config.write('\n[gateway.rate_limit.rpc_default]\nmax_requests = 2000\n')
        env = {'PATH': os.environ['PATH'], 'LANG': 'en_US.UTF-8', 'HOME': str(home),
               'ALEPH_HOME': str(aleph), 'TMPDIR': str(root)}
        with (args.out / 'gateway.log').open('w', encoding='utf-8') as log:
            gateway = Gateway(args.server, root, env, port, log)
            try:
                gateway.start('agents.sock')
                run(args, root, gateway, cleanup)
            finally:
                if gateway.child is not None:
                    gateway.stop()
    print(f'PASS {args.source_sha} native Agents replay. Evidence: {args.out}')


if __name__ == '__main__':
    main()
