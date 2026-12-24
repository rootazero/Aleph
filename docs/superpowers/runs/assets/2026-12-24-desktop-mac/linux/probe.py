"""Xvfb only. Reuse the checked-in West Lake fixture and XTest trial loop."""
import argparse
import base64
import contextlib
import json
import os
from pathlib import Path
import subprocess
import threading
import time

from Xlib import X, display
import pyatspi

from desktop_light import SCENE
import desktop_light_linux as linux
import sidebar_reverse_linux as reverse


def save(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + '\n')


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


class Guard:
    def __init__(self, qa, pid, shell, out):
        self.qa, self.pid, self.shell, self.out = qa, pid, shell, out
        self.x = display.Display()
        self.root = self.x.screen().root
        self.active = self.x.intern_atom('_NET_ACTIVE_WINDOW')
        self.owner = self.x.intern_atom('_NET_WM_PID')
        self.wid = None

    def __getattr__(self, name):
        return getattr(self.qa, name)

    def check(self, expected=None):
        proc = Path(f'/proc/{self.pid}')
        env = dict(p.split('=', 1) for p in (proc / 'environ').read_text().split('\0') if '=' in p)
        home = Path(env['ALEPH_HOME'])
        require((proc / 'exe').readlink() == self.shell and home.parent.parent == Path(os.environ['TMPDIR'])
                and home.parent.name.startswith('linuxqa-') and home == Path(env['HOME']).parent / 'aleph'
                and env['DISPLAY'] == os.environ['DISPLAY'], 'Wrong fixture identity')
        if not self.wid:
            self.wid = int(self.qa.one_window(self.pid), 0)
            self.window = self.x.create_resource_object('window', self.wid)
        window = self.window
        size = window.get_geometry()
        pos = self.root.translate_coords(window, 0, 0)
        rect = (pos.x, pos.y, size.width, size.height)
        require(window.get_full_property(self.owner, X.AnyPropertyType).value[0] == self.pid
                and window.get_attributes().map_state == X.IsViewable and min(pos.x, pos.y) >= 0
                and pos.x + size.width <= self.x.screen().width_in_pixels
                and pos.y + size.height <= self.x.screen().height_in_pixels, 'Wrong owner or clipped window')
        if expected:
            require(self.wid == expected['id'] and rect == tuple(expected[k] for k in ('x', 'y', 'width', 'height')),
                    'Window moved')
        focus = self.x.get_input_focus().focus
        require(self.root.get_full_property(self.active, X.AnyPropertyType).value[0] == self.wid
                and (focus == window or (hasattr(focus, 'query_tree') and focus.query_tree().parent == window)),
                'Lost focus')
        return rect

    def observe(self, pid, predicate, label, **kwargs):
        node = self.qa.observe(pid, predicate, label, **kwargs)
        if label != 'chat':
            return node
        guard = self

        class Chat:
            def queryAction(self):
                guard.check()
                return node.queryAction()
        return Chat()


