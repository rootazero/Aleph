#!/usr/bin/env python3
"""Summarize per-sample instrumented discovery, publication and Search timings."""

import argparse
import csv
import re
import sys
from collections import defaultdict
from pathlib import Path

from measure_resource_discovery_pass3 import quantile_ns


def collect(text):
    if 'test result: ok. 1 passed;' not in text:
        raise ValueError('expected exactly one successful diagnostic test')
    rows = defaultdict(dict)
    sources = {}
    spans = defaultdict(list)
    for match in re.finditer(r'(?:STAGE|WRITER|DETAIL|SPAN|USAGE),[^\n]+', text):
        kind, pid, thread, case, index, *fields = match.group().split(',')
        op = {'STAGE': 'read', 'WRITER': 'write'}.get(kind) or fields.pop(0)
        key = case, int(index), op
        if sources.setdefault(key, (pid, thread)) != (pid, thread):
            raise ValueError(f'{key}: mixed process or thread')
        row = rows[key]
        if kind == 'SPAN':
            seq, stage, begin, end = map(int, fields)
            if seq != len(spans[key]) or end < begin:
                raise ValueError(f'{key}: invalid lock interval')
            spans[key].append((stage, begin, end))
        elif kind == 'USAGE':
            if 'cpu_us' in row:
                raise ValueError(f'{key}: duplicate usage')
            row['cpu_us'], row['sched_ns'], row['rss_kib'] = map(int, fields)
        else:
            name = fields.pop(0)
            if name in row:
                raise ValueError(f'{key}: duplicate {name}')
            if len(fields) == 4:
                row[name + '_hits'] = int(fields.pop(0))
            row[name], row[name + '_alloc'], row[name + '_bytes'] = map(int, fields)
    if not rows:
        raise ValueError('no diagnostics')
    return rows


def totals(case, op, row):
    controlled = case in ('reader_first', 'writer_first', 'between')
    if op == 'read':
        row['wait'] = row['entry_lock'] + row['read_lock'] + row['tree_lock']
        row['wire_total'] = row['total'] + row['serialize']
        row['wire_bytes_alloc'] = row['total_bytes'] + row['serialize_bytes']
        row['wire_calls'] = row['total_alloc'] + row['serialize_alloc']
        # The patch already removes the nested lock, filter and copy spans from scan.
        stages = ('wait', 'scan', 'ownership', 'copy', 'filter', 'sort', 'channel', 'wire',
                  'schema', 'json', 'caller', 'entry_held')
        row['other'] = row['total'] - sum(row[k] for k in stages)
        if controlled and (row['read_lock_hits'], row['copy_hits'], row['filter_hits']) != (1, 10, 1000):
            raise ValueError(f'{case}: incorrect controlled read')
    else:
        row['wait'] = row['write_lock'] + row['tree_write_lock']
        row['published'] = row['prepare'] + row['write_lock'] + row['held']
        stages = ('tree_write_lock', 'tree_preflight', 'tree_commit', 'publish')
        row['tree_other'] = row['ownership_commit'] - sum(row[k] for k in stages)
        if case.startswith('delta_'):
            _, size, mode = case.split('_')
            count = {'all': int(size), 'noop': 0, 'route': 0, 'single': 1, 'concurrent': 1}[mode]
            if (row['factory_hits'], row['notify_hits']) != (count, int(count > 0)):
                raise ValueError(f'{case}: wrong number of builds or events')
            # The gate, ownership and provider stages nest within publication. A replay
            # still validates retained tokens even though no route is published.
            row['hydration_other'] = row['hydrate'] - row['vault']
            row['wait'] += row['reload_wait'] + row['publish_wait']
            row['validation_only'] = row['published'] if mode == 'noop' else 0
            stages = ('reload_wait', 'clone', 'hydrate', 'inputs', 'factory', 'publication', 'validation_only')
            row['apply_other'] = row['apply'] - sum(row[k] for k in stages)
    if controlled and row['pause_hits'] != 1 + int(case == 'between' and op == 'read'):
        raise ValueError(f'{case}: missing synchronization')
    if any(n < 0 for n in row.values()):
        raise ValueError(f'{case}: overlapping stage totals')


def summarize(text, output):
    data = defaultdict(dict)
    for (case, index, op), row in collect(text).items():
        totals(case, op, row)
        for name, value in row.items():
            data[case, op, name][index] = value
    writer = csv.writer(output)
    writer.writerow(('case', 'op', 'metric', 'n', 'p50', 'p95', 'p99', 'min', 'max'))
    for key, samples in sorted(data.items()):
        if samples.keys() != set(range(5, 35)):
            raise ValueError(f'{key}: expected 30 samples after five warmups')
        values = list(samples.values())
        writer.writerow((*key, len(values), *(quantile_ns(values, q) for q in (.5, .95, .99)),
                         min(values), max(values)))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('log', type=Path)
    summarize(parser.parse_args().log.read_text(), sys.stdout)
