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

def validate_spans(spans, start, end, required):
    """Return time outside disjoint children, in execution order."""
    if set(spans) != set(required) or not 0 <= start <= end:
        raise ValueError('unexpected, missing or reversed interval')
    cursor = start
    residual = end - start
    for name in required:
        a, b, hits = spans[name]
        if hits != 1 or not cursor <= a <= b <= end:
            raise ValueError(f'invalid interval or hit count for {name}')
        residual -= b - a
        cursor = b
    return residual


HELD = ('matching descriptors revision tree_wait tree_check tree_commit '
        'tree_release remove overwrite publish').split()
DELTA_HELD = ('matching descriptors revision tree_prepare tree_wait tree_check tree_commit '
              'remove overwrite publish tree_release').split()


def add_intervals(metrics, spans, writer, reads, elapsed):
    _, _, start, request, acquired, before, after, _, rows, commit, _, _, end = writer
    if rows != 2000:
        raise ValueError('wrong replacement size')
    def group(names, left, right):
        return validate_spans({k: spans[k] for k in names if k in spans}, left, right, names)

    held = DELTA_HELD if 'tree_prepare' in spans else HELD
    if set(spans) != set(held + ['build', 'call', 'prepare', 'notify', 'tokens']):
        raise ValueError('incomplete writer phases')
    group(['build'], 0, start)
    group(['call'], start, end)
    group(['tokens'], end, spans['tokens'][1])
    first, last, _ = spans['call']
    if last - first > elapsed or not first <= request <= after <= last:
        raise ValueError('write outside caller interval')
    group(['prepare'], first, request)
    residual = group(held, acquired, before)
    group(['notify'], after, last)
    if spans['publish'][1] > commit:
        raise ValueError('commit before publication')
    if 'tree_prepare' in spans and commit > spans['tree_release'][0]:
        raise ValueError('commit outside tree lock')
    exclusive = {k: spans[k][:2] for k in held}
    exclusive['release'] = before, after
    covered = 0
    for name, (a, b) in exclusive.items():
        overlap = writer_overlap(reads, a, b)
        metrics[f'during_write/overlap_{name}'].append(overlap)
        if name != 'release':
            covered += overlap
    metrics['during_write/overlap_other'].append(writer_overlap(reads, acquired, before) - covered)
    metrics['writer/hold_other'].append(residual)
    metrics['writer/release'].append(after - before)
    metrics['writer/tree_held'].append(spans['tree_release'][0] - spans['tree_wait'][1])
    metrics['writer/cleanup_return'].append(last - spans['notify'][1])
    metrics['writer/call_other'].append(last - first - (after - request) - sum(
        spans[k][1] - spans[k][0] for k in ('prepare', 'notify')))


