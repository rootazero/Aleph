"""Score matched controller runs and captured motion, keeping capture gaps separate."""
import argparse
import json
import math
from pathlib import Path
from statistics import median


def assess(noise, pairs, digests, resolution):
    if not digests or not all(digests) or len(set(digests)) != 1:
        raise ValueError('missing or unequal workload')
    if not noise or len(pairs) != 2 or any(len(group) < 5 for group in pairs):
        raise ValueError('two groups of at least five matched pairs required')
    if not all(math.isfinite(v) for group in [noise, *pairs] for v in group):
        raise ValueError('non-finite observation')
    bound = max(resolution, max(map(abs, noise)))
    changes = list(map(median, pairs))
    if min(changes) > bound:
        return 'regressed'
    if max(changes) < -bound:
        return 'improved'
    if max(map(abs, changes)) <= bound:
        return 'within_noise'
    return 'uncertain'


def summarize(samples, refresh_ms):
    # Keep zero-displacement frames between the first and last visible motion.
    moving_indices = [i for i, row in enumerate(samples) if row.get('dy')]
    def moving(i, row):
        if 'phase' in row:
            return row['phase'] == 'moving'
        return moving_indices and moving_indices[0] <= i <= moving_indices[-1] and row.get('dy') is not None
    intervals = []
    excluded = 0
    for i, (a, b) in enumerate(zip(samples, samples[1:])):
        if a.get('dropped') or b.get('dropped'):
            excluded += 1
        elif moving(i, a) and moving(i + 1, b):
            intervals.append(b['ms'] - a['ms'])
    intervals.sort()
    return {'intervals': len(intervals), 'excluded_intervals': excluded,
            'capture_gaps': sum(bool(row.get('dropped')) for row in samples),
            'p50_p95_p99_ms': [intervals[math.ceil(q * len(intervals)) - 1] for q in (.5, .95, .99)] if intervals else None,
            'missed': sum(max(0, round(dt / refresh_ms) - 1) for dt in intervals),
            'down': sum((s.get('dy') or 0) < 0 for s in samples),
            'unknown': sum(s.get('dy') is None and 'phase' not in s for s in samples)}


def resources(samples, restarted_cores=()):
    result = {}
    for role in sorted({s['role'] for s in samples}):
        rows = [s for s in samples if s['role'] == role]
        last = rows[-1]
        elapsed = cpu = 0
        restarts = []
        for a, b in zip(rows, rows[1:]):
            if a.get('pid') != b.get('pid'):
                restarts.append(b['pid'])
                continue
            if b['ms'] <= a['ms'] or b['cpu_ns'] < a['cpu_ns']:
                raise ValueError('invalid sampling window')
            elapsed += b['ms'] - a['ms']
            cpu += (b['cpu_ns'] - a['cpu_ns']) / 1e6
        if not elapsed or restarts != (list(restarted_cores) if role == 'core' else []):
            raise ValueError('invalid sampling window')
        result[role] = {'elapsed_ms': elapsed, 'cpu_ms': cpu, 'cpu_percent': 100 * cpu / elapsed,
                        'peak_bytes': max(s['rss_bytes'] for s in rows), 'end_bytes': last['rss_bytes']}
    return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('samples', type=Path)
    parser.add_argument('--refresh-ms', type=float, help='score motion_video.py samples instead of process JSONL')
    args = parser.parse_args()
    data = args.samples.read_text()
    result = summarize(json.loads(data), args.refresh_ms) if args.refresh_ms else resources([json.loads(line) for line in data.splitlines()])
    print(json.dumps(result, indent=2))
