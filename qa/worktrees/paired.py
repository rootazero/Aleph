"""Compare two already-built archive installations on the same host in ABBA order."""
import argparse
import asyncio
import json
from pathlib import Path
import tempfile

import baseline


def order(blocks):
    for _ in range(blocks):
        yield from ('base', 'head', 'head', 'base')


def pool(runs, channel, metric):
    return baseline.measure.summary([value for run in runs for value in run[channel][metric]['warm_ms']])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('archives', type=Path, help='worktree-archives directory populated by check.py')
    parser.add_argument('output', type=Path)
    parser.add_argument('--blocks', type=int, default=3)
    args = parser.parse_args()
    if args.blocks < 1:
        parser.error('Use at least one block')
    args.output.mkdir(parents=True)
    tempfile.tempdir = '/private/tmp'
    runs = {'base': [], 'head': []}
    with tempfile.TemporaryDirectory() as scratch:
        binaries = {}
        for label, ref in [('base', baseline.BASE), ('head', 'HEAD')]:
            revision = baseline.run('git', 'rev-parse', ref)
            server = (args.archives / revision / 'debug/aleph-server').resolve(strict=True)
            report = {'revision': revision}
            install = Path(scratch) / label
            install.mkdir()
            binaries[label], _ = baseline.build(baseline.ROOT, install, report, server=server)
            (args.output / f'{label}.json').write_text(json.dumps(report, indent=2))
        for i, label in enumerate(order(args.blocks)):
            with tempfile.TemporaryDirectory() as profile:
                run = {}
                asyncio.run(baseline.project(binaries[label], Path(profile), 30, run))
                (args.output / f'{i:03}-{label}.json').write_text(json.dumps(run, indent=2))
                runs[label].append(run)
                print(i, label, flush=True)
    result = {channel: {metric: {label: pool(series, channel, metric) for label, series in runs.items()}
                        for metric in ('project_reopen', 'pty_attach')} for channel in ('desktop', 'gateway')}
    (args.output / 'paired.json').write_text(json.dumps(result, indent=2))
    print(json.dumps(result))


if __name__ == '__main__':
    main()
