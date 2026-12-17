"""Exercise a real Panel and terminal against one isolated Gateway."""

from contextlib import contextmanager, nullcontext
import json
import os
from pathlib import Path
import re
import subprocess
import time

from run import gateway, turn


def plan(count):
    return dict(action='set_plan', value='Delivery', items=[
        dict(text=f'Check {i}', status={1: 'completed', 2: 'in_progress'}.get(i, 'pending'))
        for i in range(1, count + 1)])


@contextmanager
def terminal(binary, work, url, key):
    env = dict(os.environ, HOME=str(work / 'client'), LANG='zh_CN.UTF-8', LC_ALL='zh_CN.UTF-8')
    Path(env['HOME']).mkdir(exist_ok=True)

    # The checkout path may exceed the platform's Unix socket path limit.
    socket = Path((work / 'endpoint').read_text()).parent / 'tmux'

    def tmux(*args, check=True):
        return subprocess.run(['tmux', '-u', '-S', str(socket), '-f', '/dev/null', *args],
                              capture_output=True, text=True, env=env, check=check).stdout

    tmux('new-session', '-d', '-x', '120', '-y', '36', '--', str(binary), '--server', url, '--session', key)
    try:
        yield tmux
    finally:
        tmux('kill-server', check=False)


def screen(tmux, out, name, predicate):
    deadline = time.monotonic() + 12
    while True:
        body = tmux('capture-pane', '-p')
        if predicate(body) or time.monotonic() >= deadline:
            (out / f'{name}.txt').write_text(body)
            if not predicate(body):
                raise AssertionError(f'Unexpected terminal, see {name}.txt')
            return body
        time.sleep(.1)


@contextmanager
def native_panel(root, work, out, *, observe=False):
    from gateway_network_access import fixture_env
    from nsh_s2_shell.run import Desktop
    tools = root / 'target/view-tools'
    env = fixture_env(work / 'home')
    env.update(HOME=str(work / 'home'), ALEPH_SHELL_PANEL='tsx',
               ALEPH_SHELL_PANEL_IPC=(work / 'endpoint').read_text())
    binary = Path(os.getenv('SESSION_PLAN_NATIVE', root / 'target/native-plan/debug/aleph-nsh-shell'))
    desktop = Desktop(binary, tools / 'winlist', work, env, out)
    with (out / 'desktop.log').open('ab') as log:
        proc = subprocess.Popen([binary], env=env, stdout=log, stderr=log)

        def ax(action, *args):
            return subprocess.check_output([tools / 'session-ax', action, str(proc.pid), *args], timeout=10)

        def wait(name, pattern, press=False):
            deadline = time.monotonic() + 20
            while True:
                tree = ax('list')
                rows = json.loads(tree)
                # A staged app can expose thousands of menu labels without a window.
                has_window = any(row['role'] == 'AXWindow' for row in rows)
                labels = [label for row in rows for label in row['labels']] if has_window else []
                item = next((s for s in labels if re.search(pattern, s)), None)
                if not labels and desktop.main_window(proc.pid):
                    desktop.bring_to_front(proc.pid)
                if item or time.monotonic() > deadline:
                    (out / f'{name}.json').write_bytes(tree)
                    if not item:
                        raise AssertionError(f'{pattern} missing in {name}.json')
                    window = desktop.main_window(proc.pid)
                    if window and window['onscreen']:
                        subprocess.run(['screencapture', '-x', '-o', f'-l{window["id"]}',
                                        out / f'desktop-{name}.png'], check=True, timeout=15)
                    if press:
                        ax('press', item)
                    return labels
                time.sleep(.15)
        try:
            deadline = time.monotonic() + 20
            while not desktop.main_window(proc.pid):
                if proc.poll() is not None or time.monotonic() > deadline:
                    raise AssertionError('Native Panel did not open, see desktop.log')
                time.sleep(.15)
            if observe:
                desktop.bring_to_front(proc.pid)
                wait('sessions', r'Open chat S3 scripted', True)
                wait('composer', r'^发送消息…$|^Message Aleph$')
                composer = composer_label(json.loads((out / 'composer.json').read_bytes()))

                def command(op, value=None):
                    if op == 'draft':
                        ax('replace-text', composer, value)
                    elif op == 'labels':
                        return [s for row in json.loads(ax('list')) for s in row['labels']]
                    elif op == 'capture':
                        window = desktop.main_window(proc.pid)
                        assert window and window['onscreen']
                        subprocess.run(['screencapture', '-x', '-o', f'-l{window["id"]}',
                                        out / f'{value}.png'], check=True, timeout=15)
                yield command
            else:
                yield wait
        finally:
            proc.terminate()
            proc.wait(timeout=15)


def composer_label(rows):
    area, = [row for row in rows if row['role'] == 'AXTextArea']
    return area['labels'][0]


