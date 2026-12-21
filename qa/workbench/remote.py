"""Exercise the desktop Remote Handle via its NSH host calls and an isolated Core."""
import argparse
import json
import ssl
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from uuid import uuid4

from websockets.sync.client import connect

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import workbench_dual as dual
from model_usage_gateway import pairing_ticket


def verify_legacy(url, credential, session, shared, certificate):
    # Re-run connect on one socket to catch a grant left behind by an older identity.
    with connect(url, proxy=None, ssl=ssl.create_default_context(cafile=certificate)) as socket:
        def request(method, params):
            nonce = str(uuid4())
            socket.send(json.dumps(dict(jsonrpc='2.0', method=method, params=params, id=nonce)))
            while True:
                frame = json.loads(socket.recv(timeout=5))
                if frame.get('id') == nonce:
                    return frame

        hello = dict(protocol=dict(major=1, minor=0),
                     client=dict(name='qa', version='1', platform='test', ui_runtime='nsh'),
                     features=['unknown', 'workspace_v1', 'workspace_sheet_v1', 'chat_transcript'])
        for params, permitted in [
            (credential, False),
            (dict(credential, workspace_hello=hello), True),
            (credential, False),
            (dict(credential, workspace_hello=dict(hello, protocol=dict(major=2, minor=0))), False),
            (dict(credential, workspace_hello=dict(hello, features=['workspace_sheet_v1'])), False),
            (dict(workspace_hello=hello), False),
            (dict(token=shared, workspace_hello=hello), False),
        ]:
            response = request('connect', params)['result']
            if permitted:
                assert response['workspace_hello']['features'] == ['workspace_v1', 'workspace_sheet_v1']
            else:
                assert 'workspace_hello' not in response
            rows = request('panel.capabilities.snapshot', {})['result']['declarations']
            views = {r['descriptor']['view_id'] for r in rows if r['descriptor'].get('slot') == 'workspace'}
            assert ('sheet' in views) == permitted and not {'document', 'trade', 'design_draft'} & views
            reply = request('workbench.list', dict(session=session, presentation='editor'))
            assert ('result' in reply) == permitted
    print('legacy, subset, renegotiation and unverified connections passed')


