"""Untimed spill, subscription, history and terminal parity check."""
import argparse
import json
from pathlib import Path
import hashlib

from run import (check_restore, check_terminal, control_instance, gateway, receive_change, rpc,
                 sample_input, session, snapshots, turn, verify_plan)
from live import data, TOPIC


def task_lines(plan):
    marks = {'pending': ' ', 'in_progress': '~', 'completed': 'x'}
    return [f"- [{marks[i['status']]}] {i['text']}" for i in plan['items']]


def markdown_body(plan):
    numbers = [i['number'] for i in plan['items']]
    numbering = json.dumps(dict(last=len(numbers), numbers=numbers), separators=(',', ':'))
    return '\n'.join(['# Current Task', '', '## Objective', plan['objective'], '', '## Plan',
                      f'<!-- aleph-plan-v1 {numbering} -->', *task_lines(plan), '', '## Notes'])


def expected_spill(plan, stamp):
    n = len(plan['items'])
    lines = [f'message: Plan set with {n} item(s)', f"plan_stamp.instance_id: {stamp['instance_id']}",
             f"plan_stamp.revision: {stamp['revision']}", 'snapshot.complete: false']
    for index, item in enumerate(plan['items']):
        lines.extend(f'snapshot.items.{index}.{field}: {item[field]}' for field in ('number', 'status', 'text'))
    done = sum(i['status'] == 'completed' for i in plan['items'])
    current, = [i['text'] for i in plan['items'] if i['status'] == 'in_progress']
    lines.extend([f"snapshot.objective: {plan['objective']}", 'success: true', '## progress',
                  f"Objective: {plan['objective']}", 'Plan:', *task_lines(plan),
                  f'Progress: {done}/{n} done · current: {current}', ''])
    return '\n'.join(lines).encode()


def bindings(root):
    path = root / 'home/data/scratchpad_bindings.json'
    return json.loads(path.read_bytes()) if path.exists() else {}


def check_prefix(rows):
    if len(rows) != 3 or rows[0] != rows[1] or rows[0] != rows[2]:
        raise ValueError('Unequal history or binding controls')


def prefixes(fixture, out):
    url, root, script = fixture
    rows, keys = [], []
    for index, workload in enumerate(('first', 'identical', 'changed')):
        prefix = sample_input('1000', workload)[0]
        key, results = turn(url, script, [prefix] if prefix else [], f'prefix_{index}', None)
        if key in keys or any(not r[0].get('success') for r in results):
            raise ValueError('Invalid prefix session')
        keys.append(key)
        with session(url) as reader:
            h = rpc(reader, 'chat.history', dict(session_key=key), 2)
        plan = dict(snapshots()['1000'], objective=prefix['value']) if prefix else None
        verify_plan(plan, h['plan'])
        messages = h['messages']
        rows.append(dict(messages=len(messages), bound=key in bindings(root),
                         bytes=len(json.dumps(messages, ensure_ascii=False, separators=(',', ':')).encode()),
                         content_bytes=sum(len((m.get('content') or '').encode()) for m in messages)))
        (out / 'prefixes.json').write_text(json.dumps(rows, indent=2))
    check_prefix(rows)


def exercise(fixture, frames, case):
    url, root, script = fixture
    plan = snapshots()[case]
    key = None
    instance = control_instance(url, script)
    with session(url) as feed:
        rpc(feed, 'events.subscribe', {'topics': [TOPIC]}, 2)
        for label in ('first', 'identical', 'changed'):
            if label == 'changed':
                plan['items'][0]['status'] = 'completed'
            action = dict(action='set_plan', items=[dict(text=i['text'], status=i['status'])
                                                  for i in plan['items']], value=plan['objective'])
            meta = {}
            actual, results = turn(url, script, [action], label, frames, key, meta=meta)
            if key and key != actual:
                raise ValueError('Wrong session')
            key = actual
            receipt, _, end = results[0]
            if not receipt['success']:
                raise ValueError('Failed write')
            revision = '2' if label == 'changed' else '1'
            stamp = dict(instance_id=instance, revision=revision)
            folder = (root / 'home/workspaces' / bindings(root)[key]).resolve()
            markdown = (folder / 'scratchpad.md').resolve()
            if not markdown.is_relative_to(root.resolve()):
                raise ValueError('Unexpected bound workspace')
            body = markdown.read_bytes()
            if not body.startswith((markdown_body(plan) + '\n').encode()):
                raise ValueError('Wrong objective, numbering or tasks on disk')
            evidence = Path(frames.name).parent
            (evidence / f'{label}.md').write_bytes(body)
            spill = 0
            if receipt.get('output', '').startswith('[Full output persisted: '):
                path = Path(receipt['output'].split(': ', 1)[1].split(' (', 1)[0]).resolve()
                if not path.is_relative_to(root.resolve()):
                    raise ValueError('Spill outside isolated root')
                raw = path.read_bytes()
                (evidence / f'{label}.txt').write_bytes(raw)
                if raw != expected_spill(plan, stamp):
                    raise ValueError('Unexpected rendered spill contents')
                spill = len(raw)
            else:
                verify_plan(plan, receipt['snapshot'])
                if receipt['plan_stamp'] != stamp:
                    raise ValueError('Unexpected receipt stamp')
            if bool(spill) != (case == '1000'):
                raise ValueError('Unexpected budget route')
            check_terminal(meta, plan, stamp, spill)
            replies = []
            with session(url) as reader:
                hist = rpc(reader, 'chat.history', dict(session_key=key), 2, sizes=replies)
            check_restore(plan, revision, instance, hist, 0, 0)
            event_bytes = 0
            if label != 'identical':
                event_bytes = receive_change(feed, key, plan, stamp, data)
            yield dict(case=label, terminal=meta['terminal_plan'], end=end, spill_bytes=spill,
                       event_bytes=event_bytes, terminal_bytes=meta['terminal_bytes'],
                       markdown_sha256=hashlib.sha256(body).hexdigest(),
                       history_bytes=len(replies[0].encode()), revision=stamp['revision'])


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('out', type=Path)
    parser.add_argument('--case', choices=['4', '1000'], default='1000')
    parser.add_argument('--prefix-check', action='store_true')
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    with gateway(args.server.resolve(), args.out) as fixture, (args.out / 'frames.jsonl').open('w+') as frames:
        if args.prefix_check:
            try:
                prefixes(fixture, args.out)
            except ValueError as exc:
                print(json.dumps(dict(status='stopped', reason=str(exc))))
                raise SystemExit(2) from None
            raise SystemExit(0)
        for record in exercise(fixture, frames, args.case):
            print(json.dumps(record), flush=True)
