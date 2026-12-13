"""Measure launch and remote submit to a visible active row on a real tmux PTY."""
import argparse
from contextlib import ExitStack
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import re
import time

from measure import SIDES, compare, schedule
from run import gateway, turn
from views import plan, terminal


def observe(tmux, number, phase, trial, start):
    pattern = re.compile(rf'[✻◐] #{number} Check {number}\b')
    while True:
        screen = tmux('capture-pane', '-p')
        elapsed = time.monotonic_ns() - start
        if pattern.search(screen) or elapsed > 5_000_000_000:
            return dict(case='6', phase=phase, trial=trial, elapsed_ns=elapsed, wire_bytes=0,
                        error=None if pattern.search(screen) else 'no active row in 5 seconds')
        time.sleep(.01)


def run(args):
    out = args.out.resolve()
    out.mkdir(exist_ok=True, parents=True)
    samples = {side: [] for side in SIDES}
    with ExitStack() as stack:
        pool = stack.enter_context(ThreadPoolExecutor(max_workers=1))
        fixtures = {}
        for side in SIDES:
            logs = out / side
            logs.mkdir(exist_ok=True)
            root = getattr(args, side).resolve() / 'target/release'
            fixture = stack.enter_context(gateway(root / 'aleph-server', logs, dual=True))
            binary = args.tui.resolve() if side == 'candidate' and args.tui else root / 'aleph-tui'
            fixtures[side] = fixture, binary
        with (out / 'samples.jsonl').open('w') as stream:
            for pair, side in schedule(args.pairs):
                (url, work, script), binary = fixtures[side]
                for i in range(args.trials):
                    trial = pair * args.trials + i
                    key, _ = turn(url, script, [plan(6)], f'load{trial}', None)
                    start = time.monotonic_ns()
                    with terminal(binary, work, url, key) as tmux:
                        first = observe(tmux, 2, 'launch_to_row', trial, start)
                        if first['error']:
                            raise AssertionError(tmux('capture-pane', '-p'))
                        action = plan(6)
                        action['items'][1]['status'] = 'completed'
                        action['items'][2]['status'] = 'in_progress'
                        start = time.monotonic_ns()
                        task = pool.submit(turn, url, script, [action], f'push{trial}', None, key)
                        update = observe(tmux, 3, 'submit_to_row', trial, start)
                        _, results = task.result()
                        assert results[0][0]['success']
                        for row in (first, update):
                            samples[side].append(row)
                            print(json.dumps(dict(side=side, **row)), file=stream, flush=True)
    (out / 'timings.json').write_text(json.dumps(compare(samples, args.trials), indent=2))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for side in (*SIDES, 'out'):
        parser.add_argument('--' + side, type=Path, required=True)
    parser.add_argument('--tui', type=Path)
    parser.add_argument('--pairs', type=int, default=10)
    parser.add_argument('--trials', type=int, default=3)
    run(parser.parse_args())
