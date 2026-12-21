"""Only timestamped screen observations can complete a drag."""
from ast import literal_eval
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


def screenshot_status(path):
    from PIL import Image
    try:
        # Pillow stops verification at IEND without reading its trailing CRC.
        with path.open('rb') as source:
            source.seek(-12, 2)
            if source.read() != bytes.fromhex('00000000 49454e44 ae426082'):
                return None
        with Image.open(path, formats=['PNG']) as image:
            image.verify()
        with Image.open(path, formats=['PNG']) as image:
            image.load()
    except (OSError, SyntaxError, ValueError, Image.DecompressionBombError):
        return None
    return True


def _text(value):
    return isinstance(value, str) and bool(value.strip())


def cell_status(data, pixel):
    expected = data.get('expected_cell')
    if not _text(expected):
        return None
    checks = [expected != 'ALE']
    for field in (('observed_cells', 'screen_values') if pixel else ('observed_cells',)):
        values = data.get(field)
        if not isinstance(values, list) or not values or not all(map(_text, values)):
            checks.append(None)
        else:
            # The symbol is the first AX field. The price is a separate control.
            checks.append(values[0] == expected if field == 'observed_cells' else values == [expected])
    if pixel:
        engine = data.get('engine_value')
        checks.append(engine == expected if _text(engine) else None)
    return verdict(checks)


def authorization_status(auth):
    if not isinstance(auth, dict):
        return None
    old, current = auth.get('old'), auth.get('current')
    checks = [old != current if _text(old) and _text(current) else None,
              True if _text(auth.get('request_id')) else None]
    error = auth.get('error')
    if not _text(error):
        return verdict([*checks, None])
    # Desktop IPC records the RPC error as a Python dictionary in RuntimeError.
    prefix = 'workbench.apply failed: '
    if not error.startswith(prefix):
        return False
    try:
        refusal = literal_eval(error[len(prefix):])
    except (ValueError, SyntaxError):
        return False
    code = refusal.get('code') if isinstance(refusal, dict) else None
    return verdict([*checks, type(code) is int and code == -32602])


def lifecycle_passes(data, variant='native'):
    checks = [data.get(k) for k in ('other', 'hidden', 'shown', 'subscription_recovered', 'after_reconnect',
                                     'transport_closed', 'stale_instance_rejected', 'recovered_document',
                                     'displayed_document')]
    checks.append(cell_status(data, variant in PIXEL_VARIANTS))
    checks.append(authorization_status(data.get('authorization')))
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


def e6_passes(resources, ledger, commit):
    orders = [['desktop_ipc', 'gateway:network'], ['gateway:network', 'desktop_ipc']]
    for case in (resources, ledger):
        if not case['passed'] or case['commit'] != commit or [r['order'] for r in case['runs']] != orders:
            return False
    return (all(r['restart_pid'] and r['tool_result'] and r['winner_channel'] == r['order'][0]
                for r in resources['runs']) and
            all(r['restart_pid'] and 'revoked_and_restart_replay_no_fill_or_clock' in r['assertions']
                for r in ledger['runs']))
