"""Direct client for native Gateway smoke tests."""

from collections import Counter
from contextlib import contextmanager
import json
from pathlib import Path
import select
import socket
import socketserver
from threading import Lock, Thread
import time


@contextmanager
def desktop_rpc(endpoint, *, name='session-restart-qa', observe_event=None):
    # Framed JSON-RPC, the same local transport as the Shell.
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.settimeout(8)
        connection.connect(str(endpoint))
        with connection.makefile('rwb') as stream:
            request_id = 0

            def read_frame(method):
                size = int.from_bytes(stream.read(4), 'big')
                if not 0 < size <= 1_048_576:
                    raise RuntimeError(f'invalid Desktop IPC frame for {method}')
                frame = json.loads(stream.read(size))
                if 'method' in frame and observe_event is not None:
                    observe_event(frame)
                return frame

            def call(method, params):
                nonlocal request_id
                request_id += 1
                payload = json.dumps({'jsonrpc': '2.0', 'id': request_id,
                                      'method': method, 'params': params}).encode()
                stream.write(len(payload).to_bytes(4, 'big') + payload)
                stream.flush()
                deadline = time.monotonic() + 8
                while time.monotonic() < deadline:
                    frame = read_frame(method)
                    if frame.get('id') == request_id:
                        if 'result' not in frame:
                            raise RuntimeError(f'{method} failed: {frame.get("error")}')
                        return frame['result']
                raise RuntimeError(f'no Desktop IPC response to {method}')

            call('system.hello', {
                'protocol': {'major': 1, 'minor': 1},
                'client': {'name': name, 'version': '1', 'platform': 'macos', 'ui_runtime': 'test'},
                'features': ['live_events', 'chat_transcript'],
            })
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
