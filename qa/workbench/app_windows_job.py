"""Measure the fixed strategy probe in a Windows job. Complete evidence still exits 2."""
import argparse
import ctypes as c
from ctypes import wintypes as w
from io import BytesIO
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
import time

from PIL import Image

import app_runtime as runtime
from app_runtime import require

LIMIT = 256 * 1024**2
FLAGS = 0x200 | 0x2000  # JOB_MEMORY | KILL_ON_JOB_CLOSE
TIMEOUT = 35
NATURAL_SECONDS = 2
DRAIN_SECONDS = 3
CLEANUP_SECONDS = 1
CLEANUP_RETRIES = 20
STOP_CODE = 123
# The gate is the first job member. It cannot spawn the probe before assignment.
GATE = '''import subprocess, sys
if sys.stdin.buffer.readline() != b'start\\n':
    sys.exit(1)
sys.exit(subprocess.call(sys.argv[1:]))
'''


def windows_host():
    return sys.platform == 'win32' and c.sizeof(c.c_void_p) == 8


class Basic(c.Structure):
    _fields_ = [('times', c.c_int64 * 2), ('flags', w.DWORD), ('low', c.c_size_t),
                ('high', c.c_size_t), ('count', w.DWORD), ('affinity', c.c_size_t),
                ('priority', w.DWORD), ('schedule', w.DWORD)]


class Extended(c.Structure):
    _fields_ = [('basic', Basic), ('io', c.c_uint64 * 6), ('process_limit', c.c_size_t),
                ('cap', c.c_size_t), ('peak_process', c.c_size_t), ('peak_job', c.c_size_t)]


class Members(c.Structure):
    _fields_ = [('assigned', w.DWORD), ('length', w.DWORD), ('ids', c.c_size_t * 256)]


class Accounting(c.Structure):
    _fields_ = [('times', c.c_int64 * 4), ('faults', w.DWORD), ('total', w.DWORD),
                ('active', w.DWORD), ('terminated', w.DWORD)]


class Job:
    def __init__(self):
        require(c.sizeof(Extended) == 144 and Extended.cap.offset == 120, 'job ABI')
        kernel = c.WinDLL('kernel32', use_last_error=True)

        def api(name, result, *args):
            function = getattr(kernel, name)
            function.argtypes = args
            function.restype = result

            def checked(*values):
                value = function(*values)
                if not value:
                    raise c.WinError(c.get_last_error())
                return value
            return checked

        create = api('CreateJobObjectW', w.HANDLE, c.c_void_p, w.LPCWSTR)
        set_info = api('SetInformationJobObject', w.BOOL, w.HANDLE, c.c_int, c.c_void_p, w.DWORD)
        self.query = api('QueryInformationJobObject', w.BOOL, w.HANDLE, c.c_int,
                         c.c_void_p, w.DWORD, c.c_void_p)
        self.bind = api('AssignProcessToJobObject', w.BOOL, w.HANDLE, w.HANDLE)
        self.terminate = api('TerminateJobObject', w.BOOL, w.HANDLE, w.UINT)
        self.release = api('CloseHandle', w.BOOL, w.HANDLE)
        self.handle = create(None, None)
        try:
            info = Extended()
            info.basic.flags = FLAGS
            info.cap = LIMIT
            set_info(self.handle, 9, c.byref(info), c.sizeof(info))
        except BaseException:
            self.close()
            raise

    def assign(self, handle):
        self.bind(self.handle, handle)

    def stop(self):
        self.terminate(self.handle, STOP_CODE)

    def close(self):
        self.release(self.handle)

    def sample(self):
        members, counts, info = Members(), Accounting(), Extended()
        for kind, data in ((3, members), (1, counts), (9, info)):
            self.query(self.handle, kind, c.byref(data), c.sizeof(data), None)
        require(info.basic.flags == FLAGS and info.cap == LIMIT, 'job limits changed')
        require(members.length <= len(members.ids), 'invalid job list')
        return dict(members=list(members.ids[:members.length]), assigned=members.assigned,
                    active=counts.active, peak=info.peak_job)


def checked_stat(path):
    entry = path.lstat()
    require(not stat.S_ISLNK(entry.st_mode) and not getattr(entry, 'st_file_attributes', 0)
            & stat.FILE_ATTRIBUTE_REPARSE_POINT, f'link or reparse point: {path}')
    return entry


def check_owner(path, owner):
    require(os.path.samestat(checked_stat(path), owner), f'replaced directory: {path}')


