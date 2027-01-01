"""Observe the owned strategy probe. Exit 1 for incomplete evidence, 2 for unsupported."""
import argparse
import ctypes
import errno
from itertools import groupby
import json
import os
from pathlib import Path
import platform
import queue
import re
import subprocess
import sys
import threading
import time

import psutil
from PIL import Image, ImageChops

PROBE = 'application::tests::managed_strategy::application_managed_strategy_probe'
STALL_MS = 3000
UNRESPONSIVE_MS = 2000
GAPS = ['isolation', 'network_guarantee', 'resource_limits', 'descendant_reaping']
EVENTS = ('support start experiment launch browser version frame frame pause resume '
          'stall_requested stall_signal stall_deadline force_stop requests cleanup').split()


def require(condition, message):
    if not condition:
        raise ValueError(message)


def number(value):
    require(type(value) is int and value >= 0, f'invalid counter or time {value!r}')
    return value


def curve_mask(path):
    with Image.open(path) as image:
        require(image.format == 'PNG', 'expected PNG')
        image.verify()
    with Image.open(path) as image:
        chart = image.convert('RGBA')
        pixels = getattr(chart, 'get_flattened_data', chart.getdata)()
        blue = [(i % chart.width, i // chart.width) for i, pixel in enumerate(pixels)
                if pixel == (20, 106, 194, 255)]
        # The price trace spans more consecutive rows than the legend or focus ring.
        rows = sorted({y for _, y in blue})
        runs = [[y for _, y in group] for _, group in groupby(
            enumerate(rows), lambda pair: pair[1] - pair[0])]
        require(bool(runs), 'missing close prices')
        plot = max(runs, key=len)
        top, bottom = plot[0], plot[-1]
        xs = [x for x, y in blue if top <= y <= bottom]
        left, right = min(xs), max(xs)
        width, height = right - left, bottom - top
        require(width > chart.width / 2 and height > 10, 'missing price trace')
        # Normalize against the fixed [1, 2, 3, 6] price range, independent of text and scale.
        for slot, price in enumerate((1, 2, 3, 6)):
            require(any(abs((x - left) / width - slot / 3) < .03 and
                        abs((bottom - y) / height - (price - 1) / 5) < .07
                        for x, y in blue), 'incorrect price trace')
        mask = Image.new('L', chart.size)
        points = []
        for i, pixel in enumerate(pixels):
            if pixel == (110, 86, 207, 255):
                x, y = i % chart.width, i // chart.width
                if top <= y <= bottom:
                    mask.putpixel((x, y), 255)
                    points.append(((x - left) / width, (bottom - y) / height))
        require(len(points) >= 20, 'average curve missing')
        if path.name == 'before.png':
            # Period three rises from 2 to 11/3 across the last third.
            require(all(.62 < x < 1.05 and abs(y - (x - 2/3 + .2)) < .07 for x, y in points)
                    and all(any(abs(x - slot) < .05 for x, _ in points)
                            for slot in (2/3, 5/6, 1)), 'incorrect three-period trace')
        else:
            require(all(abs(x - 1) < .05 and abs(y - .4) < .1 for x, y in points),
                    'incorrect four-period point')
        return image.size, mask


def validate(directory, rows, pid, children, duration_us):
    require([r['event'] for r in rows] == EVENTS, 'missing or unexpected event order')
    stamps = [number(r['elapsed_us']) for r in rows]
    require(stamps == sorted(stamps) and stamps[-1] <= duration_us, 'event clock')
    times = dict(zip(EVENTS, stamps))
    data = {r['event']: r['data'] for r in rows}
    require(all(data['support'][k] is False for k in
                ('isolated', 'offline', 'bounded', 'terminable', 'runnable'))
            and data['start']['unsupported'] is True
            and data['experiment']['qualified'] is False
            and data['experiment']['gaps'] == GAPS, 'unexpected policy')
    require(number(data['launch']['test_pid']) == pid and number(data['browser']['pid']) in children,
            'unobserved probe or browser')
    require(number(data['launch']['startup_budget_ms']) == 5000
            and times['browser'] - times['launch'] <= 5000000, 'startup budget')
    require(all(isinstance(data['version'][k], str) and data['version'][k].strip()
                for k in ('product', 'protocol')), 'browser version')
    frames = [r['data'] for r in rows if r['event'] == 'frame']
    for frame, name, period, mean in zip(frames, ('before.png', 'after.png'), (3, 4),
                                         ('3.66666667', '3')):
        # Last 3 and 4 closes of the fixed [1, 2, 3, 6] input.
        require(frame['png'] == name and number(frame['state']['period']) == period
                and frame['state']['mean'] == mean, 'incorrect strategy result')
    before_size, before = curve_mask(directory / 'before.png')
    after_size, after = curve_mask(directory / 'after.png')
    require(before_size == after_size, 'frame dimensions changed')
    changed = ImageChops.difference(before, after).histogram()[255]
    require(changed >= 20, 'unchanged curve')
    pause, resume = data['pause'], data['resume']
    require(0 < number(pause['begin']) == number(pause['end']) < number(resume['ticks'])
            and times['pause'] - times['frame'] >= 650000, 'pause or progress')
    require(resume['timed_out'] is False and resume['visibility'] in ('hidden', 'visible')
            and number(resume['budget_ms']) == 3000
            and 0 < number(resume['first_progress_us']) == number(resume['elapsed_us'])
            <= min(3000000, times['resume'] - times['pause']), 'resume timing')
    signal = number(data['stall_signal']['received_us'])
    deadline, stop = data['stall_deadline'], data['force_stop']
    requested = times['stall_requested']
    stop_us = number(stop['stop_us'])
    require(number(data['stall_requested']['max_ms']) == STALL_MS and deadline['missed'] is True
            and number(deadline['deadline_ms']) == UNRESPONSIVE_MS
            and requested <= signal <= times['stall_signal']
            and signal + UNRESPONSIVE_MS * 1000 <= times['stall_deadline'] <= stop_us
            and stop_us < requested + STALL_MS * 1000
            and stop_us <= times['force_stop'], 'stall timing')
    require(stop['executed'] is True and stop['reason'] is None and stop['reaped'] is True
            and stop['repeat'] is False and data['cleanup']['stop_verified'] is True
            and data['cleanup']['workspace_removed'] is True, 'stop or cleanup')
    require(data['requests']['complete'] is True and number(data['requests']['denied']) == 0,
            'request accounting')
    return dict(changed_curve_pixels=changed, size=before_size, startup_us=times['browser'] - times['launch'],
                input_frame_interval_us=stamps[7] - stamps[6], events=rows)


def private_bytes(process):
    if sys.platform == 'win32':
        return process.memory_info().private
    if sys.platform != 'darwin':
        return process.memory_full_info().uss
    # rusage_info_v0 starts with a 16-byte UUID. ri_phys_footprint is at byte 72.
    buf = (ctypes.c_uint64 * 64)()
    lib = ctypes.CDLL('/usr/lib/libproc.dylib', use_errno=True)
    if lib.proc_pid_rusage(process.pid, 0, ctypes.byref(buf)):
        raise OSError(ctypes.get_errno(), 'proc_pid_rusage')
    return buf[9]


def identity(process):
    return dict(pid=process.pid, created=process.create_time())


def sample(process):
    row = identity(process)
    handles = process.num_handles if sys.platform == 'win32' else process.num_fds
    for metric, read in [('ppid', process.ppid),
                         ('handles_or_fds', handles),
                         ('private_bytes', lambda: private_bytes(process)),
                         ('rss', lambda: process.memory_info().rss)]:
        try:
            row[metric] = read()
        except Exception as exc:
            exc.metric = metric
            raise
    if not process.is_running():
        raise psutil.NoSuchProcess(process.pid)
    return row


def state(process):
    try:
        return process.status() if process.is_running() else 'gone'
    except psutil.ZombieProcess:
        return psutil.STATUS_ZOMBIE
    except psutil.NoSuchProcess:
        return 'gone'


def save(path, data):
    path.write_text(json.dumps(data, indent=2), encoding='utf-8')


def collect_samples(root, started, stop, messages, snapshot, discover):
    pending = {}

    def send(kind, payload):
        while True:
            try:
                messages.put((kind, payload), timeout=.045)
                return
            except queue.Full:
                if stop.is_set():
                    return

    def measure(process, metric, read):
        key = (process, metric)
        try:
            result = read()
        except Exception as exc:
            now = time.monotonic()
            evidence = dict(**identity(process), elapsed_us=int((now - started) * 1e6),
                            metric=getattr(exc, 'metric', metric), error=repr(exc))
            try:
                status = state(process)
            except psutil.Error as status_error:
                evidence['status'] = repr(status_error)
                send('failure', evidence)
                return None
            evidence['status'] = status
            vanished = isinstance(exc, psutil.NoSuchProcess) or (
                isinstance(exc, OSError) and exc.errno == errno.ESRCH)
            # macOS can still report idle immediately after a failed exit-time read.
            if vanished and (status in ('gone', psutil.STATUS_ZOMBIE) or
                             now - pending.setdefault(key, now) < .15):
                send('gap', evidence)
            else:
                send('failure', evidence)
            return None
        pending.pop(key, None)
        return result

    try:
        while not stop.is_set():
            if discover:
                tree = measure(root, 'children', lambda: root.children(recursive=True))
                if tree:
                    snapshot(tree)
            else:
                rows = []
                for process in [root, *snapshot()]:
                    if stop.is_set():
                        return
                    if not process.is_running():
                        continue
                    row = measure(process, 'sample', lambda: sample(process))
                    if row is not None:
                        rows.append((process, row))
                send('rows', (int((time.monotonic() - started) * 1e6), rows))
            if stop.wait(.045):
                return
    except Exception as exc:
        send('failure', dict(pid=root.pid, error=repr(exc), metric='collector'))
    finally:
        send('done', None)


def supervise(command, out, timeout=32):
    errors = []
    report = dict(errors=errors, timeout=False, sample_gaps=[], peak_private_lower_bound=0)
    if sys.platform == 'win32':
        report['memory_metric'] = 'Windows private committed bytes'
        report['memory_metric_note'] = (
            'peak_private_lower_bound is the largest sampled sum across descendants, excluding the probe. '
            'It is a lower bound because sampling can miss peaks. Do not compare it with macOS '
            'phys_footprint or historical USS measurements.')
    else:
        report['memory_metric'] = 'phys_footprint' if sys.platform == 'darwin' else 'USS'
    discovered = set()
    lock = threading.Lock()

    def snapshot(tree=()):
        # Publish identities independently of metric collection. No OS calls under the lock.
        with lock:
            discovered.update(tree)
            return discovered.copy()

    measured = set()
    direct = set()
    with (out / 'probe.log').open('xb') as log, (out / 'samples.jsonl').open('x') as samples:
        started = time.monotonic()
        root = psutil.Popen(command, stdout=log, stderr=subprocess.STDOUT,
                            env=dict(os.environ, ALEPH_APP_QA_OUT=str(out / 'probe')))
        stop = threading.Event()
        messages = queue.Queue(maxsize=8)
        # Neither a blocked tree query nor a blocked metric may delay timeout cleanup.
        workers = [threading.Thread(target=collect_samples, daemon=True,
                                    args=(root, started, stop, messages, snapshot, discover))
                   for discover in (True, False)]
        try:
            report['root'] = identity(root)
            for worker in workers:
                worker.start()
            active = len(workers)
            drain_until = None
            while active:
                remaining = timeout - (time.monotonic() - started)
                if remaining <= 0:
                    break
                if drain_until is None and root.poll() is not None:
                    stop.set()
                    drain_until = time.monotonic() + .15
                if drain_until is not None and time.monotonic() >= drain_until:
                    errors.append('collector still blocked after probe exit')
                    break
                try:
                    kind, payload = messages.get(timeout=min(.045, remaining))
                except queue.Empty:
                    continue
                if kind == 'done':
                    active -= 1
                elif kind == 'failure':
                    report['sample_failure'] = payload
                    errors.append(f"sample {payload['pid']}: {payload['error']}")
                    break
                elif kind == 'gap':
                    report['sample_gaps'].append(payload)
                elif kind == 'rows':
                    elapsed_us, batch = payload
                    rows = [row for _, row in batch]
                    measured.update(p for p, _ in batch)
                    direct.update(r['pid'] for r in rows if r['ppid'] == root.pid)
                    total = sum(r['private_bytes'] for r in rows if r['pid'] != root.pid)
                    report['peak_private_lower_bound'] = max(report['peak_private_lower_bound'], total)
                    samples.write(json.dumps(dict(elapsed_us=elapsed_us, processes=rows)) + '\n')
                    samples.flush()
        except Exception as exc:
            errors.append(repr(exc))
        finally:
            stop.set()
            report['duration_us'] = int((time.monotonic() - started) * 1e6)
            if report['duration_us'] >= timeout * 1e6:
                report['timeout'] = True
                errors.append('external timeout')
            report['direct_children'] = sorted(direct)
            report['returncode'] = root.poll()
            if report['returncode'] != 0:
                errors.append(f"probe return code {report['returncode']}")
            known = snapshot()
            live = [p for p in [root, *known] if p.is_running()]
            report['observed_children'] = [identity(p) for p in known]
            if not direct or (known | {root}) - measured:
                errors.append('missing process samples')
            try:
                report['at_exit'] = [dict(**identity(p), status=state(p)) for p in live]
                save(out / 'exit.json', report)
                if report['returncode'] is not None and live:
                    _, live = psutil.wait_procs(live, timeout=2)
                if live:
                    errors.append('processes alive at end')
                report['before_cleanup'] = [dict(**identity(p), status=state(p)) for p in live]
                save(out / 'end.json', report)
            finally:
                for process in live:
                    try:
                        if state(process) not in ('gone', psutil.STATUS_ZOMBIE):
                            process.kill()
                    except psutil.NoSuchProcess:
                        pass
                    except psutil.Error as exc:
                        errors.append(repr(exc))
                _, survivors = psutil.wait_procs(live, timeout=5)
                report['survivors'] = [identity(p) for p in survivors]
    return report


def executable(path):
    path = Path(path).resolve(strict=True)
    require(path.is_file() and os.access(path, os.X_OK), f'not executable: {path}')
    return path


def find_probe(probe, out):
    if not probe:
        command = ['cargo', 'test', '--locked', '-p', 'aleph-browser-provider', '--lib',
                   '--no-run', '--message-format=json']
        with (out / 'cargo.log').open('xb') as log:
            result = subprocess.run(command, stdout=subprocess.PIPE, stderr=log, check=True,
                                    encoding='utf-8', timeout=900,
                                    env=dict(os.environ, RUSTC_WRAPPER='', CARGO_BUILD_JOBS='2',
                                             CARGO_PROFILE_TEST_DEBUG='0', CARGO_PROFILE_DEV_DEBUG='0',
                                             CARGO_INCREMENTAL='0'))
        artifacts = [record['executable'] for record in map(json.loads, result.stdout.splitlines())
                     if record['reason'] == 'compiler-artifact' and record['profile']['test']
                     and record['target']['name'] == 'aleph_browser_provider'
                     and 'lib' in record['target']['kind'] and record.get('executable')]
        require(len(artifacts) == 1, 'expected exactly one provider library test')
        probe = artifacts[0]
    path = executable(probe)
    require(re.fullmatch(r'aleph_browser_provider-[0-9a-f]+(?:\.exe)?', path.name),
            'expected provider library test binary')
    return path


def exit_code(report):
    return 1 if report['errors'] else 2


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--host', choices=('windows', 'macos'), required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--probe', type=Path)
    args = parser.parse_args(argv)
    out = args.out.absolute()
    try:
        require(sys.platform == {'windows': 'win32', 'macos': 'darwin'}[args.host], 'wrong host')
        out.mkdir(parents=True, exist_ok=False)
    except (ValueError, OSError) as exc:
        print(exc, file=sys.stderr)
        return 1
    report = dict(host=platform.platform(), errors=[], qualification='unsupported', reasons=GAPS,
                  limits=dict(memory_bytes=256 * 1024**2, startup_ms=5000, unresponsive_ms=UNRESPONSIVE_MS,
                              max_instances=1),
                  limitations=['a finite scripted stall cannot establish termination of arbitrary workloads',
                               'frozen ticks do not establish absence of hidden frames',
                               'zero denied requests does not establish network isolation',
                               'sampling gaps and short-lived descendants make resource totals lower bounds',
                               'blocked tree queries can miss descendants, even with independent metric collection',
                               'sampled descendants cannot establish containment or resource limits'])
    try:
        report['chrome'] = str(executable(os.environ['ALEPH_BROWSER_LIVE_CHROME_PATH']))
        command = [str(find_probe(args.probe, out)), PROBE, '--exact', '--ignored', '--nocapture',
                   '--test-threads=1']
        report['command'] = command
        report.update(supervise(command, out))
        directory = out / 'probe'
        rows = [json.loads(line) for line in (directory / 'events.jsonl').read_text(
            encoding='utf-8').splitlines()]
        report['experiment'] = validate(directory, rows, report['root']['pid'],
                                        report['direct_children'],
                                        report['duration_us'])
    except Exception as exc:
        report['errors'].append(repr(exc))
    report['observation'] = 'incomplete' if report['errors'] else 'complete'
    save(out / 'report.json', report)
    print(report['observation'], report['qualification'], out / 'report.json')
    return exit_code(report)


if __name__ == '__main__':
    sys.exit(main())
