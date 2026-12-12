"""Check batch form writes through a real Gateway, Provider and disposable Chrome."""
import argparse
import asyncio
import json
from pathlib import Path
import re
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[4] / 'qa/browser_live'))
import provider_authorization as qa


async def fields(owner):
    snapshot = (await qa.tool(owner, 'browser_snapshot'))['snapshot']
    result = []
    for name in ('alpha', 'beta'):
        rows = [row for row in snapshot.splitlines() if name in row and '[ref=' in row]
        qa.require(len(rows) == 1, f'expected one {name} input in {snapshot}')
        result.append(dict(ref_id=re.search(r'\[ref=([^\]]+)\]', rows[0])[1], value=name.upper()))
    return result


async def verify(owner, url, root):
    tab = await qa.tool(owner, 'browser_open', url=url, engine='chromium')

    async def evaluate(script):
        async with qa.chrome_socket(root, tab['tab_id']) as page:
            reply = await qa.cdp_call(page, 'Runtime.evaluate', {'expression': script, 'returnByValue': True})
            qa.require('exceptionDetails' not in reply, str(reply))
            return reply['result']['value']

    async with asyncio.timeout(10):
        while await evaluate('[location.href, document.readyState]') != [url, 'complete']:
            await asyncio.sleep(0.05)
    setup = """document.body.innerHTML = '<input aria-label="alpha" value="initial"><input aria-label="beta">';
        window.writes = []; document.oninput = e => window.writes.push(e.target.value); true"""
    await evaluate(setup)
    batch = await fields(owner)
    await evaluate("window.keep = document.querySelectorAll('input')[1]; window.keep.remove(); true")
    ok, result = await owner.invoke('browser_fill_form', dict(profile='default', fields=batch))
    before = await evaluate("[document.querySelector('input').value, window.writes]")
    print('Detached second input:', before, result.get('message'))
    qa.require(not qa.ran(ok, result) and result.get('filled_count') == 0, str(result))
    qa.require('stale_ref' in result['message'], str(result))
    qa.require(before == ['initial', []], str(before))
    await evaluate(setup)
    batch = await fields(owner)
    success = await qa.tool(owner, 'browser_fill_form', fields=batch)
    after = await evaluate("Array.from(document.querySelectorAll('input'), el => el.value)")
    qa.require(success.get('filled_count') == 2 and after == ['ALPHA', 'BETA'], str((success, after)))
    print('Live inputs:', after, success['filled_count'])


async def run(args):
    with tempfile.TemporaryDirectory(prefix='form-', dir=args.scratch_dir) as directory:
        root = Path(directory).resolve()
        binary = qa.stage(root, args)
        failures = []
        fixture = await asyncio.start_server(lambda r, w: qa.serve_fixture(r, w, {}, failures), qa.HOST, 0)
        async with fixture, asyncio.timeout(150):
            url = f'http://{qa.HOST}:{fixture.sockets[0].getsockname()[1]}'
            port = qa.socket_port()
            config, env = qa.configuration(root, args.chrome, port, url)
            policy = Path(env['ALEPH_HOME']) / 'approval-policy.json'
            settings = json.loads(policy.read_text())
            settings['defaults']['browser_fill'] = 'allow'
            policy.write_text(json.dumps(settings))
            async with qa.gateway(root, binary, config, env, port) as (owner, _):
                await verify(owner, url + '/old', root)
                qa.require(not failures, str(failures))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ('server', 'provider', 'chrome'):
        parser.add_argument('--' + key, type=lambda p: Path(p).resolve(strict=True), required=True)
    parser.add_argument('--scratch-dir', type=Path, default=Path.home() / '.cache')
    parser.set_defaults(require_epochs=False)
    options = parser.parse_args()
    options.scratch_dir.mkdir(parents=True, exist_ok=True)
    asyncio.run(run(options))