def evidence(directory, name):
    try:
        checked_stat(directory)
        path = directory / name
        entry = checked_stat(path)
    except FileNotFoundError:
        return None
    require(stat.S_ISREG(entry.st_mode) and entry.st_nlink == 1, f'unsafe evidence: {path}')
    with path.open('rb') as stream:
        require(os.path.samestat(entry, os.fstat(stream.fileno())), 'evidence changed')
        return stream.read()


def preserve(directory, out):
    for name in ('events.jsonl', 'before.png', 'after.png'):
        content = evidence(directory, name)
        if content is not None:
            with (out / name).open('xb') as stream:
                stream.write(content)


def empty(sample):
    return not (sample['active'] or sample['members'] or sample['assigned'])


def observe(job, out, owner, command, env, kill, report):
    started = time.monotonic()
    samples = report['samples']
    check_owner(out, owner)
    root = Path(tempfile.mkdtemp(dir=out))
    private = checked_stat(root)
    directory = root / 'probe'
    env['ALEPH_APP_QA_OUT'] = str(directory)

    def sample():
        snapshot = job.sample()
        snapshot['seconds'] = time.monotonic() - started
        samples.append(snapshot)
        report['job_peak_bytes'] = max(report.get('job_peak_bytes', 0), snapshot['peak'])
        return snapshot

    def wait_empty(key, deadline):
        while True:
            report[key] = sample()
            remaining = deadline - time.monotonic()
            if empty(report[key]):
                return remaining >= 0
            if remaining <= 0:
                return False
            time.sleep(min(.02, remaining))

    def owned():
        check_owner(out, owner)
        check_owner(root, private)

    proc = None
    assigned = False
    try:
        require(empty(sample()), 'job not empty at start')
        with (out / 'probe.log').open('xb') as log:
            proc = subprocess.Popen([sys.executable, '-I', '-S', '-c', GATE, *command],
                                    stdin=subprocess.PIPE, stdout=log, stderr=subprocess.STDOUT, env=env)
        report['gate_pid'] = proc.pid
        job.assign(int(proc._handle))
        assigned = True
        require(sample()['members'] == [proc.pid], 'gate not alone in job')
        owned()
        proc.stdin.write(b'start\n')
        proc.stdin.close()
        while proc.poll() is None:
            require(time.monotonic() - started < TIMEOUT, 'probe timeout')
            participants = set()
            if kill:
                owned()
                content = evidence(directory, 'events.jsonl') or b''
                rows = [json.loads(line) for line in content.split(b'\n')[:-1]]
                if any(row['event'] == 'frame' for row in rows):
                    require([row['event'] for row in rows[:7]] == runtime.EVENTS[:7], 'frame order')
                    browser = runtime.number(rows[4]['data']['pid'])
                    participants = {proc.pid, runtime.number(rows[3]['data']['test_pid']), browser}
            current = sample()
            if len(participants) == 3 and participants.issubset(current['members']):
                report['kill_live_browser'] = browser
                report['before_stop'] = current
                break
            time.sleep(.03)
        report['root_exit'] = proc.poll()
        report['duration_us'] = int((time.monotonic() - started) * 1e6)
        require(report['duration_us'] <= TIMEOUT * 1e6, 'probe timeout')
        if not kill and report['root_exit'] == 0:
            deadline = time.monotonic() + NATURAL_SECONDS
            report['natural_drain_on_time'] = wait_empty('before_stop', deadline)
            require(report['natural_drain_on_time'], 'job did not drain naturally within 2s')
        elif 'before_stop' not in report:
            report['before_stop'] = sample()
    finally:
        try:
            if proc is not None and not assigned:
                proc.kill()
            stop_started = time.monotonic()
            job.stop()
            if proc is not None:
                try:
                    report['exit_after_stop'] = proc.wait(timeout=6)
                except subprocess.TimeoutExpired as exc:
                    report['errors'].append(repr(exc))
            deadline = time.monotonic() + DRAIN_SECONDS
            report['drained_on_time'] = wait_empty('after_stop', deadline)
            report['stop_ms'] = (time.monotonic() - stop_started) * 1000
            report['drained'] = empty(report['after_stop'])
            require(report['drained'], 'job did not drain')
            if not report['drained_on_time']:
                report['errors'].append('job drained after deadline')
        finally:
            if proc is not None and not proc.stdin.closed:
                proc.stdin.close()
            owned()
            preserve(directory, out)
        cleanup_private(root, owned, report)

    if report['errors']:
        return
    require(0 < report['job_peak_bytes'] <= LIMIT, 'invalid system job peak')
    content = evidence(out, 'events.jsonl')
    require(content and (kill or content.endswith(b'\n')), 'missing or truncated events')
    rows = [json.loads(line) for line in content.split(b'\n')[:-1]]
    report['events'] = [row['event'] for row in rows]
    pid = runtime.number(rows[3]['data']['test_pid'])
    browser = runtime.number(rows[4]['data']['pid'])
    members = {pid for snapshot in samples for pid in snapshot['members']} - {proc.pid}
    require(pid in members and browser in members and browser != pid, 'probe or browser outside job')
    if kill:
        frame = evidence(out, 'before.png')
        require(rows[6]['data']['png'] == 'before.png' and frame, 'missing first frame screenshot')
        with Image.open(BytesIO(frame), formats=['PNG']) as image:
            image.verify()
        with Image.open(BytesIO(frame), formats=['PNG']) as image:
            image.load()
        require(report.get('kill_live_browser') == browser and report['root_exit'] is None
                and report['exit_after_stop'] == STOP_CODE, 'missing live frame stop')
    else:
        require(report['root_exit'] == report['exit_after_stop'] == 0, 'probe failed')
        report['experiment'] = runtime.validate(out, rows, pid, members, report['duration_us'])


