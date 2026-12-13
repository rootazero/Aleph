"""Measure a private Linux Gateway fixture using only its Git child's I/O counters."""
import asyncio
import json
from pathlib import Path
import sys
import tempfile
import time

sys.path.insert(0, 'qa/sandbox')
import gateway_shell_interaction as g


async def timed_turn(panel, model, session, args, io):
    def counters():
        values = dict(row.split(': ') for row in io.read_text().splitlines())
        return int(values['rchar']), int(values['wchar'])

    before = counters()
    start = time.monotonic_ns()
    task = asyncio.create_task(g.turn(panel, model, args, session=session))
    first_read = first_write = None
    while not task.done():
        await asyncio.sleep(0.002)
        read, written = counters()
        now = time.monotonic_ns()
        if read > before[0] and first_read is None:
            first_read = now
        if written > before[1]:
            first_write = now
            break
    _, reply = await task
    end = time.monotonic_ns()
    assert first_read and first_write and model.sent_ns >= start
    return reply, dict(arm_to_model=model.sent_ns - start, model_to_read=first_read - model.sent_ns,
                       read_to_write=first_write - first_read,
                       write_to_model=model.sent_ns + model.roundtrip_ns - first_write,
                       tool=model.roundtrip_ns, total=end - start)


async def exercise(server, work, config, port, env, model, objects, evidence):
    async with g.start_gateway(server, work, config, port, env) as (operator, core):
        ticket = await operator.result('gateway.ticket.create')
        async with await g.connect_socket(port) as socket:
            panel = g.Gateway(socket)
            await g.paired(panel, bootstrap_ticket=ticket['ticket'])
            session, _ = await g.turn(panel, model)
            seen = set()
            job, prompt = await g.start_git(panel, model, session, seen, 'start')
            pid, = g.git_pids(core)
            io = Path('/proc') / str(pid) / 'io'
            for kind in ('commit', 'tree', 'blob', 'tag', 'missing') * 3:
                args = g.answer(job, prompt, objects[kind])
                reply, times = await timed_turn(panel, model, session, args, io)
                prompt = g.check_prompt(g.tool_value(reply, 'timing'), job, kind, seen)
                print(json.dumps(times), flush=True)
            assert list(g.git_pids(core)) == [pid]
            await g.close_git(panel, operator, model, session, job)


if __name__ == '__main__':
    g.exercise_gateway = exercise
    with tempfile.TemporaryDirectory() as root:
        asyncio.run(g.capture_gateway(Path(sys.argv[1]).resolve(), Path(root), {}))
