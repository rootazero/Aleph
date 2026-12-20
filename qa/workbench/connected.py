"""Drive isolated NSH views against one real Desktop IPC / paired Gateway Core."""
from contextlib import contextmanager, ExitStack
import json
from pathlib import Path
import secrets
import subprocess as sp
import sys
import tempfile
import time
from uuid import uuid4

from metrics import ime_passes, lifecycle_passes, platform_status, verdict

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import workbench_dual as dual  # noqa: E402
from workbench import run as runner  # noqa: E402

TOPIC = 'workbench.changed'
FEATURES = ['live_events', 'chat_transcript', 'workspace_tray', 'workspace_v1', 'workspace_sheet_v1']


def apply_cell(writer, reader, key, instance, revision, value):
    edit = dual.sheet_edit(key, revision, value)
    written = writer('workbench.apply', dict(edit=edit, session_instance=instance))
    receipt = reader('workbench.receipt', dict(key=key, request_id=edit['request_id']))
    return dict(request_id=edit['request_id'], revision=written['revision'], receipt=receipt,
                verified=receipt == written and int(written['revision']) == int(revision) + 1)


@contextmanager
def peers(binary, folder):
    # Only the short IPC endpoint is allowed outside the evidence directory.
    with ExitStack() as paths:
        paths.callback(setattr, tempfile, 'tempdir', tempfile.tempdir)
        tempfile.tempdir = str(folder.parent)
        with core_peers(binary, folder) as pair:
            yield pair


@contextmanager
def core_peers(binary, folder):
    with dual.desktop_profile(folder, lambda _: 'Fixture answer', web=True) as (home, port):
        config = home / 'config.toml'
        config.write_text(config.read_text().replace('network_enabled = true', 'network_enabled = false')
                          + '\n[gateway.rate_limit.rpc_default]\nmax_requests = 500\n'
                            '[gateway.rate_limit.auth]\nmax_requests = 50\n')
        with (tempfile.TemporaryDirectory(dir='/tmp', prefix='wb') as runtime,
              dual.start_desktop(binary, home, folder, tmpdir=runtime) as (control, proc),
              ExitStack() as stack):
            dual.toggle(binary, home, proc.pid, port, control, True)
            endpoint = dual.native_endpoint(binary, home, proc)
            changes = []
            listeners = {}
            def observe(frame):
                params = frame.get('params', {})
                topic = params.get('topic', frame['method'])
                if topic == TOPIC:
                    changes.append(dict(delivered=topic in listeners, params=params))
                    if topic in listeners:
                        listeners[topic](params['data'])
            def local():
                return dual.desktop_rpc(endpoint, features=FEATURES, observe_event=observe)
            transport = stack.enter_context(ExitStack())
            ipc = transport.enter_context(local())
            web = stack.enter_context(dual.paired_web_rpc(
                binary, home.parent, dual.fixture_env(home), home, port, 'u-owner', features=FEATURES))
            calls = {'desktop_ipc': ipc, 'gateway:network': web}
            ids = [dict(channel=channel, server_id=proc.pid, connection_id=call.hello['connection_id'],
                        subject=call.hello['subject']) for channel, call in calls.items()]
            marker = 'Connected workbench ' + str(uuid4())
            session = ipc('chat.send', dict(message=marker, mode='chat'))['session_key']
            dual.require_live_peers(ids, lambda side: dual.history(calls[side], session, [marker]))
            runner.save(folder / 'peers.json', ids)
            yield local, ipc, web, session, transport, listeners, changes


