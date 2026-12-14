"""Windows-only diagnostic for start-to-wait latency, separate from the strict streaming benchmark."""
import argparse
import asyncio
from contextlib import AsyncExitStack
from dataclasses import replace
from pathlib import Path
import sys
import tempfile

import shell_interaction as qa


def wait_job(work):
    command = "Write-Output 'shell qa first output'; Write-Output 'shell qa second row 00'"
    start = yield {'cmd': command, 'background': True, 'timeout': 20}, False
    ack = qa.tool_object(start, 'launch_ack')
    process = ack.get('process_id')
    if ack.get('status') != 'starting' or type(process) is not int or process <= 0:
        raise qa.MeasurementError('invalid_ack')
    wait = yield {'process_action': 'wait', 'process_id': process, 'timeout': 20}, False
    if not isinstance(wait.output, dict) or not isinstance(wait.output.get('stderr'), str):
        raise qa.MeasurementError('invalid_wait')
    # Count stderr separately. Never publish its contents or relax the strict runner.
    checked = replace(wait, output=wait.output | {'stderr': ''})
    if qa.tool_stdout(checked, 'wait') != work.first + work.second:
        raise qa.MeasurementError('output_mismatch')
    return {'completion_ms': qa.milliseconds(start.sent_ns, wait.received_ns),
            'stderr_present': bool(wait.output['stderr'])}


async def capture(args, result):
    async with AsyncExitStack() as stack:
        gateways = {}
        for side in ('base', 'candidate'):
            server = getattr(args, side).resolve(strict=True)
            item = result[side] = {'samples': [], **qa.build_evidence(server)}
            home = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix='shell-wait-'))).resolve()
            gateways[side] = await stack.enter_async_context(qa.running_gateway(server, home, False, item))
        for index in range(35):
            work = qa.Workload('short', f'shell-qa-{index:04d}-short', 'powershell', True)
            for side in qa.pair_sides(index, 5):
                result['order'].append([side, index])
                await qa.measure_turn(*gateways[side], work, 5, result[side], ('short',), job=wait_job)
        for side in gateways:
            samples = [row for row in result[side]['samples'] if not row['warmup']]
            if len(samples) != 30:
                raise qa.MeasurementError('incomplete_pair')
            result[side]['stderr_count'] = sum(row['stderr_present'] for row in samples)
            result[side]['completion_ms'] = qa.distribution([row['completion_ms'] for row in samples])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ('base', 'candidate', 'out'):
        parser.add_argument('--' + key, type=Path, required=True)
    args = parser.parse_args()
    if sys.platform != 'win32' or args.out.exists():
        parser.error('requires Windows and a new output file')
    result = {'status': 'failed', 'order': [], 'warmups': 5, 'count': 30}
    try:
        asyncio.run(capture(args, result))
        result['status'] = 'complete'
    except Exception as error:
        result['failure'] = str(error) if isinstance(error, qa.MeasurementError) else type(error).__name__
    qa.write_evidence(args.out, result)
    return int(result['status'] != 'complete')


if __name__ == '__main__':
    raise SystemExit(main())