@contextlib.contextmanager
def monitor(guard, scale, out):
    # Record the physical X11 row through the sidebar divider, independent of GTK's pre-paint frames.
    done = threading.Event()
    errors = []

    def collect():
        try:
            x = display.Display()
            win = x.create_resource_object('window', guard.wid)
            with (out / 'pixels.tsv').open('w') as log:
                prior = None
                while not done.is_set():
                    start = reverse.now()
                    row = win.get_image(0, 4 * scale, 270 * scale, 1, X.ZPixmap, 0xffffffff).data
                    stop = reverse.now()
                    require(len(row) == 270 * scale * 4, 'Expected XRGB8888')
                    print(start, stop, base64.b64encode(row).decode() if row != prior else '=', file=log)
                    prior = row
                    done.wait(.005)
            x.close()
        except Exception as error:
            errors.append(error)

    initial = reverse.Pointer
    thread = threading.Thread(target=collect)

    class CheckedPointer(initial):
        def click(self, box, edge=False):
            rect = guard.check(self.window)
            if not thread.is_alive():
                require(not errors, str(errors))
                thread.start()
                time.sleep(.08)
                guard.check(self.window)
            x, y, w, h = box
            sx, sy = reverse.screen_point(self.window, x + (2 if edge else w // 2), y + h // 2)
            require(rect[0] <= sx < rect[0] + rect[2] and rect[1] <= sy < rect[1] + rect[3], 'Outside client')
            return super().click(box, edge)

    reverse.Pointer = CheckedPointer
    try:
        yield
    finally:
        reverse.Pointer = initial
        done.set()
        if thread.ident:
            thread.join()
        require(not errors, str(errors))


def settings():
    home, = Path(os.environ['TMPDIR']).glob('linuxqa-*/home')
    config = home / '.config/gtk-4.0/settings.ini'
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text('[Settings]\ngtk-enable-animations=false\n')


def checks(guard, pid, shell, scale, out, reduced):
    chat = guard.observe(pid, lambda n: n.name == '打开聊天 ' + SCENE['title'], 'chat', timeout=35)
    window = linux._window(guard, pid, shell)
    wid = str(window['id'])
    frame = guard.observe(pid, lambda n: n.name == 'Aleph' and n.getRoleName() == 'frame', 'frame')
    guard.xdotool('windowactivate', '--sync', wid, 'windowsize', wid, str(1200 * scale), str(815 * scale),
                  'windowmove', wid, '40', '40')
    time.sleep(4)
    require(chat.queryAction().doAction(0), 'Cannot open chat')
    guard.observe(pid, lambda n: n.name == SCENE['messages'][-2]['text'], 'user message')
    time.sleep(2)
    window = linux._window(guard, pid, shell)
    size = frame.queryComponent().getExtents(pyatspi.WINDOW_COORDS)
    window.update(scale=linux._scale(window, size.width, size.height), origin=(size.x, size.y))
    require(window['scale'] == scale and (size.width, size.height) == (1200, 815), str(window))
    if reduced:
        button = guard.observe(pid, lambda n: n.name == '隐藏侧栏', 'sidebar')
        component = button.queryComponent()
        with monitor(guard, scale, out), (out / 'reduced.jsonl').open('x') as log:
            pointer = reverse.Pointer(window)
            for target in (7, 215) * 3:
                b = component.getExtents(pyatspi.WINDOW_COORDS)
                click = pointer.click((b.x, b.y, b.width, b.height))
                samples = []
                while reverse.now() - click['down'] < 750000:
                    start = reverse.now()
                    x = component.getExtents(pyatspi.WINDOW_COORDS).x
                    samples.append([start, reverse.now(), x])
                    time.sleep(.003)
                print(json.dumps(dict(target=target, initial=b.x, click=click, frames=samples,
                                      end=x, label=button.name, finish=reverse.now()), ensure_ascii=False),
                      file=log, flush=True)
                require(x == target, f'Reduced-motion endpoint {x} != {target}')
        return

    def act(label):
        button = guard.observe(pid, lambda n: n.name == label and n.getRoleName() == 'button', label)
        guard.check()
        require(button.queryAction().doAction(0), label)

    def resize(w, h):
        guard.check()
        guard.xdotool('windowsize', wid, str(w * scale), str(h * scale))

    def maximize(mode):
        guard.check()
        subprocess.run(['wmctrl', '-i', '-r', wid, '-b', mode + ',maximized_vert,maximized_horz'], check=True)

    def record(name, screenshot=True):
        time.sleep(1.6 if screenshot else .95)
        guard.check()
        data = linux.snapshot(guard, pid, shell)
        save(out / f'{name}.json', data)
        guard.check(data['window'])
        if screenshot:
            subprocess.run(['import', '-window', wid, out / f'{name}.png'], check=True, timeout=12)

    record('standard')
    maximize('add')
    record('maximized')
    maximize('remove')
    record('restored')
    resize(1200, 560)
    record('short')
    resize(1200, 815)
    record('tall')
    act('展开工作区')
    record('open')
    resize(980, 815)
    record('narrow')
    for i in range(1, 21):
        act('收起工作区')
        record(f'closed-{i:02d}', i == 1)
        act('展开工作区')
        record(f'reopened-{i:02d}', i == 1)
    resize(1200, 815)
    record('wide')
    act('收起工作区')
    record('final')
    # Positive control only after all bottom-follow checks have finished.
    x, y, w, h = guard.check()
    guard.xdotool('mousemove', str(x + w // 2), str(y + h // 2))
    for _ in range(6):
        guard.check()
        guard.xdotool('click', '4')
    record('up')


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('mode', choices=['capture', 'reverse', 'layout', 'reduced'])
    parser.add_argument('theme', choices=['light', 'dark'])
    parser.add_argument('out', type=Path)
    parser.add_argument('variant', choices=['release', 'diagnostic'])
    parser.add_argument('--repeats', type=int, default=4)
    args = parser.parse_args()
    out = args.out.resolve()
    out.mkdir()
    scale = int(os.environ['GDK_SCALE'])
    server = Path('release/aleph-server').resolve()
    shell = Path(args.variant, 'aleph-nsh-shell').resolve()
    reduced = args.mode == 'reduced'
    with linux.native_session(server, shell, out, SCENE, args.theme,
                              check_cancelled=settings if reduced else None) as (qa, proc, gateway, _):
        guard = Guard(qa, proc.pid, shell, out)
        if args.mode == 'capture':
            linux._sample(guard, proc, gateway, shell, out, SCENE)
        elif args.mode == 'reverse':
            with monitor(guard, scale, out):
                reverse.probe(guard, proc.pid, shell, out, args.repeats, False)
        else:
            checks(guard, proc.pid, shell, scale, out, reduced)


if __name__ == '__main__':
    main()
