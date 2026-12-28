"""Sample one local macOS build. Usage: build_guard.py NEW_DIRECTORY COMMAND ..."""
from contextlib import suppress
import json
import os
from pathlib import Path
import re
import signal
import subprocess as sp
import sys
import time

COMPILERS = {'rustc', 'cargo', 'rustdoc', 'clang', 'clang++', 'ld', 'rust-lld',
             'swiftc', 'swift-frontend', 'nsh', 'graphify', 'cc1', 'cc1plus'}


def output(*cmd):
    return sp.check_output(cmd, text=True, errors='replace', timeout=2)


def metrics():
    pressure = int(output('sysctl', '-n', 'kern.memorystatus_vm_pressure_level'))
    free = int(re.search(r'(\d+)%', output('memory_pressure', '-Q'))[1])
    swap = float(re.search(r'used = ([\d.]+)M', output('sysctl', 'vm.swapusage'))[1])
    vm = output('vm_stat')
    page = int(re.search(r'page size of (\d+)', vm)[1])
    file_kib = int(re.search(r'File-backed pages:\s+(\d+)', vm)[1]) * page // 1024
    return pressure, free, swap, file_kib


def processes(older=None):
    rows = []
    ages = {}
    for line in output('ps', '-axww', '-o', 'pid=,ppid=,pgid=,rss=,etime=,comm=').splitlines():
        pid, parent, group, rss, elapsed, name = line.split(None, 5)
        pid = int(pid)
        rows.append((pid, int(parent), int(group), int(rss), Path(name).name.strip('()')))
        if older is not None:
            days, hours, minutes, seconds = ([0, 0] + list(map(int, re.split('[-:]', elapsed))))[-4:]
            ages[pid] = ((days * 24 + hours) * 60 + minutes) * 60 + seconds
    if not any(row[0] == os.getpid() for row in rows):
        raise RuntimeError('incomplete process table')
    if older is not None:
        # Recompute age each sample because a new child can reuse an unrelated PID.
        older.update(pid for pid, age in ages.items() if age > ages[os.getpid()] + 1)
    return rows


def log_writers(path, rows, existing=frozenset()):
    # A session leader can exit between samples, leaving no parent chain.
    if sys.platform == 'darwin':
        # Avoid stat of unrelated network mounts. Verify the supervisor's open log too.
        info = path.stat()
        excluded = ','.join(f'^{pid}' for pid in sorted(existing - {os.getpid()}) if pid > 0)
        selection = ['-p', excluded] if excluded else []
        result = sp.run(['lsof', '-nP', '-b', '-w', '-X', '-FpfaDi', *selection],
                        capture_output=True, text=True, timeout=2, check=True)
        writers = set()
        for field in result.stdout.splitlines():
            if field.startswith('p'):
                pid = int(field[1:])
            elif field.startswith('f'):
                writable = same_device = False
            elif field in ('aw', 'au'):
                writable = True
            elif field.startswith('D'):
                same_device = int(field[1:], 16) == info.st_dev
            elif field == f'i{info.st_ino}' and writable and same_device:
                writers.add(pid)
        if os.getpid() not in writers:
            raise RuntimeError('cannot identify open log')
        return writers - {os.getpid()}
    writers = set()
    for pid, _, _, _, _ in rows:
        for fd in (1, 2):
            with suppress(FileNotFoundError, PermissionError):
                if os.readlink(f'/proc/{pid}/fd/{fd}') == str(path.absolute()):
                    writers.add(pid)
    return writers


def partition(rows, leader, writers=()):
    owned = {pid for pid, _, group, _, _ in rows if group == leader or pid in writers}
    while True:
        children = {pid for pid, parent, *_ in rows if parent in owned}
        if children <= owned:
            break
        owned.update(children)
    return ([r for r in rows if r[0] in owned],
            [r[4] for r in rows if r[0] not in owned and r[4] in COMPILERS])


