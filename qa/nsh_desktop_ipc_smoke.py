#!/usr/bin/env python3
"""Exercise supplied Gateway/NSH builds without touching an installed service."""

import argparse
from contextlib import ExitStack, contextmanager, nullcontext
import hashlib
import json
import os
from pathlib import Path
import signal
import socket
import stat
import subprocess
import sys
import tempfile
import time
import uuid


def desktop_network_listeners(pid):
    """Count listening TCP sockets owned by the desktop Core at this instant."""
    if sys.platform == 'win32':
        from nsh_desktop_ipc_windows import tcp_listener_count
        return tcp_listener_count(pid)
    from standalone_desktop_ipc import tcp_listeners
    return len(tcp_listeners(pid))


@contextmanager
def shell_policy_desktop(server, root, config, env, *, expected, errors_dir=None, journal=None):
    from nsh_s2_shell.desktop_ipc import desktop_rpc
    endpoint = rf'\\.\pipe\aleph-shell-{uuid.uuid4()}' if os.name == 'nt' else root / 'gw.sock'
    argv = [str(server), '--config', str(config), '--bundled-content-only', '--desktop-ipc',
            str(endpoint), '--desktop-ipc-only', '--desktop-shutdown-stdin', 'start']
    with tempfile.TemporaryFile(dir=errors_dir) as errors, ExitStack() as stack:
        child = None
        try:
            try:
                with journal.phase('host') if journal else nullcontext() as status:
                    child = stack.enter_context(subprocess.Popen(
                        argv, cwd=root, env=env, stdin=subprocess.PIPE,
                        stdout=subprocess.DEVNULL, stderr=errors))
                    deadline = time.monotonic() + 75
                    while child.poll() is None and time.monotonic() < deadline:
                        if os.name == 'nt' or endpoint.exists():
                            break
                        time.sleep(.05)
                    if child.poll() is not None:
                        if status is not None:
                            status['code'] = 'process_exit'
                        raise RuntimeError('desktop_startup_failed')
                with desktop_rpc(endpoint, name='shell-policy-qa', child=child, expected=expected,
                                 journal=journal) as call:
                    yield call, child
            except (OSError, RuntimeError) as error:
                if child is not None and child.poll() is not None:
                    errors.seek(0)
                    if b'Desktop IPC is unavailable on this platform' in errors.read(4096):
                        raise RuntimeError('desktop_ipc_unavailable') from error
                raise
            child.stdin.write(b'\n')
            child.stdin.flush()
            require(child.wait(timeout=15) == 0, 'desktop_shutdown_failed')
        finally:
            if child is not None and child.poll() is None:
                child.kill()
                child.wait(timeout=10)


def sha256(path):
    with path.open('rb') as handle:
        return hashlib.file_digest(handle, 'sha256').hexdigest()


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def fixture_port():
    while True:
        with socket.socket() as listener:
            listener.bind(('127.0.0.1', 0))
            port = listener.getsockname()[1]
        if port != 18790:
            return port


def check_pipe_child(kernel, handle, child, expected, *, server):
    check_pipe_pid(kernel, handle, child, server=server)
    check_windows_image(kernel, child, expected)


def check_pipe_pid(kernel, handle, child, *, server):
    import ctypes
    from ctypes import wintypes
    require(child.poll() is None, 'IPC child has exited')
    identify = kernel.GetNamedPipeServerProcessId if server else kernel.GetNamedPipeClientProcessId
    identify.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.ULONG)]
    identify.restype = wintypes.BOOL
    pid = wintypes.ULONG()
    require(identify(handle, ctypes.byref(pid)), 'missing pipe peer PID')
    require(pid.value == child.pid, 'unexpected peer PID')
    require(child.poll() is None, 'peer exited during measurement')


def check_windows_image(kernel, child, expected):
    import ctypes
    from ctypes import wintypes
    query = kernel.QueryFullProcessImageNameW
    query.argtypes = [wintypes.HANDLE, wintypes.DWORD, wintypes.LPWSTR, ctypes.POINTER(wintypes.DWORD)]
    query.restype = wintypes.BOOL
    path = ctypes.create_unicode_buffer(32768)
    size = wintypes.DWORD(len(path))
    # CPython's Popen holds the original process handle until the child is reaped.
    require(query(child._handle, 0, path, ctypes.byref(size)), 'missing peer executable path')
    check_image(child, Path(path.value), expected)


def check_image(child, image, expected):
    require(sha256(image) == expected, 'unexpected peer executable digest')
    require(child.poll() is None, 'peer exited during measurement')


