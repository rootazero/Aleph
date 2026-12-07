#!/usr/bin/env python3
"""Replay Embedding Settings in the macOS NSH shell over real Desktop IPC."""

import argparse
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
from threading import Event, Thread
import time
import tomllib

from run import capture, press, s2
from settings_routes import labels, toggle_settings, wait_label

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / 'nsh_s2_shell'))
from desktop_ipc import desktop_rpc

DIMENSIONS = 768
PRIMARY = 'QA Ollama'
STANDBY = 'QA standby'
EMBEDDING = ('Settings page: Embedding', 'Settings page: Embedding Providers')
SAVED = 'Embedding provider saved.'


@contextmanager
def embedding_endpoint():
    requests = []
    gate = Event()
    gate.set()
    replies = {'fail': False}

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
            requests.append({'path': self.path, 'model': body['model'], 'input_count': len(body['input'])})
            gate.wait(timeout=10)
            if replies['fail']:
                self.send_error(503)
                return
            vector = [1.0] + [0.0] * (DIMENSIONS - 1)
            response = json.dumps({'data': [{'index': i, 'embedding': vector} for i in range(len(body['input']))]}).encode()
            self.send_response(200)
            self.send_header('Content-Type', 'application/json')
            self.send_header('Content-Length', str(len(response)))
            self.end_headers()
            try:
                self.wfile.write(response)
            except (BrokenPipeError, ConnectionResetError):
                pass

        def log_message(self, *_args):
            pass

    with ThreadingHTTPServer(('127.0.0.1', 0), Handler) as server:
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield f'http://localhost:{server.server_port}/v1', requests, gate, replies
        finally:
            gate.set()
            server.shutdown()
            thread.join()


def seed(aleph, port, endpoint):
    s2.write_config(aleph, port, None, memory_enabled=True)
    config = aleph / 'config.toml'
    contents = config.read_text(encoding='utf-8').replace(
        'providers = []\nactive_provider_id = ""', 'active_provider_id = "ollama"')
    for provider_id, name, model in [('ollama', PRIMARY, 'fixture-first'), ('standby', STANDBY, 'fixture-standby')]:
        contents += f'''\n[[memory.embedding.providers]]
id = {json.dumps(provider_id)}
name = {json.dumps(name)}
preset = "ollama"
models = [{json.dumps(model)}]
api_base = {json.dumps(endpoint)}
dimensions = {DIMENSIONS}
enabled = true
verified = true
'''
    contents += '\n[general]\nlanguage = "en"\n'
    for scope in ('rpc_default', 'rpc_write'):
        contents += f'\n[gateway.rate_limit.{scope}]\nmax_requests = 2000\n'
    config.write_text(contents, encoding='utf-8')
    note = aleph / 'memory' / 'note' / 'main' / 'reference' / 'embedding-fixture.md'
    note.parent.mkdir(parents=True)
    note.write_text('---\ncategory: reference\ntags: [embedding-qa]\n---\n\nEmbedding migration fixture.\n', encoding='utf-8')
    return config


def replace(ax, pid, field, value):
    subprocess.run([str(ax), 'replace-text', str(pid), field, value], check=True, timeout=8)


def wait_text(ax, pid, text):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        if any(text in label for label in labels(ax, pid)):
            return
        time.sleep(0.1)
    raise AssertionError(f'Desktop did not show {text}')


def click_embedding(ax, pid):
    press(ax, pid, *EMBEDDING)
    wait_label(ax, pid, (f'{PRIMARY} · Active', f'{PRIMARY} · Active · Verified'))


def replace_model(ax, pid, model):
    for _ in range(3):
        replace(ax, pid, 'Embedding provider models', model)
        if model in labels(ax, pid):
            return
    raise AssertionError(f'Native input never showed the model {model}')


def benchmark(ax, pid, config, warmups, samples):
    timings = {'enter_ms': [], 'edit_ms': [], 'save_ms': []}
    for sample in range(warmups + samples):
        press(ax, pid, 'Settings page: General')
        started = time.perf_counter()
        click_embedding(ax, pid)
        entered = time.perf_counter()
        press(ax, pid, f'{PRIMARY} · Active', f'{PRIMARY} · Active · Verified')
        if 'Edit embedding provider' in labels(ax, pid):
            press(ax, pid, 'Edit embedding provider')
        wait_label(ax, pid, 'Embedding provider models')
        editable = time.perf_counter()
        model = f'fixture-benchmark-{sample % 2}'
        replace_model(ax, pid, model)
        wait_label(ax, pid, 'Save embedding provider')
        started_save = time.perf_counter()
        press(ax, pid, 'Save embedding provider')
        wait_label(ax, pid, SAVED)
        saved = time.perf_counter()
        providers = tomllib.loads(config.read_text(encoding='utf-8'))['memory']['embedding']['providers']
        current = next(row for row in providers if row['id'] == 'ollama')['models']
        assert current == [model], (model, current)
        if sample >= warmups:
            for key, delta in zip(timings, (entered - started, editable - entered, saved - started_save), strict=True):
                timings[key].append(round(delta * 1000, 3))
    return {key: {'samples': values, 'median': statistics.median(values), 'min': min(values), 'max': max(values)}
            for key, values in timings.items()}


