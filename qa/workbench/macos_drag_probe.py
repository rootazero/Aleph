"""Diagnostic only. Serialize strip sampling with input in the second batch."""
import argparse
from contextlib import contextmanager, nullcontext
import json
from math import ceil
from pathlib import Path
import platform
import sys
import tempfile
import threading
from unittest.mock import patch

import adaptive
import metrics


@contextmanager
def delay_strip(panel):
    moved = threading.Event()
    first = True
    strip, mouse = panel.strip, panel.mouse

    def sample(*args):
        nonlocal first
        # capture_drag validates the source before arming the sampling thread.
        if not first and not moved.wait(2):
            raise TimeoutError('未完成拖拽移动，终止截图')
        first = False
        return strip(*args)

    def send(kind, x, y, held=False):
        mouse(kind, x, y, held)
        if kind == 0x200 and held:
            moved.set()

    with patch.object(panel, 'strip', sample), patch.object(panel, 'mouse', send):
        yield


def summary(rows):
    intervals = {name: [] for name in ('press', 'move', 'visible', 'total')}
    wrong = dropped = 0
    for row in rows:
        start, end = row['start_ms'], row['visible_ms']
        press, move = row['pressed_ns'] / 1e6, row['move_ns'] / 1e6
        intervals['press'].append(press - start)
        intervals['move'].append(move - press)
        intervals['visible'].append(end - move)
        intervals['total'].append(end - start)
        frames = metrics.measure(dict(row, start=start * 1e6))
        wrong += frames['wrong']
        dropped += frames['dropped']
    result = dict(n=len(rows), wrong=wrong, dropped=dropped)
    for name, values in intervals.items():
        values.sort()
        result[name] = dict(p50_ms=values[ceil(len(values) / 2) - 1] if values else None,
                            p95_ms=metrics.p95(values))
    return result


class DragComplete(Exception):
    pass


def batch(folder, binaries, build, experiment):
    folder.mkdir()
    run = dict(diagnostic=True, run=folder.name, revision=build['revision'], rows=[], errors=[],
               conditions=dict(host='macos', device=platform.node()))
    drags = adaptive.MacPanel.drags

    def only_drags(panel):
        drag = panel.drag

        def checked_drag(*args):
            with delay_strip(panel) if experiment else nullcontext():
                position = drag(*args)
            if run['errors']:
                raise RuntimeError('拖拽未完整完成')
            return position

        with patch.object(panel, 'drag', checked_drag):
            drags(panel)
        panel.check()
        raise DragComplete(panel.gateway)

    try:
        with patch.object(adaptive, 'LOAD', dict(adaptive.LOAD, cold=0)), \
                patch.object(adaptive.MacPanel, 'drags', only_drags):
            adaptive.session(binaries / 'aleph-server', binaries / 'aleph-nsh-shell', build, None, folder, run)
    except DragComplete as complete:
        gateway, = complete.args
        if gateway.returncode != 0:
            raise RuntimeError(f'Gateway 退出码 {gateway.returncode}')
        if run['errors'] or len(run['rows']) != 100:
            raise RuntimeError('拖拽未完整完成')
        return summary(run['rows'])
    finally:
        adaptive.save(folder / 'diagnostic.json', run)
    raise RuntimeError('未执行拖拽')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('archive', type=Path)
    args = parser.parse_args()
    root = adaptive.ROOT / 'target/qa'
    release = args.archive.resolve()
    source = release / 'source'
    if (sys.platform != 'darwin' or adaptive.LOAD['drag'] != 100 or not release.is_relative_to(root)
            or not source.is_dir() or source.is_symlink()):
        raise ValueError('需要当前工作树 target/qa 下完整的 macOS 生产归档')
    revision = adaptive.resolve((release / 'archive.commit').read_text().strip())
    adaptive.archive(revision, release)
    build = adaptive.mac_build(source, revision, None)
    out = Path(tempfile.mkdtemp(prefix='drag-diagnostic-', dir=root))
    print(out, flush=True)
    adaptive.save(out / 'diagnostic.json', dict(diagnostic=True, build=build, observer=adaptive.mac_observer(),
                  preflight=adaptive.mac.probe()('preflight')))
    adaptive.mac.verify_ocr()
    results = {'diagnostic': True}
    for name in ('control', 'serialized'):
        if adaptive.mac_build(source, revision, None) != build:
            raise ValueError('归档已变化')
        results[name] = batch(out / name, source / 'target/release', build, name == 'serialized')
        adaptive.save(out / 'summary.json', results)
    print(json.dumps(results, indent=2))


if __name__ == '__main__':
    main()
