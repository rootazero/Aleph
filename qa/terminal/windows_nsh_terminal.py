"""Exercise native Windows NSH Terminal input through a paired loopback Core."""

import asyncio
import json
from pathlib import Path
import runpy
import subprocess

from provider_lifecycle import connected


async def observe_output(port, ticket):
    async with connected('127.0.0.1', port, {
        'client_info': {'name': 'desktop-terminal-observer'},
        'bootstrap_ticket': ticket,
        'device_id': 'desktop-terminal-observer',
    }) as client:
        sessions = (await client.result('pty.list'))['sessions']
        assert len(sessions) == 1, 'expected the single native Terminal session'
        session = {'session_id': sessions[0]['session_id']}
        async with asyncio.timeout(15):
            while True:
                snapshot = await client.result('pty.attach', session)
                rows = snapshot['patch'].get('rows', [])
                if any(''.join(run['text'] for run in row['runs']).strip() == 'DESKTOP_PTY_QA' for row in rows):
                    return
                await asyncio.sleep(0.2)


def replay(shell, root, env, port, operator, observer, out):
    from pywinauto import Desktop, timings
    import win32con
    import win32gui
    import win32process

    settings = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'nsh_prefs' / 'windows-settings.py'))
    until = settings['until']
    uia_descendants = settings['uia_descendants']
    timings.Timings.fast()
    origin = f'http://127.0.0.1:{port}'
    with (out / 'desktop.log').open('w') as shell_log:
        child = subprocess.Popen([str(shell), '--connect', origin], cwd=root, env=env,
                                 stdout=shell_log, stderr=subprocess.STDOUT)
        try:
            desktop = Desktop(backend='uia')
            window = until(lambda: next((candidate for candidate in desktop.windows(process=child.pid)
                                         if candidate.window_text() == 'Aleph'), None),
                           'Win32 NSH shell', timeout=45)
            labels = {'Open Terminal': '打开终端', 'New terminal': '新建终端', 'Terminal input': '终端输入',
                      'Close workspace': '关闭工作区', 'Open workspace': '打开工作区'}

            def find(name, control_type=None):
                candidates = {name, labels.get(name, name)}
                return next((node for node in uia_descendants(window, control_type)
                             if node.element_info.name in candidates), None)

            def wait(name):
                return until(lambda: find(name), f'Win32 NSH {name}')

            def click(name):
                control = wait(name)
                if control.element_info.control_type == 'TabItem':
                    control.select()
                else:
                    control.invoke()

            settings['pair_desktop'](window, operator, wait, click, find)
            click('Aleph Hub')
            click('Open Terminal')
            terminal_tab = wait('Open Terminal').rectangle()
            new_terminal = wait('New terminal').rectangle()
            click('New terminal')

            def ready_input():
                edit = find('Terminal input', 'Edit')
                return edit if edit and edit.is_enabled() else None

            editor = until(ready_input, 'enabled native Terminal input')
            assert new_terminal.top >= terminal_tab.bottom and new_terminal.right <= editor.rectangle().left
            assert not find('Close workspace') and not find('Open workspace')
            point = editor.rectangle().mid_point()
            handles = []
            win32gui.EnumChildWindows(window.handle, lambda handle, _: handles.append(handle) or True, None)

            def contains_editor(handle):
                left, top, right, bottom = win32gui.GetWindowRect(handle)
                return (win32process.GetWindowThreadProcessId(handle)[1] == child.pid
                        and win32gui.GetClassName(handle) == 'NshWindow'
                        and left <= point.x < right and top <= point.y < bottom)

            panel = next((handle for handle in reversed(handles) if contains_editor(handle)), None)
            assert panel is not None, 'native Terminal Panel child window not found'
            x, y = win32gui.ScreenToClient(panel, (point.x, point.y))
            position = (y << 16) | x
            win32gui.PostMessage(panel, win32con.WM_LBUTTONDOWN, win32con.MK_LBUTTON, position)
            win32gui.PostMessage(panel, win32con.WM_LBUTTONUP, 0, position)
            # Post a burst to the owned child so native edits can outrun a JS render.
            command = "[Console]::WriteLine(('DESKTOP_PTY_' + 'QA'))"
            for character in command:
                win32gui.PostMessage(panel, win32con.WM_CHAR, ord(character), 1)
            until(lambda: editor.iface_value.CurrentValue == command, 'native Terminal command entered')
            win32gui.PostMessage(panel, win32con.WM_KEYDOWN, win32con.VK_RETURN, 0x001C0001)
            win32gui.PostMessage(panel, win32con.WM_KEYUP, win32con.VK_RETURN, 0xC01C0001)
            until(lambda: editor.iface_value.CurrentValue == '', 'native Terminal command submitted')
            asyncio.run(observe_output(port, observer))
            (out / 'desktop.json').write_text(json.dumps({
                'host': 'win32-nsh', 'transport': 'paired-loopback', 'terminal_input': True, 'terminal_layout': 'sidebar',
            }), encoding='utf-8')
        finally:
            settings['stop'](child)
