"""Exercise the desktop @ picker and fresh-chat isolation in a private Linux X11 session."""
import argparse
import json
from pathlib import Path
import subprocess
import sys
import time

if __name__ == '__main__':
    sys.path.insert(0, str(Path.cwd() / 'qa/nsh_s3_chat'))

import desktop_light_linux as linux
import test_handoff_live as live

TURNS = (('first prompt', 'main'), ('second prompt', live.B), ('third prompt', live.B), ('fresh prompt', 'main'))
NEW_CHAT = ('新建聊天', 'Start new conversation', 'New chat')
MESSAGE = ('消息', 'Message')


def check_handoff(model, first, draft, final):
    requests = [body for body in model.all_requests
                if body.get('tools') or '<cwd>' in str(body.get('system'))]
    if len(requests) != len(TURNS):
        raise AssertionError('expected exactly four chat requests')
    if len(first) != 1 or draft != first:
        raise AssertionError('opening the draft changed stored conversations')
    old = next(iter(first))
    if len(final) != 2 or final.get(old) != first[old]:
        raise AssertionError('fresh turn did not preserve the old conversation')
    fresh, = final.keys() - first.keys()
    for key, indices in ((old, range(3)), (fresh, [3])):
        transcript = []
        for index in indices:
            prompt, agent = TURNS[index]
            transcript.append(('user', prompt, None))
            live.check_model(requests[index], model.root, agent, [(role, text) for role, text, _ in transcript])
            transcript.append(('assistant', f'{agent} reply {index + 1}', agent))
        if not key.startswith('agent:main:desktop.') or len(final[key]) != len(transcript):
            raise AssertionError('unexpected desktop session or history length')
        live.check_permission_history(final[key], transcript)
    return requests


def saved(qa, gateway, expected_rows):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        with qa.desktop_rpc(gateway.endpoint, expected_pid=gateway.child.pid) as call:
            sessions = call(2, 'sessions.list', {})['sessions']
            pages = {}
            for i, session in enumerate(sessions, 3):
                key = session['key']
                page = call(i, 'chat.history', dict(session_key=key, scrollback={}))
                if page['session_key'] != key or key in pages:
                    raise AssertionError('wrong or duplicate history key')
                pages[key] = page
        if (not any(p['active_run'] or p['pending'] for p in pages.values()) and
                sum(len(p['messages']) for p in pages.values()) >= expected_rows):
            return {key: page['messages'] for key, page in pages.items()}
        time.sleep(0.1)
    raise TimeoutError(f'no idle history with {expected_rows} messages')


def exercise(qa, process, gateway, model, shell, out):
    import pyatspi
    from gi.repository import GLib

    def shot(label, ready):
        nonlocal window, rows
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            if process.poll() is not None or gateway.child.poll() is not None:
                raise RuntimeError('NSH or Gateway exited during handoff')
            try:
                data = linux.snapshot(qa, process.pid, shell)
            except GLib.Error:
                time.sleep(0.1)
                continue
            wid = str(data['window']['id'])
            if window and window != wid:
                raise RuntimeError('NSH window changed during handoff')
            window = wid
            names = {r['name'] for r in data['rows'] if r['name']}
            if any(error in name.lower() for name in names for error in
                   ('rate limit', 'retry history', 'not yet confirmed', 'invalid routing result')):
                raise AssertionError(f'chat error at {label}')
            if ready(names):
                with (out / f'{label}.json').open('x') as log:
                    json.dump(data, log, ensure_ascii=False, indent=2)
                subprocess.run(['import', '-window', wid, out / f'{label}.png'], check=True, timeout=8)
                print(label, flush=True)
                rows = data['rows']
                return
            time.sleep(0.1)
        raise TimeoutError(f'AT-SPI state not reached: {label}')

    def click(names):
        row = next(r for r in rows if r['role'] in ('button', 'text') and r['name'] in names)
        x, y, w, h = row['extents']
        qa.xdotool('mousemove', '--window', window, str(x + w // 2), str(y + h // 2), 'click', '1')
        if names == MESSAGE:
            qa.observe(process.pid, lambda node: node.name in MESSAGE and node.getRoleName() == 'text'
                       and node.getState().contains(pyatspi.STATE_FOCUSED), 'focused composer')

    def send(index):
        prompt, agent = TURNS[index - 1]
        click(MESSAGE)
        qa.xdotool('type', '--delay', '45', prompt)
        qa.xdotool('key', '--clearmodifiers', 'Return')
        shot(f'turn{index}', lambda names: f'{agent} reply {index}' in names and
             bool(names.intersection(('Retry last prompt', '重试上一条提示'))))

    def draft_visible(names):
        return 'New conversation' in names and '@explore' not in names and bool(names.intersection(MESSAGE))

    qa.observe(process.pid, lambda node: (node.name or '').startswith(('Connected', '已连接')), 'connected')
    window, rows = None, []
    shot('start', lambda names: draft_visible(names) and bool(names.intersection(NEW_CHAT)))
    click(NEW_CHAT)
    shot('new', draft_visible)
    send(1)
    click(MESSAGE)
    qa.xdotool('key', '--clearmodifiers', 'shift+2')
    shot('picker', lambda names: {'Main Agent (@main)', 'Reviewer (@explore)'} <= names)
    qa.xdotool('type', '--delay', '50', live.B)
    shot('filtered', lambda names: 'Reviewer (@explore)' in names and 'Main Agent (@main)' not in names)
    qa.xdotool('key', '--clearmodifiers', 'Return')
    shot('selected', lambda names: '@explore' in names and 'Reviewer (@explore)' not in names)
    send(2)
    send(3)
    shot('settled', lambda names: 'Fixture title' in names and 'explore reply 3' in names)
    first = saved(qa, gateway, 6)
    click(NEW_CHAT)
    shot('draft', draft_visible)
    draft = saved(qa, gateway, 6)
    send(4)
    final = saved(qa, gateway, 8)
    requests = check_handoff(model, first, draft, final)
    return dict(server_pid=gateway.child.pid, shell_pid=process.pid, window_id=window,
                model=[dict(agent=live.model_agent(body, gateway.root), rows=live.model_rows(body))
                       for body in requests], first=first, draft=draft, final=final)


def run(server, shell, out, theme):
    out.mkdir(mode=0o700)
    server, shell = server.resolve(), shell.resolve()
    fixture = live.live('file', classic=True, server=server)
    with linux.native_session(server, shell, out, dict(turns=TURNS), theme, live_fixture=fixture) as session:
        qa, process, gateway, model = session
        if Path(f'/proc/{gateway.child.pid}/exe').readlink() != server:
            raise ValueError('Unexpected Gateway executable')
        report = exercise(qa, process, gateway, model, shell, out)
    with (out / 'handoff.json').open('x') as log:
        json.dump(report, log, ensure_ascii=False, indent=2)
    print('PASS main, explore, explore, fresh main. Verified model context, stored authors and old chat.')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('shell', type=Path)
    parser.add_argument('out', type=Path)
    parser.add_argument('theme', choices=('light', 'dark'))
    args = parser.parse_args()
    run(args.server, args.shell, args.out, args.theme)
