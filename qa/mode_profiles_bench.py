#!/usr/bin/env python3
"""Replay one Auto warmup and five measured runs. Pair sides by run and turn index."""
import argparse
import hashlib
import json
import math
from pathlib import Path
import platform
import statistics
import sys
import traceback

import websockets

import auto_mode_gateway as gateway


def distribution(values):
    values = sorted(values)
    return dict(count=len(values), total=sum(values),
                median=statistics.median(values) if values else None,
                p95=values[math.ceil(.95 * len(values)) - 1] if values else None,
                minimum=values[0] if values else None, maximum=values[-1] if values else None)


def summarize(runs):
    measured = [run for run in runs if not run['warmup'] and not run['error']]
    rows = [row for run in measured for row in run['turns']]
    automatic = [row for row in rows if row['eligible']]
    manual = [row for row in rows if not row['eligible']]
    fallbacks = sum(row['reason'] != 'model' for row in automatic)
    timed = [row for row in rows if row['reason'] != 'timeout']
    routed = [row for row in timed if row['eligible'] and row['calls'] == 1]
    return dict(
        measured_runs=len(measured), failed_runs=sum(bool(run['error']) for run in runs),
        eligible_turns=len(automatic), automatic_calls=sum(row['calls'] for row in automatic),
        manual_turns=len(manual), manual_calls=sum(row['calls'] for row in manual),
        fallbacks=fallbacks, fallback_rate=fallbacks / len(automatic) if automatic else None,
        routing_ms=distribution(row['routing_ms'] for row in routed),
        auto_first_ms=distribution(row['first_ms'] for row in routed),
        first_ms=distribution(row['first_ms'] for row in timed),
        prompt_bytes=distribution(row['prompt_bytes'] for row in timed),
        routing_prompt_bytes=distribution(row['routing_prompt_bytes'] for row in routed),
        tool_bytes=distribution(row['tool_bytes'] for row in timed),
    )


def sha256(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def benchmark(server, output, *, web=False):
    metadata = dict(server_sha256=sha256(server), platform=platform.platform(),
                    transport='web-v1' if web else 'desktop-ipc',
                    python=platform.python_version(), websockets=websockets.__version__,
                    fixture_sha256={path.name: sha256(path) for path in (
                        Path(__file__), Path(gateway.__file__), gateway.QA / 'nsh_s3_chat/fixture_provider.py',
                        gateway.QA / 'nsh_s2_shell/run.py', gateway.QA / 'nsh_s2_shell/desktop_ipc.py',
                        gateway.QA / 'nsh_desktop_ipc_windows.py', gateway.QA / 'gateway_network_access.py',
                        gateway.QA / 'model_usage_gateway.py', gateway.QA / 'gateway_network_live.py',
                    )})
    output.mkdir(parents=True, exist_ok=True)
    runs = []
    for index in range(6):
        name = f'run-{index:02}' if index else 'warmup'
        directory = output / name
        directory.mkdir()
        run = dict(index=index, warmup=index == 0, error=None, turns=[])
        try:
            gateway.run(server, directory, baseline=False, interrupts=False, timed_turns=run['turns'], web=web)
        except Exception as error:
            # Keep the failing location without copying RPC error payloads into evidence.
            run['error'] = type(error).__name__
            site = traceback.extract_tb(error.__traceback__)[-1]
            run['failure_site'] = f'{Path(site.filename).name}:{site.lineno}'
        runs.append(run)
        (directory / 'run.json').write_text(json.dumps(run, indent=2), encoding='utf-8')
        print(name, len(run['turns']), 'turns', run['error'] or 'ok', flush=True)
    summary = {**metadata, **summarize(runs)}
    (output / 'summary.json').write_text(json.dumps(summary, indent=2), encoding='utf-8')
    return summary


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('output', type=Path, help='fresh evidence directory')
    parser.add_argument('--web', action='store_true', help='Use a paired loopback Web v1 client')
    args = parser.parse_args()
    if not __debug__:
        parser.error('replay requires Python assertions')
    result = benchmark(args.server.resolve(strict=True), args.output.resolve(), web=args.web)
    print(json.dumps(result, indent=2))
    sys.exit(int(result['failed_runs'] != 0))
