"""Measure the shared search call boundary with a local fixture model and provider."""
import argparse
from pathlib import Path
import time

from research_bench import PAIRS, distribution, order_for, save, sha256
from research_consent import dual, fixture, wait


class Probe(dual.ResearchModel):
    def reply(self, body):
        self.request.step = None
        if 'Usage mode: work' not in str(body.get('system')):
            return 'fixture answer'
        if not self.steps:
            self.steps.append(time.monotonic_ns())
            self.request.step = (self.query, 'search', {'query': self.query, 'providers': ['alpha']})
            return ''
        self.steps.append(time.monotonic_ns())
        self.result = dual.tool_result(body['messages'], self.query)
        return 'Complete.'


def replay(binary, out):
    model = Probe({})
    times = []
    with fixture(binary, out, model) as (rpc, seen):
        for i in range(5):
            model.query = f'search_{i}'
            model.steps.clear()
            sent = rpc('chat.send', dict(message='Look up ' + model.query, mode='work', stream=True))
            wait(rpc, {'session_key': sent['session_key']})
            start, end = model.steps
            assert seen == [f'search_{j}' for j in range(i + 1)], seen
            assert 'example.org/lead' in model.result, model.result
            times.append((end - start) / 1_000_000)
    return times


def run(before, after, out, pairs):
    out.mkdir(parents=True, exist_ok=False)
    servers = dict(before=before.resolve(), after=after.resolve())
    summary = {'sha256': {side: sha256(path) for side, path in servers.items()}, 'samples_ms': []}
    for i in range(pairs):
        sample = {}
        for side in order_for(i):
            sample[side] = replay(servers[side], out / f'{i:02}-{side}')
        summary['samples_ms'].append(sample)
        for side in servers:
            rows = [row[side] for row in summary['samples_ms']]
            summary[side] = dict(cold=distribution(row[0] for row in rows),
                                 warm=distribution(value for row in rows for value in row[1:]))
        save(out / 'summary.json', summary)


if __name__ == '__main__':
    if not __debug__:
        raise RuntimeError('assertions required')
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('before', type=Path)
    parser.add_argument('after', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--pairs', type=int, default=PAIRS)
    args = parser.parse_args()
    run(args.before, args.after, args.output, args.pairs)
