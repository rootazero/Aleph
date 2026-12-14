"""Untimed spill, subscription, history and terminal parity check."""
import argparse
import json
from pathlib import Path
import time

from run import gateway, rpc, session, snapshots, turn, verify_plan
from live import data, TOPIC


def exercise(fixture, frames, case):
    url, root, script = fixture
    plan = snapshots()[case]
    key = previous = None
    with session(url) as feed:
        rpc(feed, 'events.subscribe', {'topics': [TOPIC]}, 2)
        for label in ('first', 'identical', 'changed'):
            if label == 'changed':
                plan['items'][0]['status'] = 'completed'
            action = dict(action='set_plan', items=[dict(text=i['text'], status=i['status'])
                                                  for i in plan['items']], value=plan['objective'])
            offset = frames.tell()
            actual, results = turn(url, script, [action], label, frames, key)
            if key and key != actual:
                raise ValueError('Wrong session')
            key = actual
            receipt, _, end = results[0]
            if not receipt['success']:
                raise ValueError('Failed write')
            spill = 0
            if receipt.get('output', '').startswith('[Full output persisted: '):
                path = Path(receipt['output'].split(': ', 1)[1].split(' (', 1)[0]).resolve()
                if not path.is_relative_to(root.resolve()):
                    raise ValueError('Spill outside isolated root')
                spill = path.stat().st_size
            replies = []
            with session(url) as reader:
                hist = rpc(reader, 'chat.history', dict(session_key=key), 2, sizes=replies)
            verify_plan(plan, hist['plan'])
            stamp = hist['plan_stamp']
            if (stamp == previous) != (label == 'identical'):
                raise ValueError('Unexpected stamp transition')
            event_bytes = 0
            if label != 'identical':
                deadline = time.monotonic() + 10
                while True:
                    raw = feed.recv(timeout=deadline - time.monotonic(), decode=False)
                    event = data(json.loads(raw))
                    if event:
                        if event != dict(plan=plan, plan_stamp=stamp, session_key=key):
                            raise ValueError('Unexpected event before changed-write barrier')
                        event_bytes = len(raw)
                        break
            frames.seek(offset)
            summary, = [m['params']['summary'] for m in map(json.loads, frames)
                        if m.get('method') == 'stream.run_complete']
            if not spill or 'plan' in summary or 'plan_stamp' in summary:
                verify_plan(plan, summary['plan'])
                if summary['plan_stamp'] != stamp:
                    raise ValueError('Wrong terminal stamp')
            previous = stamp
            yield dict(case=label, terminal='plan' in summary, end=end, spill_bytes=spill, event_bytes=event_bytes,
                       history_bytes=len(replies[0].encode()), revision=stamp['revision'])


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('out', type=Path)
    parser.add_argument('--case', choices=['4', '1000'], default='1000')
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    with gateway(args.server.resolve(), args.out) as fixture, (args.out / 'frames.jsonl').open('w+') as frames:
        for record in exercise(fixture, frames, args.case):
            print(json.dumps(record), flush=True)
