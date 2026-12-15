"""Drive a real Aleph TUI in an isolated Windows console (websockets and pywinpty)."""
import argparse
import ctypes as ct
from contextlib import contextmanager
import hashlib
from ctypes import wintypes as wt
import json
import os
from pathlib import Path
import subprocess
import sys
import threading
import time


class Font(ct.Structure):
    _fields_ = [('size', wt.DWORD), ('index', wt.DWORD), ('width', wt.SHORT),
                ('height', wt.SHORT), ('family', wt.DWORD), ('weight', wt.DWORD),
                ('name', wt.WCHAR * 32)]


class Key(ct.Structure):
    _fields_ = [('event', wt.WORD), ('down', wt.BOOL), ('count', wt.WORD),
                ('vk', wt.WORD), ('scan', wt.WORD), ('char', wt.WCHAR), ('modifiers', wt.DWORD)]


def wait_for(condition, timeout=15):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if condition():
            return
        time.sleep(0.05)
    raise AssertionError(f'timeout at {condition.__code__.co_firstlineno}')


@contextmanager
def local_rpc(log):
    from websockets.sync.server import serve
    from websockets.exceptions import ConnectionClosedError, ConnectionClosedOK

    def rpc(ws):
        while True:
            try:
                message = ws.recv()
            except ConnectionClosedError as error:
                # A TUI process may exit without a WebSocket closing handshake.
                if error.rcvd is not None:
                    raise
                log['transport_eof'] = log.get('transport_eof', 0) + 1
                return
            except ConnectionClosedOK:
                return
            req = json.loads(message)
            method = req.get('method')
            log['methods'].append(method)
            if 'id' in req:
                result = {'role': 'operator'} if method == 'connect' else {}
                ws.send(json.dumps({'jsonrpc': '2.0', 'id': req['id'], 'result': result}))

    log['methods'] = []
    with serve(rpc, '127.0.0.1', 0) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        yield f'ws://127.0.0.1:{server.socket.getsockname()[1]}'

def spawn_peer(command, env):
    import winpty
    peer = winpty.PtyProcess.spawn(command, env=env, backend=winpty.Backend.ConPTY,
                                  dimensions=(40, 140))
    output = []

    def drain():
        try:
            while True:
                chunk = peer.read(16384)
                if not chunk:
                    break
                output.append(chunk)
        except (EOFError, ConnectionAbortedError, ConnectionResetError):
            pass

    reader = threading.Thread(target=drain, daemon=True)
    reader.start()
    return peer, output, reader

@contextmanager
def panel_peer(tui, env, out, log):
    env = env.copy()
    env.pop('ALEPH_TUI_THEME', None)
    with local_rpc(log) as url:
        peer, output, reader = spawn_peer([str(tui), '--server', url], env)
        try:
            wait_for(lambda: 'events.subscribe' in log['methods'])
            yield peer, output
        finally:
            if peer.isalive():
                peer.write('\x04')
                wait_for(lambda: not peer.isalive())
            peer.close()
            reader.join(timeout=2)
            (out / 'tui.txt').write_text(''.join(output), encoding='utf-8')

