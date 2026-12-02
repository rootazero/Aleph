"""Exercise the terminal companion through a disposable installed Gateway.

Run with websockets 15+ and a server from the same build as its companion.
The Gateway listens on loopback and issues real pairing tickets for isolated
fixture principals.
"""

import argparse
import asyncio
import csv
import ctypes
import hashlib
import json
import os
import platform
import shutil
import signal
import socket
import subprocess
import tempfile
from contextlib import asynccontextmanager, suppress
from pathlib import Path

import websockets
from gateway_fixture import owns_listener


class Client:
    def __init__(self, ws):
        self.ws = ws
        self.sequence = 0
        self.pending = {}
        self.exits = asyncio.Queue()

    async def receive(self):
        async for message in self.ws:
            frame = json.loads(message)
            if (reply := self.pending.get(frame.get('id'))) is not None:
                reply.set_result(frame)
            else:
                event = frame.get('params', frame)
                if event.get('topic') == 'pty.exit':
                    self.exits.put_nowait(event['data'])

    async def call(self, method, params=None):
        self.sequence += 1
        request_id = self.sequence
        reply = asyncio.get_running_loop().create_future()
        self.pending[request_id] = reply
        try:
            await self.ws.send(json.dumps({'jsonrpc': '2.0', 'id': request_id,
                                           'method': method, 'params': params or {}}))
            return await asyncio.wait_for(reply, 15)
        finally:
            self.pending.pop(request_id, None)

    async def result(self, method, params=None):
        reply = await self.call(method, params)
        assert 'result' in reply, (method, reply.get('error'))
        return reply['result']


@asynccontextmanager
async def connected(host, port, params):
    async with websockets.connect(f'ws://{host}:{port}/ws', proxy=None) as ws:
        client = Client(ws)
        reader = asyncio.create_task(client.receive())
        try:
            hello = await client.result('connect', params)
            if 'bootstrap_ticket' in params:
                assert hello.get('device_token'), 'pairing did not issue a device token'
            yield client
        finally:
            reader.cancel()
            with suppress(asyncio.CancelledError, websockets.ConnectionClosed):
                await reader


def installed(root, server, companion, revision):
    install = root / 'install'
    if os.name == 'nt':
        identity = subprocess.run(['whoami.exe', '/user', '/fo', 'csv', '/nh'],
                                  capture_output=True, check=True, text=True)
        sid = next(csv.reader(identity.stdout.splitlines()))[1]
        subprocess.run(['icacls.exe', str(root), '/grant:r',
                        f'*{sid}:(OI)(CI)(F)', '*S-1-5-18:(OI)(CI)(F)',
                        '*S-1-5-32-544:(OI)(CI)(F)'], capture_output=True, check=True)
        subprocess.run(['icacls.exe', str(root), '/inheritance:r', '/remove', '*S-1-3-4'],
                       capture_output=True, check=True)
    providers = install / 'aleph-providers' / 'terminal'
    executable = stage_revision(providers, companion, revision)
    shutil.copy2(server, install / server.name)
    select_default(providers, revision)
    return install / server.name, executable


def stage_revision(providers, companion, revision):
    version = providers / revision
    version.mkdir(parents=True)
    executable = version / ('aleph-terminal-provider.exe' if os.name == 'nt' else 'aleph-terminal-provider')
    shutil.copy2(companion, executable)
    arch = {'amd64': 'x86_64', 'arm64': 'aarch64'}.get(platform.machine().lower(),
                                                     platform.machine().lower())
    system = platform.system().lower()
    (version / 'manifest.json').write_text(json.dumps({
        'revision': revision, 'platform': f"{'macos' if system == 'darwin' else system}-{arch}",
        'protocol': 1, 'sha256': hashlib.sha256(executable.read_bytes()).hexdigest(),
    }), encoding='utf-8')
    return executable


def select_default(providers, revision):
    staging = providers / 'default-revision.staged'
    staging.write_text(revision + '\n', encoding='utf-8')
    staging.replace(providers / 'default-revision')


