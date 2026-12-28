"""Replay a single Linux picker attempt. External outcomes survive incomplete traces."""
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
        if type(time) is not int or time < last.get(clock, 0):
            raise ValueError('Invalid picker timestamp')
        last[clock] = time
        if stage in ('open', 'request', 'success', 'failure', 'discard', 'pick', 'close'):
            app.append(dict(event, ms=None))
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
    if reasons:
        return 'unknown'
    validate_trace(app, row['open'])
    ready, layout, receive, down, release, pick, close = (phases[name][0] for name in required)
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
    if not layout.get('node') or any(e.get('node') != layout['node'] for e in (down, release, pick)):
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
    if down['model'] != pick['model']:
        return 'retargeted'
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
