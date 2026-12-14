"""Time real tmux displays. Each observation is an upper bound at capture resolution."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
import hashlib
import json
from pathlib import Path
import re
import time

from measure import SIDES, compare, schedule
from run import check_terminal, control_instance, gateway, receive_change, rpc, session, turn
from views import plan, terminal


def screen_input(case):
    seed, update = plan(case), plan(case)
    update['items'][1]['status'] = 'completed'
    update['items'][2]['status'] = 'in_progress'
    raw = json.dumps([seed, update], sort_keys=True).encode()
    return seed, update, hashlib.sha256(raw).hexdigest()


def visible(screen, number, title):
    return bool(re.search(rf'[✻◐] #{number} {re.escape(title)}(?=\s|$)', screen))


def matches_row(screen, case, number, draft, key):
    if key and not re.search(rf'│ {re.escape(key)}(?: │| *$)', screen, re.M):
        return False
    rows = re.findall(r'^\d+/\d+ +◐ #.*$', screen, re.M)
    expected = f'{number-1}/{case} ◐ #{number} Check {number} {case-1} more'
    if len(rows) != 1 or ' '.join(rows[0].split()) != expected:
        return False
    return draft is None or re.findall(r'^❯ (.*)$', screen, re.M) == [draft]


def matches_update(screen, case, draft, key=None):
    return matches_row(screen, case, 3, draft, key)


def bounds(start_ns, last_miss_start_ns, first_hit_end_ns):
    lower = start_ns if last_miss_start_ns is None else last_miss_start_ns
    if not start_ns <= lower <= first_hit_end_ns:
        raise ValueError('Reversed visibility bounds')
    return lower - start_ns, first_hit_end_ns - start_ns


def audit_polls(start, captures):
    if not captures:
        raise ValueError('No captures')
    previous = start
    for i, (begin, end, hit) in enumerate(captures):
        if not previous <= begin <= end or hit is not (i == len(captures)-1):
            raise ValueError('Missing, late or unordered screen capture')
        previous = end
    return bounds(start, captures[-2][0] if len(captures) > 1 else None, previous)


def observe(tmux, phase, case, trial, start, out, key, draft=None, *, timeout=5):
    captures = []
    number = 2 if phase in ('launch_to_row', 'input_echo') else 3
    while True:
        begin = time.monotonic_ns()
        screen = tmux('capture-pane', '-p')
        now = time.monotonic_ns()
        hit = matches_row(screen, case, number, draft, key)
        captures.append([begin, now, hit])
        elapsed = now - start
        if hit or elapsed > timeout * 1_000_000_000:
            name = f'{case}-{trial}-{phase}.txt'
            with (out / name).open('x') as file:
                file.write(screen)
            lower, upper = audit_polls(start, captures) if hit else (None, None)
            return dict(case=str(case), phase=phase, trial=trial, elapsed_ns=elapsed, wire_bytes=0,
                        session=key, draft=draft, screen=name, screen_sha256=hashlib.sha256(screen.encode()).hexdigest(),
                        start_ns=start, captures=captures, lower_ns=lower, upper_ns=upper,
                        polls=len(captures), last_gap_ns=elapsed-lower if hit else None, poll_sleep_ms=10,
                        error=None if hit and elapsed <= timeout * 1_000_000_000 else 'display timeout')
        time.sleep(.01)


def audit_screen(folder, row):
    phase, case = row['phase'], int(row['case'])
    trial = row.get('process_trial', row['trial'])
    expected = f'{case}-{trial}-{phase}.txt'
    draft = f'draft-{case}-{trial}' if phase in ('input_echo', 'submit_to_row') else None
    lower, upper = audit_polls(row['start_ns'], row['captures'])
    if (row['screen'] != expected or row['polls'] != len(row['captures'])
            or row['draft'] != draft or not row['session'] or row['last_gap_ns'] != upper-lower
            or (row['lower_ns'], row['upper_ns'], row['elapsed_ns']) != (lower, upper, upper)):
        raise ValueError('Different capture interval, draft or frame identity')
    frame = (folder / expected).read_bytes()
    number = 2 if phase in ('launch_to_row', 'input_echo') else 3
    if (hashlib.sha256(frame).hexdigest() != row['screen_sha256']
            or not matches_row(frame.decode(), case, number, draft, row['session'])):
        raise ValueError('Different terminal content')


def verify_turn(feed, expected_key, result, meta, action, instance, revision):
    from live import data
    key, ((receipt, _, _),) = result
    if (expected_key and key != expected_key) or not receipt['success']:
        raise ValueError('Failed or redirected UI write')
    snapshot = dict(objective=action['value'], complete=False,
                    items=[dict(item, number=i) for i, item in enumerate(action['items'], 1)])
    stamp = dict(instance_id=instance, revision=str(revision))
    spill = receipt.get('output', '').startswith('[Full output persisted:')
    if spill != (len(action['items']) == 1000):
        raise ValueError('Unexpected UI budget route')
    if not spill and (receipt['snapshot'] != snapshot or receipt['plan_stamp'] != stamp):
        raise ValueError('Incorrect UI receipt')
    check_terminal(meta, snapshot, stamp, spill)
    meta.update(event_bytes=receive_change(feed, key, snapshot, stamp, data), stamp=stamp, spill=spill)
    return key


def in_process(server, binary, case, out):
    """Drop one loopback link, commit while offline, then admit a new connection."""
    import select
    import socket
    import threading
    from urllib.parse import urlsplit
    from live import TOPIC
    from views import screen

    offline, resume, done = threading.Event(), threading.Event(), threading.Event()
    def forward():
        listener.settimeout(.1)
        while not done.is_set():
            try:
                client, _ = listener.accept()
            except socket.timeout:
                continue
            with client:
                while not resume.wait(.01):
                    if done.is_set():
                        return
                with socket.create_connection(('127.0.0.1', urlsplit(url).port), timeout=5) as upstream:
                    links.append(time.monotonic_ns())
                    try:
                        while resume.is_set() and not done.is_set():
                            ready, _, _ = select.select([client, upstream], [], [], .01)
                            if ready:
                                data = ready[0].recv(65536)
                                if not data:
                                    break
                                (upstream if ready[0] is client else client).sendall(data)
                    except ConnectionError:
                        pass
            if not resume.is_set():
                offline.set()

    out.mkdir(parents=True)
    links = []
    seed, changed, digest = screen_input(case)
    with (gateway(server, out) as (url, work, script), socket.socket() as listener,
          session(url) as feed, ThreadPoolExecutor(max_workers=1) as pool):
        listener.bind(('127.0.0.1', 0))
        listener.listen()
        local = urlsplit(url)._replace(netloc='127.0.0.1:' + str(listener.getsockname()[1])).geturl()
        instance = control_instance(url, script)
        rpc(feed, 'events.subscribe', {'topics': [TOPIC]}, 2)
        def commit(action, rev, key=None):
            meta = {}
            result = turn(url, script, [action], f'offline{rev}', None, key, meta=meta)
            key = verify_turn(feed, key, result, meta, action, instance, rev)
            (out / f'commit-{rev}.json').write_text(json.dumps(meta))
            return key
        key = commit(seed, 1)
        resume.set()
        relay = pool.submit(forward)
        try:
            with terminal(binary, work, local, key) as tmux:
                pid = tmux('display-message', '-p', '#{pane_pid}').strip()
                draft = f'offline-{case}'
                screen(tmux, out, 'connected', lambda s: matches_row(s, case, 2, None, key))
                tmux('send-keys', '-l', draft)
                screen(tmux, out, 'draft', lambda s: matches_row(s, case, 2, draft, key))
                resume.clear()
                assert offline.wait(5)
                commit(changed, 2, key)
                assert not matches_update(tmux('capture-pane', '-p'), case, draft, key)
                start = time.monotonic_ns()
                resume.set()
                row = observe(tmux, 'in_process', case, 0, start, out, key, draft, timeout=30)
                row.update(links=links[:], pid=pid, input_sha256=digest)
                (out / 'recovery.json').write_text(json.dumps(row))
                assert pid.isdigit() and pid == tmux('display-message', '-p', '#{pane_pid}').strip()
                assert not row['error'] and links[0] < start <= links[-1]
                return row
        finally:
            done.set()
            relay.result(timeout=10)


def interaction(fixture, binary, case, trial, out, pool):
    from live import TOPIC
    url, work, script = fixture
    action, changed, _ = screen_input(case)
    instance = control_instance(url, script)
    seed, update = {}, {}
    with session(url) as feed:
        rpc(feed, 'events.subscribe', {'topics': [TOPIC]}, 2)
        result = turn(url, script, [action], f'load{trial}', None, meta=seed)
        key = verify_turn(feed, None, result, seed, action, instance, 1)
        start = time.monotonic_ns()
        with terminal(binary, work, url, key) as tmux:
            yield observe(tmux, 'launch_to_row', case, trial, start, out, key) | dict(commit=seed)
            draft = f'draft-{case}-{trial}'
            start = time.monotonic_ns()
            tmux('send-keys', '-l', draft)
            yield observe(tmux, 'input_echo', case, trial, start, out, key, draft)
            start = time.monotonic_ns()
            task = pool.submit(turn, url, script, [changed], f'push{trial}', None, key, meta=update)
            row = observe(tmux, 'submit_to_row', case, trial, start, out, key, draft)
            verify_turn(feed, key, task.result(), update, changed, instance, 2)
            yield row | dict(commit=update)
    start = time.monotonic_ns()
    with terminal(binary, work, url, key) as tmux:
        yield observe(tmux, 'reconnect_to_row', case, trial, start, out, key) | dict(recovery_kind='new_tui')


def run(args):
    out = args.out.resolve()
    out.mkdir(parents=True)
    samples = {side: [] for side in SIDES}
    with ExitStack() as stack:
        pool = stack.enter_context(ThreadPoolExecutor(max_workers=1))
        fixtures = {}
        for side in SIDES:
            logs = out / side
            logs.mkdir()
            root = getattr(args, side).resolve() / 'target/release'
            fixture = stack.enter_context(gateway(root / 'aleph-server', logs))
            binary = args.tui.resolve() if side == 'candidate' and args.tui else root / 'aleph-tui'
            fixtures[side] = fixture, binary
        with (out / 'samples.jsonl').open('x') as stream:
            for pair, side in schedule(args.pairs):
                for i in range(args.trials):
                    trial = pair * args.trials + i
                    for row in interaction(*fixtures[side], args.case, trial, out / side, pool):
                        samples[side].append(row)
                        print(json.dumps(dict(side=side, **row)), file=stream, flush=True)
                        if row['error']:
                            raise RuntimeError(row)
    (out / 'timings.json').write_text(json.dumps(compare(samples, args.trials), indent=2))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for side in (*SIDES, 'out'):
        parser.add_argument('--' + side, type=Path, required=True)
    parser.add_argument('--tui', type=Path)
    parser.add_argument('--case', type=int, choices=(6, 1000), default=6)
    parser.add_argument('--pairs', type=int, default=10)
    parser.add_argument('--trials', type=int, default=3)
    run(parser.parse_args())
