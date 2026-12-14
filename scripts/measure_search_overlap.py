#!/usr/bin/env python3
"""Compare serialized and concurrent full rotations in patched Linux test binaries."""

import argparse
import json
import os
import re
import socket
import subprocess
import time
from contextlib import ExitStack
from pathlib import Path

from measure_resource_discovery_pass3 import probe_environment, quantile_ns


def windows(log):
    rows = [(int(i), int(start), int(end)) for i, start, end in
            re.findall(r'WINDOW,(\d+),(\d+),(\d+)', log)]
    if [i for i, _, _ in rows] != list(range(35)) or any(start >= end for _, start, end in rows):
        raise ValueError('missing, reordered or invalid rotation windows')
    return [(start, end) for _, start, end in rows]


def overlap(left, right):
    ns = [min(a1, b1) - max(a0, b0) for (a0, a1), (b0, b1) in zip(left, right, strict=True)]
    if min(ns) <= 0:
        raise ValueError('rotations did not overlap')
    return ns[5:]


def samples(log, vault):
    if 'test result: ok. 1 passed;' not in log:
        raise ValueError('incomplete rotation probe')
    values = re.findall(r'DELTA,100,all,(\d+),(\d+),0,100,100,1,0,0,(\d+)', log)
    if [int(i) for i, *_ in values] != list(range(35)):
        raise ValueError('invalid rotation or notification count')
    result = {'apply_ns': [int(ns) for _, ns, _ in values[5:]],
              'release_ns': [int(ns) for _, _, ns in values[5:]]}
    for name, count in [('factory', 100), ('vault', 100 if vault else 0), ('notify', 1)]:
        records = re.findall(r'DETAIL,\d+,[^,]+,delta_100_all,(\d+),write,' + name +
                             r',(\d+),(\d+),\d+,\d+', log)
        if [(int(i), int(n)) for i, n, _ in records] != [(i, count) for i in range(5, 35)]:
            raise ValueError(f'invalid {name} count')
        result[name + '_ns'] = [int(ns) for _, _, ns in records]
    usage = re.findall(r'USAGE,\d+,[^,]+,delta_100_all,(\d+),write,(\d+),(\d+),(\d+)', log)
    if [int(i) for i, *_ in usage] != list(range(5, 35)):
        raise ValueError('missing scheduler data')
    for index, name in enumerate(['cpu_us', 'runqueue_ns', 'rss_kib'], 1):
        result[name] = [int(row[index]) for row in usage]
    return result


def accept_ready(listener, children):
    deadline = time.monotonic() + 60
    while time.monotonic() < deadline:
        try:
            return listener.accept()[0]
        except TimeoutError:
            if any(child.poll() is not None for child in children):
                raise RuntimeError('probe exited before completing all rotation windows')
    raise TimeoutError('rotation barrier timed out')


def run(root, binaries, vault=False):
    root.mkdir()
    children = []
    with ExitStack() as stack:
        listener = stack.enter_context(socket.socket(socket.AF_UNIX))
        listener.settimeout(.25)
        # Keep the socket path short even inside nested worktrees.
        directory = os.open(root, os.O_DIRECTORY)
        try:
            listener.bind(f'/proc/self/fd/{directory}/sync')
        finally:
            os.close(directory)
        listener.listen(len(binaries))
        try:
            for arm, binary in binaries.items():
                env = probe_environment(root / (arm + '.home'))
                env.update(PROBE_FULL_100='1', PROBE_SYNC='sync')
                if vault:
                    env['PROBE_VAULT'] = '1'
                log = stack.enter_context((root / (arm + '.log')).open('x'))
                children.append(subprocess.Popen([binary, 'pass3_provider_delta', '--ignored',
                                                 '--nocapture', '--test-threads=1'], cwd=root,
                                                env=env, stdout=log, stderr=subprocess.STDOUT))
            for index in range(35):
                with ExitStack() as sockets:
                    peers = []
                    for _ in binaries:
                        peer = sockets.enter_context(accept_ready(listener, children))
                        peer.settimeout(30)
                        if peer.recv(1) != bytes([index]):
                            raise ValueError('rotation out of sequence')
                        peers.append(peer)
                    for peer in peers:
                        peer.sendall(bytes([index]))
            for child in children:
                if child.wait(timeout=60):
                    raise RuntimeError(f'probe failed in {root}')
        finally:
            for child in children:
                if child.poll() is None:
                    child.kill()
                    child.wait()
    logs = {arm: (root / (arm + '.log')).read_text() for arm in binaries}
    intervals = [windows(log) for log in logs.values()]
    result = {arm: samples(log, vault) for arm, log in logs.items()}
    if len(intervals) > 1:
        result['overlap_ns'] = overlap(*intervals)
    (root / 'samples.json').write_text(json.dumps(result))
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=Path)
    parser.add_argument('--binaries', nargs=2, type=Path, required=True)
    parser.add_argument('--pairs', type=int, default=5)
    args = parser.parse_args()
    if args.pairs < 5:
        parser.error('use at least five pairs')
    root = args.directory.resolve()
    root.mkdir(parents=True, exist_ok=False)
    (root / 'affinity.json').write_text(json.dumps(sorted(os.sched_getaffinity(0))))
    binaries = {arm: path.resolve(strict=True) for arm, path in zip('ab', args.binaries)}
    data = {}
    for index in range(args.pairs):
        order = 'ab' if index % 2 == 0 else 'ba'
        for mode in (['serial', 'parallel'] if index % 2 == 0 else ['parallel', 'serial']):
            for group in (list(order) if mode == 'serial' else [order]):
                result = run(root / f'{index}-{mode}-{group}', {a: binaries[a] for a in group})
                for arm in group:
                    for name, values in result[arm].items():
                        data.setdefault((mode, arm, name), []).append(values)
    for arm in 'ab':
        run(root / ('vault-' + arm), {arm: binaries[arm]}, vault=True)
    print('mode,arm,metric,p50,p95,p99,pair_medians')
    for key, groups in sorted(data.items()):
        pooled = [v for group in groups for v in group]
        print(*key, *(quantile_ns(pooled, q) for q in (.5, .95, .99)),
              '|'.join(str(quantile_ns(g, .5)) for g in groups), sep=',')


if __name__ == '__main__':
    main()