def process_table():
    if os.name == 'nt':
        result = subprocess.run([
            'powershell.exe', '-NoProfile', '-NonInteractive', '-Command',
            '$p = Get-CimInstance Win32_Process; '
            'ConvertTo-Json -Compress -InputObject @($p | Select-Object ProcessId,'
            'ParentProcessId,CreationDate,ExecutablePath,CommandLine)',
        ], capture_output=True, check=True, text=True, timeout=15)
        return {row['ProcessId']: (row['ParentProcessId'], row['CreationDate'],
                                     row['ExecutablePath'], row['CommandLine'] or '')
                for row in json.loads(result.stdout)}
    if platform.system() == 'Darwin':
        result = subprocess.run(['/bin/ps', '-ww', '-axo', 'pid=,ppid=,lstart=,state=,command='],
                                capture_output=True, check=True, text=True)
        libproc = ctypes.CDLL('/usr/lib/libproc.dylib')
        path = ctypes.create_string_buffer(4096)
        table = {}
        for line in result.stdout.splitlines():
            fields = line.split(maxsplit=8)
            if len(fields) < 8 or not fields[0].isdigit() or not fields[1].isdigit():
                continue
            pid, parent, day, month, date, time, year, state = fields[:8]
            command = fields[8] if len(fields) == 9 else ''
            if not state.startswith('Z'):
                executable = os.fsdecode(path.value) if libproc.proc_pidpath(int(pid), path, len(path)) > 0 else None
                table[int(pid)] = (int(parent), f'{day} {month} {date} {time} {year}', executable, command)
        return table
    table = {}
    for proc in Path('/proc').iterdir():
        if not proc.name.isdecimal():
            continue
        try:
            fields = (proc / 'stat').read_text().rsplit(') ', 1)[1].split()
            if fields[0] == 'Z':
                continue
            table[int(proc.name)] = (int(fields[1]), fields[19], os.readlink(proc / 'exe'),
                                     (proc / 'cmdline').read_bytes().decode(errors='replace'))
        except (OSError, IndexError):
            continue
    return table


def resident_memory(pids):
    if os.name == 'nt':
        identifiers = ','.join(map(str, sorted(pids)))
        result = subprocess.run([
            'powershell.exe', '-NoProfile', '-NonInteractive', '-Command',
            f'Get-Process -Id {identifiers} | ForEach-Object {{ "{{0}},{{1}}" -f $_.Id,$_.WorkingSet64 }}',
        ], capture_output=True, text=True, check=True, timeout=15)
        return {int(pid): int(size) for pid, size in csv.reader(result.stdout.splitlines())}
    result = subprocess.run(['ps', '-o', 'pid=,rss=', '-p', ','.join(map(str, sorted(pids)))],
                            capture_output=True, text=True, check=True, timeout=15)
    return {int(pid): int(size) * 1024 for pid, size in map(str.split, result.stdout.splitlines())}


def descendants(table, parent):
    children = {pid for pid, row in table.items() if row[0] == parent}
    return children.union(*(descendants(table, pid) for pid in children))


def provider_processes(table, parent, executable):
    return {pid: row for pid in descendants(table, parent)
            if (row := table[pid])[2]
            and os.path.normcase(row[2]) == os.path.normcase(str(executable))}


def kill_execution(pid, identity):
    assert process_table().get(pid) == identity, f'provider identity changed for PID {pid}'
    if os.name == 'nt':
        kernel = ctypes.WinDLL('kernel32', use_last_error=True)
        kernel.OpenProcess.restype = ctypes.c_void_p
        handle = kernel.OpenProcess(1, False, pid)
        if not handle:
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            assert process_table().get(pid) == identity, f'provider identity changed for PID {pid}'
            if not kernel.TerminateProcess(ctypes.c_void_p(handle), 1):
                raise ctypes.WinError(ctypes.get_last_error())
        finally:
            kernel.CloseHandle(ctypes.c_void_p(handle))
    elif hasattr(os, 'pidfd_open'):
        handle = os.pidfd_open(pid)
        try:
            assert process_table().get(pid) == identity, f'provider identity changed for PID {pid}'
            signal.pidfd_send_signal(handle, signal.SIGKILL)
        finally:
            os.close(handle)
    else:
        assert process_table().get(pid) == identity, f'provider identity changed for PID {pid}'
        os.kill(pid, signal.SIGKILL)


async def eventually(read, description, timeout=20):
    try:
        async with asyncio.timeout(timeout):
            while not (value := await asyncio.to_thread(read)):
                await asyncio.sleep(0.1)
            return value
    except TimeoutError as error:
        raise AssertionError(description) from error


def listener(pid, host, port):
    if platform.system() == 'Darwin':
        result = subprocess.run(['/usr/sbin/lsof', '-a', '-p', str(pid), '-nP',
                                 f'-iTCP@{host}:{port}', '-sTCP:LISTEN', '-Fp'],
                                capture_output=True, text=True, timeout=5)
        return result.returncode == 0 and f'p{pid}' in result.stdout.splitlines()
    if os.name != 'nt':
        return owns_listener(pid, host, port)
    try:
        connection = socket.create_connection((host, port), timeout=0.5)
    except OSError:
        return False
    with connection:
        local_host, local_port = connection.getsockname()
        result = subprocess.run(['netstat.exe', '-ano', '-p', 'tcp'],
                                capture_output=True, text=True, check=True, timeout=10)
        return any(len(fields := line.split()) == 5 and fields[1] == f'{host}:{port}'
                   and fields[2] == f'{local_host}:{local_port}' and fields[4] == str(pid)
                   for line in result.stdout.splitlines())