def cleanup_private(root, owned, report):
    started = time.monotonic()
    deadline = started + CLEANUP_SECONDS
    report['cleanup_retries'] = 0
    try:
        for attempt in range(CLEANUP_RETRIES + 1):
            require(time.monotonic() < deadline, 'cleanup deadline exceeded')
            owned()
            # A partial removal can leave a different tree on each attempt.
            for parent, dirs, files in os.walk(root, onerror=raise_walk_error):
                for name in dirs + files:
                    checked_stat(Path(parent) / name)
            owned()
            require(time.monotonic() < deadline, 'cleanup deadline exceeded')
            report['cleanup_retries'] = attempt
            try:
                shutil.rmtree(root)
            except OSError as exc:
                remaining = deadline - time.monotonic()
                if (getattr(exc, 'winerror', None) != 32 or attempt == CLEANUP_RETRIES
                        or remaining <= .05):
                    raise
                time.sleep(.05)
            else:
                report['cleaned'] = True
                return
    finally:
        report['cleanup_ms'] = (time.monotonic() - started) * 1000
        if report['cleaned'] and report['cleanup_ms'] > CLEANUP_SECONDS * 1000:
            report['errors'].append('cleanup completed after deadline')


def raise_walk_error(error):
    raise error


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument('--probe', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--stop-after-frame', action='store_true')
    try:
        args = parser.parse_args(argv)
    except SystemExit as exc:
        return 1 if exc.code else 0
    out = args.out.absolute()
    try:
        require(windows_host(), 'requires 64-bit Windows')
        for parent in reversed(out.parents):
            if parent.exists():
                checked_stat(parent)
        out.mkdir(parents=True, exist_ok=False)
        owner = checked_stat(out)
    except (OSError, ValueError) as exc:
        print(exc, file=sys.stderr)
        return 1
    report = dict(errors=[], qualification='unsupported', qualified=False, reasons=runtime.GAPS,
                  memory_limit_bytes=LIMIT, samples=[], stop_after_frame=args.stop_after_frame,
                  scope='Python gate + fixed probe + browser tree', drained=False, cleaned=False)
    try:
        env = os.environ.copy()
        chrome = 'ALEPH_BROWSER_LIVE_CHROME_PATH'
        env[chrome] = report['chrome'] = str(runtime.executable(env[chrome]))
        probe = runtime.find_probe(args.probe, out)
        require(probe.suffix == '.exe', 'expected Windows test executable')
        command = [str(probe), runtime.PROBE, '--exact', '--ignored', '--nocapture', '--test-threads=1']
        report['command'] = command
        job = Job()
        try:
            observe(job, out, owner, command, env, args.stop_after_frame, report)
        finally:
            job.close()
    except Exception as exc:
        while exc is not None:
            report['errors'].append(repr(exc))
            exc = exc.__context__
    report['observation'] = 'incomplete' if report['errors'] else 'complete'
    try:
        check_owner(out, owner)
        with (out / 'job.json').open('x', encoding='utf-8') as stream:
            json.dump(report, stream, indent=2)
    except (OSError, ValueError) as exc:
        print(exc, file=sys.stderr)
        return 1
    print(report['observation'], report['qualification'], out / 'job.json')
    return runtime.exit_code(report)


if __name__ == '__main__':
    sys.exit(main())
