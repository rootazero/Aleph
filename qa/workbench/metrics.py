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
