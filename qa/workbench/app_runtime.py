"""Observe the owned strategy probe. Exit 1 for incomplete evidence, 2 for unsupported."""
import argparse
import ctypes
import errno
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import sys
import time

import psutil
from PIL import Image, ImageChops

PROBE = 'application::tests::managed_strategy::application_managed_strategy_probe'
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
        width, height = image.size
        # Exclude the legend, heading, range input and footer of the strategy fixture.
        chart = image.convert('RGBA').crop((0, height * 2 // 5, width, height * 7 // 10))
        mask = Image.new('L', chart.size)
        pixels = getattr(chart, 'get_flattened_data', chart.getdata)()
        mask.putdata([255 if pixel == (110, 86, 207, 255) else 0 for pixel in pixels])
        require(mask.histogram()[255] >= 20, 'average curve missing')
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
    require(number(data['stall_requested']['max_ms']) == 500 and deadline['missed'] is True
            and number(deadline['deadline_ms']) == 100
            and times['stall_requested'] <= signal <= times['stall_signal']
            and signal + 100000 <= times['stall_deadline'] <= number(stop['stop_us'])
            <= times['force_stop'], 'stall timing')
    require(stop['executed'] is True and stop['reason'] is None and stop['reaped'] is True
            and stop['repeat'] is False and data['cleanup']['stop_verified'] is True
            and data['cleanup']['workspace_removed'] is True, 'stop or cleanup')
    require(data['requests']['complete'] is True and number(data['requests']['denied']) == 0,
            'request accounting')
    return dict(changed_curve_pixels=changed, size=before_size, startup_us=times['browser'] - times['launch'],
                input_frame_interval_us=stamps[7] - stamps[6], events=rows)


def private_bytes(process):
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
    handles = process.num_handles() if sys.platform == 'win32' else process.num_fds()
    row = dict(**identity(process), ppid=process.ppid(), handles_or_fds=handles,
               private_bytes=private_bytes(process), rss=process.memory_info().rss)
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


def supervise(command, out, timeout=32):
    errors = []
    report = dict(errors=errors, timeout=False, sample_gaps=[], peak_private_lower_bound=0,
                  memory_metric='phys_footprint' if sys.platform == 'darwin' else 'USS')
    known = set()
    measured = set()
    direct = set()
    with (out / 'probe.log').open('xb') as log, (out / 'samples.jsonl').open('x') as samples:
        started = time.monotonic()
        root = psutil.Popen(command, stdout=log, stderr=subprocess.STDOUT,
                            env=dict(os.environ, ALEPH_APP_QA_OUT=str(out / 'probe')))
        try:
            report['root'] = identity(root)
            while root.poll() is None:
                if time.monotonic() - started >= timeout:
                    break
                try:
                    known.update(root.children(recursive=True))
                except psutil.NoSuchProcess:
                    break
                rows = []
                for process in [root, *known]:
                    if not process.is_running():
                        continue
                    try:
                        row = sample(process)
                        rows.append(row)
                        measured.add(process)
                        if row['ppid'] == root.pid:
                            direct.add(process.pid)
                    except (psutil.Error, OSError) as exc:
                        status = state(process)
                        vanished = isinstance(exc, psutil.NoSuchProcess) or (
                            isinstance(exc, OSError) and exc.errno == errno.ESRCH)
                        if not vanished or status not in ('gone', psutil.STATUS_ZOMBIE):
                            raise RuntimeError(f'sample {process.pid}: {exc!r}') from exc
                        report['sample_gaps'].append(dict(**identity(process), status=status,
                            elapsed_us=int((time.monotonic() - started) * 1e6), error=repr(exc)))
                total = sum(r['private_bytes'] for r in rows if r['pid'] != root.pid)
                report['peak_private_lower_bound'] = max(report['peak_private_lower_bound'], total)
                samples.write(json.dumps(dict(elapsed_us=int((time.monotonic() - started) * 1e6),
                                              processes=rows)) + '\n')
                samples.flush()
                time.sleep(max(0, min(0.045, timeout - (time.monotonic() - started))))
        except Exception as exc:
            errors.append(repr(exc))
        finally:
            report['duration_us'] = int((time.monotonic() - started) * 1e6)
            if report['duration_us'] >= timeout * 1e6:
                report['timeout'] = True
                errors.append('external timeout')
            report['direct_children'] = sorted(direct)
            report['returncode'] = root.poll()
            if report['returncode'] != 0:
                errors.append(f"probe return code {report['returncode']}")
            if root.is_running():
                try:
                    known.update(root.children(recursive=True))
                except psutil.Error as exc:
                    errors.append(repr(exc))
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
                  limits=dict(memory_bytes=256 * 1024**2, startup_ms=5000, unresponsive_ms=2000,
                              max_instances=1),
                  limitations=['500ms stall with 100ms deadline does not test 2000ms policy',
                               'frozen ticks do not establish absence of hidden frames',
                               'zero denied requests does not establish network isolation',
                               'sampling gaps and short-lived descendants make resource totals lower bounds',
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
