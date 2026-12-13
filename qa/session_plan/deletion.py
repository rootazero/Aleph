"""Check session plan retention on a failed archive and cleanup on retry."""
import argparse
import json
from pathlib import Path
import tempfile

from run import gateway, rpc, session, turn
from live import rejected
from nsh_s2_shell.desktop_ipc import desktop_rpc


def verify(server):
    actions = [dict(action='set_plan', value='QA objective', items=['A', 'B']),
               dict(action='set_plan', items=['B', 'C'])]
    with tempfile.TemporaryDirectory() as out, gateway(server, Path(out), dual=True) as (url, root, script):
        key, receipts = turn(url, script, actions, 'delete', None)
        params = {'session_key': key}
        plan = receipts[-1][0]['snapshot']
        numbers = [item['number'] for item in plan['items']]
        assert numbers == [2, 3], plan
        data = root / 'home/data'
        bindings = data / 'scratchpad_bindings.json'
        markdown, = (root / 'home').rglob('scratchpad.md')
        assert json.loads(bindings.read_bytes())[key] == markdown.parent.name
        archive = data / 'sessions/.archive'
        endpoint = Path((root / 'endpoint').read_text())
        with session(url) as ws, desktop_rpc(endpoint) as ipc:
            def state():
                return dict(network=rpc(ws, 'chat.history', params, 2).get('plan'),
                            desktop=ipc('chat.history', params).get('plan'),
                            markdown=markdown.read_bytes() if markdown.exists() else None,
                            bindings=bindings.read_bytes() if bindings.exists() else None)

            before = state()
            assert before['network'] == before['desktop'] == plan and before['markdown']
            archive.touch(exist_ok=False)
            error = rejected(ws, 'sessions.delete', params, -32603)
            assert 'archive' in error.lower(), error
            after = state()
            archive.unlink()

            # Exercise the retry even on a build that lost the plan.
            retry = ipc('sessions.delete', params)
            assert retry['deleted'] is True and retry['session_key'] == key, retry
            rejected(ws, 'chat.history', params, -32009)
            assert not markdown.exists()
            assert not bindings.exists() or key not in json.loads(bindings.read_bytes())
            retained = {name: value == after[name] for name, value in before.items()}
            print(json.dumps(dict(numbers=numbers, error=error, retained=retained, retry=retry)))
            assert all(retained.values()), retained


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', type=Path, required=True)
    if not __debug__:
        parser.error('This fixture requires Python assertions')
    verify(parser.parse_args().server.resolve())
