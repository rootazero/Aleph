"""Ordered experiment design and pair-level inference for session plans."""
from collections import defaultdict
from itertools import zip_longest
from math import ceil, isfinite
from random import Random
from statistics import median

SIDES = ('base', 'candidate')


def schedule_groups():
    return [(group, SIDES[group // 2], SIDES[(group + offset) % 2])
            for group in range(4) for offset in range(5)]


def grid(manifest):
    if manifest['trials'] < 1 or not manifest['phases']:
        raise ValueError('Empty experiment')
    fixed = {k: manifest[k] for k in ('batch', 'case', 'workload', 'recovery', 'digest')}
    for pair, (group, launch, first) in enumerate(schedule_groups()):
        for side in (SIDES if first == 'base' else SIDES[::-1]):
            for trial in range(manifest['trials']):
                for phase in manifest['phases']:
                    yield dict(fixed, group=group, launch=launch, first=first, pair=pair,
                               side=side, trial=trial, phase=phase)


def validate_batches(expected: list[dict], actual: list[dict]) -> None:
    if not expected or expected != actual:
        raise ValueError('Missing, extra or reordered experiment batches')


def validate(rows, manifest):
    for i, (expected, observed) in enumerate(zip_longest(grid(manifest), rows)):
        if expected is None or observed is None or any(observed.get(k) != v for k, v in expected.items()):
            raise ValueError(f'Unexpected observation at {i}, expected {expected}')
        if observed.get('error') is not None or not 0 < observed.get('elapsed_ns', 0) < float('inf'):
            raise ValueError(f'Failed observation at {i}: {observed.get("error")}')


def calibrate(batches):
    if len(batches) != 2 or not batches[0] or batches[0].keys() != batches[1].keys():
        raise ValueError('Need two matched controls')
    for batch in batches:
        for low, high in batch.values():
            if not (isfinite(low) and isfinite(high) and low <= high):
                raise ValueError('Invalid interval')
    return {k: max(abs(x) for batch in batches for x in batch[k]) for k in batches[0]}


def quantile(values, q):
    return sorted(values)[ceil(q * len(values)) - 1]


def estimate(pairs, metric):
    if [(p['group'], p['launch'], p['first']) for p in pairs] != schedule_groups():
        raise ValueError('Expected four balanced process groups')
    relative = not metric.startswith('disk_') and all(p['base'][metric] != 0 for p in pairs)
    if metric.endswith('.bound95') and not relative:
        return dict(metric=metric, resolved=False, relative=True, interval=None,
                    consistent=False, reason='Zero lower bound, relative gain undefined')
    strata = defaultdict(list)
    differences, raw = [], []
    for p in pairs:
        b, c = (p[s][metric] for s in SIDES)
        if any(not isfinite(v) or v < 0 for v in (b, c)):
            raise ValueError(f'Invalid {metric}')
        raw.append(c - b)
        delta = (c - b) / b if relative else c - b
        differences.append(delta)
        strata[p['launch'], p['first']].append(delta)
    rng = Random(20261213)
    draws = sorted(median(x for cell in strata.values() for x in rng.choices(cell, k=len(cell)))
                   for _ in range(10_000))
    leave_out = [median(d for p, d in zip(pairs, differences) if p['group'] != g) for g in range(4)]
    orders = {f'{key}_{side}': median(d for p, d in zip(pairs, differences) if p[key] == side)
              for key in ('launch', 'first') for side in SIDES}
    return dict(metric=metric, relative=relative, differences=raw, median=median(differences),
                interval=[draws[249], draws[9749]], leave_out=leave_out, orders=orders,
                consistent=max(orders.values()) < 0 and max(leave_out) <= 0,
                wins=sum(d < 0 for d in differences),
                strata={f'{a}/{b}': dict(wins=sum(d < 0 for d in cell), median=median(cell),
                                        pairs=len(cell)) for (a, b), cell in strata.items()})
