"""Measure the existing fixed Git EOF path. No prompts or raw process data are saved."""
import argparse
import asyncio
from contextlib import asynccontextmanager
from pathlib import Path
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[4] / 'qa/sandbox'))
import gateway_shell_interaction as probe
from shell_interaction import distribution, installed_provider, pair_sides, sha256, write_evidence


class ResolutionClock:
    def __init__(self, operator):
        self.operator = operator
        self.start = None

    async def result(self, method, *args):
        if method == 'exec.approval.resolve':
            probe.require(self.start is None, 'duplicate_resolution')
            self.start = time.monotonic_ns()
        return await self.operator.result(method, *args)


def rss(pid):
    value = subprocess.check_output(['ps', '-o', 'rss=', '-p', str(pid)], timeout=5)
    return int(value.strip())


@asynccontextmanager
async def fixture(server, work, evidence):
    async with (
        probe.git_fixture(work) as (config, port, env, model, _),
        probe.start_gateway(server, work, config, port, env, evidence) as (operator, pid),
        await probe.connect_socket(port) as socket,
    ):
        panel = probe.Gateway(socket)
        enrollment = await operator.result('gateway.ticket.create')
        await probe.paired(panel, bootstrap_ticket=enrollment['ticket'])
        seen = set()
        session, _ = await probe.turn(panel, model)
        probe.check_git_schema(model.schema, model.bash_description)

        async def trial():
            job, _ = await probe.start_git(panel, model, session, seen, 'start')
            children = await asyncio.to_thread(probe.git_pids, pid)
            probe.require(len(children) == 1, 'native_git_expected')
            clock = ResolutionClock(operator)
            close = {'process_action': 'close_stdin', 'process_id': job}
            _, reply = await probe.turn(panel, model, close, session=session,
                                        approval=(clock, f'Close input to Git job {job}'))
            probe.require(probe.tool_value(reply, 'close') == {'status': 'closed', 'process_id': job},
                          'close_receipt')
            end = model.sent_ns + model.roundtrip_ns
            probe.require(clock.start is not None and model.sent_ns <= clock.start <= end, 'clock')
            await probe.check_read(panel, model, session, job, 'done')
            probe.require(not await asyncio.to_thread(probe.git_pids, pid), 'child_survived')
            return {'resolve_to_closed_ms': (end - clock.start) / 1e6,
                    'core_rss_kib': await asyncio.to_thread(rss, pid)}

        yield trial
        probe.check_canary_absent(model)


async def run(args, result):
    servers = {side: getattr(args, side).resolve(strict=True) for side in ('base', 'candidate')}
    for side, server in servers.items():
        result[side] = {'server_sha256': sha256(server), 'samples': [],
                        'provider_sha256': sha256(installed_provider(server))}
        probe.require(result[side]['provider_sha256'] == result['base']['provider_sha256'],
                      'provider_mismatch')
    # A fresh session and process keep long-lived job quotas out of the EOF measurement.
    for i in range(args.count + 5):
        for side in pair_sides(i, 5):
            result['order'].append([i, side])
            sample = {'trial': i, 'warmup': i < 5}
            with tempfile.TemporaryDirectory(prefix='aleph-end-') as directory:
                async with fixture(servers[side], Path(directory).resolve(), sample) as trial:
                    sample.update(await trial())
            result[side]['samples'].append(sample)
    for side in servers:
        for metric in ('gateway_cold_ready_ms', 'resolve_to_closed_ms', 'core_rss_kib'):
            result[side][metric] = distribution([s[metric] for s in result[side]['samples'][5:]])


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ('--base', '--candidate', '--out'):
        parser.add_argument(flag, type=Path, required=True)
    parser.add_argument('--count', type=int, default=30)
    args = parser.parse_args()
    if args.count < 1 or args.out.exists():
        parser.error('use a positive pair count and a new output file')
    result = {'status': 'failed', 'order': [], 'warmups': 5, 'count': args.count}
    try:
        asyncio.run(run(args, result))
        result['status'] = 'complete'
    except Exception as error:
        result['failure'] = type(error).__name__
        raise
    finally:
        write_evidence(args.out, result)
