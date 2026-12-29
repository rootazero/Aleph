"""Replay a single Linux picker attempt. External outcomes survive incomplete traces."""
import math
import re
from collections import Counter, defaultdict

from glass_desktop import verify_catalog
from glass_picker import stable_target, validate_trace


def _model(value):
    return isinstance(value, list) and len(value) == 2 and all(isinstance(v, str) and v for v in value)


def _outcome(row):
    expected, selected, reopened = row['expected'], row['observed'], row['reopened']
    if (not _model(expected) or type(row['still_open']) is not bool
            or any(v is not None and not _model(v) for v in (selected, reopened))):
        raise ValueError('Invalid picker identity or dismissal')
    if selected is not None and selected != expected:
        return 'wrong_model'
    if row['still_open']:
        return 'open'
    if selected is None:
        return 'closed_without_target'
    return 'selected' if reopened == selected else 'not_retained'


def _attribute(row, reasons):
    events = row['events']
    if not events or row['dropped']:
        reasons.append('dropped' if row['dropped'] else 'external_only')
        return 'unknown'

    # Only compare times from one domain. Buffer order is not a clock conversion.
    last = {}
    app = []
    phases = {}
    if [e.get('seq') for e in events] != list(range(len(events))):
        reasons.append('sequence')
    for event in events:
        stage, clock, time = event['stage'], event['clock'], event['time']
        if event['run'] != row['run']:
            raise ValueError('Unrelated picker process')
        valid = (type(time) in (int, float) and math.isfinite(time)
                 if clock == 'panel_ms' else type(time) is int)
        if not valid or time < last.get(clock, 0):
            raise ValueError('Invalid picker timestamp')
        last[clock] = time
        if stage in ('open', 'request', 'success', 'failure', 'discard', 'pick', 'close'):
            app.append(dict(event, ms=time if clock == 'panel_ms' else None))
        if stage == 'success' and event['open'] == row['open'] and event['request'] != row['request']:
            raise ValueError('Stale picker response applied')
        if stage == 'pick' and event['open'] != row['open']:
            raise ValueError('Stale picker callback')
        if event['open'] != row['open']:
            continue
        if stage in ('receive', 'down', 'release', 'pick', 'close') and event['action'] != row['action']:
            continue
        if stage in ('success', 'layout') and event['request'] != row['request']:
            continue
        phases.setdefault(stage, []).append(event)

    required = ('success', 'layout', 'receive', 'down', 'release', 'pick', 'close')
    reasons.extend(name for name in required if len(phases.get(name, [])) != 1)
    # Check a fully received history even when a swapped response left
    # the current open without its own success. Missing events stay unknown.
    requested = Counter((e['open'], e['request']) for e in app if e['stage'] == 'request')
    completed = Counter((e['open'], e['request']) for e in app
                        if e['stage'] in ('success', 'failure', 'discard'))
    if not reasons or ('sequence' not in reasons and requested and requested == completed
                       and len(phases.get('open', [])) == 1):
        validate_trace(app, row['open'])
    if reasons:
        return 'unknown'
    evidence = [phases[name][0] for name in required]
    ready, layout, receive, down, release, pick, close = evidence
    pre_catalog = receive['seq'] < down['seq'] < ready['seq'] < layout['seq'] < release['seq']
    if (not pre_catalog and any(a['seq'] >= b['seq'] for a, b in zip(evidence, evidence[1:]))
            or not release['seq'] < pick['seq'] < close['seq']):
        reasons.append('order')
        return 'unknown'
    if any(e['clock'] != 'monotonic_ns' for e in (receive, down, release)):
        reasons.append('clock')
    if any(e['request'] != row['request'] for e in (receive, down, release)):
        reasons.append('generation')
    if any(e.get('window') != row['window'] for e in (layout, down)):
        reasons.append('window')
    if reasons:
        return 'unknown'
    if not row['inject_ns'] <= receive['time'] <= down['time'] <= release['time']:
        raise ValueError('Invalid host event order')
    if 'model' not in down or 'model' not in pick:
        reasons.append('identity')
        return 'unknown'
    if any(e.get('model') != row['expected'] for e in (layout, pick)):
        reasons.append('model')
    # A changed press target is itself evidence. Do not demand the later
    # row's geometry from a default item or an explicitly recorded blank.
    new_node = layout.get('node')
    blank = down.get('blank') is True and down.get('node') is None and down['model'] is None
    if not new_node or any(e.get('node') != new_node for e in (release, pick)):
        reasons.append('node')
    generations = [e.get('generation') for e in (down, release, pick)]
    if any(g is not None for g in generations) and (
            any(type(g) is not int for g in generations[1 if blank else 0:])
            or generations[1] != generations[2]):
        reasons.append('generation')
    if ready['clock'] == 'panel_ms':
        # The log timestamp bounds the JS event from above only.
        receipt = ready.get('received_ns')
        if type(receipt) is not int or receipt > layout['time']:
            reasons.append('clock')
        elif pre_catalog and ready.get('sent_ns', 0) <= down['time']:
            reasons.append('catalog_order')
        elif not pre_catalog and receipt > row['inject_ns']:
            reasons.append('queue_order')
    elif ready['clock'] != 'monotonic_ns':
        reasons.append('clock')
    if not reasons and (down.get('node') or blank):
        if (down['model'] != pick['model'] or generations[0] != generations[2]
                or pre_catalog and down.get('node') != new_node):
            return 'retargeted'
    if pre_catalog or down.get('node') != new_node:
        reasons.append('node')
    if any(e.get('enabled') is not True for e in (layout, down)):
        reasons.append('disabled')
    if any(e.get('visible') is not True for e in (layout, down)):
        reasons.append('visibility')
    for key in ('trigger', 'row', 'close'):
        try:
            for event in (layout, down):
                stable_target(event['rects'][key], row['confirmed'][key])
        except (ValueError, KeyError, TypeError):
            reasons.append(key)
    if reasons:
        return 'unknown'
    if ready['clock'] == 'monotonic_ns' and row['inject_ns'] < ready['time'] <= receive['time']:
        return 'queued'
    return 'matched'


