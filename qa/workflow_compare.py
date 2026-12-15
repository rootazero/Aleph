#!/usr/bin/env python3
"""Compare common workflow operations on two isolated, network-off Desktop Cores."""
import argparse
from contextlib import ExitStack
import hashlib
import json
from math import ceil
from pathlib import Path
from statistics import median
from time import perf_counter_ns

from workflow_dual import core, invocation, Script, LEGACY, TEMPLATE


SIDES = ('baseline', 'candidate')


def comparable(pair):
    return (len(pair) == 2 and {row['side'] for row in pair} == set(SIDES)
            and all('error' not in row and row['ns'] > 0 for row in pair)
            and all(pair[0][key] == pair[1][key] for key in ('case', 'sample', 'result')))


def summarize(samples):
    return dict(n=len(samples), median_ns=median(samples),
                p95_ns=sorted(samples)[ceil(.95 * len(samples)) - 1],
                ops_s=1e9 * len(samples) / sum(samples))


def measure(rpc, side, case, sample):
    row = dict(side=side, case=case, sample=sample)
    args = invocation(case, TEMPLATE)
    if case == 'list':
        del args['arguments']['name']
    try:
        start = perf_counter_ns()
        output = rpc('tools.invoke', args)
        row['ns'] = perf_counter_ns() - start
        result = output['result']
        if case == 'list':
            names = sorted(w['name'] for w in result['workflows'])
            assert names == sorted([TEMPLATE, LEGACY]), names
            row['result'] = names
        else:
            definition = result['definition']
            assert definition['name'] == TEMPLATE and definition['steps'][0]['agent'] == 'explore'
            row['result'] = definition
    except Exception as error:
        row['error'] = repr(error)
    return row


def compare(baseline, candidate, output):
    output.mkdir(parents=True, exist_ok=False)
    summary = {'binaries': {}, 'operations': {}}
    with ExitStack() as stack:
        clients = {}
        for side, binary in zip(SIDES, (baseline, candidate)):
            with binary.open('rb') as stream:
                summary['binaries'][side] = hashlib.file_digest(stream, 'sha256').hexdigest()
            directory = output / side
            directory.mkdir()
            _, _, clients[side] = stack.enter_context(core(binary.resolve(), directory, Script()))
        stream = stack.enter_context((output / 'samples.jsonl').open('x'))
        for case in ('list', 'describe'):
            matched = {side: [] for side in SIDES}
            rejected = []
            for sample in range(-4, 30):
                order = SIDES[::-1] if sample % 2 else SIDES
                pair = [measure(clients[side], side, case, sample) for side in order]
                print(json.dumps(pair), file=stream, flush=True)
                if not comparable(pair):
                    rejected.append(sample)
                elif sample >= 0:
                    for row in pair:
                        matched[row['side']].append(row['ns'])
            record = {'rejected': rejected}
            if not rejected:
                record.update({side: summarize(samples) for side, samples in matched.items()})
            summary['operations'][case] = record
    (output / 'summary.json').write_text(json.dumps(summary, indent=2) + '\n')
    print(json.dumps(summary))
    if any(case['rejected'] for case in summary['operations'].values()):
        raise SystemExit('Inspect unmatched or failed samples before comparing latency')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in (*SIDES, 'output'):
        parser.add_argument(name, type=Path)
    compare(**vars(parser.parse_args()))
