#!/usr/bin/env python3
"""Run Windows Desktop IPC checks against supplied native Gateway and NSH builds."""

import argparse
import ctypes
from ctypes import wintypes
from contextlib import contextmanager
import json
import msvcrt
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time
import uuid

from nsh_desktop_ipc_smoke import check_pipe_child, check_pipe_pid, check_windows_image, sha256
from memory_lifecycle.windows_console import (
    deliver_control_event,
    prepare_console_parent,
    spawn_creation_flags,
)


UNAVAILABLE = 'Desktop IPC is unavailable on this platform'
FILE_NOT_FOUND = 2
PIPE_BUSY = 231
PIPE_CAPACITY = 8
INVALID_HANDLE = ctypes.c_void_p(-1).value


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def run(argv, root, env):
    return subprocess.run(
        argv, cwd=root, env=env, stdin=subprocess.DEVNULL, capture_output=True,
        text=True, encoding='utf-8', errors='replace', timeout=20,
    )


def require_missing_pipe(pipe):
    kernel = ctypes.WinDLL('kernel32', use_last_error=True)
    kernel.WaitNamedPipeW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD]
    kernel.WaitNamedPipeW.restype = wintypes.BOOL
    ready = kernel.WaitNamedPipeW(pipe, 1)
    require(not ready and ctypes.get_last_error() == FILE_NOT_FOUND,
            'expected an absent pipe, not an occupied or access-denied pipe')


