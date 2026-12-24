"""Check the localized jump action in a separate, isolated short-window session."""
import json
from pathlib import Path
import sys
import time

from PIL import ImageGrab
from pywinauto import Desktop
import win32api
import win32con
import win32gui
import win32process

import desktop_light as light
import desktop_light_windows as windows
from desktop_light_fixture import save


sample = windows.sample


def check_scroll(gateway, child, server, shell, scene, out):
    sample(gateway, child, server, shell, scene, out)
    before = json.loads((out / 'after.json').read_text(encoding='utf-8'))
    hwnd = before['hwnd']
    window = Desktop(backend='uia').window(handle=hwnd)
    x, y, w, h = before['client']
    point = (x + w // 2, y + h // 2)
    left, top, right, bottom = before['work']

    def guard():
        if (child.poll() is not None or gateway.poll() is not None or child.pid != before['pid']
                or win32process.GetWindowThreadProcessId(hwnd)[1] != child.pid
                or win32gui.GetForegroundWindow() != hwnd or win32gui.IsIconic(hwnd)
                or not win32gui.IsWindowVisible(hwnd) or win32gui.GetWindowText(hwnd) != 'Aleph'
                or win32gui.ClientToScreen(hwnd, (0, 0)) != (x, y)
                or win32gui.GetClientRect(hwnd) != (0, 0, w, h)
                or not (left <= x and top <= y and x + w <= right and y + h <= bottom)
                or win32gui.GetAncestor(win32gui.WindowFromPoint(point), 2) != hwnd):
            raise ValueError('Lost the foreground window, its bounds or its owner')

    if not any(row['name'] == scene['title'] for row in before['rows']):
        raise ValueError('Missing fixture identity')
    guard()
    win32api.SetCursorPos(point)
    for trial in range(1, 5):
        guard()
        if win32api.GetCursorPos() != point:
            raise ValueError('Lost the foreground input point')
        win32api.mouse_event(win32con.MOUSEEVENTF_WHEEL, 0, 0, 120, 0)
        time.sleep(0.6)
        guard()
        rows = []
        for node in window.descendants():
            info = node.element_info
            if info.name or info.automation_id:
                box = node.rectangle()
                rows.append(dict(role=info.control_type, name=info.name, automation_id=info.automation_id,
                                 bounds=[box.left, box.top, box.width(), box.height()]))
        save(out / f'scroll-{trial}.json', rows)
        guard()
        frame = ImageGrab.grab((x, y, x + w, y + h), all_screens=True)
        guard()
        frame.save(out / f'scroll-{trial}.png')
        if any('跳到底部' in row['name'] for row in rows):
            return
    raise ValueError('No 跳到底部 in four scroll samples')


if __name__ == '__main__':
    windows.sample = check_scroll
    server, shell, out = map(Path, sys.argv[1:4])
    out.mkdir()
    windows.capture_raw(server.resolve(), shell.resolve(), out.resolve(), dict(light.SCENE, window=[1200, 560]), 'light')
