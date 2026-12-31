"""Direct client for native Gateway smoke tests."""

from collections import Counter
from contextlib import ExitStack, contextmanager, nullcontext
import json
from pathlib import Path
import select
import socket
import socketserver
import sys
from threading import Lock, Thread
import time


class RateLimited(RuntimeError):
    def __init__(self, method, error):
        super().__init__(f'{method} failed: {error}')
        self.retry_seconds = max(0.1, (error.get('data') or {}).get('retry_after_ms', 5000) / 1000)


@contextmanager
def desktop_stream(endpoint, *, child=None, expected=None):
    if sys.platform == 'win32':
        from nsh_desktop_ipc_windows import pipe_connection
        with pipe_connection(str(endpoint), timeout=8, child=child, expected=expected,
                             connect_timeout=20 if child is not None else None) as (stream, read, _):
            yield stream, read
        return
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.settimeout(8)
        connection.connect(str(endpoint))
        with connection.makefile('rwb') as stream:
            yield stream, stream.read


def read_packet(read, method, limit=1_048_576):
    started = time.monotonic_ns()

    def exact(size, phase):
        part = read(size)
        if len(part) != size:
            raise ConnectionError(f'Desktop IPC {method} {phase} expected={size} received={len(part)} '
                               f'elapsed_ns={time.monotonic_ns() - started}')
        return part

    size = int.from_bytes(exact(4, 'header'), 'big')
    if not 0 < size <= limit:
        raise RuntimeError(f'invalid Desktop IPC frame for {method} size={size}')
    return json.loads(exact(size, 'body'))


@contextmanager
def desktop_rpc(endpoint, *, name='session-restart-qa', observe_event=None, child=None, expected=None,
                features=None, journal=None):
    # Framed JSON-RPC, the same local transport as the Shell.
    with ExitStack() as stack:
        stage = 'pipe' if sys.platform == 'win32' else 'connect'
        with journal.phase(stage) if journal else nullcontext() as status:
            try:
                stream, read = stack.enter_context(desktop_stream(endpoint, child=child, expected=expected))
            except (OSError, RuntimeError):
                if status is not None and child is not None and child.poll() is not None:
                    status['code'] = 'process_exit'
                raise
        request_id = 0

        def read_frame(method):
            frame = read_packet(read, method)
            if 'method' in frame and observe_event is not None:
                observe_event(frame)
            return frame

        def call(method, params):
            nonlocal request_id
            request_id += 1
            payload = json.dumps({'jsonrpc': '2.0', 'id': request_id,
                                  'method': method, 'params': params}).encode()
            packet = len(payload).to_bytes(4, 'big') + payload
            if stream.write(packet) != len(packet):
                raise RuntimeError(f'short Desktop IPC write for {method}')
            stream.flush()
            deadline = time.monotonic() + 8
            while time.monotonic() < deadline:
                frame = read_frame(method)
                if frame.get('id') == request_id:
                    if 'result' not in frame:
                        error = frame.get('error')
                        if isinstance(error, dict) and error.get('code') == -32002:
                            raise RateLimited(method, error)
                        raise RuntimeError(f'{method} failed: {error}')
                    return frame['result']
            raise RuntimeError(f'no Desktop IPC response to {method}')

        platform = {'win32': 'windows', 'darwin': 'macos'}.get(sys.platform, 'linux')
        with journal.phase('handshake') if journal else nullcontext():
            hello = call('system.hello', {
                'protocol': {'major': 1, 'minor': 1},
                'client': {'name': name, 'version': '1', 'platform': platform, 'ui_runtime': 'test'},
                'features': ['live_events', 'chat_transcript', 'desktop_long_history'] if features is None else features,
            })
        call.hello = hello
        call.read_frame = read_frame
        yield call


@contextmanager
def count_settings_requests(endpoint):
    """Relay same-user fixture traffic and retain only Skills RPC method counts."""
    path = Path(endpoint).with_name('count.sock')
    requests = Counter()
    lock = Lock()

    class Relay(socketserver.BaseRequestHandler):
        def handle(self):
            client = self.request
            pending = bytearray()
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as gateway:
                gateway.connect(str(endpoint))
                while True:
                    readable, _, _ = select.select((client, gateway), (), ())
                    for source in readable:
                        data = source.recv(65536)
                        if not data:
                            return
                        if source is client:
                            pending.extend(data)
                            while len(pending) >= 4:
                                size = int.from_bytes(pending[:4], 'big')
                                if not 0 < size <= 1_048_576:
                                    raise RuntimeError('Invalid Desktop IPC request frame')
                                end = 4 + size
                                if len(pending) < end:
                                    break
                                method = json.loads(pending[4:end]).get('method', '')
                                del pending[:end]
                                if isinstance(method, str) and method.startswith(('skills.', 'capabilities.settings.')):
                                    with lock:
                                        requests[method] += 1
                            gateway.sendall(data)
                        else:
                            client.sendall(data)

    def snapshot():
        with lock:
            return requests.copy()

    with socketserver.ThreadingUnixStreamServer(str(path), Relay) as server:
        path.chmod(0o600)
        server.daemon_threads = True
        thread = Thread(target=server.serve_forever, kwargs={'poll_interval': 0.05}, daemon=True)
        thread.start()
        try:
            yield path, snapshot
        finally:
            server.shutdown()
            thread.join()
            path.unlink()