def panel_hit(labels, case, number, draft):
    active = {m[1] for s in labels if (m := re.fullmatch(r'(?:进行中|In progress|◐) (#\d+ Check \d+)', s))}
    more = {f'{case-1} more', f'再显示 {case-1} 条任务', f'Show {case-1} more tasks'}
    return (active == {f'#{number} Check {number}'} and f'{number-1}/{case}' in labels
            and bool(more.intersection(labels)) and (draft is None or draft in labels))


@contextmanager
def web_observer(url, out):
    import select
    origin = url.replace('ws:', 'http:').removesuffix('/ws')
    opts = dict(origin=origin, out=str(out), observe=True)
    with subprocess.Popen(['node', Path(__file__).with_name('panel.cjs'), json.dumps(opts)],
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as panel:
        def command(op, value=None):
            print(json.dumps([op, value]), file=panel.stdin, flush=True)
            if not select.select([panel.stdout], [], [], 25)[0]:
                raise TimeoutError(op)
            response = panel.stdout.readline()
            if not response:
                raise RuntimeError(f'Web observer closed during {op}, see Panel log')
            return json.loads(response)
        try:
            command('open')
            yield command
        finally:
            panel.stdin.close()
            try:
                panel.wait(timeout=10)
            except subprocess.TimeoutExpired:
                panel.kill()
                raise
        if panel.returncode:
            raise RuntimeError(f'Web observer exited {panel.returncode}')


def panel_wait(command, out, phase, start, predicate):
    from terminal_latency import audit_polls
    polls = []
    while True:
        begin = time.monotonic_ns()
        labels = command('labels')
        end = time.monotonic_ns()
        hit = predicate(labels)
        polls.append([begin, end, hit])
        if hit or end - start > 20_000_000_000:
            (out / f'{phase}.json').write_text(json.dumps(labels, ensure_ascii=False))
            if not hit:
                raise AssertionError(f'No matching panel state in {phase}')
            lower, upper = audit_polls(start, polls)
            command('capture', phase)
            return dict(phase=phase, start_ns=start, captures=polls, lower_ns=lower, upper_ns=upper)
        time.sleep(.01)


def relaunch_window(delay):
    begin = time.monotonic_ns()
    if delay:
        time.sleep(delay)
    start = time.monotonic_ns()
    return dict(delay_seconds=delay, paused_ns=start - begin, start_ns=start)


def panel_timing(root, out, case, client, delay=0):
    from concurrent.futures import ThreadPoolExecutor
    from live import TOPIC
    from run import rpc, session
    from terminal_latency import screen_input, verify_turn
    out = out.resolve()
    out.mkdir(parents=True)
    web = root / 'interfaces/panel/out-web/Aleph Panel' if client == 'web' else None
    seed, update, digest = screen_input(case)
    draft = f'draft-{case}-panel'
    with (gateway(root / 'target/release/aleph-server', out, web=web) as (url, work, script),
          session(url) as feed, ThreadPoolExecutor(max_workers=1) as pool,
          (out / 'frames.jsonl').open('x') as frames, (out / 'samples.jsonl').open('x') as samples):
        rpc(feed, 'events.subscribe', {'topics': [TOPIC]}, 2)
        key, _ = turn(url, script, [], 'control', frames)
        params = dict(session_key=key)
        assert rpc(feed, 'chat.clear', params, 3)['cleared']
        history = rpc(feed, 'chat.history', params, 4)
        assert history['total'] == 0 and history['plan'] is None and history['plan_stamp']['revision'] == '0'
        assert [s['key'] for s in rpc(feed, 'sessions.list', {}, 5)['sessions']] == [key]
        instance = history['plan_stamp']['instance_id']

        def observer():
            if client == 'web':
                return web_observer(url, out)
            return native_panel(root, work, out, observe=True)

        def record(row):
            print(json.dumps(dict(row, client=client, case=case, session=key, input_sha256=digest)),
                  file=samples, flush=True)

        with observer() as command:
            def submit(phase, action, revision, text):
                meta = {}
                start = time.monotonic_ns()
                task = pool.submit(turn, url, script, [action], phase, frames, key, meta=meta)
                row = panel_wait(command, out, phase, start, lambda s: panel_hit(s, case, revision+1, text))
                verify_turn(feed, key, task.result(), meta, action, instance, revision)
                record(row | dict(commit=meta))
            submit('empty_first', seed, 1, None)
            start = time.monotonic_ns()
            command('draft', draft)
            record(panel_wait(command, out, 'input_echo', start, lambda s: panel_hit(s, case, 2, draft)))
            submit('submit_to_row', update, 2, draft)
        window = relaunch_window(delay)
        (out / 'relaunch.json').write_text(json.dumps(window))
        with observer() as command:
            record(panel_wait(command, out, 'relaunch_to_row', window['start_ns'],
                              lambda s: panel_hit(s, case, 3, None)) | window)
    return dict(client=client, case=case, session=key)


def verify(root, out, *, native=True):
    from live import change, data
    from nsh_s2_shell.desktop_ipc import desktop_rpc
    out = out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    release = root / 'target/release'
    web = root / 'interfaces/panel/out-web/Aleph Panel'
    if not (web / 'index.html').is_file():
        raise FileNotFoundError(web)
    tui = Path(os.getenv('SESSION_PLAN_TUI', release / 'aleph-tui'))
    ready = out / 'web-ready'
    ready.unlink(missing_ok=True)
    appended = out / 'web-appended'
    appended.unlink(missing_ok=True)
    with (gateway(release / 'aleph-server', out, web=web) as (url, work, script),
          (out / 'frames.jsonl').open('w') as frames,
          desktop_rpc(Path((work / 'endpoint').read_text())) as ipc):
        def commit(action, marker, key=None):
            session_key, receipts = turn(url, script, [action], marker, frames, key)
            expected = change(session_key, receipts[0][0])
            deadline = time.monotonic() + 10
            # Drain each turn before UI waits can stall the IPC writer.
            received = terminal = False
            while time.monotonic() < deadline:
                frame = ipc.read_frame(marker)
                if (event := data(frame)) is not None:
                    assert not received and event == expected, (event, expected)
                    (out / f'ipc-{marker}.json').write_text(json.dumps(event))
                    received = True
                if frame.get('method') == 'stream.run_complete':
                    assert frame['params']['summary']['plan_stamp'] == expected['plan_stamp']
                    terminal = True
                if received and terminal:
                    return session_key
            raise AssertionError(f'Missing Desktop IPC receipt for {marker}: {received=} {terminal=}')

        key = commit(plan(6), 'taskBoard')
        origin = url.replace('ws:', 'http:').removesuffix('/ws')
        panel_host = native_panel(root, work, out) if native else nullcontext()
        with terminal(tui, work, url, key) as tmux, panel_host as desktop:
            opts = dict(origin=origin, out=str(out))
            panel = subprocess.Popen(['node', Path(__file__).with_name('panel.cjs'), json.dumps(opts)])
            try:
                screen(tmux, out, 'terminal', lambda s: re.search(r'1/6 +◐ #2 Check 2 +5 more', s))
                tmux('send-keys', '/todo expand', 'Enter')
                body = screen(tmux, out, 'expanded', lambda s: '○ #6 Check 6' in s)
                assert re.findall(r'[✓◐○] #(\d+) Check \1', body) == list('123456')
                if desktop:
                    desktop('sessions', r'Open chat S3 scripted', True)
                    labels = desktop('closed', r'再显示 5 条任务|Show 5 more tasks', True)
                    assert any('#2 Check 2' in s for s in labels), labels[-15:]
                    desktop('open', r'#6 Check 6')
                deadline = time.monotonic() + 20
                while not ready.exists():
                    if panel.poll() is not None or time.monotonic() > deadline:
                        raise AssertionError('Web did not expand')
                    time.sleep(.1)
                commit(plan(7), 'added', key)
                if desktop:
                    desktop('appended', r'#7 Check 7')
                    desktop('close', r'^收起任务$|^Collapse tasks$', True)
                    desktop('summary', r'再显示 6 条任务|Show 6 more tasks')
                screen(tmux, out, 'appended', lambda s: '1/7' in s and '○ #7 Check 7' in s)
                tmux('send-keys', '/todo collapse', 'Enter')
                tmux('resize-window', '-x', '40', '-y', '12')
                screen(tmux, out, 'narrow', lambda s: re.search(r'1/7 +◐ #2 Check 2 +6 more', s))
                deadline = time.monotonic() + 20
                while not appended.exists():
                    if panel.poll() is not None or time.monotonic() > deadline:
                        raise AssertionError('Web did not show the appended task')
                    time.sleep(.1)
                tmux('send-keys', 'keep-draft')
                screen(tmux, out, 'draft', lambda s: 'keep-draft' in s and '1/7' in s)
                commit(dict(action='clear'), 'clearBoard', key)
                screen(tmux, out, 'cleared', lambda s: 'keep-draft' in s and '1/7' not in s)
                assert panel.wait(timeout=35) == 0
            finally:
                if panel.poll() is None:
                    panel.terminate()
                    panel.wait(timeout=10)
    return {'views': ['desktop-ipc', 'web', 'tui'] if native else ['web', 'tui'],
            'desktop_ipc_events': [6, 7, 0], 'appended': True,
            'keyboard_collapse': True, 'draft_after_clear': ['web', 'tui']}