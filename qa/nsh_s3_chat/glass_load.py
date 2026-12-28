"""Measure the NSH example host in a disposable kit with psutil installed."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import time


def interval(samples, start, end):
    points = [point for point in samples if start <= point[0] <= end]
    if len(points) < 2 or points[-1][0] <= points[0][0]:
        raise ValueError('Missing process samples')
    elapsed = points[-1][0] - points[0][0]
    cpu = points[-1][1] - points[0][1]
    return dict(cpu_pct=round(100 * cpu / elapsed, 2), peak_mib=round(max(p[2] for p in points), 2))


def run(platform):
    import psutil
    env = os.environ.copy()
    if platform == 'linux':
        env['GDK_DISABLE'] = 'vulkan'
    samples = []
    command = ['nsh', 'test', '--target', platform, 'example/Load.test.tsx']
    with open('load.log', 'w', encoding='utf8') as log, subprocess.Popen(
            command, stdout=log, stderr=log, env=env) as child:
        parent = psutil.Process(child.pid)
        while child.poll() is None:
            try:
                for proc in parent.children(recursive=True):
                    if Path(proc.name()).stem == f'nsh-{platform}-host':
                        cpu = proc.cpu_times()
                        samples.append([time.time_ns() / 1e6, 1000 * (cpu.user + cpu.system),
                                        proc.memory_info().rss / 2**20])
            except psutil.NoSuchProcess:
                pass
            time.sleep(.05)
        if child.returncode:
            raise subprocess.CalledProcessError(child.returncode, command)
    phases = [json.loads(line.split('LOAD ', 1)[1]) for line in Path('load.log').read_text(
        encoding='utf8', errors='replace').splitlines() if 'LOAD {' in line]
    if [p['scene'] for p in phases] != ['Gallery', 'Lens', 'Bare', 'Gallery']:
        raise ValueError('Missing or reordered load phases')
    for phase in phases:
        phase['rest'] = interval(samples, phase['idle'], phase['start'])
        phase['scroll'] = interval(samples, phase['start'], phase['end'])
    return dict(platform=platform, phases=phases, samples=samples)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--platform', choices=['windows', 'linux', 'macos'], required=True)
    print(json.dumps(run(parser.parse_args().platform)))