@asynccontextmanager
async def gateway(root, server, *, allow_self_config=False):
    home = root / 'home'
    aleph_home = home / '.aleph'
    workspace = root / 'workspace'
    aleph_home.mkdir(parents=True)
    workspace.mkdir()
    host = '127.0.0.1'
    with socket.socket() as reservation:
        reservation.bind((host, 0))
        port = reservation.getsockname()[1]
    config = f'''[gateway]
host = "{host}"
port = {port}
[policies.terminal]
enabled = true
[agents.defaults]
workspace_root = {json.dumps(str(workspace))}
[providers.qa-local]
enabled = true
protocol = "anthropic"
base_url = "http://127.0.0.1:1"
api_key = "qa-not-a-real-key"
models = ["qa-model"]
[[agents.list]]
id = "main"
name = "QA"
default = true
model = "qa-model"
provider = "qa-local"
'''
    for section in ('cron', 'heartbeat', 'mcp', 'acp', 'evolution', 'memory', 'skills'):
        config += f'\n[{section}]\nenabled = false\n'
    (aleph_home / 'config.toml').write_text(config, encoding='utf-8')
    env = {key: os.environ[key] for key in ('PATH', 'SystemRoot', 'ComSpec', 'TEMP', 'TMP')
           if key in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), ALEPH_HOME=str(aleph_home),
               XDG_CONFIG_HOME=str(home / '.config'), XDG_DATA_HOME=str(home / '.local/share'),
               XDG_CACHE_HOME=str(home / '.cache'), LANG='C.UTF-8', RUST_MIN_STACK='268435456')
    if allow_self_config:
        env['ALEPH_GATEWAY_TOOLS_ALLOW'] = 'self_config'
    with (root / 'gateway.log').open('wb') as log:
        process = await asyncio.create_subprocess_exec(
            str(server), '--port', str(port), 'start', cwd=root, env=env, stdout=log, stderr=log,
        )
        try:
            await eventually(lambda: listener(process.pid, host, port), 'Gateway did not listen', 45)
            yield process, port, workspace
        finally:
            if process.returncode is None:
                process.terminate()
                try:
                    await asyncio.wait_for(process.wait(), 10)
                except TimeoutError:
                    process.kill()
                    await process.wait()


def row(root, session_id):
    matches = list((root / 'home').rglob(f'background_processes/pty-{session_id}/state.json'))
    if len(matches) != 1:
        return None
    try:
        return json.loads(matches[0].read_text(encoding='utf-8'))
    except (OSError, json.JSONDecodeError):
        return None


async def expect_exit(client, ids):
    remaining = set(ids)
    async with asyncio.timeout(15):
        while remaining:
            exit_frame = await client.exits.get()
            session_id = exit_frame['session_id']
            assert session_id in remaining, ('unexpected or duplicate exit', exit_frame)
            remaining.remove(session_id)
    await expect_quiet(client)


async def expect_quiet(client):
    try:
        event = await asyncio.wait_for(client.exits.get(), 0.4)
    except TimeoutError:
        return
    raise AssertionError(('unexpected exit', event))


async def patch_enabled(owner, enabled):
    return await owner.result('config.patch', {'path': 'policies.terminal.enabled',
                                                'patch': enabled})


def confirm_settled(identities):
    current = process_table()
    return all(pid not in current or current[pid][1] != identity[1]
               for pid, identity in identities.items())


async def running_pids(root, ids, core, executable):
    rows = [await eventually(lambda sid=sid: row(root, sid), f'journal missing {sid}') for sid in ids]
    assert all(entry['phase'] == 'running' and entry['pid'] for entry in rows), rows
    table = await asyncio.to_thread(process_table)
    provider = provider_processes(table, core, executable)
    assert len(provider) == (1 if os.name == 'nt' else 2), provider
    execution = next(iter(provider)) if os.name == 'nt' else next(
        pid for pid, info in provider.items() if '--terminal-execution' in info[3])
    jobs = {pid: table[pid] for pid in descendants(table, execution)}
    assert {entry['pid'] for entry in rows} <= jobs.keys(), (rows, jobs)
    return provider, execution, jobs


def spawn_params(workspace):
    return {'command': 'cmd.exe' if os.name == 'nt' else '/bin/sh',
            'args': ['/D', '/Q'] if os.name == 'nt' else [], 'cwd': str(workspace)}


async def viewport_after_disconnect(owner, port, session_id):
    request = {'session_id': session_id}

    async def size():
        screen = await owner.result('pty.attach', request)
        return screen['rows'], screen['cols']

    assert (await owner.result('pty.resize', {**request, 'rows': 34, 'cols': 96}))['ok']
    async with connected('127.0.0.1', port, {'client_type': 'cli'}) as small:
        assert (await small.result('pty.resize', {**request, 'rows': 21, 'cols': 70}))['ok']
        assert await size() == (21, 70)
    async with asyncio.timeout(10):
        while await size() != (34, 96):
            await asyncio.sleep(0.05)
    print('Passed real PTY viewport minimum and native resize after WebSocket disconnect.', flush=True)