def run(args, log):
    kernel = ct.WinDLL('kernel32', use_last_error=True)
    kernel.GetStdHandle.restype = wt.HANDLE
    stdout = wt.HANDLE(kernel.GetStdHandle(-11))
    stdin = wt.HANDLE(kernel.GetStdHandle(-10))

    def font():
        f = Font(ct.sizeof(Font))
        if not kernel.GetCurrentConsoleFontEx(stdout, False, ct.byref(f)):
            raise ct.WinError(ct.get_last_error())
        return {name: getattr(f, name) for name, _ in Font._fields_[1:]}

    def enter(command):
        events = []
        for c in command + '\r':
            vk = 0xBF if c == '/' else ord(c.upper())
            events.extend(Key(1, down, 1, vk, 0, c, 0) for down in (1, 0))
        written = wt.DWORD()
        if not kernel.WriteConsoleInputW(stdin, (Key * len(events))(*events), len(events), ct.byref(written)):
            raise ct.WinError(ct.get_last_error())
        assert written.value == len(events)



    env = os.environ.copy()
    home = args.out / 'home'
    home.mkdir()
    env.update(ALEPH_HOME=str(home), USERPROFILE=str(home), HOME=str(home))
    for name in ('WT_SESSION', 'TMUX', 'STY', 'SSH_CLIENT', 'SSH_CONNECTION', 'SSH_TTY',
                 'TERM_PROGRAM', 'WEZTERM_PANE', 'ConEmuPID', 'ANSICON', 'ALEPH_TUI_THEME'):
        env.pop(name, None)
    log['before'] = before = font()
    kernel.GetConsoleWindow.restype = wt.HWND
    user = ct.WinDLL('user32')
    user.GetDpiForWindow.argtypes = [wt.HWND]
    dpi = user.GetDpiForWindow(kernel.GetConsoleWindow()) or 96
    size = 15 if before['height'] != (15 * dpi + 36) // 72 else 18
    expected = (size * dpi + 36) // 72
    log.update(points=size, dpi=dpi, expected_height=expected)
    path = home / 'appearance' / 'tui.json'
    with local_rpc(log) as url:
        command = [str(args.tui.resolve()), '--server', url]
        tui = subprocess.Popen(command, env=env)
        peer = None
        try:
            if args.mode == 'verify':
                peer, output, reader = spawn_peer(command, env)
            windows = 2 if peer else 1
            wait_for(lambda: log['methods'].count('events.subscribe') == windows or tui.poll() is not None)
            assert tui.poll() is None, tui.returncode
            # Crossterm disables line and echo input when it takes over the console.
            mode = wt.DWORD()
            wait_for(lambda: kernel.GetConsoleMode(stdin, ct.byref(mode)) and not (mode.value & 0x0006))
            enter(f'/config font tui size {size}')
            if args.mode == 'baseline':
                time.sleep(1)
                assert not path.exists() and font() == before
            else:
                wait_for(lambda: path.exists() and json.loads(path.read_text(encoding='utf-8')).get('size') == {'kind': 'points', 'value': size})
                wait_for(lambda: font()['height'] == expected)
                wait_for(lambda: 'terminal profile' in ''.join(output).lower())
                log['peer'] = 'ConPTY: host-controlled'
            log['applied'] = font()
            if path.exists():
                log['saved'] = json.loads(path.read_text(encoding='utf-8'))
            if args.mode == 'verify':
                enter('\x1b/config font tui reset')
                wait_for(lambda: font() == before)
                log['reset'] = font()
                peer.write(f'/config font tui size {size}\r')
                wait_for(lambda: font()['height'] == expected)
                peer.write('\x04')
                wait_for(lambda: not peer.isalive())
            enter('\x1b/quit' if peer else '/quit')
            if args.mode == 'baseline':
                # The old collector checks for shutdown only after another key event.
                wait_for(lambda: tui.poll() is not None or (
                    kernel.GetConsoleMode(stdin, ct.byref(mode)) and mode.value & 0x0006))
                if tui.poll() is None:
                    enter('')
                    log['wake_after_raw_mode'] = True
            assert tui.wait(timeout=10) == 0
            log['exit'] = font()
            assert log['exit'] == before
            if args.mode != 'baseline':
                assert 'chat.send' not in log['methods']
                outcomes = [{'window': 'conhost', 'outcome': 'applied', 'font': log['applied']},
                            {'window': 'ConPTY', 'outcome': 'host-controlled'}]
                (args.out / 'outcomes.json').write_text(json.dumps(outcomes, indent=2), encoding='utf-8')
        finally:
            if peer:
                peer.close(force=True)
                reader.join(timeout=2)
                (args.out / 'peer.txt').write_text(''.join(output), encoding='utf-8')
            if tui.poll() is None:
                tui.terminate()
                tui.wait(timeout=5)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--tui', required=True, type=Path)
    parser.add_argument('--out', required=True, type=Path)
    parser.add_argument('--mode', choices=['baseline', 'verify'], default='verify')
    parser.add_argument('--child', action='store_true', help=argparse.SUPPRESS)
    args = parser.parse_args()
    if not __debug__:
        parser.error('run without -O to enable replay assertions')
    args.out = args.out.resolve()
    report = args.out / 'console.json'
    if not args.child:
        args.out.mkdir(parents=True)
        proc = subprocess.run(['conhost.exe', sys.executable, str(Path(__file__).resolve()),
                               *sys.argv[1:], '--child'], creationflags=subprocess.CREATE_NEW_CONSOLE, timeout=80)
        result = json.loads(report.read_text(encoding='utf-8'))
        print(json.dumps(result, indent=2))
        # Conhost can return success even when its child raised an exception.
        sys.exit(proc.returncode or int('error' in result or 'exit' not in result))
    log = {'mode': args.mode, 'sha256': hashlib.sha256(args.tui.read_bytes()).hexdigest()}
    try:
        run(args, log)
    except Exception:
        import traceback
        log['error'] = traceback.format_exc()
        raise
    finally:
        report.write_text(json.dumps(log, indent=2), encoding='utf-8')


if __name__ == '__main__':
    main()
