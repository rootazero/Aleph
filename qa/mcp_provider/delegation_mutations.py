"""Replay individually resealed corruptions of a copy of the live matrix."""

import argparse
import hashlib
import json
import os
import shutil
from pathlib import Path

from baseline_evidence import check
from delegation import report, save
from delegation_fixture import LOGS
from delegation_scenarios import START, lines, matching, matrix, one
from drive import digest


def mutations():
    def corrupt_service(rows):
        call = next(row for row in rows if row['method'] == 'tools/call')
        call['result']['content'][0]['text'] = '{}'

    yield 'query', 'service', 'wrong service snapshot', corrupt_service
    yield 'query', 'model', 'wrong request', lambda r: matching(r, 'parsed')[0].update(seq=9)
    yield 'ipc', 'sink', 'wrong receipt', lambda r: r[-1]['reply'].update(attempt_id='wrong')
    yield 'revoke-read', 'core', 'wrong read result', lambda r: (
        r[-1]['view']['details']['attempts'][-1].update(reason='restarted'))
    yield 'source', 'core', 'retired registration', lambda r: r[-1]['view'].update(details=r[0]['view']['details'])
    yield 'receipt-lost', 'core', 'unexpected outcome', lambda r: r[-1]['view'].update(delivery='delivered')
    yield 'hour', 'clock', 'missing live step', lambda r: r.pop(5)
    yield 'query', 'phases', 'missing live phase', lambda r: r.pop()
    yield 'web', 'events', 'wrong connection', lambda r: one(r, 'cross').update(reason='forbidden')
    yield 'ipc', 'events', 'wrong denial', lambda r: matching(r, 'denied')[0].update(reason='forbidden')
    yield 'sent', 'events', 'failed Gateway startup', lambda r: r.insert(
        r.index(one(r, 'kill')) + 1, dict(event='startup-unavailable', boot=2))
    yield 'sent', 'events', 'wrong Gateway lifetime', lambda r: one(r, 'kill').update(pid=-1)
    yield 'handoff', 'core', 'wrong live reason', lambda r: r[-1]['view'].update(reason='forbidden')
    yield 'rerun', 'core', 'missing observation gap before rerun', lambda r: r[-1]['view']['details'].update(gap=None)
    yield 'downtime', 'core', 'missing observation gap at deadline', lambda r: r[-1]['view']['details'].update(gap=None)
    yield 'downtime', 'events', 'deadline crossed while running', lambda r: matching(r, 'starting')[1].update(
        ns=matching(r, 'stop')[0]['ns'] + 1)
    yield 'dual', 'events', 'event for another instance', lambda r: matching(r, 'stop')[0].pop('instance')
    yield 'web', 'events', 'event for another instance', lambda r: one(r, 'cross').update(instance='other')
    yield 'ipc', 'events', 'event for another delegation', lambda r: one(r, 'stop').pop('delegation_id')
    yield 'candidate', 'core', 'candidate was not discarded', lambda r: r[1]['view']['details'].update(next_read=START)
    yield 'candidate', 'events', 'missing or unclosed Gateway', lambda r: r.remove(one(r, 'kill'))
    yield 'candidate', 'events', 'event for another delegation', lambda r: one(r, 'BeforeSend').update(delegation_id='other')
    yield 'candidate', 'events', 'missing or divergent recovery', lambda r: r.remove(matching(r, 'recovered')[0])
    yield 'candidate', 'events', 'expected one BeforeSend', lambda r: r.remove(one(r, 'BeforeSend'))
    yield 'candidate', 'events', 'wrong interruption', lambda r: one(r, 'inflight')['view'].update(phase='waiting')
    yield 'candidate', 'sink', 'wrong received facts', lambda r: r[0]['request']['facts'].update(head='h2', run='r2')
    yield 'coexist', 'events', 'lost original loop', lambda r: matching(r, 'existing')[1]['key'].update(instance_id=0)
    yield 'coexist', 'events', 'lost unrelated goal', lambda r: matching(r, 'existing')[1]['stored'].update(id='other')
    yield 'coexist', 'second/clock', 'second account attribution', lambda r: r[0]['snapshot'].update(account='A')


def reject(root, reason):
    try:
        report(root)
    except AssertionError as error:
        check(reason in str(error), f'expected {reason}, got {error}')
        print('rejected', error)
    else:
        raise AssertionError(f'mutation accepted, expected {reason}')


def signatures(root):
    result = {}
    for case in matrix():
        store = root / case.name / 'home/.aleph'
        files = ['live.json', 'events.jsonl', 'seal.json', *(f'{name}.jsonl' for name in LOGS)]
        if case.name == 'coexist':
            files += ['second/service.jsonl', 'second/clock.jsonl']
        for name in files:
            path = store / name
            result[str(path.relative_to(root))] = digest(path)
    return result


def run(original, copy):
    check(not copy.is_relative_to(original), 'copy must be outside original')
    before = signatures(original)
    copy.mkdir(mode=0o700)
    try:
        clean = report(original)
        check(clean == json.loads((original / 'summary.json').read_text()), 'summary diverged')
        for name in before:
            target = copy / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(original / name, target)
        check(report(copy)['totals'] == clean['totals'], 'copy diverged')
        for case, name, reason, mutate in mutations():
            store = copy / case / 'home/.aleph'
            path = store / f'{name}.jsonl'
            rows = lines(store, name)
            mutate(rows)
            path.write_text(''.join(json.dumps(row) + '\n' for row in rows))
            seal, live = store / 'seal.json', store / 'live.json'
            if name in LOGS:
                data = json.loads(seal.read_text())
                data['files'][name] = digest(path)
                save(seal, data)
            record = json.loads(live.read_text())
            record['files'] = {key: digest(store / key) for key in record['files']}
            save(live, record)
            print(case, name, end=' ')
            reject(copy, reason)
            for file in (path, seal, live):
                shutil.copyfile(original / file.relative_to(copy), file)
        missing = copy / 'hour/home/.aleph/live.json'
        missing.rename(copy / 'hour-live.json')
        reject(copy, 'missing or duplicate live case')
        (copy / 'hour-live.json').rename(missing)
        check(signatures(copy) == before, 'copy not restored')
    finally:
        check(signatures(original) == before, 'original changed')
        print('unchanged', len(before), hashlib.sha256(json.dumps(before, sort_keys=True).encode()).hexdigest())


if __name__ == '__main__':
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--work-dir', required=True, type=Path)
    parser.add_argument('--copy-dir', required=True, type=Path)
    args = parser.parse_args()
    run(args.work_dir.resolve(), args.copy_dir.resolve())
