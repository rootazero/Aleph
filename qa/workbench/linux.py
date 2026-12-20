"""X11 probe for an isolated nsh run window, in client coordinates."""
import json
import subprocess as sp
import sys
import time

from PIL import ImageGrab
from screen_probe import drags as run_drags


def main(pid, title, drags, shot):
    if not title.startswith('WB'):
        raise ValueError('fixture title required')
    rows = sp.check_output(['wmctrl', '-lp'], text=True).splitlines()
    window, = [line.split()[0] for line in rows if line.split()[2] == pid and line.endswith(' ' + title)]

    def xdo(*args):
        return sp.check_output(['xdotool', *map(str, args)], text=True, timeout=5).strip()

    xdo('windowactivate', '--sync', window)
    geometry = dict(row.split('=') for row in xdo('getwindowgeometry', '--shell', window).splitlines())
    x, y = int(geometry['X']), int(geometry['Y'])
    if int(geometry['WIDTH']) < 640 or int(geometry['HEIGHT']) < 320:
        raise ValueError('fixture clipped')

    def active():
        if int(xdo('getactivewindow')) != int(window, 16):
            raise RuntimeError('fixture lost focus')

    def screen():
        active()
        image = ImageGrab.grab((x, y, x + 640, y + 320), xdisplay=None)
        rows = [j for j in range(320) if all(r > 195 and g < 70 and b > 195 for r, g, b in
                (image.getpixel((i, j))[:3] for i in (120, 320, 520)))]
        return image, (rows[0] + rows[-1] + 1) // 2 if 4 <= len(rows) <= 8 else -1

    image, source = screen()
    if source < 60:
        raise RuntimeError('missing screen marker')
    image.save(shot)
    top = source - 60
    for action in ['Escape', 'Tab', 'space']:
        active()
        xdo('mousemove', '--window', window, 65, top - 20, 'click', 1)
        for key in [*'zhongguo', action]:
            active()
            xdo('key', key)
            time.sleep(.055)
        print(json.dumps(dict(ime=action, ns=time.monotonic_ns())), flush=True)
    def move(row):
        active()
        xdo('mousemove', '--window', window, 320, row)

    def press():
        active()
        xdo('mousedown', 1)

    def release(row):
        try:
            time.sleep(.005)
            move(row)
            time.sleep(.018)
        finally:
            xdo('mouseup', 1)
        return time.monotonic_ns()

    run_drags(int(drags), source, lambda: screen()[1], move, press, release)


if __name__ == '__main__':
    main(*sys.argv[1:])
