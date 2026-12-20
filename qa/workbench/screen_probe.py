"""Continuous desktop sampling shared by X11 and Win32."""
from concurrent.futures import ThreadPoolExecutor
import json
import sys
from threading import Event
import time


def capture_drag(screen, press, drag_release, source, target):
    ready, armed, stop = Event(), Event(), Event()
    frames = []
    start = release = None

    def sample():
        first_hit = None
        try:
            while not stop.is_set():
                y = screen()
                stamp = time.monotonic_ns()
                frames.append([stamp, y])
                if len(frames) == 1:
                    ready.set()
                    armed.wait()
                if start is not None and stamp > start:
                    if first_hit is None and abs(y - target) <= 1:
                        first_hit = stamp
                    if release is not None:
                        deadline = first_hit if first_hit else start + 350_000_000
                        if stamp >= max(release, deadline) + 50_000_000:
                            return
                stop.wait(.004)
        finally:
            ready.set()

    with ThreadPoolExecutor(max_workers=1) as pool:
        task = pool.submit(sample)
        try:
            ready.wait()
            if task.done() or not frames:
                task.result()
            if frames[0][1] != source:
                raise RuntimeError('marker changed before injection')
            start = time.monotonic_ns()
            armed.set()
            press()
            release = drag_release()
            task.result()
        finally:
            stop.set()
            armed.set()
    return dict(start=start, release=release, frames=frames, source=source, target=target)


def drags(count, source, screen, move, press, drag_release):
    top = source - 60
    for phase in ('cold', 'warm'):
        for index in range(count):
            target = top + (150 if source < top + 105 else 60)
            move(source)
            event = capture_drag(screen, press, lambda: drag_release(target), source, target)
            print(json.dumps(dict(index=index, phase=phase, **event)), flush=True)
            source = event['frames'][-1][1]
            if not top <= source < top + 240:
                raise RuntimeError('lost marker')


def windows(handle, left, top, count, source):
    import ctypes
    from PIL import ImageGrab
    user = ctypes.windll.user32
    user.SetProcessDPIAware()
    user.GetForegroundWindow.restype = ctypes.c_void_p

    def active():
        if user.GetForegroundWindow() != handle:
            raise RuntimeError('fixture lost focus')

    def screen():
        active()
        image = ImageGrab.grab((left, top, left + 640, top + 320), all_screens=True)
        active()
        rows = [j for j in range(320) if all(r > 195 and g < 70 and b > 195 for r, g, b in
                (image.getpixel((i, j))[:3] for i in (120, 320, 520)))]
        return (rows[0] + rows[-1] + 1) // 2 if 4 <= len(rows) <= 8 else -1

    def move(y):
        active()
        if not user.SetCursorPos(left + 320, top + y):
            raise RuntimeError('cursor unavailable')

    def press():
        active()
        user.mouse_event(2, 0, 0, 0, 0)

    def release(y):
        try:
            time.sleep(.005)
            move(y)
            time.sleep(.018)
        finally:
            user.mouse_event(4, 0, 0, 0, 0)
        return time.monotonic_ns()

    drags(count, source, screen, move, press, release)


if __name__ == '__main__':
    windows(*map(int, sys.argv[1:]))
