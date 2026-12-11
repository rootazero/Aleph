#!/usr/bin/env python3
"""Run the cross-interface protocol scenario against a staged Windows Gateway."""

import argparse
import asyncio
import os
import sys
from contextlib import asynccontextmanager
from pathlib import Path

import drive


@asynccontextmanager
async def gateway(root, server, port):
    home = root / 'home'
    temp = root / 'temp'
    temp.mkdir()
    env = {key: os.environ[key] for key in ('PATH', 'SystemRoot', 'WINDIR') if key in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), ALEPH_HOME=str(home / '.aleph'),
               APPDATA=str(home / 'AppData/Roaming'), LOCALAPPDATA=str(home / 'AppData/Local'),
               TEMP=str(temp), TMP=str(temp), RUST_MIN_STACK='268435456')
    with (root / 'gateway.log').open('wb') as log:
        process = await asyncio.create_subprocess_exec(str(server), '--port', str(port),
                                                       '--bundled-content-only', 'start', cwd=root,
                                                       env=env, stdout=log, stderr=log)

        def listening():
            drive.check(process.returncode is None, ('Gateway exited', process.returncode, log.name))
            return drive.listener(process.pid, drive.HOST, port)

        try:
            await drive.eventually(listening, 'Gateway did not own its loopback listener', 90)
            yield
        finally:
            if process.returncode is None:
                process.terminate()
                await process.wait()


async def run(root, server, provider):
    port = drive.free_port()
    model_port = drive.free_port()
    drive.configure(root, port, provider, model_port=model_port, outbound_fixture=False,
                    expose=drive.PLUGIN_EXPOSE)
    await drive.plant_plugin(root)
    async with gateway(root, server, port):
        retired, restored = await drive.plugin_tool_round_trip(root, port, provider, model_port)
    drive.report('windows_stdio_instances', retired=retired, restored=restored)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--gateway', type=Path, required=True)
    parser.add_argument('--provider', type=Path, required=True)
    parser.add_argument('--work-dir', type=Path, required=True)
    args = parser.parse_args()
    if sys.platform != 'win32':
        parser.error('this compatibility runner requires Windows')
    root = args.work_dir.resolve()
    root.mkdir(parents=True)
    server, provider = args.gateway.resolve(strict=True), args.provider.resolve(strict=True)
    drive.report('artifacts', platform=sys.platform, gateway_sha256=drive.digest(server),
                 provider_sha256=drive.digest(provider), provider_revision=provider.parent.name, root=str(root))
    asyncio.run(run(root, server, provider))


if __name__ == '__main__':
    main()