async def exercise(owner, other, root, workspace, core, executable, port):
    params = spawn_params(workspace)
    described = await owner.result('capabilities.describe')
    assert any(entry['descriptor']['id'].endswith('/terminal_capability')
               for entry in described['capabilities']), described
    await owner.result('events.subscribe', {'topics': ['pty.exit']})
    await other.result('events.subscribe', {'topics': ['pty.exit']})
    assert (await owner.result('pty.list'))['sessions'] == []
    assert 'error' in await owner.call('pty.attach', {'session_id': 'unknown'})
    assert 'error' in await owner.call('pty.spawn', {**params, 'rows': 65535})
    assert not provider_processes(await asyncio.to_thread(process_table), core.pid, executable)
    assert not list((root / 'home').rglob('background_processes/pty-*'))

    first = await asyncio.gather(*(owner.result('pty.spawn', params) for _ in range(2)))
    ids = {item['session_id'] for item in first}
    assert len(ids) == 2
    provider, _, jobs = await running_pids(root, ids, core.pid, executable)
    assert (await other.result('pty.list'))['sessions'] == []
    for sid in ids:
        assert 'error' in await other.call('pty.attach', {'session_id': sid})
        assert 'error' in await other.call('pty.close', {'session_id': sid})
    await viewport_after_disconnect(owner, port, first[0]['session_id'])
    await patch_enabled(owner, False)
    await expect_exit(owner, ids)
    await expect_quiet(other)
    await eventually(lambda: confirm_settled(provider | jobs), 'disable left recorded processes live')
    for sid in ids:
        entry = await eventually(lambda sid=sid: row(root, sid), 'disable journal missing')
        assert entry['outcome'] == 'killed' and entry.get('exit_code') is None, entry
    assert (await owner.result('pty.list'))['sessions'] == []
    assert 'error' in await owner.call('pty.spawn', params)
    await patch_enabled(owner, True)
    assert not provider_processes(await asyncio.to_thread(process_table), core.pid, executable)

    sid = (await owner.result('pty.spawn', params))['session_id']
    provider, execution, jobs = await running_pids(root, {sid}, core.pid, executable)
    await asyncio.to_thread(kill_execution, execution, provider[execution])
    await expect_exit(owner, {sid})
    await expect_quiet(other)
    await eventually(lambda: confirm_settled(provider | jobs), 'provider crash left recorded processes live')
    assert (await owner.result('pty.list'))['sessions'] == []
    entry = await eventually(lambda: (value if (value := row(root, sid)) and value['phase'] != 'running'
                                      else None), 'provider crash journal did not settle')
    assert entry['outcome'] == 'killed' and entry.get('exit_code') is None, entry
    assert not provider_processes(await asyncio.to_thread(process_table), core.pid, executable)

    sid = (await owner.result('pty.spawn', params))['session_id']
    provider, _, jobs = await running_pids(root, {sid}, core.pid, executable)
    await owner.result('pty.input', {'session_id': sid, 'data': 'exit 7\r' if os.name == 'nt' else 'exit 7\n'})
    await expect_exit(owner, {sid})
    final = await eventually(lambda: (value if (value := row(root, sid)) and value['phase'] == 'settled'
                                      else None), 'natural exit journal did not settle')
    assert final['outcome'] == 'exited' and final['exit_code'] == 7, final
    await eventually(lambda: confirm_settled(jobs), 'normal shell exit left processes live')

    sid = (await owner.result('pty.spawn', params))['session_id']
    _, _, jobs = await running_pids(root, {sid}, core.pid, executable)
    await owner.result('pty.close', {'session_id': sid})
    await expect_exit(owner, {sid})
    await expect_quiet(other)
    closed = row(root, sid)
    assert closed['outcome'] == 'killed' and closed.get('exit_code') is None, closed
    await eventually(lambda: confirm_settled(jobs), 'explicit close left recorded processes live')

    sid = (await owner.result('pty.spawn', params))['session_id']
    provider, _, jobs = await running_pids(root, {sid}, core.pid, executable)
    core.kill()
    await core.wait()
    await eventually(lambda: confirm_settled(provider | jobs), 'Core death left recorded processes live')
    print('Passed cold discovery and authorization, concurrent spawn, owner-filtered exits, disable, '
          'provider crash, natural exit, explicit close and Core death.', flush=True)


