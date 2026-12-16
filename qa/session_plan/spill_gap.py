"""Reproduce same-run 4→1,000 item recovery when the second event is lost."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
from threading import Event, Lock
import time

from live import TOPIC
from run import gateway, rpc, session, turn
from terminal_latency import matches_row
from views import plan, screen, terminal


def check_summary(history, summary, current):
    fields = ('plan_stamp', 'plan')
    delivered = {k: summary[k] for k in fields if k in summary}
    return current and (not delivered or delivered == {k: history[k] for k in fields})


def expected(count):
    action = plan(count)
    return dict(objective=action['value'], complete=False, items=[
        dict(item, number=i) for i, item in enumerate(action['items'], 1)])


def check(server, binary, path, drop):
    from websockets.sync.server import serve
    from websockets.sync.client import connect
    from websockets.exceptions import ConnectionClosed

    path.mkdir()
    finished, subscribed = Event(), Event()
    seen, changes, summaries, receipts, errors = [], [], [], [], []
    guard = Lock()
    with gateway(server, path) as (url, work, script), (path/'feed.jsonl').open('x') as log:
        key, _ = turn(url, script, [], 'empty', None)

        def handler(client):
            with connect(url, proxy=None, max_size=None) as upstream:
                def send(source, target, outbound):
                    try:
                        for raw in source:
                            frame = json.loads(raw)
                            params = frame.get('params') or {}
                            method = frame.get('method')
                            topic = params.get('topic') if isinstance(params, dict) else None
                            change = params['data'] if not outbound and topic == TOPIC else None
                            revision = change['plan_stamp']['revision'] if change else None
                            hide = drop and revision == '2' and change['session_key'] == key
                            with guard:
                                event = dict(outbound=outbound, method=method, dropped=hide,
                                             revision=revision, at=time.monotonic_ns())
                                if change:
                                    changes.append(change)
                                if method == 'stream.run_complete':
                                    summaries.append(params)
                                if method == 'stream.tool_end':
                                    receipts.append(params)
                                seen.append(event)
                                print(json.dumps(event), file=log, flush=True)
                            if outbound and method == 'events.subscribe' and TOPIC in str(params):
                                subscribed.set()
                            if not hide:
                                target.send(raw)
                            if method == 'stream.run_complete':
                                finished.set()
                    except ConnectionClosed:
                        pass
                    except Exception as exc:
                        errors.append(repr(exc))
                    finally:
                        target.close()

                with ThreadPoolExecutor(1) as worker:
                    f = worker.submit(send, client, upstream, True)
                    send(upstream, client, False)
                    f.result(timeout=10)

        with serve(handler, '127.0.0.1', 0, max_size=None) as relay, ThreadPoolExecutor(1) as pool:
            runner = pool.submit(relay.serve_forever)
            try:
                local = f'ws://127.0.0.1:{relay.socket.getsockname()[1]}/ws'
                with terminal(binary, work, local, key) as tmux:
                    screen(tmux, path, 'initial', lambda s: key in s and '❯' in s)
                    assert subscribed.wait(5), 'No subscription'
                    script.extend([('qa_mix_0', 'scratchpad', plan(4)),
                                   ('qa_mix_1', 'scratchpad', plan(1000))])
                    tmux('send-keys', '-l', 'QA_SESSION_PLAN pair')
                    tmux('send-keys', 'Enter')
                    assert finished.wait(40), 'No terminal'
                    time.sleep(3)
                    view = tmux('capture-pane', '-p')
                    (path/'after.txt').write_text(view)
                with session(url) as ws:
                    history = rpc(ws, 'chat.history', dict(session_key=key), 2)
                with terminal(binary, work, url, key) as tmux:
                    screen(tmux, path, 'restored', lambda s: matches_row(s, 1000, 2, None, key))
            finally:
                relay.shutdown()
                runner.result(timeout=5)
        (path/'frames.json').write_text(json.dumps(dict(changes=changes, summaries=summaries,
            receipts=receipts, history=history, errors=errors)))
        assert not errors and len(summaries) == 1 and len(changes) == 2
        assert [r['tool_id'] for r in receipts] == ['qa_mix_0', 'qa_mix_1']
        assert all(r['result']['success'] and r['run_id'] == summaries[0]['run_id'] for r in receipts)
        assert receipts[1]['result']['output'].startswith('[Full output persisted:')
        assert history['plan'] == expected(1000) and history['plan_stamp']['revision'] == '2'
        for index, count in enumerate((4, 1000)):
            change = changes[index]
            assert change['session_key'] == key and change['plan'] == expected(count)
            assert change['plan_stamp'] == dict(history['plan_stamp'], revision=str(index+1))
        assert sum(e['dropped'] for e in seen) == int(drop)
        current = matches_row(view, 1000, 2, None, key)
        stale = matches_row(view, 4, 2, None, key)
        assert stale != current, 'Missing or ambiguous row'
        summary = summaries[0]['summary']
        result = dict(drop=drop, terminal=summary.get('plan_stamp'), current=current, stale=stale,
                      restored=True, passed=check_summary(history, summary, current))
        (path/'summary.json').write_text(json.dumps(result))
        print(json.dumps(result), flush=True)
        return result['passed']


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('server', 'tui', 'out'):
        parser.add_argument('--'+name, required=True, type=Path)
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    outcomes = [check(args.server.resolve(), args.tui.resolve(), args.out/name, drop)
                for name, drop in (('normal', False), ('missed', True))]
    if not all(outcomes):
        raise SystemExit('Terminal disagrees with history or a stale row remained after three seconds')