def diagnostics(path, mounted, *, legacy=False):
    text = path.read_text()
    matrix = parse_matrix(path, text, mounted, diagnostic=True, legacy=legacy)
    cases = set(CASES) - ({'channels'} if mounted else set())
    keys = {(c, i) for c in cases | {'writer'} for i in SAMPLES}
    locks, stages = defaultdict(dict), defaultdict(dict)
    spans = defaultdict(dict)
    metrics = defaultdict(list)
    writes = matrix['during_write/replace']
    modern = 'SPAN,' in text
    if modern and ('STAGE,' in text or 'WRITER,' in text):
        raise ValueError('mixed trace formats')
    for line in re.findall(r'(?:LOCK|STAGE|WRITER|SPAN),[^\r\n]+', text):
        tag, *fields = line.split(',')
        if tag == 'LOCK':
            case, sample, thread, index, site, *numbers = fields
            key = (case, int(sample))
            if int(index) in locks[key]:
                raise ValueError(f'{path}: duplicate lock {key}')
            if any(int(n) < 0 for n in numbers):
                raise ValueError(f'{path}: negative lock field {key}')
            locks[key][int(index)] = (site, thread, *map(int, numbers))
        elif tag == 'SPAN':
            case, sample, index, stage, *numbers = fields
            key = (case, int(sample))
            a, b, calls, size, frees, released = map(int, numbers)
            if (int(index) != len(spans[key]) or stage in spans[key]
                    or min(a, b, calls, size, frees, released) < 0):
                raise ValueError(f'invalid span {key} {stage}')
            spans[key][stage] = (a, b, 1)
            stages[key][stage] = (b - a, 1, calls, size, frees, released)
        else:
            if tag == 'WRITER':
                sample, stage, ns, calls, size = fields
                case, hits = 'writer', 0  # Legacy traces did not record hits.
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
    if not modern and stages['dense', 5].get('entry_lock', (0, None))[1] == 0:
        sites = ['scan']
    reader_stages = set('scan read_lock ownership copy filter tree_lock sort channel wire schema json total entry_lock encode'.split())
    writer_stages = set('prepare write_lock preflight ownership_commit publish held tree_preflight tree_commit'.split())
    if modern:
        reader_stages = {'describe', 'encode'}
        held = DELTA_HELD if 'tree_prepare' in stages['writer', 5] else HELD
        writer_stages = set(held + ['build', 'call', 'prepare', 'notify', 'tokens'])
        if len({event[1].split(':')[0] for group in locks.values() for event in group.values()}) != 1:
            raise ValueError('multiple processes in a trace')
    for case, i in sorted(keys):
        if stages[case, i].keys() != (writer_stages if case == 'writer' else reader_stages):
            raise ValueError(f'{path}: stage mismatch {case} {i}')
        index_in_case = i - SAMPLES.start
        events = locks[case, i]
        expected = ['write'] if case == 'writer' else sites
        if not modern and case != 'writer' and (stages[case, i]['entry_lock'][1] != len(sites) - 1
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
        if modern and case != 'writer':
            # The scan records all entries inspected, even when filtering hides them.
            catalog_size = CASES['channels'] + 20 if case == 'channels' else matrix['dense/rows'][index_in_case]
            if inspected != catalog_size or any(events[j][8] != 1 for j in range(len(events) - 1)):
                raise ValueError(f'{path}: incorrect registry inspection count {case} {i}')
            validate_spans(spans[case, i], start, end, ['describe', 'encode'])
            a, b, _ = spans[case, i]['describe']
            if (b - a > matrix[f'{case}/describe'][index_in_case]
                    or stages[case, i]['encode'][0] > matrix[f'{case}/serialize'][index_in_case]):
                raise ValueError(f'{path}: span exceeds measurement {case} {i}')
            if not a <= intervals[0][0] <= after <= b:
                raise ValueError('registry access outside describe')
        if not modern and case == 'writer':
            held = stages[case, i]['held'][0]
            if held > before - acquired or after - request > writes[index_in_case]:
                raise ValueError('legacy writer interval exceeds its parent')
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
            if modern:
                if stages['writer', i]['tokens'][4] == 0:
                    raise ValueError('old token storage was not released in the cleanup span')
                add_intervals(metrics, spans['writer', i], writer, intervals, writes[index_in_case])
            if 'during_write/observed_revision' in matrix:
                if (matrix['during_write/observed_revision'][index_in_case] != rev
                        or matrix['during_write/committed_revision'][index_in_case] != writer[7]):
                    raise ValueError('revision contradicts trace')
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
        for stage, values in stages[case, i].items():
            suffixes = ('', '_hits', '_count', '_bytes', '_free_count', '_free_bytes')
            for suffix, value in zip(suffixes, values):
                if not modern and case == 'writer' and suffix == '_hits':
                    continue
                metrics[f'{case}/stage_{stage}{suffix}'].append(value)
    if modern and 'reader/window' in matrix:
        initial = matrix['during_write/committed_revision'][0] - SAMPLES.start - 1
        for i in SAMPLES:
            if locks['reader', i][0][1] == locks['reader2', i][0][1]:
                raise ValueError(f'{path}: readers share a thread {i}')
            for case in ('dense', 'sparse', 'empty', 'reader', 'reader2'):
                if any(event[7] != initial for event in locks[case, i].values()):
                    raise ValueError(f'{path}: unexpected pre-write revision {case} {i}')
        for case, peer, phase in [('reader', 'reader2', 'describe'), ('during_write', 'writer', 'call')]:
            for index, i in enumerate(SAMPLES):
                a, b, _ = spans[case, i]['describe']
                c, d, _ = spans[peer, i][phase]
                if max(b, d) - min(a, c) > matrix[f'{case}/window'][index]:
                    raise ValueError(f'{path}: spans exceed race window {case} {i}')
    if any(len(group) != len(SAMPLES) for group in metrics.values()):
        raise ValueError(f'{path}: missing stage')
    metrics['legacy_missing_spans_count'] = [int(not modern)]
    metrics['writer/elapsed'] = writes
    metrics.update((k, v) for k, v in matrix.items() if k.endswith(('/bytes', '/rows', '_revision', '/window')))
    return metrics


if __name__ == '__main__':
    alternate(arguments(__doc__), diagnostics, diagnostic=True)