def runtime(endpoint):
    with desktop_rpc(endpoint, name='embedding-settings-qa') as call:
        return call('embedding_providers.runtimeStatus', {})


def exercise_settings(ax, pid, gateway, config, requests, desktop):
    click_embedding(ax, pid)
    press(ax, pid, 'Add custom embedding provider')
    fields = {'Embedding provider id': 'qa-custom', 'Embedding provider name': 'QA custom',
              'Embedding provider models': 'fixture-custom', 'Embedding API base URL': 'https://embedding.example.invalid/v1',
              'Embedding dimensions': str(DIMENSIONS), 'Embedding API key': 'fixture-key'}
    for field, value in fields.items():
        wait_label(ax, pid, field)
        replace(ax, pid, field, value)
    with desktop_rpc(gateway.endpoint, name='embedding-settings-qa') as call:
        assert all(row['id'] != 'qa-custom' for row in call('embedding_providers.list', {}))
    press(ax, pid, 'Add embedding provider')
    wait_label(ax, pid, SAVED)
    with desktop_rpc(gateway.endpoint, name='embedding-settings-qa') as call:
        row = next(row for row in call('embedding_providers.list', {}) if row['id'] == 'qa-custom')
        assert row['models'] == ['fixture-custom'] and not row['verified'], row
        assert row['has_api_key'] and 'api_key' not in row, row
    assert 'fixture-key' not in config.read_text(encoding='utf-8')
    press(ax, pid, 'Delete QA custom embedding provider')
    press(ax, pid, 'Cancel deletion')
    wait_label(ax, pid, 'QA custom')
    press(ax, pid, 'Delete QA custom embedding provider')
    press(ax, pid, 'Confirm embedding provider deletion')
    wait_label(ax, pid, 'Embedding provider deleted.')
    wait_label(ax, pid, 'QA custom', visible=False)
    press(ax, pid, f'{PRIMARY} · Active · Verified')
    wait_label(ax, pid, 'Embedding provider models')
    assert 'Edit embedding provider' not in labels(ax, pid)
    before = runtime(gateway.endpoint)
    assert before['state'] == 'ready' and before['live_provider_id'] == 'ollama', before
    replace_model(ax, pid, 'fixture-draft')
    press(ax, pid, 'Test embedding provider connection')
    wait_text(ax, pid, 'Draft connection test succeeded.')
    assert requests[-1]['model'] == 'fixture-draft', requests
    assert runtime(gateway.endpoint) == before
    press(ax, pid, 'Settings page: Model providers')
    wait_label(ax, pid, 'Discard unsaved changes?')
    press(ax, pid, 'Keep editing')
    press(ax, pid, 'Save embedding provider')
    wait_label(ax, pid, SAVED)
    wait_label(ax, pid, 'Restart the Gateway to apply the saved embedding settings.')
    press(ax, pid, 'Test embedding provider connection')
    wait_label(ax, pid, f'{PRIMARY} · Active · Verified')
    edited = runtime(gateway.endpoint)
    assert edited['state'] == 'restart_required' and edited['live_provider_id'] == 'ollama', edited
    press(ax, pid, f'{STANDBY} · Verified')
    press(ax, pid, f'Set {STANDBY} as active embedding provider')
    wait_label(ax, pid, 'Active embedding provider saved.')
    pending = runtime(gateway.endpoint)
    assert pending['desired_provider_id'] == 'standby' and pending['live_provider_id'] == 'ollama', pending
    request_count = len(requests)
    with desktop_rpc(gateway.endpoint, name='embedding-admission-qa') as call:
        try:
            call('memory.reembed', {'expected_provider_id': 'standby'})
        except RuntimeError as error:
            assert 'embedding_restart_required' in str(error), error
        else:
            raise AssertionError('The Gateway accepted a provider pending restart')
    assert len(requests) == request_count
    assert tomllib.loads(config.read_text(encoding='utf-8'))['memory']['embedding']['active_provider_id'] == 'standby'
    capture(desktop, pid, 'embedding-pending-restart')
    return {'initial': before, 'same_id_edit': edited, 'default_change': pending, 'rejection_request_delta': 0}


