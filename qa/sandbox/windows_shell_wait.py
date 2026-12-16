"""Windows start-to-wait or streaming diagnostics, separate from the strict benchmark."""
import argparse
import asyncio
import json
from contextlib import AsyncExitStack
from dataclasses import replace
from functools import partial
from pathlib import Path
import sys

import shell_interaction as qa


STREAM_RETRY_MS = 1200
DRIVE_ERRORS = (
    "尝试对 'FileSystem' 提供程序执行 InitializeDefaultDrives 操作失败。\n",
    "Attempting to perform the InitializeDefaultDrives operation on the 'FileSystem' provider failed.\n",
)
# Both builds must release the same marker even if PowerShell cannot enumerate parent directories.
WORKSPACE = ("if ($PWD.ProviderPath -cne [Environment]::CurrentDirectory) { "
             "$null=New-PSDrive -Name QA -PSProvider FileSystem -Root ([Environment]::CurrentDirectory) "
             "-ErrorAction Stop; Set-Location -LiteralPath 'QA:/' -ErrorAction Stop }; ")


def stream_job(work, *, read_ms=None):
    job = qa.measure_job(work, read_ms=read_ms)
    request, retry = next(job)
    diagnostics = []
    while True:
        if 'cmd' in request:
            request = request | {'cmd': WORKSPACE + request['cmd']}
        action = request.get('process_action', 'start' if request.get('background') else 'release')
        receipt = yield request, retry
        output = receipt.output
        if action == 'read':
            view = qa.tool_object(receipt, 'read')
            stream = view.get('stderr')
            if isinstance(stream, dict) and is_drive_error(stream.get('text')):
                diagnostics.append(action)
                stream['text'] = ''
                output = output | {'stdout': json.dumps(view)}
        elif action in ('release', 'wait') and isinstance(output, dict) and is_drive_error(output.get('stderr')):
            diagnostics.append(action)
            output = output | {'stderr': ''}
        try:
            request, retry = job.send(replace(receipt, output=output))
        except StopIteration as done:
            return done.value | {'drive_diagnostics': diagnostics}


def is_drive_error(text):
    return isinstance(text, str) and text.replace('\r\n', '\n') in DRIVE_ERRORS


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


async def stream_turn(gateway, work, item, loads, window, record_failures):
    try:
        await qa.measure_turn(*gateway, work, 5, item, loads, job=partial(stream_job, read_ms=window))
    except (qa.MeasurementError, TimeoutError) as error:
        if not record_failures:
            raise
        rows = item['samples']
        rows.append({'workload': work.name, 'trial': work.token, 'warmup': len(rows) < 5 * len(loads),
                     'failure': str(error) if isinstance(error, qa.MeasurementError) else 'timeout'})


async def capture(args, result):
    async with AsyncExitStack() as stack:
        gateways = {}
        for side in ('base', 'candidate'):
            server = getattr(args, side).resolve(strict=True)
            item = result[side] = {'samples': [], **qa.build_evidence(server)}
            home = Path(stack.enter_context(qa.fixture_directory(prefix='shell-wait-'))).resolve()
            gateways[side] = await stack.enter_async_context(qa.running_gateway(server, home, args.streaming, item))
        if args.streaming:
            loads = ('cancel',) if args.cancel_only else qa.LOADS
            for side, work in qa.paired_order(30, 5, True, loads=loads):
                work = replace(work, retry_interval_s=STREAM_RETRY_MS / 1000)
                result['order'].append([side, work.token])
                window = args.candidate_read_ms if side == 'candidate' else args.base_read_ms
                await stream_turn(gateways[side], work, result[side], loads, window, args.record_failures)
            result['failure_count'] = sum('failure' in row for side in gateways for row in result[side]['samples'])
            if result['failure_count']:
                raise qa.MeasurementError('failed_turns')
            for side in gateways:
                item = result[side]
                item['distributions'] = qa.distributions(item['samples'], loads)
                if any(d['count'] != 30 for group in item['distributions'].values() for d in group.values()):
                    raise qa.MeasurementError('incomplete_pair')
            return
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
    parser.add_argument('--streaming', action='store_true', help='Measure cursor reads and cancellation with drive diagnostics counted separately')
    parser.add_argument('--candidate-read-ms', type=int,
                        help='Request a bounded wait for first output on the candidate only')
    parser.add_argument('--base-read-ms', type=int, help='First-read wait when the baseline also supports it')
    parser.add_argument('--record-failures', action='store_true',
                        help='Finish the streaming schedule after a failed turn and exit nonzero')
    parser.add_argument('--cancel-only', action='store_true', help='Measure only kill to confirmed cleanup')
    args = parser.parse_args()
    if (args.cancel_only or args.record_failures) and not args.streaming:
        parser.error('--cancel-only and --record-failures require --streaming')
    for window in (args.base_read_ms, args.candidate_read_ms):
        if window is not None and (not args.streaming or not 1 <= window <= 10000):
            parser.error('first-read waits require --streaming and a value from 1 to 10000')
    if sys.platform != 'win32' or args.out.exists():
        parser.error('requires Windows and a new output file')
    result = {'status': 'failed', 'order': [], 'warmups': 5, 'count': 30}
    if args.streaming:
        result.update(mode='windows_stream_diagnostic', cancel_only=args.cancel_only, retry_interval_ms=STREAM_RETRY_MS,
                      candidate_read_ms=args.candidate_read_ms, base_read_ms=args.base_read_ms,
                      record_failures=args.record_failures, strict=False)
    try:
        asyncio.run(capture(args, result))
        result['status'] = 'complete'
    except Exception as error:
        result['failure'] = str(error) if isinstance(error, qa.MeasurementError) else type(error).__name__
    qa.write_evidence(args.out, result)
    return int(result['status'] != 'complete')


if __name__ == '__main__':
    raise SystemExit(main())