async def idle_unloading(root, server, companion):
    cli = {'client_type': 'cli'}
    async with gateway(root, server) as (core, port, workspace):
        async with connected('127.0.0.1', port, cli) as owner:
            cold = (await owner.result('config.get'))['terminal_provider']
            assert cold['state'] == 'Cold', cold
            async with await paired_device(owner, port, 'member') as member:
                denied = await member.call('config.get')
                assert 'error' in denied and not denied.get('result'), denied
            patched = await owner.result('config.patch', {
                'path': 'policies.terminal.idle_timeout_seconds', 'patch': 2,
            })
            assert patched['success'] and 'policies.terminal' in patched['live_applied'], patched
            assert (await owner.result('config.get'))['terminal_provider'] == cold
            assert (await owner.result('pty.list'))['sessions'] == []
            assert not provider_processes(await asyncio.to_thread(process_table), core.pid, companion)

            session = (await owner.result('pty.spawn', spawn_params(workspace)))['session_id']
            active = (await owner.result('config.get'))['terminal_provider']
            assert active['state'] == 'Ready' and active['generation'] > cold['generation'], active
            incumbent, _, jobs = await running_pids(root, {session}, core.pid, companion)
            working_set = await asyncio.to_thread(resident_memory, incumbent)

        await asyncio.sleep(3)
        assert provider_processes(await asyncio.to_thread(process_table), core.pid, companion) == incumbent
        async with connected('127.0.0.1', port, cli) as owner:
            assert (await owner.result('config.get'))['terminal_provider'] == active
            assert [item['session_id'] for item in (await owner.result('pty.list'))['sessions']] == [session]
            await owner.result('pty.close', {'session_id': session})
            await eventually(lambda: confirm_settled(incumbent | jobs),
                             'idle cleanup left companion or shell process live')
            async with asyncio.timeout(10):
                while (retired := (await owner.result('config.get'))['terminal_provider'])['state'] != 'Cold':
                    await asyncio.sleep(0.1)
            assert retired['generation'] == active['generation'], retired
            assert retired['active_revision'] is None, retired
            assert (await owner.result('pty.list'))['sessions'] == []
            assert (await owner.result('config.get'))['terminal_provider'] == retired
            assert not provider_processes(await asyncio.to_thread(process_table), core.pid, companion)

            next_session = (await owner.result('pty.spawn', spawn_params(workspace)))['session_id']
            replacement = (await owner.result('config.get'))['terminal_provider']
            assert replacement['state'] == 'Ready' and replacement['generation'] > retired['generation'], replacement
            next_provider, _, next_jobs = await running_pids(root, {next_session}, core.pid, companion)
            assert await asyncio.to_thread(confirm_settled, incumbent)
            assert (await owner.result('daemon.shutdown'))['status'] == 'shutting_down'
            assert await asyncio.wait_for(core.wait(), 30) == 0
            await eventually(lambda: confirm_settled(next_provider | next_jobs),
                             'shutdown left the restarted companion or shell live')
            print(f'Passed idle unload: generation {active["generation"]}, '
                  f'companion working set {working_set}, PIDs {sorted(incumbent)} retired, '
                  f'cold reads left zero companions, generation {replacement["generation"]} '
                  f'started with PIDs {sorted(next_provider)}.', flush=True)


async def paired_device(owner, port, role):
    principal = await owner.result('users.create', {'display_name': f'QA Terminal {role}', 'role': role})
    ticket = await owner.result('gateway.ticket.create', {'user_id': principal['user']['user_id']})
    return connected('127.0.0.1', port, {
        'client_type': 'panel', 'bootstrap_ticket': ticket['ticket'],
        'device_id': f'terminal-provider-qa-{role}', 'device_name': f'QA Terminal {role}',
    })