def check_child(stream, child, expected):
    """Observe our own unreaped child. This is never an enrollment credential."""
    require(child.poll() is None, 'IPC child has exited')
    if sys.platform == 'darwin':
        import ctypes
        pid = stream.getsockopt(0, 2)  # SOL_LOCAL, LOCAL_PEERPID
        require(pid == child.pid, 'unexpected peer PID')
        path = ctypes.create_string_buffer(4096)
        proc_pidpath = ctypes.CDLL('/usr/lib/libproc.dylib').proc_pidpath
        require(proc_pidpath(pid, path, len(path)) > 0, 'missing peer executable path')
        image = Path(os.fsdecode(path.value))
    else:
        import struct
        creds = stream.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, struct.calcsize('iII'))
        pid, uid, _ = struct.unpack('iII', creds)
        require(pid == child.pid and uid == os.geteuid(), 'unexpected peer process or UID')
        image = Path(f'/proc/{pid}/exe')
    check_image(child, image, expected)


def probe_peers(endpoint, child, digests, host, root, env):
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(10)
        client.connect(str(endpoint))
        check_child(client, child, digests['server_sha256'])
    # Hold the status client at hello on a separate listener. Never forward its frames.
    probe = root / 'peer.sock'
    with socket.socket(socket.AF_UNIX) as listener:
        listener.settimeout(10)
        listener.bind(str(probe))
        listener.listen(1)
        with subprocess.Popen([str(host), '--desktop-ipc-status', str(probe)], cwd=root,
                              env=env, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as caller:
            try:
                with listener.accept()[0] as connection:
                    check_child(connection, caller, digests['host_sha256'])
                output, _ = caller.communicate(timeout=10)
                require(caller.returncode > 0 and not output, 'unexpected success without hello')
            finally:
                if caller.poll() is None:
                    caller.kill()
    print('PASS both socket peers match launched child PIDs and pre-launch file digests', flush=True)


def require_rdp(session, uid, display):
    expected = dict(Service='xrdp-sesman', Type='x11', Class='user', User=str(uid),
                    Active='yes', LockedHint='no', Remote='yes')
    require(all(session.get(k) == v for k, v in expected.items()),
            'run inside an active, unlocked XRDP desktop as the session user')
    target = session.get('Display', '').removesuffix('.0')
    require(target.startswith(':') and target[1:].isdecimal() and
            target == display.removesuffix('.0'), 'XRDP display mismatch')


def current_rdp():
    info = subprocess.check_output(['loginctl', 'show-session', 'self', '--no-pager'],
                                   text=True, timeout=5)
    session = dict(line.split('=', 1) for line in info.splitlines() if '=' in line)
    require_rdp(session, os.getuid(), os.environ.get('DISPLAY', ''))
    return session['Id']


def rdp_panel(host, root, env, endpoint, log, session_id):
    from nsh_s3_chat.run_linux import observe, one_window
    require(current_rdp() == session_id, 'XRDP session changed before launch')
    desktop = {key: os.environ[key] for key in ('DISPLAY', 'XDG_RUNTIME_DIR',
               'DBUS_SESSION_BUS_ADDRESS', 'XAUTHORITY', 'LANG') if key in os.environ}
    desktop.setdefault('XAUTHORITY', str(Path.home() / '.Xauthority'))
    desktop.update(ALEPH_SHELL_PANEL='tsx', ALEPH_SHELL_PANEL_IPC=str(endpoint),
                   ALEPH_SHELL_HOTKEY='disabled')
    with subprocess.Popen([str(host)], env=env | desktop, cwd=root, stdout=log,
                          stderr=subprocess.STDOUT) as panel:
        try:
            observe(panel.pid, lambda node: node.name == 'Connection: Connected', 'connected')
            window = one_window(panel.pid)
            require(panel.poll() is None and current_rdp() == session_id,
                    'XRDP session or Panel ended during startup')
            foreground = subprocess.check_output(['xdotool', 'getactivewindow'], text=True, timeout=5)
            require(int(foreground) == int(window, 16), 'test Panel is not in front')
            print(f'PASS XRDP Panel session={session_id} PID={panel.pid} window={window}', flush=True)
        finally:
            if panel.poll() is None:
                panel.terminate()
                try:
                    panel.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    panel.kill()
                    panel.wait(timeout=5)
            print(f'XRDP Panel exit={panel.returncode}', flush=True)
            require(panel.returncode in (0, -signal.SIGTERM), 'unexpected Panel exit')


def smoke(server, host, log, *, ipc_only, digests=None, rdp_session=None):
    with tempfile.TemporaryDirectory(prefix='aleph-ipc-', dir='/tmp') as directory:
        root = Path(directory)
        home, aleph = root / 'home', root / 'aleph'
        home.mkdir(mode=0o700)
        aleph.mkdir(mode=0o700)
        port = fixture_port()
        (aleph / 'config.toml').write_text(f'''[gateway]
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
        env = {
            'PATH': os.environ['PATH'],
            'HOME': str(home),
            'ALEPH_HOME': str(aleph),
            'RUST_LOG': 'info',
            'NO_PROXY': '127.0.0.1,localhost',
        }
        endpoint = root / 'gw.sock'
        status_argv = [str(host), '--desktop-ipc-status', str(endpoint)]

        def run_host(argv=status_argv, *, environment=env):
            return subprocess.run(
                argv, cwd=root, env=environment, capture_output=True, text=True, timeout=20,
            )

        help_result = run_host([str(host), '--help'])
        require(help_result.returncode == 0 and '--desktop-ipc-status <socket>' in help_result.stdout,
                'NSH help did not advertise the status command')
        for result, diagnostic in [
            (run_host(), 'local system.hello'),
            (run_host(status_argv + ['--connect', 'http://127.0.0.1:1']), 'expected only'),
            (run_host(environment={**env, 'ALEPH_NSH_QA_URL': 'http://127.0.0.1:1'}), 'QA configuration'),
        ]:
            require(result.returncode != 0 and not result.stdout and diagnostic in result.stderr,
                    'NSH failed to refuse a missing or mixed endpoint as expected')
        print('PASS missing, mixed-mode and QA options refuse before launch', flush=True)

        server_argv = [
            str(server), '--bind', '127.0.0.1', '--port', str(port),
            '--bundled-content-only', '--desktop-ipc', str(endpoint),
        ]
        if ipc_only:
            server_argv.append('--desktop-ipc-only')
        server_argv.append('start')
        child = subprocess.Popen(
            server_argv, cwd=root, env=env, stdout=log, stderr=subprocess.STDOUT,
            start_new_session=True,
        )
        try:
            deadline = time.monotonic() + 90
            while not endpoint.exists() and time.monotonic() < deadline and child.poll() is None:
                time.sleep(0.1)
            require(child.poll() is None and endpoint.exists(), 'isolated Gateway did not mount IPC')
            require(stat.S_ISSOCK(endpoint.lstat().st_mode), 'endpoint is not a Unix socket')
            require(stat.S_IMODE(root.lstat().st_mode) == 0o700, 'endpoint parent is not private')
            if digests is not None:
                probe_peers(endpoint, child, digests, host, root, env)
            result = run_host()
            require(result.returncode == 0 and not result.stderr, 'NSH health command failed')
            reply = json.loads(result.stdout)
            require(reply['status'] == 'healthy' and reply['timestamp'], 'invalid health response')
            print('PASS built NSH host received real Gateway health via private UDS', flush=True)
            require(child.poll() is None, 'status must not stop the Gateway')
            if ipc_only:
                require(desktop_network_listeners(child.pid) == 0, 'desktop Core unexpectedly listening on TCP')
                require(child.poll() is None, 'desktop Core exited during listener inspection')
            if rdp_session is not None:
                rdp_panel(host, root, env, endpoint, log, rdp_session)
            child.send_signal(signal.SIGTERM)
            require(child.wait(timeout=15) == 0, 'Gateway did not shut down cleanly')
            require(stat.S_ISSOCK(endpoint.lstat().st_mode), 'caller-owned entry was not retained')
            result = run_host()
            require(result.returncode != 0 and not result.stdout and 'local system.hello' in result.stderr,
                    'NSH did not fail closed after shutdown')
            print('PASS listener retired; path retained and NSH refuses after shutdown', flush=True)
        finally:
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait(timeout=5)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('host', type=Path)
    parser.add_argument('log', type=Path, help='new file for the isolated server log')
    parser.add_argument('--ipc-only', action='store_true', help='start without Gateway TCP')
    parser.add_argument('--check-peers', action='store_true',
                        help='check native socket peer PIDs and executable digests on private connections')
    parser.add_argument('--rdp', action='store_true', help='also check the foreground Panel inside XRDP')
    args = parser.parse_args()
    if args.rdp and (sys.platform != 'linux' or not args.ipc_only):
        parser.error('--rdp requires Linux and --ipc-only')
    session = current_rdp() if args.rdp else None
    if sys.platform != 'darwin' and not sys.platform.startswith('linux'):
        parser.error('Desktop IPC smoke requires native macOS or Linux')
    server = args.server.resolve(strict=True)
    host = args.host.resolve(strict=True)
    digests = {'server_sha256': sha256(server), 'host_sha256': sha256(host)}
    print(json.dumps({**digests, 'platform': sys.platform}), flush=True)
    with args.log.open('x', encoding='utf-8') as log:
        smoke(server, host, log, ipc_only=args.ipc_only, rdp_session=session,
              digests=digests if args.check_peers else None)


if __name__ == '__main__':
    main()
