"""Time successful MCP calls through a real Gateway, Provider and stdio fixture on Linux."""

import argparse
import asyncio
import json
import os
from pathlib import Path
import sys
import time

import drive

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'scripts'))
from measure_lease_identity import measure_groups


async def measure(root, binary, provider_path, profile):
    server = drive.stage_gateway(binary, root / 'install')
    store = server.parent / 'aleph-providers/mcp'
    provider = drive.stage_provider(provider_path, store)
    (store / 'default-revision').write_text(provider.parent.name + '\n')
    port = drive.free_port()
    rows = []
    async with drive.local_model(root) as (model_port, requests):
        drive.configure(root, port, provider, model_port=model_port)
        async with drive.gateway(root, server, port, 'gateway.log') as pid:
            client = await drive.Mcp(port).open()
            try:
                await drive.model_demand(port, requests)
                await drive.wait_publication(client)
                await drive.verify_sampling(client, requests)
                await drive.verify_catalog_update(client, root)
                await drive.verify_echo(client, 'first-after-catalog')
                for index in range(35):
                    marker = f'lease-{index:02d}'
                    start = time.perf_counter_ns()
                    if profile:
                        result = await client.tools()
                    else:
                        result = await client.invoke(drive.ECHO, {'marker': marker})
                    elapsed = time.perf_counter_ns() - start
                    if profile:
                        drive.check(drive.ECHO in result, result)
                    else:
                        text = drive.tool_text(result)
                        drive.check(not result.get('isError') and drive.LABEL in text and marker in text, result)
                    rows.append(dict(pid=pid, index=index, warmup=index < 5, marker=marker,
                                     elapsed_ns=elapsed, outcome='success'))
                for row in rows:
                    count = len(drive.tool_dispatches(root, row['marker']))
                    drive.check(count == int(not profile), (row, count))
                    row['calls'] = count
                drive.check(len(drive.tool_dispatches(root, 'first-after-catalog')) == 1, 'catalog dispatch')
            finally:
                await client.close()
    return rows


async def run(args):
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    phase = 'tools/list' if args.profile else 'tools/call'
    sides = ('base', 'head')
    builds = dict(zip(sides, args.binaries, strict=True))
    hashes = {side: drive.digest(binary) for side, binary in builds.items()}
    drive.check(hashes['base'] != hashes['head'], 'expected different Gateway builds')
    revisions = dict(zip(sides, args.revisions, strict=True))
    groups = {side: [] for side in sides}
    providers = dict(zip(sides, args.providers, strict=True))
    provider_hashes = {side: drive.digest(provider) for side, provider in providers.items()}
    with (output / 'raw.jsonl').open('x') as raw:
        for pair in range(args.pairs):
            for side in sides[::1 if pair % 2 == 0 else -1]:
                root = output / f'{side}-{pair}'
                load = os.getloadavg()
                rows = await measure(root, builds[side], providers[side], args.profile)
                for row in rows:
                    print(json.dumps(dict(side=side, revision=revisions[side], path=str(builds[side]),
                                          sha256=hashes[side], provider_sha256=provider_hashes[side], pair=pair,
                                          phase=phase, load=load, **row)), file=raw)
                raw.flush()
                groups[side].append([r['elapsed_ns'] for r in rows if not r['warmup']])
    result = {side: measure_groups(values) for side, values in groups.items()}
    result['ratio'] = result['head']['p50'] / result['base']['p50']
    summary = json.dumps({phase: result}, indent=2)
    (output / 'summary.json').write_text(summary + '\n')
    print(summary)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binaries', nargs=2, type=Path, required=True)
    parser.add_argument('--providers', nargs=2, type=Path, required=True)
    parser.add_argument('--revisions', nargs=2, required=True)
    parser.add_argument('--pairs', type=int, default=5)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--profile', action='store_true', help='time catalog reads separately')
    options = parser.parse_args()
    if options.pairs < 1:
        parser.error('--pairs must be positive')
    asyncio.run(run(options))
