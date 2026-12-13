"""Check recovery and cross-client deletion on one dual-channel Core."""
import argparse
import json
from pathlib import Path
import re

from run import gateway, rpc, session, turn
from live import rejected
from nsh_s2_shell.desktop_ipc import desktop_rpc
from views import terminal, screen


def verify(server, tui, out):
    out.mkdir(parents=True, exist_ok=True)
    checks = {}
    with gateway(server, out) as (url, root, script):
        endpoint = Path((root / 'endpoint').read_text())
        key, _ = turn(url, script, [dict(action='set_objective', value='OnlyObjective')], 'objective', None)
        params = {'session_key': key}
        with terminal(tui, root, url, key) as tmux:
            try:
                screen(tmux, out, 'objective', lambda s: any(
                    'OnlyObjective' in line and '0/0' not in s and ' more' not in line
                    for line in s.splitlines()[-8:]))
                checks['objective'] = True
            except AssertionError:
                checks['objective'] = False
        items = [dict(text='FirstCheck', status='in_progress'), dict(text='SecondCheck', status='pending')]
        turn(url, script, [dict(action='set_plan', items=items)], 'steps', None, key)
        bindings = root / 'home/data/scratchpad_bindings.json'
        markdown, = (root / 'home').rglob('scratchpad.md')
        legacy = re.sub(r'(?m)^<!-- aleph-plan-v1 .*? -->\n', '', markdown.read_text())
        assert 'aleph-plan-v1' not in legacy and 'FirstCheck' in legacy
        markdown.write_text(legacy)
        turn(url, script, [dict(action='append_note', value='First edit')], 'note', None, key)
        saved = markdown.read_text()
        checks['upgrade'] = 'First edit' in saved and saved.count('<!-- aleph-plan-v1 ') == 1
        with session(url) as ws, desktop_rpc(endpoint) as ipc:
            def state():
                net = rpc(ws, 'chat.history', params, 2)
                local = ipc('chat.history', params)
                return [(response.get('plan'), response.get('plan_stamp')) for response in (net, local)]

            before = state()
            assert before[0] == before[1] and before[0][1]
            assert [item['number'] for item in before[0][0]['items']] == [1, 2]
            original = bindings.read_bytes()
            blocked = bindings.with_suffix('.bak')
            bindings.rename(blocked)
            bindings.mkdir()
            try:
                error = rejected(ws, 'sessions.delete', params, -32603)
                assert 'scratchpad' in error.lower(), error
                print('Rejected:', error, flush=True)
            finally:
                bindings.rmdir()
                blocked.rename(bindings)
            checks['retained'] = state() == before and markdown.read_text() == saved and bindings.read_bytes() == original
            _, updates = turn(url, script, [dict(action='complete_item', item_index=0)], 'edit', None, key)
            after = state()
            checks['editable'] = (updates[0][0].get('success') is True and after[0] == after[1]
                                  and after[0][1] != before[0][1] and after[0][0] is not None
                                  and after[0][0]['items'][0]['status'] == 'completed')
            print(json.dumps(checks), flush=True)
            if not checks['editable']:
                assert ipc('sessions.delete', params)['deleted']
                key, _ = turn(url, script, [dict(action='set_plan', items=items)], 'second', None)
                params = {'session_key': key}
            with terminal(tui, root, url, key) as tmux:
                tmux('send-keys', 'QA_SESSION_PLAN delete-draft')
                screen(tmux, out, 'before', lambda s: re.search(r'[01]/2 .*more', s) and 'delete-draft' in s)
                assert ipc('sessions.delete', params)['deleted']
                rejected(ws, 'chat.history', params, -32009)
                screen(tmux, out, 'after', lambda s: 'delete-draft' in s
                       and not re.search(r'[01]/2 |◐ #1 FirstCheck|[12] more', s))
                checks['deleted'] = True
                script.append(('qa_recreate', 'scratchpad', dict(
                    action='set_plan', items=[dict(text='Recreated', status='in_progress')])))
                tmux('send-keys', 'Enter')
                screen(tmux, out, 'recreated', lambda s: '◐ #1 Recreated' in s)
                recreated = state()
                checks['recreated'] = (recreated[0] == recreated[1] and recreated[0][0]['items'] == [
                    dict(number=1, status='in_progress', text='Recreated')])
    print(json.dumps(checks))
    assert all(checks.values()), checks


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ('server', 'tui', 'out'):
        parser.add_argument('--' + key, type=Path, required=True)
    if not __debug__:
        parser.error('Enable Python assertions')
    args = parser.parse_args()
    verify(args.server.resolve(), args.tui.resolve(), args.out.resolve())
