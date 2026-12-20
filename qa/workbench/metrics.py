"""Only timestamped screen observations can complete a drag."""
from math import ceil
from statistics import median


def p95(values):
    values = sorted(values)
    return values[ceil(.95 * len(values)) - 1] if values else None


def passes(ms):
    return ms is not None and 0 < ms < 100


def measure(event):
    wrong = 0
    dropped = event.get('dropped', 0)
    elapsed = None
    source = event.get('source')
    target = event['target']
    for stamp, y in event['frames']:
        if stamp <= event['start']:
            continue
        if y < 0:
            dropped += 1
        elif abs(y - target) <= 1:
            if elapsed is None and (source is None or abs(source - target) > 1):
                elapsed = (stamp - event['start']) / 1e6
        elif elapsed is not None or y != source:
            wrong += 1
    return dict(ms=elapsed, wrong=wrong, dropped=dropped)


def summarize(events, expected):
    measured = [measure(e) for e in events]
    times = sorted(m['ms'] for m in measured if m['ms'] is not None)
    wrong = sum(m['wrong'] for m in measured)
    dropped = sum(m['dropped'] for m in measured)
    complete = expected == len(times) == len(events) and not (wrong or dropped)
    return {'n': len(times), 'median': median(times) if times else None,
            'range': [times[0], times[-1]] if times else None,
            'p50': times[ceil(.5 * len(times)) - 1] if times else None,
            'p95': p95(times), 'wrong': wrong, 'dropped': dropped,
            'incomplete': expected - len(times), 'pass': complete and passes(p95(times))}


def schedule(variants, rounds):
    for r in range(rounds):
        i = r % len(variants)
        for variant in variants[i:] + variants[:i]:
            yield r + 1, variant


class Content:
    def __init__(self):
        self.detach()

    def attach(self):
        self.detach()
        self.instance = object()
        return self.instance

    def detach(self):
        self.instance = self.frame = None

    def accept(self, instance, frame):
        if instance is None or instance is not self.instance:
            return False
        self.frame = frame
        return True


def ime_passes(operations):
    for name in ('cancel', 'blur', 'confirm'):
        row = operations.get(name)
        if not row or not row['composing'] or row['typed_writes'] or row['typed'] != row['before']:
            return False
        expected = int(name == 'confirm')
        if len(row['writes']) != expected or int(row['after']) - int(row['before']) != expected:
            return False
        if expected:
            receipt = row['writes'][0]
            previous = row['previous']
            inserted = any(row['value'] == previous[:i] + '中国' + previous[i:] for i in range(len(previous) + 1))
            if not receipt['verified'] or receipt['revision'] != row['after'] or not inserted:
                return False
    reconnect = operations.get('reconnect')
    return bool(reconnect and reconnect['new_connection'] and reconnect['same_document']
                and reconnect['same_receipt'] and reconnect['writes'] == 0)


PIXEL_VARIANTS = ('obscura', 'chromium')


def verdict(checks):
    checks = list(checks)
    if any(value is False for value in checks):
        return False
    return True if checks and all(value is True for value in checks) else None


def platform_status(local, evidence):
    platforms = {}
    for system in ('macOS', 'Debian', 'Windows'):
        modes = ('Remote', 'Web') if system == 'Windows' else ('Local', 'Remote', 'Web')
        for mode in modes:
            key = f'{system}.{mode}'
            platforms[key] = verdict(evidence.get(key, {}).get(field) for field in
                                     ('release', 'screenshot', 'keyboard', 'focus', 'accessibility', 'edit'))
    platforms['iOS'] = verdict(evidence.get('iOS', {}).get(field) for field in
                               ('release', 'device', 'screenshot', 'open', 'scroll', 'zoom', 'view'))
    return dict(local_connection=local, platforms=platforms, E3=verdict([local, *platforms.values()]))


def restart_status(variant, rows, rounds):
    runs = {row['run'] for row in rows}
    complete = runs == {f'{n}-{variant}' for n in range(1, rounds + 1)} and len(rows) == rounds > 0
    checks = [True if complete else None]
    for row in rows:
        rss = row.get('disabled_kib')
        checks.append(None if rss is None else rss == 0)
        if variant in PIXEL_VARIANTS:
            checks.append(row.get('old_rejected'))
    return verdict(checks)


def lifecycle_passes(data, variant='native'):
    checks = [data.get(k) for k in ('other', 'hidden', 'shown', 'subscription_recovered', 'after_reconnect',
                                     'transport_closed', 'stale_instance_rejected', 'recovered_document',
                                     'displayed_document')]
    if variant in PIXEL_VARIANTS:
        checks.append(data.get('old_frame_rejected'))
    idle = data.get('idle') or []
    first = idle[0] if idle else {}
    host = first.get('host')
    baseline = first.get('topics')
    rss = [sample.get('rss') for sample in idle]
    stopped = data.get('settled') or {}
    checks.append(True if len(idle) >= 2 and host else None)
    if rss and None not in rss and stopped.get('rss') is not None:
        checks.append(min(rss) > 0 and min(rss) <= stopped['rss'] <= max(rss))
    else:
        checks.append(None)
    stages = ('opened', 'hidden_sample', 'disabled', 'settled', 'reopened')
    samples = [('idle', item) for item in idle] + [(stage, data.get(stage) or {}) for stage in stages]
    for stage, row in samples:
        children, topics = row.get('children'), row.get('topics')
        checks.append(row.get('host') == host if host and 'host' in row else None)
        checks.append(str(host) in map(str, children) if children is not None and host else None)
        if stage in ('idle', 'disabled', 'settled'):
            checks.append(topics == baseline if topics is not None and baseline is not None else None)
            checks.append('workbench.changed' not in topics if topics is not None else None)
            checks.append(set(map(str, children)) == set(map(str, first['children']))
                          if children is not None and first.get('children') else None)
        else:
            checks.append('workbench.changed' in topics if topics is not None else None)
        if any(row.get(k) is None for k in ('rss', 'requests')):
            checks.append(None)
    disabled = data.get('disabled') or {}
    if disabled.get('requests') is not None and stopped.get('requests') is not None:
        checks.append(disabled['requests'] == stopped['requests'])
    return verdict(checks)
