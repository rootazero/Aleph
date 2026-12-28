"""Measure parent-side endpoint discovery separately from official replay timing."""
import argparse
import json
from pathlib import Path
import time
from unittest.mock import patch


def covered_ns(intervals: list[tuple[int, int]]) -> int:
    total = 0
    end = None
    for start, stop in sorted(intervals):
        if stop < start:
            raise ValueError('negative interval')
        if end is None or start >= end:
            total += stop - start
        elif stop > end:
            total += stop - end
        end = stop if end is None else max(end, stop)
    return total


def discovery(queries):
    if not queries or any(a[1] > b[0] for a, b in zip(queries, queries[1:])):
        raise ValueError('expected consecutive status calls ending in success')
    cost = covered_ns(queries)
    # Assuming monotonic readiness, the last negative observed the service
    # at some unknown point within that query. No negative means no bound here.
    upper = queries[-1][1] - queries[-2][0] if len(queries) > 1 else None
    return dict(status_ns=cost, between_queries_ns=queries[-1][1] - queries[0][0] - cost,
                lag_bounds_ns=[0, upper])


def measure(server, case, out, pair, enabled):
    import replay
    import gateway_network_access as network

    status = network.status
    queries = []
    origin = time.monotonic_ns()

    def timed(*args):
        start = time.monotonic_ns() - origin
        result = status(*args)
        queries.append((start, time.monotonic_ns() - origin))
        return result

    with patch.object(network, 'status', timed if enabled else status):
        row = replay.run_case(server, case, out, pair_id=pair)
    result = {key: row.get(key) for key in ('status', 'startup_ms', 'task_ms', 'duration_ms', 'first_token_ms')}
    result.update(pair=pair, case=case, enabled=enabled, queries_ns=queries)
    if enabled and row['status'] == replay.STATUS_SUCCEEDED:
        result.update(discovery(queries))
    return result


if __name__ == '__main__':
    import replay
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', required=True, type=Path)
    parser.add_argument('--out', required=True, type=Path)
    parser.add_argument('--case', choices=replay.CASES, required=True)
    parser.add_argument('--pairs', type=int, default=10)
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    with (args.out / 'discovery.jsonl').open('x') as rows:
        for index in range(args.pairs):
            for enabled in (bool(index % 2), not index % 2):
                folder = args.out / f'{index}-{enabled}'
                result = measure(args.server.resolve(), args.case, folder, f'p{index}', enabled)
                print(json.dumps(result), file=rows, flush=True)
                if result['status'] != replay.STATUS_SUCCEEDED:
                    raise SystemExit('failed replay, see discovery.jsonl')