def verify(args, home, port, ipc, probe):
    changes = []

    def call(method, params=None):
        print(json.dumps(['aleph.' + method, params]), file=probe.stdin, flush=True)
        for line in probe.stdout:
            if not line.startswith('HOST '):
                continue
            value = json.loads(line[5:])
            if isinstance(value, dict) and 'changed' in value:
                changes.append(value['changed']['data'])
            else:
                return value
        raise RuntimeError('Host stopped')

    def rpc(method, params):
        reply = call('rpc', dict(method=method, params=params))
        assert 'result' in reply, (method, reply.get('error'))
        return reply['result']

    ticket = pairing_ticket(args.server, home.parent, dual.fixture_env(home), 'u-owner')
    result = call('pair', dict(bootstrap_ticket=ticket))
    assert 'result' in result, result.get('error')
    credential = result['result']
    assert credential['device_id'] and credential['device_token']
    state = call('connection')
    assert state['state'] == 'connected' and state['subject'] and state['live_events'], state
    assert state['workspace_v1'] == (not args.old), state
    rows = rpc('panel.capabilities.snapshot', {})['declarations']
    views = {r['descriptor']['view_id'] for r in rows if r['descriptor'].get('slot') == 'workspace'}
    print('views', sorted(views), flush=True)
    if args.old:
        assert not views
        return
    assert {'research', 'trade', 'sheet', 'document', 'design_draft'} <= views
    session = ipc('chat.send', dict(message='Remote ' + str(uuid4()), mode='chat'))['session_key']
    shared = ipc('gateway.token.current', {})['token']
    verify_legacy(state['endpoint'], credential, session, shared, home / 'data/tls/cert.pem')
    assert rpc('research.list', dict(session_key=session))['items'] == []
    instance = rpc('workbench.list', dict(session=session, presentation='editor'))['session_instance']
    key = dict(kind='sheet', session=session, id='remote')
    body = dict(kind='sheet', rows=['r'], columns=['c'], cells={})
    ipc('workbench.create', dict(document=dict(key=key, revision='0', body=body),
                                 request_id=str(uuid4()), session_instance=instance))
    read = dict(key=key, presentation='editor')
    assert rpc('workbench.get', read) == ipc('workbench.get', read)
    edit = dual.sheet_edit(key, 1, 'Remote')
    assert rpc('workbench.apply', dict(edit=edit, session_instance=instance))['revision'] == '2'
    assert ipc('workbench.get', read)['document']['body']['cells']['r']['c'] == 'Remote'
    ipc('workbench.apply', dict(edit=dual.sheet_edit(key, 2, 'Desktop'), session_instance=instance))
    for _ in range(50):
        call('connection')
        if dict(session_key=session, kind='sheet', id='remote', revision='3') in changes:
            break
        time.sleep(.1)
    else:
        raise AssertionError(changes)
    assert rpc('workbench.get', read)['document']['body']['cells']['r']['c'] == 'Desktop'
    print('Remote and Desktop IPC edits, events', len(changes), flush=True)
    call('disconnect')
    assert 'result' in call('connect', dict(token=shared))
    assert not call('connection')['workspace_v1']
    assert 'error' in call('rpc', dict(method='workbench.get', params=read))
    print('shared token stays unnegotiated')
    for pairing in [dict(device_token=credential['device_token']), credential]:
        call('disconnect')
        assert 'result' in call('connect', pairing)
        assert call('connection')['workspace_v1']
        assert rpc('workbench.get', read) == ipc('workbench.get', read)
    assert ipc('gateway.devices.revoke', dict(device_id=credential['device_id']))['revoked']
    assert 'error' in call('rpc', dict(method='workbench.get', params=read))
    assert 'error' in call('rpc', dict(method='workbench.apply', params=dict(
        edit=dual.sheet_edit(key, 3, 'revoked'), session_instance=instance)))
    assert ipc('workbench.get', read)['document']['revision'] == '3'
    assert 'error' in call('connect', credential)
    assert not call('connection').get('workspace_v1')
    print('original token, bound reconnect, revoke and denied reconnect passed')


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('server', type=Path)
    parser.add_argument('probe', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--old', action='store_true')
    args = parser.parse_args()
    if not __debug__:
        raise RuntimeError('Remote checks require Python assertions')
    args.server = args.server.resolve()
    args.output = args.output.resolve()
    args.output.mkdir(parents=True, exist_ok=True)
    tempfile.tempdir = str(args.output)
    with dual.desktop_profile(args.output, lambda _: 'Fixture answer', web=True) as (home, port):
        config = home / 'config.toml'
        config.write_text(config.read_text().replace('network_enabled = true', 'network_enabled = false'))
        with (tempfile.TemporaryDirectory(dir='/tmp', prefix='wb') as runtime,
              dual.start_desktop(args.server, home, args.output, tmpdir=runtime) as (control, proc)):
            dual.toggle(args.server, home, proc.pid, port, control, True)
            endpoint = dual.native_endpoint(args.server, home, proc)
            env = dict(dual.fixture_env(home), REMOTE_WORKBENCH_URL=f'wss://127.0.0.1:{port}/ws')
            with (dual.desktop_rpc(endpoint, features=['workspace_v1', 'workspace_sheet_v1']) as ipc,
                  subprocess.Popen([args.probe, 'remote_workbench_host', '--ignored', '--nocapture'],
                                   stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=env) as probe):
                try:
                    verify(args, home, port, ipc, probe)
                finally:
                    probe.stdin.close()
                    probe.wait(timeout=10)
                assert probe.returncode == 0


if __name__ == '__main__':
    main()