def tcp_listener_count(pid):
    """Read Windows owner PID listener tables for both address families."""
    dword = wintypes.DWORD
    get_table = ctypes.WinDLL('iphlpapi').GetExtendedTcpTable
    get_table.argtypes = [ctypes.c_void_p, ctypes.POINTER(dword), wintypes.BOOL,
                          wintypes.ULONG, ctypes.c_int, wintypes.ULONG]
    get_table.restype = dword
    owner_pid_listener = 3  # TCP_TABLE_OWNER_PID_LISTENER
    total = 0
    # MIB_TCPROW_OWNER_PID and MIB_TCP6ROW_OWNER_PID end in dwOwningPid.
    for family, width in ((socket.AF_INET, 6), (socket.AF_INET6, 14)):
        size = dword(4096)
        for _ in range(4):
            table = (dword * ((size.value + 3) // 4))()
            status = get_table(table, ctypes.byref(size), False, family, owner_pid_listener, 0)
            if status == 122:  # ERROR_INSUFFICIENT_BUFFER
                continue
            if status:
                raise ctypes.WinError(status)
            if 1 + width * table[0] > len(table):
                raise RuntimeError('truncated_tcp_listener_table')
            total += sum(table[row * width] == pid for row in range(1, table[0] + 1))
            break
        else:
            raise RuntimeError('unstable_tcp_listener_table')
    return total


def refuse_baseline(server, host, root, pipe, env):
    require_missing_pipe(pipe)
    commands = {
        'gateway': [server, '--bind', '127.0.0.1', '--port', '0',
                    '--desktop-ipc', pipe, 'start'],
        'host': [host, '--desktop-ipc-status', pipe],
    }
    for name, argv in commands.items():
        result = run(argv, root, env)
        print(json.dumps({'command': name, 'exit': result.returncode,
                          'stdout': result.stdout, 'stderr': result.stderr}), flush=True)
        require(result.returncode != 0 and not result.stdout and UNAVAILABLE in result.stderr,
                f'{name} did not take the baseline platform refusal path')
        require_missing_pipe(pipe)
        require(not list(root.iterdir()), f'{name} touched the fresh fixture directory')
    print('PASS baseline refuses on both sides; no pipe or profile/lock created', flush=True)


def nondefault_loopback_port():
    while True:
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            port = sock.getsockname()[1]
        if port != 18790:
            return port


def write_config(profile, port):
    profile.mkdir()
    (profile / 'config.toml').write_text(f'''[gateway]
host = "127.0.0.1"
port = {port}
[agents]
[[agents.list]]
id = "main"
default = true
name = "Main Agent"
[memory]
enabled = false
[memory.dreaming]
enabled = false
[memory.profile]
enabled = false
[memory.embedding]
providers = []
active_provider_id = ""
[cron]
enabled = false
[heartbeat]
enabled = false
[mcp]
enabled = false
[acp]
enabled = false
[evolution]
enabled = false
[skills]
enabled = false
''', encoding='utf-8')


def require_remote_rejected(pipe, root, env):
    # Use the same account via the real SMB redirector. The owner-only control
    # must accept before a denial on the candidate pipe counts as a pass.
    script = r'''
$ErrorActionPreference = 'Stop'
function Open-Remote([string]$Name) {
    $client = [IO.Pipes.NamedPipeClientStream]::new('127.0.0.1', $Name,
        [IO.Pipes.PipeDirection]::InOut, [IO.Pipes.PipeOptions]::None,
        [Security.Principal.TokenImpersonationLevel]::Identification)
    try { $client.Connect(1500); return 0 }
    catch { return ($_.Exception.GetBaseException().HResult -band 65535) }
    finally { $client.Dispose() }
}
$sid = [Security.Principal.WindowsIdentity]::GetCurrent().User
$acl = [IO.Pipes.PipeSecurity]::new()
$acl.SetOwner($sid)
$acl.SetAccessRuleProtection($true, $false)
$acl.AddAccessRule([IO.Pipes.PipeAccessRule]::new($sid,
    [IO.Pipes.PipeAccessRights]::FullControl, [Security.AccessControl.AccessControlType]::Allow))
$name = 'aleph-s1b-control-' + [guid]::NewGuid()
$control = [IO.Pipes.NamedPipeServerStream]::new($name, [IO.Pipes.PipeDirection]::InOut, 1,
    [IO.Pipes.PipeTransmissionMode]::Byte, [IO.Pipes.PipeOptions]::Asynchronous, 0, 0, $acl)
try { $controlCode = Open-Remote $name } finally { $control.Dispose() }
$targetCode = Open-Remote $env:ALEPH_S1B_PIPE_NAME
Write-Output "control=$controlCode candidate=$targetCode"
if ($controlCode -ne 0 -or $targetCode -ne 5) { exit 1 }
'''
    result = run(['powershell', '-NoProfile', '-NonInteractive', '-Command', script],
                 root, {**env, 'ALEPH_S1B_PIPE_NAME': pipe.rsplit('\\', 1)[1]})
    require(result.returncode == 0 and result.stdout.strip() == 'control=0 candidate=5',
            f'SMB remote rejection not established: exit={result.returncode}, '
            f'{result.stdout.strip()} {result.stderr.strip()}')
    print('PASS same-account SMB control opened; candidate denied access (Win32 5)', flush=True)


def pipe_opener(kernel):
    create = kernel.CreateFileW
    create.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, ctypes.c_void_p,
                       wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE]
    create.restype = wintypes.HANDLE

    def open_pipe(pipe):
        # GENERIC_READ | GENERIC_WRITE, OPEN_EXISTING, identification-level SQOS.
        handle = create(pipe, 0xC0000000, 0, None, 3, 0x110000, None)
        if handle == INVALID_HANDLE:
            raise ctypes.WinError(ctypes.get_last_error())
        return handle

    return open_pipe


def require_capacity(pipe):
    kernel = ctypes.WinDLL('kernel32', use_last_error=True)
    open_pipe = pipe_opener(kernel)
    close = kernel.CloseHandle
    close.argtypes = [wintypes.HANDLE]
    close.restype = wintypes.BOOL
    handles = []
    deadline = time.monotonic() + 3
    try:
        while len(handles) < PIPE_CAPACITY and time.monotonic() < deadline:
            try:
                handles.append(open_pipe(pipe))
            except OSError as error:
                if error.winerror not in (FILE_NOT_FOUND, PIPE_BUSY):
                    raise
                time.sleep(0.01)
        require(len(handles) == PIPE_CAPACITY, f'only {len(handles)} pipe slots became available')
        try:
            handles.append(open_pipe(pipe))
        except OSError as error:
            require(error.winerror == PIPE_BUSY, f'ninth pipe open returned {error.winerror}')
        else:
            raise RuntimeError('ninth pipe handle unexpectedly opened')
    finally:
        for handle in handles:
            close(handle)
    print('PASS eight native handles occupied the pipe; the ninth returned ERROR_PIPE_BUSY', flush=True)


def observe_status_child(argv, root, env, expected):
    """Observe only a fresh status child on a dedicated local pipe, without forwarding data."""
    kernel = ctypes.WinDLL('kernel32', use_last_error=True)
    create = kernel.CreateNamedPipeW
    create.argtypes = [wintypes.LPCWSTR, *([wintypes.DWORD] * 6), ctypes.c_void_p]
    create.restype = wintypes.HANDLE
    connect = kernel.ConnectNamedPipe
    connect.argtypes = [wintypes.HANDLE, ctypes.c_void_p]
    connect.restype = wintypes.BOOL
    close = kernel.CloseHandle
    close.argtypes = [wintypes.HANDLE]
    close.restype = wintypes.BOOL
    pipe = rf'\\.\pipe\aleph-s1b-{uuid.uuid4()}'
    # First instance, duplex, reject remote clients, nonblocking, one connection.
    handle = create(pipe, 0x80003, 0x9, 1, 4096, 4096, 0, None)
    if handle == INVALID_HANDLE:
        raise ctypes.WinError(ctypes.get_last_error())
    caller = None
    try:
        if not connect(handle, None) and ctypes.get_last_error() != 536:
            raise ctypes.WinError(ctypes.get_last_error())
        caller = subprocess.Popen([*argv, pipe], cwd=root, env=env,
                                  stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        deadline = time.monotonic() + 10
        while not connect(handle, None):
            error = ctypes.get_last_error()
            if error == 535:  # ERROR_PIPE_CONNECTED
                break
            if error != 536:  # ERROR_PIPE_LISTENING
                raise ctypes.WinError(error)
            require(caller.poll() is None and time.monotonic() < deadline, 'status client did not connect')
            time.sleep(0.01)
        check_pipe_child(kernel, handle, caller, expected, server=False)
        require(close(handle), 'could not close status fixture pipe')
        handle = INVALID_HANDLE
        output, _ = caller.communicate(timeout=10)
        require(caller.returncode != 0 and not output, 'unexpected success without hello')
    finally:
        if handle != INVALID_HANDLE:
            close(handle)
        if caller is not None:
            if caller.poll() is None:
                caller.kill()
            caller.wait(timeout=10)
            caller.stdout.close()


@contextmanager
def pipe_connection(pipe, timeout=5, *, child=None, expected=None, connect_timeout=None):
    if expected is not None and child is None:
        raise ValueError('expected a pipe server process for identity checks')
    if not pipe.startswith('\\\\.\\pipe\\'):
        raise ValueError('expected a local Desktop IPC pipe')
    kernel = ctypes.WinDLL('kernel32', use_last_error=True)
    peek = kernel.PeekNamedPipe
    peek.argtypes = [wintypes.HANDLE, ctypes.c_void_p, wintypes.DWORD, ctypes.c_void_p,
                     ctypes.POINTER(wintypes.DWORD), ctypes.c_void_p]
    peek.restype = wintypes.BOOL
    # Hash the retained process before opening a pipe with a five-second hello budget.
    if expected is not None:
        require(child.poll() is None, 'IPC child has exited')
        check_windows_image(kernel, child, expected)
    open_pipe = pipe_opener(kernel)
    deadline = time.monotonic() + (timeout if connect_timeout is None else connect_timeout)
    while True:
        try:
            handle = open_pipe(pipe)
            break
        except OSError as error:
            if child is not None and child.poll() is not None:
                raise RuntimeError('desktop_startup_failed') from error
            if error.winerror not in (FILE_NOT_FOUND, PIPE_BUSY) or time.monotonic() >= deadline:
                raise
            time.sleep(.01)
    with os.fdopen(msvcrt.open_osfhandle(handle, os.O_BINARY), 'r+b', buffering=0) as stream:
        if expected is not None:
            check_pipe_pid(kernel, handle, child, server=True)

        def read_exact(size):
            deadline = time.monotonic() + timeout
            data = bytearray()
            available = wintypes.DWORD(0)
            while time.monotonic() < deadline:
                if not peek(handle, None, 0, None, ctypes.byref(available), None):
                    raise ctypes.WinError(ctypes.get_last_error())
                if not available.value:
                    time.sleep(.001)
                    continue
                # Drain partial frames so a writer can progress past the pipe buffer.
                chunk = stream.read(min(size - len(data), available.value))
                require(chunk, 'short pipe read')
                data.extend(chunk)
                if len(data) == size:
                    return bytes(data)
            raise TimeoutError('pipe peer response did not arrive')

        def require_eof():
            # The CRT can map PIPE_NOT_CONNECTED to EINVAL.
            available = wintypes.DWORD(0)
            connected = peek(handle, None, 0, None, ctypes.byref(available), None)
            require(not connected and ctypes.get_last_error() in (109, 233),
                    'established peer did not observe a broken or disconnected pipe')

        stream.write(b'\0')
        require(read_exact(1) == b'\0', 'same-account pipe prelude failed')
        yield stream, read_exact, require_eof


@contextmanager
def established_peer(pipe, child, expected):
    with pipe_connection(pipe, child=child, expected=expected) as (stream, read_exact, require_eof):
        hello = json.dumps({'jsonrpc': '2.0', 'id': 1, 'method': 'system.hello', 'params': {
            'protocol': {'major': 1, 'minor': 0},
            'client': {'name': 'windows-fixture', 'version': '1', 'platform': 'windows',
                       'ui_runtime': 'test'},
            'features': [],
        }}).encode('utf-8')
        stream.write(len(hello).to_bytes(4, 'big') + hello)
        size = int.from_bytes(read_exact(4), 'big')
        require(0 < size <= 65536, 'invalid hello response size')
        response = json.loads(read_exact(size))
        require(response.get('id') == 1 and isinstance(response.get('result'), dict),
                'established peer did not complete hello')
        yield require_eof


def smoke(server, host, root, pipe, env, log, *, local_only, digests=None):
    argv = [host, '--desktop-ipc-status', pipe]
    for command, environment, diagnostic in [
        (argv + ['--connect', 'http://127.0.0.1:1'], env, 'expected only'),
        (argv, {**env, 'ALEPH_PANEL_QA_STATUS': '1'}, 'QA configuration'),
    ]:
        result = run(command, root, environment)
        require(result.returncode != 0 and not result.stdout and diagnostic in result.stderr,
                f'NSH failed to refuse: exit={result.returncode}, stderr={result.stderr.strip()}')
    print('PASS mixed arguments and QA mode refused', flush=True)
    remote = rf'\\127.0.0.1\pipe\aleph-s1b-{uuid.uuid4()}'
    for command in [
        [server, '--bind', '127.0.0.1', '--port', '0', '--desktop-ipc', remote, 'start'],
        [host, '--desktop-ipc-status', remote],
    ]:
        result = run(command, root, env)
        require(result.returncode != 0 and not result.stdout and 'explicit local' in result.stderr,
                f'remote endpoint did not fail validation: exit={result.returncode}')
        require(not Path(env['ALEPH_HOME']).exists(), 'endpoint refusal touched the profile')
    print('PASS both real opt-in commands refused a remote namespace before profile creation',
          flush=True)
    if digests:
        observe_status_child([host, '--desktop-ipc-status'], root, env, digests['host_sha256'])
    port = nondefault_loopback_port()
    write_config(Path(env['ALEPH_HOME']), port)
    require(prepare_console_parent(), 'cannot enable the isolated console Ctrl-C path')
    for attempt in range(2):
        gateway_round(server, argv, root, pipe, env, log, port, attempt, local_only=local_only,
                      expected=digests['server_sha256'] if digests else None)
    print('PASS fresh Gateway rebound the same retired pipe', flush=True)


def gateway_round(server, argv, root, pipe, env, log, port, attempt, *, local_only, expected):
    child = subprocess.Popen(
        [server, '--bind', '127.0.0.1', '--port', str(port), '--bundled-content-only',
         '--desktop-ipc', pipe, 'start'],
        cwd=root, env=env, stdout=log, stderr=subprocess.STDOUT,
        creationflags=spawn_creation_flags(),
    )
    try:
        deadline = time.monotonic() + 90
        while time.monotonic() < deadline and child.poll() is None:
            with socket.socket() as sock:
                sock.settimeout(0.2)
                if sock.connect_ex(('127.0.0.1', port)) == 0:
                    break
            time.sleep(0.1)
        else:
            raise RuntimeError(f'Gateway did not start: exit={child.poll()}; inspect --gateway-log')
        if attempt == 0:
            require_capacity(pipe)
        result = run(argv, root, env)
        require(result.returncode == 0 and not result.stderr,
                f'NSH status failed: exit={result.returncode}, stderr={result.stderr.strip()}')
        health = json.loads(result.stdout)
        require(health.keys() == {'status', 'timestamp'} and health['status'] == 'healthy'
                and isinstance(health['timestamp'], str) and health['timestamp'],
                'invalid canonical IPC health response')
        require(child.poll() is None, 'NSH must not stop the Gateway')
        print(json.dumps({'gate': 'real NSH/Gateway health', 'exit': 0, 'health': health}), flush=True)
        if attempt == 0:
            if not local_only:
                require_remote_rejected(pipe, root, env)
            missing = rf'\\.\pipe\aleph-s1b-{uuid.uuid4()}'
            require_missing_pipe(missing)
            result = run([argv[0], '--desktop-ipc-status', missing], root, env)
            require(result.returncode != 0 and not result.stdout
                    and 'local system.hello' in result.stderr,
                    'NSH did not refuse an absent local endpoint')
            require(child.poll() is None, 'Gateway stopped during the negative probes')
            print('PASS NSH refused an absent pipe while Gateway remained available', flush=True)
        with established_peer(pipe, child, expected) as require_peer_eof:
            delivery = deliver_control_event(child.pid)
            require(delivery.get('generated'), 'owned console Ctrl-C was not delivered')
            require(child.wait(timeout=45) == 0, 'Gateway did not exit normally')
            require_peer_eof()
        require_missing_pipe(pipe)
        result = run(argv, root, env)
        require(result.returncode != 0 and not result.stdout, 'NSH still succeeds after shutdown')
        print('PASS owned Gateway exited on Ctrl-C; established peer EOF, pipe removed, NSH refused',
              flush=True)
    finally:
        if child.poll() is None:
            child.terminate()
            child.wait(timeout=15)
            print('CLEANUP forced termination; not graceful evidence', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('mode', choices=['baseline', 'smoke'])
    parser.add_argument('server', type=Path)
    parser.add_argument('host', type=Path)
    parser.add_argument('--gateway-log', type=Path, help='exclusive new file for the smoke process log')
    parser.add_argument('--local-only', action='store_true', help='run smoke without the SMB control pair')
    parser.add_argument('--check-peers', action='store_true', help='compare child PIDs and file digests')
    args = parser.parse_args()
    if sys.platform != 'win32':
        parser.error('this fixture requires native Windows')
    if args.mode == 'smoke' and args.gateway_log is None:
        parser.error('smoke requires --gateway-log')
    if (args.local_only or args.check_peers) and args.mode != 'smoke':
        parser.error('--local-only and --check-peers require smoke')
    server = args.server.resolve(strict=True)
    host = args.host.resolve(strict=True)
    digests = {'server_sha256': sha256(server), 'host_sha256': sha256(host)}
    print(json.dumps({**digests, 'check_peers': args.check_peers, 'platform': sys.platform, 'mode': args.mode,
                      'local_only': args.local_only}), flush=True)
    with tempfile.TemporaryDirectory(prefix='aleph-s1b-') as directory:
        root = Path(directory)
        pipe = rf'\\.\pipe\aleph-s1b-{uuid.uuid4()}'
        env = {key: value for key, value in os.environ.items() if not key.startswith('ALEPH_')}
        env.update(ALEPH_HOME=str(root / 'profile'), RUST_LOG='info', NO_PROXY='127.0.0.1,localhost')
        if args.mode == 'smoke':
            home = root / 'home'
            roaming, local = home / 'AppData' / 'Roaming', home / 'AppData' / 'Local'
            roaming.mkdir(parents=True)
            local.mkdir()
            env.update(HOME=str(home), USERPROFILE=str(home), APPDATA=str(roaming),
                       LOCALAPPDATA=str(local))
        if args.mode == 'baseline':
            refuse_baseline(server, host, root, pipe, env)
        else:
            with args.gateway_log.open('xb') as log:
                smoke(server, host, root, pipe, env, log, local_only=args.local_only,
                      digests=digests if args.check_peers else None)
                if args.check_peers:
                    print('PASS both pipe peers match launched child PIDs and pre-launch file digests')


if __name__ == '__main__':
    main()