class View:
    def __init__(self, folder, pid, title, program):
        self.folder, self.pid = folder, pid
        self.command = [program, str(pid), title]
        self.log = (folder / 'nsh.log').open()
        mode = 'pixels' if folder.name in ('obscura', 'chromium') else 'controls'
        self.child = sp.Popen(self.command + ['-3', folder / 'reopened.png', mode],
                              stdin=sp.PIPE, stdout=sp.PIPE, text=True)
        try:
            self.read()
        except Exception:
            self.close()
            raise

    def close(self):
        self.child.stdin.close()
        try:
            self.child.wait(3)
        except sp.TimeoutExpired:
            self.child.kill()
            self.child.wait()
        self.child.stdout.close()
        self.log.close()

    def read(self, timeout=12):
        import select
        if not select.select([self.child.stdout], [], [], timeout)[0]:
            raise TimeoutError('input probe')
        line = self.child.stdout.readline()
        with (self.folder / 'actions.jsonl').open('a') as log:
            log.write(line)
        if not line or 'error' in json.loads(line):
            raise RuntimeError('input probe stopped: ' + line[:180])
        return json.loads(line)

    def act(self, name):
        print(name, file=self.child.stdin, flush=True)
        reply = self.read(45 if name == 'inspect' else 12)
        if reply['command'] != name:
            raise RuntimeError('action out of order')
        self.tree = reply['tree']
        self.cell = reply.get('cell')
        events = [json.loads(line.split('WB_EVENT ', 1)[1]) for line in self.log if 'WB_EVENT ' in line]
        with (self.folder / 'events.jsonl').open('a') as log:
            print(json.dumps(dict(command=name, ns=reply['ns'], events=events), ensure_ascii=False), file=log)
        return events

    def visible(self, show):
        return any(e['kind'] == ('shown' if show else 'hidden') for e in self.act('visibility'))


def document(key, value):
    return dict(key=key, revision='0', body=dict(kind='sheet', rows=['r'], columns=['c'], cells={'r': {'c': value}}))


def read_cell(call, key):
    doc = call('workbench.get', dict(key=key))
    return doc['revision'], doc['body']['cells']['r']['c']


def edits(view, ipc, web, key, instance, result):
    operations = result['operations']
    for name in ('cancel', 'blur', 'confirm', 'edit'):
        before, previous = read_cell(web, key)
        row = operations[name] = dict(before=before, previous=previous, writes=[], events=[], composing=False)
        revision = before
        for action in ([name] if name == 'edit' else ['type', name]):
            for event in view.act(action):
                row['events'].append(dict(action=action, **event))
                if event['kind'] == 'compositionstart':
                    row['composing'] = True
                if event['kind'] == 'commit':
                    write = apply_cell(ipc, web, key, instance, revision, event['value'])
                    row['writes'].append(write)
                    revision = write['revision']
            current, value = read_cell(web, key)
            if action == 'type':
                row.update(typed=current, typed_writes=len(row['writes']))
            else:
                row.update(after=current, value=value)
    # A second transport must be able to modify the document and read its receipt.
    revision, text = read_cell(ipc, key)
    receipt = apply_cell(web, ipc, key, instance, revision, text + '7')
    result['reverse_edit'] = receipt
    latest = ipc('workbench.get', dict(key=key))
    result['cross_read'] = latest == web('workbench.get', dict(key=key)) and read_cell(ipc, key)[1] == text + '7'


def reconnect(local, old_hello, web, key, operations):
    previous = web('workbench.get', dict(key=key))
    with local() as fresh:
        dual.require_reconnect(old_hello, fresh.hello)
        current = fresh('workbench.get', dict(key=key))
        writes = operations['confirm']['writes']
        receipts = [fresh('workbench.receipt', dict(key=key, request_id=w['request_id'])) for w in writes]
        operations['reconnect'] = dict(new_connection=True, before=previous['revision'], after=current['revision'],
                                       same_document=current == previous, receipts=receipts,
                                       same_receipt=bool(writes) and receipts == [w['receipt'] for w in writes],
                                       writes=int(current['revision']) - int(previous['revision']))


