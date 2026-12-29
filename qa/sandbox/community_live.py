"""Run real Aleph sandbox management and chat tools in private macOS fixtures."""

import argparse
import asyncio
from contextlib import asynccontextmanager
import json
import os
from pathlib import Path
import platform
import select
import shutil
import subprocess
import sys
import tempfile
import time

from gateway_shell_interaction import GitDialogueModel, start_gateway
from gateway_startup import HOST, configure_shell, socket_port
from release_lifecycle import sha256

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from nsh_desktop_ipc_smoke import desktop_network_listeners, shell_policy_desktop
from nsh_panel_gateway import shell_policy_config


class ToolModel(GitDialogueModel):
    """Use the fixed local model's tool round trip for both foreground modes."""

    def __init__(self):
        super().__init__()
        self.turn_number = 0

    def arm(self, arguments):
        _, future = super().arm(arguments)
        # Random hex in the prompt can be masked as PII before it reaches the model.
        self.turn_number += 1
        self.message = f'Community sandbox QA turn {self.turn_number}.'
        self.tool_id = f'toolu_sandbox_{self.turn_number}'
        return self.message, future

    def sse(self, request, text):
        was_sent = getattr(self, 'sent', False)
        response = super().sse(request, text)
        if not was_sent and getattr(self, 'sent', False) and 'language' in self.arguments:
            assert 'code_exec' in {tool['name'] for tool in request['tools']}
            assert b'"name": "bash"' in response
            return response.replace(b'"name": "bash"', b'"name": "code_exec"', 1)
        return response


@asynccontextmanager
async def channel(server, root, config, env, port, desktop, digest):
    if desktop:
        # Only the socket needs a short launch path on macOS. HOME stays under --work-root.
        with tempfile.TemporaryDirectory(dir=server.parent.parent, prefix='ipc-') as launch, \
                shell_policy_desktop(server, Path(launch), config, env, expected=digest, errors_dir=root) as (rpc, child):
            assert not desktop_network_listeners(child.pid)

            async def call(method, params):
                return await asyncio.to_thread(rpc, method, params)

            yield call
    else:
        async with start_gateway(server, root, config, port, env) as (rpc, _):
            async def call(method, params):
                response = await rpc.call(method, params)
                if 'error' in response:
                    raise RuntimeError(response['error'])
                return response['result']

            yield call


async def community(call):
    rows = await call('capabilities.describe', {'namespace': 'aleph/resources'})
    statuses = {row['descriptor']['id']: row['descriptor']['provider_status']
                for row in rows['capabilities'] if row['descriptor']['id'].startswith('aleph/resources/sandbox')}
    assert 'aleph/resources/sandbox' in statuses, statuses
    return statuses.get('aleph/resources/sandbox.demo')


async def wait_for(predicate):
    async with asyncio.timeout(30):
        while not predicate():
            await asyncio.sleep(.05)


async def turn(call, model, *, cancel=None, arguments=None):
    message, future = model.arm(arguments or {'cmd': 'echo sample', 'working_dir': 'sub'})
    run = await call('chat.send', {'channel': 'gui:chat', 'message': message, 'mode': 'code', 'exec_tier': 'full'})
    if cancel:
        await wait_for(lambda: (cancel / 'request').exists() or future.done())
        assert not future.done(), future.result()
        assert (await community(call))['available']
        reply = await call('chat.abort', {key: run[key] for key in ('session_key', 'run_id')})
        assert reply['aborted'], reply
        await wait_for(lambda: (cancel / 'cancelled').exists())
        assert (cancel / 'cancelled').read_text() == json.loads((cancel / 'request').read_text())['execution_id']
        future.cancel()
    else:
        try:
            result = await asyncio.wait_for(future, timeout=35)
        except TimeoutError as exc:
            history = await call('chat.history', {'session_key': run['session_key'], 'limit': 1})
            raise TimeoutError(f"{run['run_id']} {model.tool_id} sent={model.sent} "
                               f"active_run={history['active_run']!r}") from exc
        assert result is not None, run
    async with asyncio.timeout(25):
        while (await call('chat.history', {'session_key': run['session_key'], 'limit': 16}))['active_run']:
            await asyncio.sleep(.2)
    if cancel:
        return
    if result.get('is_error'):
        return result
    try:
        return json.loads(result['content'])
    except json.JSONDecodeError as exc:
        raise AssertionError(f"{run['run_id']} {model.tool_id} expected JSON, got {result['content'][:120]!r}") from exc


