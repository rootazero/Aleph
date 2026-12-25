"""Run one isolated native chat fixture. All sample times are monotonic milliseconds."""

import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import re
import select
import subprocess
import sys
import threading
import time

from fixture_provider import MOTION_BURSTS, MOTION_PROMPT

HERE = Path(__file__).resolve().parent
END = 'Motion complete'


def cases() -> dict[str, list[tuple[int, str, str]]]:
    rows = [(200 * (i + 1), 'text', ('\n\n' if i else '') + burst) for i, burst in enumerate(MOTION_BURSTS)]
    scripts = {
        'rows': rows,
        'slow': [(i * 200, 'text', f'Motion line {i:02d}\n\n') for i in range(1, 31)],
        'pause': [(0, 'text', 'Motion before'), (2000, 'text', ' and after')],
        'grapheme': [(100 * i, 'text', part) for i, part in enumerate(['e', '\u0301', '👩', '🏽', '\u200d', '💻', '🇨', '🇳'])],
        'markdown': [(0, 'text', '# Motion\n\n> [!NOTE]\n> [Late link][a]\n\n'),
                     (300, 'text', '| Item | Count |\n|---|---|\n| 一 | 2 |\n\n```python\nprint(42)'),
                     (800, 'text', '\n```\n\n```mermaid\nflowchart LR\nA[One] --> B[Two]'),
                     (1400, 'text', '\n```\n\n[a]: https://example.org/motion')],
        'rewrite': [(0, 'text', 'Motion [name][ref]'), (1200, 'text', '\n\n[ref]: https://example.org/motion')],
        'thinking': [(0, 'thinking', 'Settled reasoning fixture.'), *rows],
        'tools': [(i * 300, 'file_write', f'motion-{i:02d}.txt') for i in range(50)],
        'cancel': [(0, 'text', 'Motion started'), (600, 'action', 'cancel')],
        # At the default reveal speed, wait until the transcript exceeds one viewport.
        'interaction': [*rows, (6000, 'action', 'scroll'), (7400, 'action', 'input'), (9300, 'action', 'jump')],
        'typing': [*rows, (4700, 'action', 'type')],
        'history': [(0, 'history', '1000'), *rows],
        'reconnect': [*rows, (1400, 'after_settle', 'reconnect')],
    }
    for size in (1000, 10000, 100000):
        scripts[f'zh{size}'] = [(offset, 'text', '汉字' * 50) for offset in range(0, size, 100)]
    for size in (100, 1000, 5000):
        scripts[f'burst{size}'] = [(0, 'text', '汉字' * (size // 2))]
    for name, events in scripts.items():
        if name not in ('rows', 'cancel'):
            events.append((events[-1][0] + 200, 'text', END if name == 'tools' else '\n\n' + END))
    return scripts


def add_options(parser):
    parser.add_argument('--motion', nargs='?', const='rows', choices=cases(), help='native Desktop IPC replay')
    parser.add_argument('--version', default='local', help='motion build label')
    parser.add_argument('--motion-capture', type=Path, help='compiled motion_capture.swift')
    parser.add_argument('--session-ax', type=Path, help='compiled nsh_s2_shell/session_restart_ax.swift')
    parser.add_argument('--native-view', type=Path, help='compiled native-view.swift')
    parser.add_argument('--no-record', action='store_true', help='collect resources without video or screenshots')
    parser.add_argument('--fps', type=int, default=120, help='requested maximum capture rate')
    parser.add_argument('--speed', type=int, default=100, choices=range(50, 401, 10), help='Panel typing speed')
    parser.add_argument('--timeout', type=float, help='seconds to wait for the final marker')
    parser.add_argument('--tail', type=float, default=15.0, help='seconds to sample after the accessibility marker')


def now():
    return time.monotonic_ns() / 1_000_000


def digest(text):
    return hashlib.sha256(text.encode()).hexdigest()


def verify_history(messages, expected, cancelled=False):
    sends = [i for i, entry in enumerate(messages) if entry['role'] == 'user' and entry['content'] == MOTION_PROMPT]
    if len(sends) != 1:
        raise ValueError(f'Expected one native motion send, found {len(sends)}')
    answers = [entry['content'] for entry in messages[sends[0] + 1:] if entry['role'] == 'assistant']
    if cancelled:
        if any(END in text for text in answers):
            raise ValueError('Cancelled answer reached its end marker')
    elif not answers or answers[-1] != expected:
        raise ValueError(f'Incomplete or different answer, expected {len(expected)} characters, '
                         f'got {len(answers[-1]) if answers else 0}')
    return digest(answers[-1] if answers else '')


def restart_gateway(gateway):
    # A terminated fixture may leave its Unix socket in the private run directory.
    endpoint = gateway.endpoint
    if gateway.child.poll() is None or endpoint.parent != gateway.root:
        raise RuntimeError('Expected stopped isolated Gateway')
    if endpoint.exists():
        if endpoint.is_symlink() or not endpoint.is_socket():
            raise RuntimeError('Unexpected fixture endpoint')
        endpoint.unlink()
    gateway.start(endpoint.name)


@contextmanager
def record_window(binary, out, fps, pid, core, window):
    command = [str(binary), str(pid), str(core), str(window['id']), str(out), str(fps)]
    with (out / 'capture.log').open('w') as log, subprocess.Popen(
            command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=log) as child:
        try:
            if not select.select([child.stdout], [], [], 30)[0] or child.stdout.readline() != b'READY\n':
                raise RuntimeError('Sampler did not start, see capture.log')
            yield child
        finally:
            child.stdin.close()
            try:
                child.wait(timeout=30)
            except subprocess.TimeoutExpired:
                child.kill()
                raise
        if child.returncode:
            raise RuntimeError(f'Sampler exited {child.returncode}, see capture.log')


class Replay:
    def __init__(self, args, out):
        self.args = args
        self.out = out
        self.script = cases()[args.motion]
        self.expected = ''.join(payload for _, kind, payload in self.script if kind == 'text')
        self.marker = 'Motion row 48' if args.motion == 'rows' else END
        self.started = threading.Event()
        self.provider_done = threading.Event()
        self.cancelled = threading.Event()
        self.lock = threading.Lock()
        self.tools = [name for _, kind, name in self.script if kind == 'file_write']
        self.fps = 0 if args.no_record else args.fps
        workload = json.dumps([MOTION_PROMPT, self.script], ensure_ascii=False, separators=(',', ':'))
        (out / 'input.json').write_text(workload, encoding='utf-8')
        self.details = {'version': args.version, 'scenario': args.motion, 'input_sha256': digest(workload),
                        'expected_sha256': digest(self.expected), 'capture_fps_limit': self.fps,
                        'marker': self.marker, 'complete': False, 'tail_seconds': args.tail, 'speed': args.speed}

    def configure_speed(self, desktop):
        if self.args.speed != 100:
            # NSH Storage is separate from the desktop's durable tab layouts.
            path = desktop.storage_dir / 'storage.json'
            store = json.loads(path.read_text(encoding='utf-8')) if path.exists() else {}
            store['aleph.panel.prefs.v1'] = json.dumps({'version': 1, 'typingSpeed': self.args.speed})
            path.write_text(json.dumps(store), encoding='utf-8')

    def event(self, kind, **fields):
        with self.lock, (self.out / 'events.jsonl').open('a', encoding='utf-8') as log:
            print(json.dumps({'ms': now(), 'event': kind, **fields}, ensure_ascii=False), file=log)

    def response(self, messages, tools):
        self.event('provider_request')
        if not self.started.is_set():
            self.start_ms = now()
            self.started.set()
        if self.tools:
            history = json.dumps(messages)
            pending = [(f'motion_write_{i:02d}', 'file_write', {'file_path': name, 'content': name + '\n'})
                       for i, name in enumerate(self.tools) if f'"motion_write_{i:02d}"' not in history]
            if pending:
                if 'file_write' not in tools:
                    raise RuntimeError('Core did not offer file_write')
                self.event('tool_batch', ids=[step[0] for step in pending[:5]])
                return [], pending[:5], False
        return self.deltas(), [], self.args.motion == 'thinking'

    def deltas(self):
        for at, kind, text in self.script:
            if kind == 'text':
                time.sleep(max(0, (self.start_ms + at - now()) / 1000))
                yield text
                self.event('provider_delta', scheduled_ms=at, chars=len(text))
        if self.args.motion == 'cancel':
            if not self.cancelled.wait(20):
                yield END
        self.event('provider_end')
        self.provider_done.set()

    def prepare(self, desktop):
        def binary(path, source):
            if path:
                return path.resolve(strict=True)
            output = desktop.root / source.stem
            subprocess.run(['swiftc', '-O', '-module-cache-path', str(desktop.root / 'swift-cache'),
                            str(source), '-o', str(output)], check=True, timeout=120)
            return output

        desktop.winlist = binary(desktop.winlist, HERE.parent / 'nsh_s2_shell/winlist.swift')
        self.capture_binary = binary(self.args.motion_capture, HERE / 'motion_capture.swift')
        desktop.session_ax = binary(self.args.session_ax, HERE.parent / 'nsh_s2_shell/session_restart_ax.swift')
        if self.fps or self.args.motion == 'interaction':
            desktop.native_view = binary(self.args.native_view, HERE / 'native-view.swift')

    @contextmanager
    def sampling(self, pid, core, window):
        with record_window(self.capture_binary, self.out, self.fps, pid, core, window) as child:
            self.event('ready', shell_pid=pid, core_pid=core, window=window)
            yield child

    def history(self, gateway, deadline):
        from run import s2
        while now() < deadline:
            try:
                return self.poll_history(gateway, deadline)
            except s2.RateLimited as error:
                self.event('history_rate_limited', seconds=error.retry_seconds)
                time.sleep(min(error.retry_seconds, max(0, deadline - now()) / 1000))
        raise TimeoutError('History still rate limited at deadline')

    def poll_history(self, gateway, deadline):
        from run import s2
        with s2.desktop_rpc(gateway.endpoint, name='motion-qa') as call:
            while now() < deadline:
                for session in call('sessions.list', {})['sessions']:
                    history = call('chat.history', {'session_key': session['key'], 'limit': 150})
                    if not any(row['role'] == 'user' and row['content'] == MOTION_PROMPT for row in history['messages']):
                        continue
                    if history.get('active_run') or history.get('pending'):
                        continue
                    (self.out / 'history.json').write_text(json.dumps(history, ensure_ascii=False), encoding='utf-8')
                    self.details['session_key'] = session['key']
                    self.details['reply_sha256'] = verify_history(history['messages'], self.expected,
                                                                  self.args.motion == 'cancel')
                    if self.args.motion == 'thinking':
                        run_ids = [row['run_id'] for row in history['messages'] if row.get('run_id')]
                        details = call('chat.transcript_details', {'session_key': session['key'],
                                                                   'run_ids': list(dict.fromkeys(run_ids))})
                        data = json.dumps(details, ensure_ascii=False)
                        (self.out / 'transcript-details.json').write_text(data, encoding='utf-8')
                        self.details['thinking_in_details'] = 'Settled reasoning fixture.' in data
                    self.event('core_settled')
                    return
                time.sleep(1)
        raise TimeoutError('Core did not settle the motion turn')

    def wait_marker(self, desktop, pid, deadline, sampler):
        from run import native_text
        while now() < deadline:
            if sampler.poll() is not None:
                raise RuntimeError('Sampler exited early, see capture.log')
            rows = json.loads(subprocess.check_output([str(desktop.session_ax), 'list', str(pid)], timeout=10))
            labels = [label for row in rows if row['role'] not in ('AXTextField', 'AXTextArea') for label in row['labels']]
            if self.args.motion == 'thinking' and any('Settled reasoning fixture.' in label for label in labels):
                self.details['thinking_observed_ax'] = True
            if self.args.motion == 'thinking' and not self.details.get('thinking_observed_ax'):
                time.sleep(0.4)
                continue
            if any(self.marker in label for label in labels):
                self.event('marker', source='accessibility', text=self.marker)
                return
            if self.fps and native_text(desktop, pid, 'motion-end', re.compile(re.escape(self.marker), re.I), timeout=0):
                self.event('marker', source='vision', text=self.marker)
                return
            time.sleep(0.4)
        raise TimeoutError(f'Native window missing {self.marker!r}')

    def actions(self, desktop, pid):
        from run import native_control, native_input, native_press
        for at, kind, action in self.script:
            if kind != 'action':
                continue
            time.sleep(max(0, (self.start_ms + at - now()) / 1000))
            self.event('action_start', action=action)
            if action == 'cancel':
                native_press(desktop, pid, 'Stop', '停止', '停止生成')
            elif action == 'scroll':
                native_input(desktop, pid, 'up', {'x': 0.65, 'y': 0.55})
            elif action == 'type':
                native_control(desktop, pid, 'type-motion', 'Message', '消息', roles={'AXTextField', 'AXTextArea'})
            elif action == 'input':
                native_control(desktop, pid, 'replace-text', 'Message', '消息',
                               roles={'AXTextField', 'AXTextArea'}, value='MotionDraft')
            elif action == 'jump':
                native_press(desktop, pid, 'Jump to bottom ⌃↘', 'Jump to bottom', '跳到底部')
            self.event('action_end', action=action)

    def seed_history(self, desktop, gateway, key, first):
        from run import s2, seed_history
        with s2.desktop_rpc(gateway.endpoint, name='motion-seed') as call:
            session = call('chat.send', {'message': 'Motion history seed', 'mode': 'chat'})['session_key']
            deadline = now() + 30000
            while now() < deadline:
                history = call('chat.history', {'session_key': session})
                if history['messages'] and not history.get('active_run') and not history.get('pending'):
                    break
                time.sleep(0.25)
            else:
                raise TimeoutError('Seed did not settle')
            call('sessions.set_topic', {'session_key': session, 'topic': 'Motion history'})
        s2.require(gateway.stop() == 0, 'Gateway did not stop before history seed')
        seed_history(Path(gateway.env['ALEPH_HOME']), session_key=session, total=1000)
        restart_gateway(gateway)
        desktop.write_layout(key, {**first, 'active': s2.tabs('sessions')[0]})
        self.details['seed_session'] = session

    def reconnect(self, desktop, pid, gateway, sampler):
        from run import native_press, s2

        def sample_core(core):
            sampler.stdin.write(f'{core}\n'.encode())
            sampler.stdin.flush()
            if not select.select([sampler.stdout], [], [], 5)[0] or sampler.stdout.readline() != b'READY\n':
                raise RuntimeError('Sampler did not acknowledge Core change')

        self.event('disconnect')
        sample_core(0)
        s2.require(gateway.stop() == 0, 'Gateway did not stop for reconnect')
        restart_gateway(gateway)
        sample_core(gateway.child.pid)
        self.event('restart', core_pid=gateway.child.pid)
        native_press(desktop, pid, 'Reconnect', '重新连接')
        deadline = now() + 30000
        self.history(gateway, deadline)
        self.wait_marker(desktop, pid, deadline, sampler)
        self.event('reconnected')

    def run(self, desktop, gateway, ipc, report, phases, key, first):
        from run import focus_composer, native_press, send_accessible, s2
        self.configure_speed(desktop)
        if self.args.motion == 'history':
            self.seed_history(desktop, gateway, key, first)

        def action(pid):
            if self.args.motion == 'history':
                native_press(desktop, pid, 'Sessions', '会话')
                native_press(desktop, pid, 'Open chat Motion history')
            focus_composer(desktop, pid)
            if self.args.motion == 'thinking':
                send_accessible(desktop, pid, '/verbose')
                focus_composer(desktop, pid)
            window = desktop.main_window(pid)
            s2.require(window and window['onscreen'], 'Missing owned Aleph window')
            with self.sampling(pid, gateway.child.pid, window) as sampler:
                time.sleep(0.5)
                self.event('input_start')
                send_accessible(desktop, pid, MOTION_PROMPT)
                self.event('sent')
                if not self.started.wait(30):
                    raise TimeoutError('Provider did not receive the native motion prompt')
                deadline = now() + 1000 * (self.args.timeout or (45 + len(self.expected) / 50))
                self.actions(desktop, pid)
                if self.args.motion != 'cancel':
                    while not self.provider_done.wait(0.25):
                        if sampler.poll() is not None or gateway.child.poll() is not None:
                            raise RuntimeError('Sampler or Gateway exited during playback')
                        if now() >= deadline:
                            raise TimeoutError('Provider did not finish the motion script')
                self.history(gateway, deadline)
                if self.args.motion == 'cancel':
                    self.cancelled.set()
                else:
                    self.wait_marker(desktop, pid, deadline, sampler)
                if self.args.motion == 'history':
                    s2.require(self.details['seed_session'] == self.details['session_key'], 'Wrong history session')
                if self.args.motion == 'reconnect':
                    self.reconnect(desktop, pid, gateway, sampler)
                self.event('tail_start')
                time.sleep(self.args.tail)
                self.event('tail_end')

        report['desktop'] = {'phases': phases, 'layout_key': key}
        phases.append(desktop.run('motion', ipc, settle=4, action=action, capture_screen=False))
        for name in self.tools:
            files = list(desktop.root.rglob(name))
            s2.require(len(files) == 1 and files[0].read_text() == name + '\n', f'Tool did not write {name}')
        if self.tools:
            self.details['verified_tool_writes'] = len(self.tools)
        self.details['complete'] = True

    def finish(self, report):
        report.update(self.details)
        report['complete'] = report['complete'] and report.get('gateway_exit') == 0
        (self.out / 'report.json').write_text(json.dumps(report, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')
        if report['complete']:
            print(json.dumps(self.details), flush=True)
        elif report.get('gateway_exit'):
            raise RuntimeError(f"Gateway exited {report['gateway_exit']}")


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__, add_help=False)
    parser.add_argument('command', choices=['capture'])
    parser.add_argument('version')
    parser.add_argument('out')
    args, options = parser.parse_known_args()
    if not any(opt == '--motion' or opt.startswith('--motion=') for opt in options):
        options.extend(['--motion', 'rows'])
    os.execv(sys.executable, [sys.executable, str(HERE / 'run.py'), '--version', args.version, '--out', args.out,
                              '--server', 'target/release/aleph-server', '--shell', 'target/release/aleph-nsh-shell',
                              *options])
