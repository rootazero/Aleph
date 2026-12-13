"""Time matched macOS libtest groups. Supply BASE [STAGE1] FINAL in that order."""
import argparse
import csv
import itertools
import math
import os
from pathlib import Path
import re
from statistics import median
import subprocess
import tempfile
import time

from compare import binary, names, required_names

CORE = 'alephcore'
PROVIDER = 'aleph-browser-provider'
BASE = 'bf02e5536814030992c75c97425e55f51b6050cc'
BATCH = '12e268879564f86b8c18aa540c4ed693e88e2313'
FINAL = 'd54b3ee33f5241f915f9c96ec1716e81a68ada25'


def verify_revision(root, revision):
    git = ['git', '-C', root]
    if subprocess.run([*git, 'merge-base', '--is-ancestor', revision, 'HEAD'],
                      stderr=subprocess.PIPE).returncode:
        raise ValueError(f'{root} does not contain stage {revision}')
    paths = ['--', '.', ':!docs']
    if (subprocess.run([*git, 'diff', '--quiet', revision, *paths]).returncode or
            subprocess.check_output([*git, 'ls-files', '--others', '--exclude-standard', *paths])):
        raise ValueError(f'{root} differs from {revision} outside docs')


def groups(root):
    tests = names(root, CORE)
    def select(*patterns):
        return sorted(t for t in tests if any(p in t for p in patterns))
    return {
        'provider': sorted(required_names('provider', 'macOS')),
        'startup': select('::a_file_with_no_cfg_test_attribute_has_an_empty_test_portion'),
        'rpc': select('gateway::method_census::', '::every_tool_face_of_an_admin_rpc_family',
                      '::mounted_channel_discovery_only_advertises_registered_rpc_methods'),
        'events': select('gateway::source_census::', '::every_node_topic_the_center',
                         '::every_raw_topic_producer_has_an_explicit_arm'),
        'scanner': select('utils::source_scan::tests::'),
        'retirement': select('gateway::continuation_lifecycle::tests::'),
    }


def sample(root, exe, group, tests):
    provider = group == 'provider'
    cwd = root / 'crates' / PROVIDER if provider else root
    env = dict(os.environ, RUST_MIN_STACK=str((32 if provider else 128) << 20),
               CARGO_TARGET_DIR=str(root / 'target/verification'))
    args = [exe, '--exact', '--test-threads=1', *tests]
    load = os.getloadavg()[0]
    with tempfile.TemporaryFile() as log:
        start = time.perf_counter_ns()
        with subprocess.Popen(args, stdout=log, stderr=subprocess.STDOUT, cwd=cwd, env=env) as child:
            _, status, usage = os.wait4(child.pid, 0)
            child.returncode = os.waitstatus_to_exitcode(status)
        elapsed = time.perf_counter_ns() - start
        log.seek(0)
        text = log.read().decode()
    hits = sorted(re.findall(r'^test (\S+)(?: - should panic)? \.\.\. ok$', text, re.M))
    if child.returncode or not hits or hits != tests:
        raise RuntimeError((root, group, child.returncode, set(hits) ^ set(tests), text[-1000:]))
    return len(hits), child.returncode, elapsed, usage.ru_utime, usage.ru_stime, usage.ru_maxrss, load


def summarize(rows):
    for group in dict.fromkeys(r['group'] for r in rows):
        data = [r for r in rows if r['group'] == group and int(r['round'])]
        versions = sorted(set(int(r['version']) for r in data))
        values = {}
        for v in versions:
            items = sorted((r for r in data if int(r['version']) == v), key=lambda r: int(r['round']))
            if [int(r['round']) for r in items] != list(range(1, len(items)+1)) or len(items) < 10:
                raise ValueError('missing rounds')
            times = [int(r['wall_ns'])/1e6 for r in items]
            values[v] = times
            print(group, v, 'ms min p50 p95 max, cpu s, rss MiB', *[round(x, 3) for x in
                  (min(times), median(times), sorted(times)[math.ceil(.95*len(times))-1], max(times),
                   median(float(r['user_s'])+float(r['sys_s']) for r in items),
                   median(int(r['rss_bytes']) for r in items)/2**20)])
        for i, j in itertools.combinations(versions, 2):
            savings = [a-b for a,b in zip(values[i], values[j], strict=True)]
            mid = median(savings)
            mad = median(abs(x-mid) for x in savings)
            ab, ba = median(savings[::2]), median(savings[1::2])
            print(group, i, j, 'paired ms, MAD, AB, BA', *(round(x, 3) for x in (mid, mad, ab, ba)),
                  'gain' if mid > mad and min(ab, ba) > 0 else 'no gain', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('roots', nargs='+', type=Path)
    parser.add_argument('--rounds', type=int, default=10)
    parser.add_argument('--output', type=Path, default=Path('target/evidence/samples.csv'))
    parser.add_argument('--groups', nargs='+')
    args = parser.parse_args()
    roots = [r.resolve() for r in args.roots]
    if len(set(roots)) != len(roots) or len(roots) not in (2, 3) or args.rounds < 10:
        parser.error('use BASE [BATCH] FINAL and at least 10 rounds')
    stages = [BASE, FINAL] if len(roots) == 2 else [BASE, BATCH, FINAL]
    for root, revision in zip(roots, stages, strict=True):
        verify_revision(root, revision)
    selected = groups(roots[0])
    versions = range(len(roots))
    binaries = {}
    for v, root in enumerate(roots):
        for pkg in (CORE, PROVIDER):
            binaries[v, pkg] = binary(root, pkg)
            listed = names(root, pkg)
            for group, tests in selected.items():
                if (group == 'provider') == (pkg == PROVIDER) and (not tests or set(tests)-listed):
                    raise ValueError((root, group, tests))
    with args.output.open('x') as out:
        writer = csv.writer(out, lineterminator='\n')
        writer.writerow('group round version passed exit wall_ns user_s sys_s rss_bytes load1'.split())
        for group in args.groups or selected:
            pkg = PROVIDER if group == 'provider' else CORE
            for n in range(args.rounds+1):
                for v in versions if n % 2 else reversed(versions):
                    result = sample(roots[v], binaries[v,pkg], group, selected[group])
                    writer.writerow([group, n, v, *result])
                    out.flush()
            print(group, 'complete', flush=True)
    with args.output.open() as inp:
        summarize(list(csv.DictReader(inp)))


if __name__ == '__main__':
    main()
