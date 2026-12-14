"""Run a real TUI alongside Desktop IPC and a paired Web client (Linux + tmux)."""
import argparse
import asyncio
import json
from pathlib import Path
import shutil
import subprocess
import sys
import time

import websockets

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from auto_mode_gateway import desktop_profile, fixture_env, start_desktop
from gateway_network_access import SET, Rpc, edit, status
from gateway_network_live import wait_state


def wait_for(predicate, timeout=10):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(.05)
    raise AssertionError('expected appearance change did not arrive')


async def run(server, tui, out, web_dir):
    calls = []
    with desktop_profile(out, lambda _: calls.append(1) or 'unexpected') as (home, port):
        if web_dir:
            assert (web_dir / 'index.html').is_file()
            config = home / 'config.toml'
            settings = f'panel_web_root = true\npanel_web_dir = {json.dumps(str(web_dir.resolve()))}\n'
            config.write_text(config.read_text().replace('[gateway]\n', '[gateway]\n' + settings))
        with start_desktop(server, home, out) as (rpc, process):
            await exercise(server, tui, out, home, port, rpc, process, calls, web_dir)


async def exercise(server, tui, out, home, port, rpc, process, calls, web_dir):
    def toggle(enabled):
        current = wait_state(rpc, 'disabled' if enabled else 'ready')
        receipt = rpc(SET, {**edit(current, enabled), 'idempotency_key': f'appearance-{enabled}'})
        assert receipt['outcome'] == 'applied', receipt
        wait_state(rpc, 'ready' if enabled else 'disabled')

    toggle(True)
    url = f'ws://127.0.0.1:{port}/ws'
    bin_dir = home.parent / 'bin'
    bin_dir.mkdir()
    (bin_dir / 'aleph-server').symlink_to(server)
    executable = bin_dir / 'aleph-tui'
    shutil.copy2(tui, executable)
    env = fixture_env(home)
    env.update(HOME=str(home.parent), TERM='xterm-256color', LANG='C.UTF-8')
    socket = str(home.parent / 'tmux')

    def mux(*args, check=True):
        return subprocess.run(['tmux', '-S', socket, '-f', '/dev/null', *args], env=env,
                              capture_output=True, text=True, check=check, timeout=5).stdout

    def screen():
        return mux('capture-pane', '-p')

    def submit(line):
        mux('send-keys', '-l', line)
        mux('send-keys', 'Enter')

    desktop = home / 'appearance/desktop.json'
    terminal = home / 'appearance/tui.json'
    (home / 'tui-theme').write_text('jade')
    ticket = rpc('gateway.ticket.create', {})['ticket']
    async with websockets.connect(url, proxy=None) as ws:
        web = Rpc(ws).result
        await web('connect', {'client_type': 'panel', 'bootstrap_ticket': ticket,
                              'device_id': 'appearance-qa', 'device_name': 'Appearance QA'})
        mux('new-session', '-d', '-x', '145', '-y', '42')
        mux('set-option', 'remain-on-exit', 'on')
        try:
            mux('respawn-pane', '-k', str(executable), '--server', url)
            await asyncio.to_thread(wait_for, terminal.exists)
            assert json.loads(terminal.read_text())['theme'] == 'jade'
            submit('/config font tui size 17')
            await asyncio.to_thread(wait_for, lambda: '17 pt' in screen())
            assert not desktop.exists()
            # A fresh TUI must prefer the imported record even after the old file changes.
            (home / 'tui-theme').write_text('iris')
            mux('respawn-pane', '-k', str(executable), '--server', url)
            await asyncio.to_thread(wait_for, lambda: 'Welcome to Aleph' in screen() and '17 pt' not in screen())
            submit('/config font tui')
            await asyncio.to_thread(wait_for, lambda: '17 pt' in screen() and 'active theme jade' in screen())
            submit('/config theme desktop dark')
            await asyncio.to_thread(wait_for, desktop.exists)
            before = desktop.read_bytes()
            assert json.loads(before)['scheme'] == 'dark'
            identity, _ = await asyncio.gather(web('gateway.identity.get', {}),
                                               asyncio.to_thread(wait_state, rpc, 'ready'))
            record = status(server, home)
            assert record['pid'] == process.pid
            assert identity['instance_id'] == record['desktop_ipc']['instance_id']
            # A second install without adjacent server discovery is still connected,
            # but cannot use a loopback URL to edit the Desktop record.
            second = home.parent / 'standalone' / 'aleph-tui'
            second.parent.mkdir()
            second.hardlink_to(executable)
            pane = mux('new-window', '-d', '-P', '-F', '#{pane_id}', str(second), '--server', url).strip()

            def peer_screen():
                return mux('capture-pane', '-p', '-t', pane)

            def peer_submit(line):
                mux('send-keys', '-t', pane, '-l', line)
                mux('send-keys', '-t', pane, 'Enter')

            await asyncio.to_thread(wait_for, lambda: 'Welcome to Aleph' in peer_screen())
            peer_submit('/config theme desktop light')
            await asyncio.to_thread(wait_for, lambda: 'verified local Gateway' in peer_screen())
            assert before == desktop.read_bytes()
            jade_header = mux('capture-pane', '-e', '-p').splitlines()[:6]
            peer_submit('/config theme tui iris')
            await asyncio.to_thread(wait_for, lambda: 'active theme iris' in peer_screen())
            await asyncio.to_thread(wait_for, lambda: mux('capture-pane', '-e', '-p').splitlines()[:6] != jade_header)
            submit('/theme reload')
            await asyncio.to_thread(wait_for, lambda: 'Theme: iris · reloaded' in screen())
            mux('send-keys', 'Escape')
            (out / 'unverified.txt').write_text(peer_screen())
            mux('kill-pane', '-t', pane)
            if web_dir:
                saved_tui = terminal.read_bytes()
                await asyncio.to_thread(subprocess.run, ['node', Path(__file__).with_name('web-appearance.cjs'),
                                                        str(port), out], check=True, timeout=100)
                assert desktop.read_bytes() == before and terminal.read_bytes() == saved_tui
            assert ws.close_code is None
            toggle(False)
            # Drain pending notifications so WebSocket flow control can read the close frame.
            async with asyncio.timeout(5):
                async for _ in ws:
                    pass
            assert ws.close_code == 1001
            submit('/config theme desktop light')
            await asyncio.to_thread(wait_for, lambda: 'verified local Gateway' in screen())
            assert before == desktop.read_bytes()
            submit('/config theme tui amber')
            await asyncio.to_thread(wait_for, lambda: json.loads(terminal.read_text())['theme'] == 'amber')
            assert process.poll() is None and not calls
            wait_state(rpc, 'disabled')
            submit('/quit')
            await asyncio.to_thread(wait_for, lambda: mux('display-message', '-p', '#{pane_dead}').strip() == '1')
            exit_code = mux('display-message', '-p', '#{pane_dead_status}').strip()
            assert exit_code == '0', exit_code
            print(json.dumps(dict(tui_exit=int(exit_code), migration=True, restarted=True,
                                  local_cross_edit=True, denied_after_close=True,
                                  unverified_denied=True, live_theme_sync=True,
                                  ipc_after_network_off=True, provider_calls=len(calls))))
        finally:
            (out / 'terminal.txt').write_text(mux('capture-pane', '-p', check=False))
            mux('kill-server', check=False)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ['server', 'tui', 'out']:
        parser.add_argument(name, type=Path)
    parser.add_argument('--web-dir', type=Path, help='Also drive the packaged Panel in Chromium')
    args = parser.parse_args()
    asyncio.run(run(args.server.resolve(), args.tui.resolve(), args.out.resolve(), args.web_dir))