def connected_trial(out, variant, result, local, ipc, web, session, transport, listeners, changes):
    folder = out / variant
    folder.mkdir()
    title = 'WB' + secrets.token_hex(5)
    key = dict(session=session, kind='sheet', id=variant)
    instance = ipc('workbench.list', dict(session=session, presentation='editor'))['session_instance']
    ipc('workbench.create', dict(document=document(key, 'ALE'), session_instance=instance, request_id=str(uuid4())))
    pixels = runner.Pixels()
    life = result['life']
    with ExitStack() as stack:
        origin = stack.enter_context(runner.server(folder, pixels))
        pid = runner.launch_view(stack, folder, title, variant, origin, connected=True)
        program = out.parent / 'macos-connected'
        view = View(folder, pid, title, program if program.exists() else out.parent / 'macos')
        stack.callback(view.close)
        engines = stack.enter_context(ExitStack())
        roots = {pid}

        def sample():
            tree = runner.processes(roots)
            roots.update(tree)
            return dict(host=pid if pid in tree else None, rss=sum(row[0] for row in tree.values()),
                        children=tree, topics=sorted(listeners), requests=pixels.requests, ns=time.monotonic_ns())

        def activate():
            _, pixels.saved = read_cell(ipc, key)
            if variant in ('obscura', 'chromium'):
                endpoint = runner.port()
                engine = engines.enter_context(runner.process(folder, 'content-' + str(endpoint),
                                                             runner.engine_command(variant, folder, endpoint)))
                roots.add(engine.pid)
                pixels.connect(endpoint, origin)
                engines.callback(pixels.ws.close)
                engines.callback(pixels.detach)
            events = view.act('toggle')
            if not any(e['kind'] == 'opened' for e in events):
                raise RuntimeError('view did not open')
            listeners[TOPIC] = life['received'].append
            if pixels.instance is not None:
                runner.wait(lambda: pixels.frame is not None)
            time.sleep(.75)
            return sample()

        life['changes'] = changes
        life['received'] = []
        life['idle'] = []
        for _ in range(8):
            life['idle'].append(sample())
            time.sleep(.1)
        life['opened'] = activate()
        edits(view, ipc, web, key, instance, result)
        life['hidden'] = view.visible(False)
        life['hidden_sample'] = sample()
        life['shown'] = view.visible(True)
        old, frame = pixels.instance, pixels.frame
        if not any(e['kind'] == 'disabled' for e in view.act('toggle')):
            raise RuntimeError('view did not close')
        del listeners[TOPIC]
        engines.close()
        life['disabled'] = sample()
        def change(suffix):
            revision, text = read_cell(ipc, key)
            value = str(10000000 + secrets.randbelow(90000000)) if suffix == '8' else text + suffix
            written = apply_cell(web, ipc, key, instance, revision, value)
            read_cell(ipc, key)
            return written['revision']
        inactive = change('8')
        life['other'] = any(e == dict(kind='other', value='1') for e in view.act('other'))
        history = ipc('chat.history', {'session_key': session})
        life['other'] &= bool(history['messages']) and history['messages'] == web('chat.history', {'session_key': session})['messages']
        time.sleep(.5)
        life['settled'] = sample()
        life['reopened'] = activate()
        saved_revision, saved_value = read_cell(web, key)
        view.act('inspect')
        life['expected_cell'] = saved_value
        life['screen_values'] = view.cell
        life['observed_cells'] = list(runner.cells(view.tree))
        life['displayed_document'] = displayed_cell(folder, pixels, life)
        life['recovered_document'] = (saved_revision == inactive and saved_value != 'ALE' and
                                      read_cell(ipc, key) == (saved_revision, saved_value))
        if old is not None:
            life['old_frame_rejected'] = (frame is not None and pixels.frame is not None
                                          and not pixels.accept(old, frame))
        active = change('9')
        life['other'] &= any(e == dict(kind='other', value='2') for e in view.act('other'))
        read_cell(ipc, key)
        delivered = [item['revision'] for item in life['received'] if item['id'] == variant]
        life['subscription_recovered'] = (active in delivered and inactive not in delivered and
                                          any(item['params']['data']['revision'] == inactive for item in changes))
        del listeners[TOPIC]
        transport.close()
        try:
            ipc('workbench.get', dict(key=key))
        except (OSError, ValueError) as exc:
            life['old_transport_error'] = str(exc)
            life['transport_closed'] = True
        else:
            life['transport_closed'] = False
        reconnect(local, ipc.hello, web, key, result['operations'])
        life['after_reconnect'] = pid in runner.processes([pid])
        with local() as fresh:
            life['stale_instance_rejected'] = stale_authority(fresh, web, life)