async def replacement(args, root, server, incumbent):
    providers = incumbent.parent.parent
    if args.existing_install:
        candidate = providers / args.replacement_revision / incumbent.name
        assert candidate.resolve(strict=True) == args.replacement, (candidate, args.replacement)
    else:
        candidate = stage_revision(providers, args.replacement, args.replacement_revision)
    incompatible = stage_revision(providers, args.incompatible, 'qa-incompatible')
    pending = stage_revision(providers, args.incompatible, 'qa-pending')
    rollback_candidate = stage_revision(providers, args.incompatible, 'qa-rollback')
    rejected_artifact = stage_revision(providers, args.replacement, 'qa-bad-digest')
    manifest = rejected_artifact.with_name('manifest.json')
    metadata = json.loads(manifest.read_text(encoding='utf-8'))
    metadata['sha256'] = '0' * 64
    manifest.write_text(json.dumps(metadata), encoding='utf-8')
    async with gateway(root / 'cold-selection', server) as (core, port, workspace):
        async with connected('127.0.0.1', port, {'client_type': 'cli'}) as owner:
            cold = await owner.result('config.reload')
            assert 'live:policies.terminal' in cold['reloaded'], cold
            assert cold['terminal_provider']['state'] == 'Cold', cold
            assert cold['terminal_provider']['desired_revision'] == args.revision, cold
            assert cold['terminal_provider']['active_revision'] is None, cold
            table = process_table()
            assert not (provider_processes(table, core.pid, incumbent) |
                        provider_processes(table, core.pid, candidate))
            print(f'Cold RSS bytes {resident_memory({core.pid})}; provider absent.', flush=True)
            select_default(providers, args.replacement_revision)
            sid = (await owner.result('pty.spawn', spawn_params(workspace)))['session_id']
            new_provider, _, jobs = await running_pids(root / 'cold-selection', {sid}, core.pid, candidate)
            assert await owner.result('pty.attach', {'session_id': sid})
            print(f'Active RSS bytes {resident_memory({core.pid} | new_provider.keys() | jobs.keys())}; '
                  f'provider PIDs {list(new_provider)}, managed PIDs {list(jobs)}.', flush=True)
            disabled = await patch_enabled(owner, False)
            assert disabled['reload_impact']['kind'] == 'live', disabled
            assert confirm_settled(new_provider | jobs)
            print(f'Stopped RSS bytes {resident_memory({core.pid})}; recorded provider and jobs exited.', flush=True)
            select_default(providers, args.revision)
            print('Passed cold validation without spawn and first call selected the current trusted default.', flush=True)
    for label, selection, desired in (
        ('digest', 'qa-bad-digest', 'qa-bad-digest'),
        ('invalid', '../invalid', None),
        ('hello', 'qa-incompatible', 'qa-incompatible'),
    ):
        async with gateway(root / f'cold-rejected-{label}', server) as (_, port, workspace):
            async with connected('127.0.0.1', port, {'client_type': 'cli'}) as owner:
                previous = await owner.result('config.reload')
                assert previous['terminal_provider']['desired_revision'] == args.revision, previous
                select_default(providers, selection)
                assert 'error' in await owner.call('pty.spawn', spawn_params(workspace))
                assert (await patch_enabled(owner, False))['reload_impact']['kind'] == 'live'
                disabled = await owner.result('config.reload')
                assert disabled['terminal_provider']['desired_revision'] == desired, disabled
                assert disabled['terminal_provider']['active_revision'] is None, disabled
        select_default(providers, args.revision)
    print('Passed cold desired selection after digest, selector and Hello rejection.', flush=True)
    async with gateway(root / 'replacement', server, allow_self_config=True) as (core, port, workspace):
        async with connected('127.0.0.1', port, {'client_type': 'cli'}) as owner:
            data = root / 'replacement'
            sid = (await owner.result('pty.spawn', spawn_params(workspace)))['session_id']
            old, _, jobs = await running_pids(data, {sid}, core.pid, incumbent)
            for selection, desired, error in (
                ('qa-bad-digest', 'qa-bad-digest', 'digest does not match'),
                ('../invalid', None, 'invalid terminal provider revision'),
            ):
                select_default(providers, selection)
                rejected = await owner.result('config.reload')
                assert not rejected['ok'] and 'live:policies.terminal' not in rejected['reloaded'], rejected
                assert rejected['terminal_provider']['state'] == 'Ready', rejected
                assert rejected['terminal_provider']['desired_revision'] == desired, rejected
                assert rejected['terminal_provider']['active_revision'] == args.revision, rejected
                assert any(failure['subsystem'] == 'policies.terminal' and error in failure['error']
                           for failure in rejected['failed']), rejected
                assert await owner.result('pty.attach', {'session_id': sid})
                table = await asyncio.to_thread(process_table)
                assert provider_processes(table, core.pid, incumbent) == old
                assert not provider_processes(table, core.pid, rejected_artifact), table
            print('Passed rejected default artifact and invalid selector reporting with the original session live.',
                  flush=True)
            select_default(providers, args.revision)
            release_hello = server.parent / 'qa-release-rejected-hello'
            async with asyncio.TaskGroup() as group:
                failed_patch = group.create_task(owner.result('config.patch', {
                    'path': 'policies.terminal.provider_revision', 'patch': 'qa-rollback',
                }))
                rejected_process = await eventually(
                    lambda: provider_processes(process_table(), core.pid, rollback_candidate),
                    'rollback candidate did not enter private preflight', timeout=5,
                )
                release_hello.touch()
            assert failed_patch.result()['reload_impact']['kind'] != 'live', failed_patch.result()
            assert confirm_settled(rejected_process), rejected_process
            failed = await owner.result('config.get')
            assert failed['config']['policies']['terminal']['provider_revision'] == 'qa-rollback', failed
            rollback = (await owner.result('tools.invoke', {
                'tool_name': 'self_config', 'arguments': {'action': 'rollback_config'},
            }))['result']
            assert rollback['success'] and 'policies.terminal' in rollback['data']['live_applied'], rollback
            restored = await owner.result('config.get')
            assert restored['config']['policies']['terminal'].get('provider_revision') is None, restored
            current = await owner.result('config.reload')
            assert current['terminal_provider']['generation'] == rejected['terminal_provider']['generation'], current
            assert current['terminal_provider']['active_revision'] == args.revision, current
            assert current['terminal_provider']['desired_revision'] == args.revision, current
            assert await owner.result('pty.attach', {'session_id': sid})
            table = await asyncio.to_thread(process_table)
            assert provider_processes(table, core.pid, incumbent) == old
            assert confirm_settled(rejected_process)
            print('Passed registered self_config rollback with the original PID, generation and session.', flush=True)
            select_default(providers, 'qa-incompatible')
            rejected = await owner.result('config.reload')
            assert 'live:policies.terminal' not in rejected['reloaded'] and not rejected['ok'], rejected
            assert rejected['terminal_provider']['desired_revision'] == 'qa-incompatible', rejected
            assert rejected['terminal_provider']['active_revision'] == args.revision, rejected
            assert any(failure['subsystem'] == 'policies.terminal' and 'hello' in failure['error']
                       for failure in rejected['failed']), rejected
            assert await owner.result('pty.attach', {'session_id': sid})
            table = await asyncio.to_thread(process_table)
            assert provider_processes(table, core.pid, incumbent) == old
            assert not provider_processes(table, core.pid, incompatible), table

            select_default(providers, args.replacement_revision)
            unrelated = await owner.result('config.patch', {
                'path': 'policies.terminal.scrollback_lines', 'patch': 750,
            })
            assert unrelated['reload_impact']['kind'] == 'live', unrelated
            assert await owner.result('pty.attach', {'session_id': sid})
            table = await asyncio.to_thread(process_table)
            assert provider_processes(table, core.pid, incumbent) == old
            assert not provider_processes(table, core.pid, candidate), table
            accepted = await owner.result('config.reload')
            assert 'live:policies.terminal' in accepted['reloaded'], accepted
            assert accepted['terminal_provider']['active_revision'] == args.replacement_revision, accepted
            assert confirm_settled(old | jobs), (old, jobs)
            assert 'error' in await owner.call('pty.attach', {'session_id': sid})
            new = (await owner.result('pty.spawn', spawn_params(workspace)))['session_id']
            new_provider, _, new_jobs = await running_pids(data, {new}, core.pid, candidate)
            patch = await owner.result('config.patch', {
                'path': 'policies.terminal.provider_revision', 'patch': args.revision,
            })
            assert patch['reload_impact']['kind'] == 'live', patch
            assert confirm_settled(new_provider | new_jobs)
            sid = (await owner.result('pty.spawn', spawn_params(workspace)))['session_id']
            old, _, jobs = await running_pids(data, {sid}, core.pid, incumbent)

            select_default(providers, args.revision)
            patch = await owner.result('config.patch', {
                'path': 'policies.terminal', 'patch': {'provider_revision': None},
            })
            assert patch['reload_impact']['kind'] == 'live', patch
            select_default(providers, 'qa-pending')
            async with connected('127.0.0.1', port, {'client_type': 'cli'}) as reloader:
                async with asyncio.TaskGroup() as group:
                    reload = group.create_task(reloader.result('config.reload'))
                    private = await eventually(
                        lambda: provider_processes(process_table(), core.pid, pending),
                        'pending private candidate did not start', timeout=5,
                    )
                    assert await owner.result('pty.attach', {'session_id': sid})
                    disabled = await patch_enabled(owner, False)
            assert disabled['reload_impact']['kind'] == 'live', disabled
            persisted = await owner.result('config.get')
            assert persisted['config']['policies']['terminal']['enabled'] is False, persisted
            superseded = reload.result()
            assert 'live:policies.terminal' not in superseded['reloaded'], superseded
            assert any('superseded' in failure['error'] for failure in superseded['failed']), superseded
            assert confirm_settled(old | jobs | private), (old, jobs, private)
            print(f'Passed explicit default reload, incompatible Hello, verified replacement, '
                  f'explicit revision pin and disable of {len(old)} incumbent and {len(private)} private processes.',
                  flush=True)