def limit(pressure, free, swap, initial, rss):
    if pressure != 1:
        return 'pressure'
    if free < (60 if initial is None else 35):
        return 'free'
    if swap > (5300 if initial is None else min(5350, initial + 128)):
        return 'swap'
    if rss > 10 * 1024 * 1024:
        return 'rss'
    return None


def terminate(child, members):
    # Only signal whole groups whose leader was observed in our process tree.
    groups = {pid for pid, _, group, *_ in members if group == pid}
    if child.poll() is None or any(r[2] == child.pid for r in members):
        groups.add(child.pid)
    individual = {pid for pid, _, group, *_ in members if group not in groups}
    for sig in (signal.SIGTERM, signal.SIGKILL):
        child.poll()
        for group in groups:
            try:
                os.killpg(group, sig)
            except ProcessLookupError:
                pass
            except PermissionError:
                # Darwin reports EPERM for a group containing only zombies.
                if any(r[2] == group and r[3] for r in processes()):
                    raise
        for pid in individual:
            with suppress(ProcessLookupError):
                os.kill(pid, sig)
        if sig == signal.SIGTERM:
            time.sleep(0.25)
    child.wait(timeout=5)


def run(out, command):
    import fcntl
    out.mkdir(parents=True, exist_ok=False)
    child = initial = stop = None
    members = []
    peak = 0
    with (out.parent / 'heavy.lock').open('a') as lock, (out / 'output.log').open('x') as log, \
            (out / 'samples.jsonl').open('x') as samples:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            while True:
                start = time.monotonic()
                exited = child is not None and child.poll() is not None
                leader = child.pid if child else None
                older = set()
                rows = processes(older)
                writers = log_writers(out / 'output.log', rows, older) if child else ()
                members, external = partition(rows, leader, writers)
                detached = [r[0] for r in members if r[2] != leader]
                pressure, free, swap, file_kib = metrics()
                rss = sum(r[3] for r in members)
                peak = max(peak, rss)
                sample = dict(time=time.time(), leader=leader, pressure=pressure,
                              free_pct=free, swap_mib=swap, file_kib=file_kib,
                              rss_kib=rss, processes=members, external=external)
                print(json.dumps(sample), file=samples, flush=True)
                stop = limit(pressure, free, swap, initial, rss)
                if detached:
                    stop = 'detached'
                elif external:
                    stop = 'external ' + ','.join(external)
                elif exited and members:
                    stop = 'leftover'
                if stop or exited:
                    break
                if child is None:
                    initial = swap
                    env = dict(os.environ, CARGO_BUILD_JOBS='1', CARGO_INCREMENTAL='0',
                               CARGO_PROFILE_DEV_DEBUG='0', CARGO_PROFILE_TEST_DEBUG='0',
                               CARGO_PROFILE_RELEASE_DEBUG='0', RUSTC_WRAPPER='',
                               RUSTC_WORKSPACE_WRAPPER='', SCCACHE_DISABLE='1')
                    child = sp.Popen(command, start_new_session=True, env=env,
                                     stdout=log, stderr=sp.STDOUT, stdin=sp.DEVNULL)
                    continue
                time.sleep(max(0, start + 1 - time.monotonic()))
        except (Exception, KeyboardInterrupt) as exc:
            stop = f'{type(exc).__name__}: {exc}'
        finally:
            if child and stop:
                try:
                    terminate(child, members)
                except Exception as exc:
                    stop += f'; cleanup failed: {exc}'
            status = child.returncode if child else None
            result = {'exit': status, 'stop': stop, 'peak_kib': peak}
            (out / 'result.json').write_text(json.dumps(result) + '\n')
        return 75 if stop else status


def interrupt(signum, frame):
    raise KeyboardInterrupt(signal.Signals(signum).name)


if __name__ == '__main__':
    if sys.platform != 'darwin' or len(sys.argv) < 3:
        sys.exit(__doc__)
    for sig in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, interrupt)
    sys.exit(run(Path(sys.argv[1]), sys.argv[2:]))
