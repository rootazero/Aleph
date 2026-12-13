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
from run import gateway, turn
from views import plan, terminal


def screen_input(case):
    seed, update = plan(case), plan(case)
    update['items'][1]['status'] = 'completed'
    update['items'][2]['status'] = 'in_progress'
    raw = json.dumps([seed, update], sort_keys=True).encode()
    return seed, update, hashlib.sha256(raw).hexdigest()


def visible(screen, number, title):
    return bool(re.search(rf'[✻◐] #{number} {re.escape(title)}(?=\s|$)', screen))


def observe(tmux, predicate, phase, case, trial, start, out):
    last = start
    count = 0
    while True:
        screen = tmux('capture-pane', '-p')
        now = time.monotonic_ns()
        count += 1
        elapsed = now - start
        if predicate(screen) or elapsed > 5_000_000_000:
            (out / f'{case}-{trial}-{phase}.txt').write_text(screen)
            return dict(case=str(case), phase=phase, trial=trial, elapsed_ns=elapsed, wire_bytes=0,
                        polls=count, last_gap_ns=now-last, poll_sleep_ms=10,
                        error=None if elapsed <= 5_000_000_000 else 'display timeout')
        last = now
        time.sleep(.01)


def interaction(fixture, binary, case, trial, out, pool):
    url, work, script = fixture
    action, changed, _ = screen_input(case)
    key, seed = turn(url, script, [action], f'load{trial}', None)
    if not seed[0][0]['success']:
        raise ValueError('Failed to seed plan')
    start = time.monotonic_ns()
    with terminal(binary, work, url, key) as tmux:
        yield observe(tmux, lambda s: visible(s, 2, 'Check 2'), 'launch_to_row', case, trial, start, out)
        draft = f'draft-{case}-{trial}'
        start = time.monotonic_ns()
        tmux('send-keys', '-l', draft)
        yield observe(tmux, lambda s: draft in s and visible(s, 2, 'Check 2'), 'input_echo', case, trial, start, out)
        start = time.monotonic_ns()
        task = pool.submit(turn, url, script, [changed], f'push{trial}', None, key)
        update = observe(tmux, lambda s: draft in s and visible(s, 3, 'Check 3'),
                         'submit_to_row', case, trial, start, out)
        actual, results = task.result()
        if key != actual or not results[0][0]['success']:
            raise ValueError('Update failed')
        yield update
    start = time.monotonic_ns()
    with terminal(binary, work, url, key) as tmux:
        yield observe(tmux, lambda s: visible(s, 3, 'Check 3'), 'reconnect_to_row', case, trial, start, out)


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
