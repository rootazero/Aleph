#!/usr/bin/env python3
"""Validate registry events and summarize diagnostic runs separately from timings."""

from collections import defaultdict
import re

from measure_resource_discovery import CASES, SAMPLES, alternate, arguments, parse_matrix


def total_wait(intervals):
    released = total = 0
    for request, acquired, after in intervals:
        if not released <= request <= acquired <= after:
            raise ValueError('overlapping or reversed lock events')
        released = after
        total += acquired - request
    return total


def writer_overlap(intervals, acquired, before_release):
    """Lower bound using only the period the writer definitely held the lock."""
    if before_release < acquired:
        raise ValueError('reversed write interval')
    return sum(max(0, min(end, before_release) - max(start, acquired))
               for start, end, _ in intervals)

def diagnostics(path, mounted):
    text = path.read_text()
    matrix = parse_matrix(path, text, mounted, diagnostic=True)
    cases = set(CASES) - ({'channels'} if mounted else set())
    keys = {(c, i) for c in cases | {'writer'} for i in SAMPLES}
    locks, stages = defaultdict(dict), defaultdict(dict)
    metrics = defaultdict(list)
    for line in re.findall(r'(?:LOCK|STAGE|WRITER),[^\r\n]+', text):
        tag, *fields = line.split(',')
        if tag == 'LOCK':
            case, sample, thread, index, site, *numbers = fields
            key = (case, int(sample))
            if int(index) in locks[key]:
                raise ValueError(f'{path}: duplicate lock {key}')
            if any(int(n) < 0 for n in numbers):
                raise ValueError(f'{path}: negative lock field {key}')
            locks[key][int(index)] = (site, thread, *map(int, numbers))
        else:
            if tag == 'WRITER':
                sample, stage, ns, calls, size = fields
                case, hits = 'writer', 1
            else:
                case, sample, stage, hits, ns, calls, size = fields
            key = (case, int(sample))
            if stage in stages[key]:
                raise ValueError(f'{path}: duplicate stage {key}')
            stages[key][stage] = tuple(map(int, (ns, hits, calls, size)))
            if min(stages[key][stage]) < 0:
                raise ValueError(f'{path}: negative stage field {key}')
    if locks.keys() != keys or stages.keys() != keys:
        raise ValueError(f'{path}: missing or unexpected sample')
    sites = ['voice', 'browser', 'sandbox', 'scan'] if mounted else ['browser', 'scan']
    if stages['dense', 5].get('entry_lock', (0, None))[1] == 0:
        sites = ['scan']
    reader_stages = set('scan read_lock ownership copy filter tree_lock sort channel wire schema json total entry_lock encode'.split())
    writer_stages = set('prepare write_lock preflight ownership_commit publish held tree_preflight tree_commit'.split())
    for case, i in sorted(keys):
        if stages[case, i].keys() != (writer_stages if case == 'writer' else reader_stages):
            raise ValueError(f'{path}: stage mismatch {case} {i}')
        events = locks[case, i]
        expected = ['write'] if case == 'writer' else sites
        if case != 'writer' and (stages[case, i]['entry_lock'][1] != len(sites) - 1
                                 or stages[case, i]['read_lock'][1] != 1):
            raise ValueError(f'{path}: stage and event counts disagree {case} {i}')
        if set(events) != set(range(len(expected))):
            raise ValueError(f'{path}: wrong number of locks {case} {i}')
        intervals = []
        for index, site in enumerate(expected):
            name, thread, start, request, acquired, before, after, rev, inspected, commit, blocked, pause, end = events[index]
            if (name != site or (thread, start, end) != (events[0][1], events[0][2], events[0][-1]) or blocked or pause
                    or not start <= request <= acquired <= before <= after <= end
                    or (not acquired <= commit <= before if site == 'write' else commit != 0)):
                raise ValueError(f'{path}: bad event {case} {i} {site}')
            intervals.append((request, acquired, after))
            prefix = f'{case}/{site}'
            metrics[prefix + '_wait'].append(acquired - request)
            metrics[prefix + '_hold'].append(before - acquired)
            metrics[prefix + '_hits'].append(inspected)
        metrics[f'{case}/wait'].append(total_wait(intervals))
        if case != 'writer':
            for prefix in ['voice', 'browser', 'sandbox']:
                if prefix not in expected:
                    for suffix in ['_wait', '_hold', '_hits']:
                        metrics[f'{case}/{prefix}{suffix}'].append(0)
            metrics[f'{case}/first_wait'].append(intervals[0][1] - intervals[0][0])
            metrics[f'{case}/lock_count'].append(len(intervals))
        if case == 'during_write':
            writer = locks['writer', i][0]
            delta = writer[7] - rev
            if (thread == writer[1] or delta not in (0, 1)
                    or any(writer[7] - event[7] not in (0, 1) for event in events.values())
                    or any(events[k][7] > events[k+1][7] for k in range(len(events)-1))):
                raise ValueError(f'{path}: nonadjacent revision')
            for event in events.values():
                if (event[7] == writer[7] and event[4] < writer[5]
                        or event[7] < writer[7] and event[5] > writer[4]):
                    raise ValueError(f'{path}: revision contradicts lock order')
            overlap = writer_overlap(intervals, writer[4], writer[5])
            metrics['during_write/overlap'].append(overlap)
            metrics['during_write/residual'].append(total_wait(intervals) - overlap)
            metrics['during_write/old_count'].append(delta)
            metrics['during_write/read_first_count'].append(int(events[0][3] < writer[3]))
            metrics['during_write/scan_blocked_count'].append(int(writer[4] <= request < writer[5]))
            metrics['during_write/first_blocked_count'].append(int(writer[4] <= events[0][3] < writer[5]))
            metrics['during_write/start_skew'].append(start - writer[2])
            metrics['during_write/later_wait'].append(total_wait(intervals[1:]))
        for stage, (ns, hits, calls, size) in stages[case, i].items():
            for suffix, value in [('', ns), ('_count', calls), ('_bytes', size), ('_hits', hits)]:
                metrics[f'{case}/stage_{stage}{suffix}'].append(value)
    if any(len(group) != len(SAMPLES) for group in metrics.values()):
        raise ValueError(f'{path}: missing stage')
    metrics.update((k, v) for k, v in matrix.items() if k.endswith(('/bytes', '/rows')))
    return metrics


if __name__ == '__main__':
    alternate(arguments(__doc__), diagnostics, diagnostic=True)