def assess_click(sample: dict) -> dict:
    """Keep eligibility, persistent selection and evidence of the original press separate."""
    start, injection, end, delay = (sample[k] for k in ('start_ns', 'inject_ns', 'end_ns', 'delay_ms'))
    if (any(type(t) is not int or t < 0 for t in (start, injection, end, delay))
            or not start <= injection < end):
        raise ValueError('Invalid injection interval')
    verify_catalog(**sample['catalog'])
    outcome = _outcome(sample)
    reasons = []
    attribution = _attribute(sample, reasons)
    return dict(on_time=delay * 1_000_000 <= injection - start < (delay + 1) * 1_000_000,
                outcome=outcome, attribution=attribution, reasons=reasons)


def _injection_stats(values):
    if not values:
        return None

    def linear(q):
        rank = (len(values) - 1) * q
        low = int(rank)
        high = min(low + 1, len(values) - 1)
        return (values[low] + (rank - low) * (values[high] - values[low])) / 1_000_000

    values = sorted(values)
    return dict(p50=linear(.5), p95=linear(.95))


def summarize_matrix(samples: list[dict]) -> dict:
    """Pair by trial before counting outcomes. Never replace just the slower side."""
    builds = ('baseline', 'joint')
    cells = {(scene, delay): defaultdict(list)
             for scene in ('direct', 'typed', 'hot') for delay in (25, 50, 100, 250, 450, 600)}
    runs = Counter(s['run'] for s in samples)
    pids = Counter(s['pid'] for s in samples)
    hashes = defaultdict(set)
    rejected, extra, pairs, groups = [], [], [], {}
    for s in samples:
        cell = (s['scene'], s['delay_ms'])
        if (cell not in cells or s['build'] not in builds or type(s['trial']) is not int
                or s['trial'] < 1):
            rejected.append(dict(run=s['run'], reason='group'))
            continue
        cells[cell][s['trial']].append(s)
        for key in ('shell', 'bundle', 'server'):
            hashes[key, 'all' if key == 'server' else s['build']].add(s['hashes'].get(key))
    consistent = (len(hashes) == 5 and all(
        len(v) == 1 and re.fullmatch('[0-9a-f]{64}', next(iter(v)) or '') for v in hashes.values())
        and all(hashes[k, 'baseline'] != hashes[k, 'joint'] for k in ('shell', 'bundle')))

    for (scene, delay), trials in cells.items():
        members = {build: [] for build in builds}
        for trial, rows in sorted(trials.items()):
            reason = None
            if not consistent:
                reason = 'hash'
            elif sorted(s['build'] for s in rows) != list(builds):
                reason = 'missing_or_duplicate'
            elif any(not isinstance(s['run'], str) or not s['run'] or type(s['pid']) is not int
                     or s['pid'] < 1 or runs[s['run']] != 1 or pids[s['pid']] != 1 for s in rows):
                reason = 'process'
            elif any(type(s.get('dropped')) is not int or s['dropped'] != 0 for s in rows):
                reason = 'dropped'
            elif rows[0]['expected'] != rows[1]['expected']:
                reason = 'identity'
            else:
                checks = [assess_click(s) for s in rows]
                if not all(c['on_time'] for c in checks):
                    reason = 'late_pair'
            if reason:
                rejected.extend(dict(run=s['run'], reason=reason) for s in rows)
                continue
            if len(members['baseline']) == 3:
                extra.extend(s['run'] for s in rows)
                continue
            spans = {}
            for s, check in zip(rows, checks):
                span = s['inject_ns'] - s['start_ns']
                spans[s['build']] = span
                members[s['build']].append((span, check))
            pairs.append(dict(scene=scene, delay_ms=delay, trial=trial,
                              runs={s['build']: s['run'] for s in rows},
                              delta_ns=spans['joint'] - spans['baseline']))
        for build, rows in members.items():
            groups[f'{build}/{scene}/{delay}'] = dict(
                count=len(rows), injection_ms=_injection_stats([span for span, _ in rows]),
                outcomes=dict(Counter(c['outcome'] for _, c in rows)),
                attribution=dict(Counter(c['attribution'] for _, c in rows)))
    return dict(groups=groups, pairs=pairs, rejected=rejected, extra=extra,
                complete=len(pairs) == 3 * len(cells))
