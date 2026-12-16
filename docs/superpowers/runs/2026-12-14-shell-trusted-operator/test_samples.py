"""Replay recorded release measurements, including completeness controls."""

import json
import math
from pathlib import Path
import unittest

ROOT = Path(__file__).parent


def quantiles(values):
    if len(values) != 35 or not all(math.isfinite(v) and v >= 0 for v in values):
        raise ValueError('expected 5 warm-ups and 30 finite nonnegative measurements')
    ordered = sorted(values[5:])
    return [ordered[math.ceil(q * len(ordered)) - 1] for q in (0.50, 0.95)]


def summarize(data, rows):
    order = [[i, side] for i in range(35) for side in (
        ('base', 'candidate') if i % 2 else ('candidate', 'base'))]
    if (data['status'], data['warmups'], data['count'], data['order']) != ('complete', 5, 30, order):
        raise ValueError('invalid component sequence')
    output = {'ad_hoc_ms': quantiles(data['ad_hoc_rejection_ms'])}
    for side in ('base', 'candidate'):
        for name in ('policy_ns', 'release_ns'):
            output[f'{side}_{name}'] = quantiles([v[name] for v in data[side]['samples']])
    if len(rows) != 70:
        raise ValueError('missing or extra provider receipt')
    timings = {'true': [], 'false': []}
    for index, row in enumerate(rows):
        tag, pair, seq, granted, ready, ack, end = row.split(',')
        allowed = (index // 2) % 2 != index % 2
        if (tag, int(pair), int(seq), granted) != ('receipt', index // 2, index + 1, str(allowed).lower()):
            raise ValueError('invalid provider sequence')
        ready, ack, end = map(int, (ready, ack, end))
        valid_ack = ack > 0 if allowed else ack == 0
        if ready <= 0 or not valid_ack or end < ready + ack:
            raise ValueError('invalid receipt timing')
        timings[granted].append((ready, ack, end))
    for granted, records in timings.items():
        for i, metric in enumerate(('ready', 'ack', 'terminal')):
            if granted == 'true' or metric != 'ack':
                output[f'{granted}_{metric}_ns'] = quantiles([r[i] for r in records])
    return output


class CheckSamples(unittest.TestCase):
    def setUp(self):
        self.components = json.loads((ROOT / 'components.json').read_text())
        self.rows = (ROOT / 'spawn.csv').read_text().splitlines()

    def test_nearest_rank(self):
        print(json.dumps(summarize(self.components, self.rows), indent=2))

    def test_missing_receipt(self):
        with self.assertRaises(ValueError):
            summarize(self.components, self.rows[:-1])

    def test_reordered_pair(self):
        self.rows[:2] = reversed(self.rows[:2])
        with self.assertRaises(ValueError):
            summarize(self.components, self.rows)

    def test_reordered_components(self):
        order = self.components['order']
        order[:2] = reversed(order[:2])
        with self.assertRaises(ValueError):
            summarize(self.components, self.rows)


if __name__ == '__main__':
    unittest.main()