def exercise_reembed(ax, pid, gateway, requests, gate, replies, desktop):
    press(ax, pid, *EMBEDDING)
    wait_label(ax, pid, 'Running: QA standby')
    ready = runtime(gateway.endpoint)
    assert ready['state'] == 'ready' and ready['live_provider_id'] == 'standby', ready
    before = len(requests)
    gate.clear()
    try:
        press(ax, pid, 'Re-embed memories')
        wait_label(ax, pid, 'Re-embedding started.')
        deadline = time.monotonic() + 8
        while len(requests) == before and time.monotonic() < deadline:
            time.sleep(0.05)
        assert len(requests) > before and requests[-1]['model'] == 'fixture-standby', requests
        capture(desktop, pid, 'embedding-progress')
        press(ax, pid, 'Settings page: Model providers')
        press(ax, pid, *EMBEDDING)
        press(ax, pid, 'Cancel memory re-embedding')
        wait_label(ax, pid, 'Cancellation requested; waiting for the job to finish.')
        replies['fail'] = True
    finally:
        gate.set()
    wait_label(ax, pid, 'Re-embedding cancelled.')
    before = len(requests)
    press(ax, pid, 'Re-embed memories')
    wait_text(ax, pid, '503 Service Unavailable')
    assert len(requests) > before, requests
    capture(desktop, pid, 'embedding-endpoint-error')
    replies['fail'] = False
    press(ax, pid, 'Re-embed memories')
    wait_label(ax, pid, 'Re-embedding completed. 1 memories updated.')
    capture(desktop, pid, 'embedding-completed')
    subprocess.run([str(ax), 'size', str(pid), '760', '760'], check=True, timeout=8)
    back = 'Back to embedding providers'
    if back in labels(ax, pid):
        press(ax, pid, back)
    press(ax, pid, f'{STANDBY} · Active · Verified')
    wait_label(ax, pid, back)
    capture(desktop, pid, 'embedding-compact-detail')
    press(ax, pid, back)
    wait_label(ax, pid, f'{STANDBY} · Active · Verified')
    wait_label(ax, pid, back, visible=False)
    return ready


def run(args):
    args.out.mkdir(parents=True, exist_ok=False)
    subprocess.run([str(args.ax), 'check'], check=True, timeout=8)
    with tempfile.TemporaryDirectory(prefix='aleph-embedding-', dir='/tmp') as directory, embedding_endpoint() as fixture:
        endpoint, requests, gate, replies = fixture
        root = Path(directory)
        home, aleph = root / 'home', root / 'aleph'
        home.mkdir()
        aleph.mkdir()
        port = s2.fixture_port()
        config = seed(aleph, port, endpoint)
        env = {'PATH': os.environ['PATH'], 'HOME': str(home), 'ALEPH_HOME': str(aleph),
               'RUST_LOG': 'info', 'NO_PROXY': '127.0.0.1,localhost'}
        desktop = s2.Desktop(args.shell, args.winlist, root, env, args.out)
        receipt = {'shell_sha256': s2.sha256(args.shell), 'server_sha256': s2.sha256(args.server),
                   'warmups': args.warmups, 'samples': args.samples, 'viewport': [1100, 760]}
        with (args.out / 'gateway.log').open('w', encoding='utf-8') as log:
            gateway = s2.Gateway(args.server, root, env, port, log)
            gateway.start('embedding.sock', graceful_shutdown=True)
            shell_env = {'ALEPH_SHELL_PANEL': 'tsx', 'ALEPH_SHELL_HOTKEY': 'disabled', 'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint)}

            def open_settings(pid):
                subprocess.run([str(args.ax), 'size', str(pid), '1100', '760'], check=True, timeout=8)
                toggle_settings(pid)
                wait_label(args.ax, pid, EMBEDDING)

            def first_launch(pid):
                open_settings(pid)
                try:
                    if args.functional:
                        receipt['runtime'] = exercise_settings(args.ax, pid, gateway, config, requests, desktop)
                    else:
                        receipt['latency'] = benchmark(args.ax, pid, config, args.warmups, args.samples)
                except Exception:
                    receipt['failure_labels'] = sorted(labels(args.ax, pid))
                    capture(desktop, pid, 'embedding-failure')
                    raise

            try:
                desktop.run('embedding', shell_env, 0.5, first_launch, capture_screen=False)
                if args.functional:
                    assert gateway.stop() == 0
                    gateway.start('embedding-restarted.sock', graceful_shutdown=True)
                    shell_env['ALEPH_SHELL_PANEL_IPC'] = str(gateway.endpoint)

                    def after_restart(pid):
                        open_settings(pid)
                        try:
                            receipt['after_restart'] = exercise_reembed(args.ax, pid, gateway, requests, gate, replies, desktop)
                        except Exception:
                            receipt['failure_labels'] = sorted(labels(args.ax, pid))
                            capture(desktop, pid, 'embedding-restart-failure')
                            raise

                    desktop.run('embedding-restarted', shell_env, 0.5, after_restart, capture_screen=False)
            finally:
                receipt['gateway_exit'] = gateway.stop()
                receipt['embedding_requests'] = requests
                (args.out / 'receipt.json').write_text(json.dumps(receipt, indent=2) + '\n', encoding='utf-8')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for argument in ['server', 'shell', 'ax', 'winlist', 'out']:
        parser.add_argument(f'--{argument}', required=True, type=lambda path: Path(path).resolve())
    parser.add_argument('--functional', action='store_true', help='run functional and Gateway-restart checks')
    parser.add_argument('--warmups', type=int, default=5)
    parser.add_argument('--samples', type=int, default=15)
    options = parser.parse_args()
    if options.warmups < 0 or options.samples < 1:
        parser.error('provide nonnegative warmups and at least one sample')
    run(options)