async def native_smoke(root, server, companion, revision):
    # This case uses the extracted macOS bundle without editing its sealed files.
    async with gateway(root, server) as (core, port, workspace):
        async with connected('127.0.0.1', port, {'client_type': 'cli'}) as owner:
            cold = await owner.result('config.reload')
            assert cold['terminal_provider']['state'] == 'Cold', cold
            assert cold['terminal_provider']['desired_revision'] == revision, cold
            assert not provider_processes(process_table(), core.pid, companion)
            result = await owner.call('pty.spawn', spawn_params(workspace))
            if 'error' in result:
                log = (root / 'gateway.log').read_text(encoding='utf-8', errors='replace')
                assert 'macOS identity-bound process signaling ' in log, result
                await eventually(lambda: not provider_processes(process_table(), core.pid, companion),
                                 'unsupported macOS provider remained running')
                print(f'macOS {platform.mac_ver()[0]} failed closed without identity-bound cleanup API.', flush=True)
                return
            assert 'result' in result, result
            session = result['result']['session_id']
            processes, _, jobs = await running_pids(root, {session}, core.pid, companion)
            print(f'Active RSS bytes {resident_memory({core.pid} | processes.keys() | jobs.keys())}', flush=True)
            assert (await patch_enabled(owner, False))['reload_impact']['kind'] == 'live'
            await eventually(lambda: confirm_settled(processes | jobs), 'macOS managed processes survived disable')
            print(f'macOS {platform.mac_ver()[0]} reaped provider PIDs {list(processes)} and job PIDs {list(jobs)}.', flush=True)


