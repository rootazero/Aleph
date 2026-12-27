"""Linux Panel driver for a private headless sway session and Desktop IPC."""

import asyncio
from contextlib import asynccontextmanager, suppress
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

import pyatspi
from verify_loop_wakeups_native_linux import NativePanel, open_scheduled_tasks


async def relay(client, downstream, endpoint, wire, loss):
    upstream = None
    pending = {}

    async def pipe(reader, writer, sending):
        try:
            while True:
                header = await reader.readexactly(4)
                size = int.from_bytes(header, 'big')
                assert 0 < size <= 8 * 1024 * 1024
                payload = await reader.readexactly(size)
                frame = json.loads(payload)
                method, params = frame.get('method'), frame.get('params', {})
                key = frame.get('id')
                if sending and method in ('system.hello', 'pr.delegation.manage', 'sessions.list', 'panel.capabilities.snapshot'):
                    pending[key] = dict(method=method, action=params.get('action'))
                    wire.append(dict(pending[key], id=key, operation=params.get('operation_id'), owned=params.get('owned_only')))
                elif not sending and key in pending:
                    result = frame.get('result') or {}
                    wire.append(dict(pending.pop(key), reply=key, subject=bool(result.get('subject')),
                                     result=result.get('result'), reason=result.get('reason')))
                    if wire[-1]['method'] == 'panel.capabilities.snapshot':
                        assert isinstance(result['declarations'], list)
                        wire[-1]['capability'] = result.get('pr_delegation_available', False)
                        assert isinstance(wire[-1]['capability'], bool)
                    if wire[-1]['method'] == 'system.hello':
                        first = loss.setdefault('first_subject', result.get('subject'))
                        wire[-1]['sameSubject'] = first == result.get('subject')
                    if loss.get('armed') and wire[-1]['action'] == 'confirm_create':
                        assert result['result'] == 'detail'
                        loss['armed'] = False
                        loss['dropped'] = time.monotonic()
                        wire[-1]['dropped'] = True
                        continue
                    if 'dropped' in loss and wire[-1]['action'] == 'lookup':
                        elapsed = time.monotonic() - loss.pop('dropped')
                        wire[-1].update(disconnect=True, elapsed=elapsed)
                        assert elapsed >= 29 and result['result'] == 'detail'
                        return
                elif not sending and (params.get('topic') if method == 'event' else method) == 'pr.delegation.changed':
                    assert (params['data'] if method == 'event' else params) == {}
                    wire.append(dict(changed=True))
                writer.write(header + payload)
                await writer.drain()
        except (asyncio.IncompleteReadError, ConnectionError):
            pass
        finally:
            writer.close()

    try:
        server, upstream = await asyncio.open_unix_connection(endpoint)
        async with asyncio.TaskGroup() as tasks:
            tasks.create_task(pipe(client, upstream, True))
            tasks.create_task(pipe(server, downstream, False))
    finally:
        for writer in (upstream, downstream):
            if writer:
                writer.close()
                with suppress(ConnectionError):
                    await writer.wait_closed()


def capture(panel, name):
    tree = json.loads(subprocess.check_output(['swaymsg', '-t', 'get_tree'], timeout=5))

    def belongs(node):
        return (node.get('pid') == panel.pid and node.get('focused')) or any(
            belongs(child) for child in node['nodes'] + node['floating_nodes'])

    assert belongs(tree), 'expected the isolated NSH window'
    subprocess.run(['grim', str(panel.evidence / f'{name}.png')], timeout=8, check=True)
    app = next(app for app in panel.desktop if app.get_process_id() == panel.pid)
    rows = [(node.getRoleName(), node.name) for node in panel.nodes(app) if node.name]
    (panel.evidence / f'{name}.json').write_text(json.dumps(rows, ensure_ascii=False, indent=2))
    return rows


@asynccontextmanager
async def native(rt, shell):
    assert os.environ.get('WLR_BACKENDS') == 'headless' and os.environ['SWAYSOCK'].startswith('/tmp/')
    wire = []
    mark = None
    loss = {}

    def command(action, *args):
        nonlocal mark
        if action == 'lose':
            loss['armed'] = True
            return
        if action == 'disconnected':
            panel.find(lambda n: n.name == 'Reconnect', 'connection loss after timeout', timeout=45)
            return
        if action == 'reconnect':
            panel.press('Reconnect')
            choice = panel.press(('Open scheduled jobs', 'PR delegations tab'))
            if choice == 'Open scheduled jobs':
                panel.press('PR delegations tab')
            return
        if action == 'press':
            return panel.press(*args)
        if action == 'fill':
            return panel.replace(*args)
        if action == 'session':
            option = panel.find(lambda n: n.name.startswith('Delegation session ') and 'Action' in n.get_interfaces(),
                                'owned session')
            return panel.press(option.name)
        if action == 'wait':
            panel.find(lambda n: n.name == args[0], repr(args[0]))
        elif action == 'shot':
            capture(panel, *args)
        elif action == 'absent':
            assert not any(label == args[0] for _, label in capture(panel, 'hidden'))
        elif action == 'mark':
            panel.find(lambda n: n.name == 'Pause delegation' and n.getState().contains(pyatspi.STATE_SENSITIVE),
                       'settled controls')
            mark = len(wire)
        elif action == 'changed':
            changed = wire.index({'changed': True}, mark)
            assert any(row.get('action') == 'get' and row.get('result') == 'detail' for row in wire[changed:])
        else:
            raise AssertionError(action)

    async def ui(action, *args):
        if action == 'capability':
            return next((row['capability'] for row in wire if 'capability' in row), None)
        return await asyncio.to_thread(command, action, *args)

    fd = os.open(rt.root / 'home/run', os.O_DIRECTORY)
    try:
        with tempfile.TemporaryDirectory(dir='/tmp') as temp, (rt.root / 'shell.log').open('wb') as log:
            path = Path(temp) / 'panel.sock'
            endpoint = f'/proc/self/fd/{fd}/ipc-{rt.boots}'
            env = dict(os.environ, ALEPH_SHELL_PANEL='tsx', ALEPH_SHELL_PANEL_IPC=str(path),
                       ALEPH_SHELL_HOTKEY='disabled', HOME=temp, ALEPH_HOME=str(Path(temp) / '.aleph'))
            async with asyncio.TaskGroup() as tasks:
                def connected(reader, writer):
                    tasks.create_task(relay(reader, writer, endpoint, wire, loss))

                async with await asyncio.start_unix_server(connected, path):
                    process = await asyncio.create_subprocess_exec(str(shell), env=env, stdout=log, stderr=log)
                    panel = NativePanel(process.pid, rt.root)
                    try:
                        await asyncio.to_thread(panel.window)
                        await open_scheduled_tasks(panel)
                        yield ui
                    except Exception:
                        with suppress(Exception):
                            await ui('shot', 'failure')
                        raise
                    finally:
                        if process.returncode is None:
                            process.terminate()
                            try:
                                await asyncio.wait_for(process.wait(), 8)
                            except TimeoutError:
                                process.kill()
                                await process.wait()
    finally:
        os.close(fd)
        (rt.root / 'wire.json').write_text(json.dumps(dict(wire=wire), indent=2))