async def exercise(server, root, peer, digest, desktop, plugin):
    model = ToolModel()
    root.mkdir(mode=0o700)
    cli = server.with_name('aleph')
    output = root / 'observed'
    output.mkdir()
    # The local plugin installer uses the source directory name as the install key.
    package = root / 'demo'
    package.mkdir()
    shutil.copy2(peer, package / 'program.exe')
    manifest = {'id': 'demo', 'protocol': 'aleph.sandbox.v1', 'entry': 'program.exe', 'modes': ['bash', 'code_exec'],
                'policy_features': ['filesystem', 'protected_paths', 'subprocess', 'resource_limits', 'environment',
                                    'stdin', 'network_none', 'network_allow_hosts', 'network_allow_all',
                                    'network_loopback_ports', 'local_binding']}
    descriptor = package / 'adapter.json'
    descriptor.write_text(json.dumps(manifest, separators=(',', ':')))
    if plugin:
        (package / 'aleph.plugin.toml').write_text("sandbox_adapter='adapter.json'\n[plugin]\nid='demo'\nname='demo'\nversion='1.0.0'\n")
    async with await asyncio.start_server(model.handle, HOST, 0) as fixture:
        port = socket_port()
        config, env = configure_shell(root, port, fixture.sockets[0].getsockname()[1])
        with config.open('a') as file:
            file.write(shell_policy_config(None))
        workspace = config.parent / 'workspaces/main'
        (workspace / 'sub').mkdir(parents=True)
        scope = ['--workspace', workspace]

        def command(*args, reject=False, confirm=False):
            if confirm:
                import pty
                master, slave = pty.openpty()
                try:
                    with subprocess.Popen(args, cwd=root, env=env, stdin=slave, stdout=subprocess.PIPE,
                                          stderr=slave, text=True) as proc:
                        try:
                            deadline = time.monotonic() + 35
                            prompt = b''
                            while proc.poll() is None and b'[yes/no]' not in prompt:
                                if select.select([master], [], [], .1)[0]:
                                    prompt += os.read(master, 8192)
                                if len(prompt) > 65536 or time.monotonic() > deadline:
                                    raise AssertionError('unexpected confirmation output')
                            if b'[yes/no]' in prompt:
                                if args[2] == 'select':
                                    assert '第三方'.encode() in prompt and args[7].encode() in prompt, prompt
                                os.write(master, b'yes\n')
                            stdout, _ = proc.communicate(timeout=35)
                        finally:
                            if proc.poll() is None:
                                proc.kill()
                    stderr = prompt.decode(errors='replace')
                finally:
                    os.close(master)
                    os.close(slave)
            else:
                proc = subprocess.run(args, cwd=root, env=env, stdin=subprocess.DEVNULL,
                                      capture_output=True, text=True, timeout=35)
                stdout, stderr = proc.stdout, proc.stderr
            assert (proc.returncode != 0) == reject, (args, proc.returncode, stdout, stderr)
            return stdout

        def admin(action, *args, reject=False):
            text = command(cli, 'sandbox', action, *args, reject=reject, confirm=action not in ('inspect', 'status'))
            return None if reject else json.loads(text)

        def install(case):
            (package / 'control').write_text(f'{case}\n{output}')
            if plugin:
                command(server, 'plugins', 'install', package)
            else:
                assert admin('register', descriptor)['id'] == 'demo'

        def authorize():
            review = admin('inspect', 'demo', *scope)
            assert review['manifest'] == manifest and review['trust_notice'] and review['workspace']['path'] == str(workspace)
            assert bool(review['source']['plugin']) == plugin
            select = ['select', 'demo', *scope, '--digest', review['digest'], '--revision', str(review['revision'])]
            admin(*select[:-1], str(review['revision'] + 1), reject=True)
            admin(*select[:5], '0' * 64, *select[6:], reject=True)
            command(cli, 'sandbox', *select, reject=True)
            admin(*select)
            admin(*select, reject=True)
            assert not (output / 'pid').exists()

        def serving():
            return channel(server, root, config, env, port, desktop, digest)

        command(cli, 'sandbox', 'info')
        command(cli, 'sandbox', 'run', '--network', 'none', '--', '/bin/echo', 'legacy')
        command(cli, '--server', 'ws://127.0.0.1:1', 'sandbox', 'register', descriptor, reject=True, confirm=True)
        command(cli, '--config', config, 'sandbox', 'register', descriptor, reject=True, confirm=True)
        command(server, '--config', config, 'sandbox-admin', '{"action":"status"}', reject=True)
        command(server, 'sandbox-admin', '{"action":"status","root":"."}', reject=True)
        # A terminal and concrete consent cannot authorize a shared registry.
        registry = config.parent / 'data/community-sandbox'
        registry.mkdir(parents=True, exist_ok=True)
        registry.chmod(0o755)
        try:
            register = json.dumps({'action': 'register', 'manifest': str(descriptor)})
            command(server, 'sandbox-admin', register, reject=True, confirm=True)
            assert not (registry / 'registry.json').exists()
        finally:
            registry.chmod(0o700)
        install('ok')
        async with serving() as call:
            initial = await community(call)
            assert initial['declared'] and not initial['authorized'] and initial['plugin'] == plugin, initial
            before = admin('status')
            rejected_rpc = []
            for action in ['register', 'select', 'revoke', 'reset', 'ack-cleanup']:
                try:
                    await call(f'sandbox.{action}', {'id': 'demo', 'workspace': str(workspace)})
                except RuntimeError as exc:
                    assert any(code in str(exc).lower() for code in ('-32601', 'not found', 'denied', 'forbidden')), exc
                    rejected_rpc.append(action)
                else:
                    raise AssertionError(action)
            assert before == admin('status')
            marker = config.parent / 'data/community-sandbox/agent-probe'
            blocked = await turn(call, model, arguments={'cmd': f'/usr/bin/touch "{marker}"'})
            assert blocked.get('is_error') or blocked.get('success') is False, blocked
            assert not marker.exists() and before == admin('status')
            interactive = await turn(call, model, arguments={
                'cmd': f'{cli} sandbox revoke demo', 'interactive': True,
            })
            assert interactive.get('is_error') and 'invalid protected Bash request' in str(interactive), interactive
            assert admin('status') == before and not (output / 'pid').exists()
            native = await turn(call, model)
            assert native['success'] and 'sample' in native['stdout'] and not (output / 'pid').exists(), native
            authorize()
            selected = await community(call)
            assert selected['selected'] and selected['authorized'] and not selected['available'], selected
            external = await turn(call, model)
            # The fixed peer declares a two-byte truncation. Bash withholds this incomplete output.
            assert external.get('success') and external['stdout_truncated_bytes'] == 2, external
            assert 'output withheld' in external['stdout'], external
            frame = json.loads((output / 'request').read_text())
            assert frame['mode'] == 'bash' and frame['cwd'] == 'sub' and not frame['env'], frame
            assert frame['filesystem']['read'] == frame['filesystem']['write'] == ['sub'], frame
            assert 'sub/.git' in frame['filesystem']['protected_write_paths']
            assert all(tag in external['advisory'] for tag in ['third-party', 'demo', frame['execution_id']]), external
            (output / 'request').unlink()
            code = await turn(call, model, arguments={'language': 'java_script', 'code': '1+1'})
            assert code.get('success') and code['stdout_truncated_bytes'] == 2, code
            assert code['stdout'] == 'abcdef' * 128 and code['truncated'], code
            js = json.loads((output / 'request').read_text())
            assert js['mode'] == 'code_exec' and js['program'] == 'node' and not js['env'], js
            assert js['execution_id'] != frame['execution_id'] and js['execution_id'] in code['advisory']
            for name in ('request', 'pid'):
                (output / name).unlink()
        async with serving() as call:
            assert (await community(call))['authorized']
            if plugin:
                command(server, 'plugins', 'uninstall', 'demo')
                removed = await community(call)
                assert removed['selected'] and not removed['declared'] and not removed['available'], removed
            install('wait')
            assert not (await community(call))['authorized']
            authorize()
            await turn(call, model, cancel=output)
            status = admin('status')
            assert not status['running'] and not status['cleanup_unconfirmed'], status
            admin('revoke', 'demo')
            (output / 'request').unlink()
        async with serving() as call:
            revoked = await community(call)
            assert revoked['selected'] and not revoked['authorized'] and not revoked['available'], revoked
            denied = await turn(call, model)
            assert denied.get('is_error') or denied.get('success') is False, denied
            assert not (output / 'request').exists()
            revision = str(admin('status')['revision'])
            admin('ack-cleanup', 'demo', '--revision', revision, reject=True)
            if not plugin:
                (output / 'pid').unlink()
                install('unconfirmed')
                authorize()
                incomplete = await turn(call, model)
                assert incomplete.get('is_error') or incomplete.get('success') is False, incomplete
                assert (await community(call))['cleanup_unconfirmed']
                pending = admin('status')
                assert pending['cleanup_unconfirmed'] == ['demo'] and not pending['running'], pending
                revision = str(pending['revision'])
                admin('reset', *scope, '--revision', revision, reject=True)
                try:
                    os.kill(int((output / 'pid').read_text()), 0)
                except ProcessLookupError:
                    pass
                else:
                    raise AssertionError('fixture is still running')
                admin('ack-cleanup', 'demo', '--revision', revision)
                cleared = admin('status')
                assert not cleared['cleanup_unconfirmed'] and cleared['audit'][-1]['action'] == 'ack-cleanup'
                revision = str(cleared['revision'])
                (output / 'request').unlink()
            admin('reset', *scope, '--revision', revision)
            assert not (await community(call))['selected']
            restored = await turn(call, model)
            assert restored['success'] and 'sample' in restored['stdout'] and not (output / 'request').exists(), restored
        final = admin('status')
        assert not final['bindings'] and not final['running'] and not final['cleanup_unconfirmed'], final
        return {'desktop_ipc': desktop, 'plugin': plugin, 'execution_id': frame['execution_id'],
                'code_exec': js['execution_id'], 'agent_write_denied': not marker.exists(),
                'interactive_refused_revision': before['revision'], 'rejected_rpc': rejected_rpc,
                'native_before': native['stdout'].strip(),
                'selected_idle': selected, 'revoked_after_restart': revoked,
                'cancelled': (output / 'cancelled').read_text(), 'revision': final['revision'],
                'audit': [event['action'] for event in final['audit']], 'native_after': restored['stdout'].strip()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ('server', 'cli', 'provider', 'peer', 'receipt', 'work-root'):
        parser.add_argument('--' + key, type=Path, required=True)
    args = parser.parse_args()
    if sys.platform != 'darwin' or not __debug__:
        parser.error('requires macOS and Python assertions')
    work_root = args.work_root.resolve()
    qa = Path(__file__).resolve().parents[2] / 'target/qa'
    if not work_root.is_relative_to(qa.resolve()):
        parser.error('--work-root must be inside target/qa')
    if not args.receipt.resolve().is_relative_to(work_root):
        parser.error('--receipt must be inside --work-root')
    work_root.mkdir(parents=True, exist_ok=True)
    evidence = {key: sha256(getattr(args, key)) for key in ('server', 'cli', 'provider', 'peer')}
    evidence['runs'] = []
    # The installed binary chain rejects group-writable ancestors of the checkout.
    with tempfile.TemporaryDirectory(prefix='aleph-5d-') as folder, \
            tempfile.TemporaryDirectory(dir=work_root, prefix='community-') as work:
        base = Path(folder).resolve()
        server = base / 'bin/aleph-server'
        revision = 'dev-' + evidence['provider']
        directory = server.parent / 'aleph-providers/sandbox' / revision
        directory.mkdir(parents=True)
        shutil.copy2(args.server, server)
        shutil.copy2(args.cli, server.with_name('aleph'))
        shutil.copy2(args.provider, directory / 'aleph-sandbox-provider')
        (directory.parent / 'default-revision').write_text(revision + '\n')
        target = {'arm64': 'aarch64', 'x86_64': 'x86_64'}[platform.machine()]
        (directory / 'manifest.json').write_text(json.dumps({'revision': revision, 'protocol': 5,
            'platform': 'macos-' + target, 'sha256': evidence['provider']}))
        for desktop in (False, True):
            for plugin in (False, True):
                run = asyncio.run(exercise(server, Path(work) / f'{int(desktop)}{int(plugin)}', args.peer.resolve(),
                                           evidence['server'], desktop, plugin))
                print(json.dumps(run), flush=True)
                evidence['runs'].append(run)
    args.receipt.write_text(json.dumps(evidence, indent=2) + '\n')


if __name__ == '__main__':
    main()