async def run(args):
    root = Path(tempfile.mkdtemp(prefix='aleph-terminal-provider-')).resolve()
    print(f'Terminal lifecycle evidence: {root}', flush=True)
    if args.native_smoke:
        await native_smoke(root, args.server, args.companion, args.revision)
        return
    if args.existing_install:
        server, companion = args.server, args.companion
        assert (companion.parent.parent / 'default-revision').read_text(encoding='utf-8').strip() == args.revision
    else:
        server, companion = installed(root, args.server, args.companion, args.revision)
    if args.replacement is not None:
        await replacement(args, root, server, companion)
        return
    async with gateway(root, server) as (core, port, workspace):
        async with connected('127.0.0.1', port, {'client_type': 'cli'}) as owner:
            async with await paired_device(owner, port, 'member') as member:
                denied = await member.call('pty.spawn', {'cwd': str(workspace)})
                assert 'error' in denied and not denied.get('result'), denied
                assert not provider_processes(await asyncio.to_thread(process_table), core.pid, companion)
            async with await paired_device(owner, port, 'admin') as other:
                await exercise(owner, other, root, workspace, core, companion, port)

    await idle_unloading(root / 'idle', server, companion)

    graceful = root / 'graceful'
    async with gateway(graceful, server) as (core, port, workspace):
        async with connected('127.0.0.1', port, {'client_type': 'cli'}) as owner:
            sid = (await owner.result('pty.spawn', spawn_params(workspace)))['session_id']
            provider, _, jobs = await running_pids(graceful, {sid}, core.pid, companion)
            assert (await owner.result('daemon.shutdown'))['status'] == 'shutting_down'
            assert await asyncio.wait_for(core.wait(), 30) == 0
            await eventually(lambda: confirm_settled(provider | jobs),
                             'graceful shutdown left recorded processes live')
            settled = row(graceful, sid)
            assert settled['outcome'] == 'killed' and settled.get('exit_code') is None, settled
            print('Passed daemon.shutdown with verified managed cleanup and journal settlement.', flush=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--companion', type=Path)
    parser.add_argument('--revision')
    parser.add_argument('--existing-install', action='store_true',
                        help='use a disposable installed tree directly; replacement tests modify its selector')
    parser.add_argument('--native-smoke', action='store_true', help='read-only installed macOS Gateway smoke')
    parser.add_argument('--replacement', type=Path)
    parser.add_argument('--replacement-revision')
    parser.add_argument('--incompatible', type=Path)
    args = parser.parse_args()
    if args.native_smoke and (platform.system() != 'Darwin' or args.replacement or args.existing_install):
        parser.error('--native-smoke requires macOS and runs independently of replacement cases')
    if any((args.replacement, args.replacement_revision, args.incompatible)):
        if not all((args.replacement, args.replacement_revision, args.incompatible)):
            parser.error('replacement QA requires --replacement, --replacement-revision and --incompatible')
        args.replacement = args.replacement.resolve(strict=True)
        args.incompatible = args.incompatible.resolve(strict=True)
    args.server = args.server.resolve(strict=True)
    if args.companion is None:
        installation = args.server.parent
        if platform.system() == 'Darwin' and installation.parts[-2:] == ('Contents', 'MacOS'):
            resources = installation.parent / 'Resources'
            if (resources / 'aleph-providers').is_dir():
                installation = resources
        provider_root = installation / 'aleph-providers' / 'terminal'
        args.revision = args.revision or (provider_root / 'default-revision').read_text(encoding='utf-8').strip()
        args.companion = provider_root / args.revision / f'aleph-terminal-provider{args.server.suffix}'
    elif args.revision is None:
        parser.error('--revision is required with --companion')
    args.companion = args.companion.resolve(strict=True)
    asyncio.run(run(args))