def run_connected(out, variants, binary):
    import traceback
    out.mkdir(parents=True)
    checks = []
    for variant in variants:
        result = dict(variant=variant, operations={}, life={})
        directory = out / ('core-' + variant)
        try:
            with peers(binary, directory) as channels:
                connected_trial(out, variant, result, *channels)
        except Exception:
            result['error'] = traceback.format_exc()
        operations = result['operations']
        edit = operations.get('edit', {})
        life = result['life']
        result['E1'] = ime_passes(operations) if 'reconnect' in operations else False
        local = (bool(edit.get('writes') and all(w['verified'] for w in edit['writes'])
                      and edit['previous'] != edit['value'] and result.get('cross_read')
                      and result.get('reverse_edit', {}).get('verified') and life['after_reconnect'])
                 if 'after_reconnect' in life else None)
        result.update(platform_status(local, {}))
        result['E4'] = lifecycle_passes(life, variant)
        checks.extend([result['E1'], result['E3'], result['E4']])
        runner.save(out / (variant + '.json'), result)
        print(variant, {k: result[k] for k in ('E1', 'E3', 'E4')}, result.get('error', '').splitlines()[-1:], flush=True)
    # Standalone host checks lack the independent restart observations.
    return runner.gate_exit([*checks, None])


def displayed_cell(folder, pixels, life):
    shot = folder / 'reopened.png'
    if not shot.exists():
        return None
    expected = life['expected_cell']
    if pixels.instance is None:
        return expected in life['observed_cells'] if life['observed_cells'] else None
    import base64
    frame = folder / 'reopened-engine.png'
    frame.write_bytes(base64.b64decode(pixels.frame))
    result = pixels.call('Runtime.evaluate', expression="document.querySelector('input').value", returnByValue=True)
    life['engine_value'] = result['result'].get('value')
    values = life.get('screen_values')
    return verdict([life['engine_value'] == expected if life['engine_value'] is not None else None,
                    expected in values if values else None])


def stale_authority(writer, reader, life):
    # Recreate a disposable session with the same key and revision on a live transport.
    marker = str(uuid4())
    session = writer('chat.send', dict(message=marker, mode='chat'))['session_key']
    dual.history(reader, session, [marker])
    key = dict(session=session, kind='sheet', id='generation')
    def create():
        instance = writer('workbench.list', dict(session=session, presentation='editor'))['session_instance']
        writer('workbench.create', dict(document=document(key, 'guard'), session_instance=instance, request_id=str(uuid4())))
        return instance
    old = create()
    edit = dual.sheet_edit(key, 1, 'stale')
    if not writer('sessions.delete', dict(session_key=session))['deleted']:
        raise RuntimeError('fixture session not deleted')
    marker = str(uuid4())
    if writer('chat.send', dict(session_key=session, message=marker, mode='chat'))['session_key'] != session:
        raise RuntimeError('fixture key changed')
    dual.history(reader, session, [marker])
    current = create()
    life['authorization'] = dict(old=old, current=current, request_id=edit['request_id'])
    if not old or not current or old == current:
        return False
    try:
        writer('workbench.apply', dict(edit=edit, session_instance=old))
    except RuntimeError as exc:
        life['authorization']['error'] = str(exc)
        if '-32602' not in str(exc):
            raise
    else:
        return False
    return (reader('workbench.receipt', dict(key=key, request_id=edit['request_id'])) is None
            and read_cell(reader, key) == ('1', 'guard')
            and apply_cell(writer, reader, key, current, '1', 'current')['verified'])
