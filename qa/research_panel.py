"""Exercise a packaged Panel with a native IPC writer and a paired Web reader."""
import argparse
import asyncio
from functools import partial
import json
from pathlib import Path
import subprocess
from unittest.mock import patch

from mode_profiles_bench import distribution, sha256
import research_dual as dual


def browser(rpc, port, study, width, output, samples):
    config = dict(ticket=rpc('gateway.ticket.create', {})['ticket'], port=port, width=width,
                  out=str(output), study=study, samples=samples)
    with subprocess.Popen(['node', str(Path(__file__).with_suffix('.cjs'))], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, text=True, encoding='utf-8') as child:
        try:
            child.stdin.write(json.dumps(config) + '\n')
            child.stdin.flush()
            writes = 0
            current = None
            for line in child.stdout:
                request = json.loads(line)
                assert request == {'edit': writes} and writes < samples
                # Read after the browser edit. Each commit supplies the next revision.
                if current is None:
                    current = rpc('research.get', dual.target(study))
                command = dual.command(current, f'edit-{width}-{writes}', kind='edit_question',
                                       id=current['questions'][0]['id'], text=f'IPC {width}/{writes}')
                current = rpc('research.update', command)
                writes += 1
            assert child.wait(timeout=10) == 0 and writes == samples
        finally:
            if child.poll() is None:
                child.terminate()
    latest = rpc('research.get', dual.target(study))
    assert latest['reports'][0]['stale'] and latest['state'] == 'paused'
    assert any(q['text'] == f'Follow-up {width}' for q in latest['questions'])
    times = json.loads((output / f'{width}-ms.json').read_text())
    assert len(times) == samples and all(t >= 0 for t in times)
    return dict(revision=latest['revision'], visible_ms=distribution(times))


def run(binary, web, output, samples):
    assert (web / 'index.html').is_file()
    model = dual.ResearchModel({})
    config = dual.gateway.write_config

    def setup(home, port, _panel, **kwargs):
        config(home, port, web, **kwargs)

    install = partial(dual.gateway.install, tool_turn=model.tool_turn)
    with patch.object(dual.gateway, 'install', install), patch.object(dual.gateway, 'write_config', setup), \
            dual.dual.desktop_core(binary, output, model.reply) as (rpc, home, proc, port):
        async def local(method, params):
            return await asyncio.to_thread(rpc, method, params)

        toggle = partial(dual.network, binary, home, proc, rpc, port)
        disabled = toggle()
        study = asyncio.run(dual.start_study(local, dual.BRIEF, settled=True))
        dual.check_report(study, model)
        ready = toggle(disabled, True)
        try:
            result = {width: browser(rpc, port, study, width, output, samples) for width in (1360, 390)}
            result['server_sha256'] = sha256(binary)
            (output / 'receipt.json').write_text(json.dumps(result, indent=2) + '\n')
        finally:
            toggle(ready, False)


if __name__ == '__main__':
    if not __debug__:
        raise RuntimeError('assertions required')
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('server', type=Path)
    parser.add_argument('panel', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--samples', type=int, default=15)
    args = parser.parse_args()
    run(args.server.resolve(), args.panel.resolve(), args.output.resolve(), args.samples)
