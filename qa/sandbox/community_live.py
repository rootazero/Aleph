"""Run real Aleph sandbox management and chat tools in private macOS and Windows fixtures."""

import argparse
import asyncio
from contextlib import ExitStack, asynccontextmanager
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
import traceback

from gateway_shell_interaction import GitDialogueModel, start_gateway
from gateway_startup import HOST, configure_shell, socket_port
from release_lifecycle import installed_provider, sha256

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from nsh_desktop_ipc_smoke import desktop_network_listeners, shell_policy_desktop
from nsh_panel_gateway import shell_policy_config


def windows_package(server, cli, provider):
    if (server.name != 'aleph-server.exe' or cli != server.with_name('aleph.exe')
            or provider != installed_provider(server)):
        raise ValueError('expected the prepared Windows installation')
    digest = sha256(provider)
    manifest = json.loads(provider.with_name('manifest.json').read_text(encoding='utf-8'))
    if (provider.parent.name != 'dev-' + digest or manifest != dict(
            revision=provider.parent.name, protocol=5, platform='windows-x86_64', sha256=digest)):
        raise ValueError('invalid Windows sandbox provider manifest')
    return manifest


def release_peer(directory, identity, marker):
    if not os.path.samestat(identity, directory.stat(follow_symlinks=False)):
        raise RuntimeError('observation directory changed before write')
    marker.touch(exist_ok=False)


def assert_reaped(pid):
    if sys.platform == 'win32':
        import ctypes
        from ctypes import wintypes
        kernel = ctypes.WinDLL('kernel32', use_last_error=True)
        kernel.OpenProcess.restype = wintypes.HANDLE
        handle = kernel.OpenProcess(0x100000, False, pid)  # SYNCHRONIZE
        if not handle:
            if ctypes.get_last_error() != 87:  # ERROR_INVALID_PARAMETER
                raise ctypes.WinError(ctypes.get_last_error())
            return
        try:
            assert kernel.WaitForSingleObject(wintypes.HANDLE(handle), 0) == 0, 'fixture is still running'
        finally:
            kernel.CloseHandle(wintypes.HANDLE(handle))
    else:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return
        raise AssertionError('fixture is still running')


def rejection_reason(message):
    if 'entry has an untrusted owner' in message:
        return 'untrusted_owner'
    if 'DACL grants mutation rights outside the operator trust boundary' in message:
        return 'untrusted_dacl'
    if 'unverified PE import' in message:
        return 'unverified_pe_import'
    return None


class PeerRejected(RuntimeError):
    stage = 'other'


def import_refused(runs):
    expected = {(desktop, plugin) for desktop in (False, True) for plugin in (False, True)}
    return (len(runs) == 4 and {(run['desktop_ipc'], run['plugin']) for run in runs} == expected
            and all(run.get('error') == 'PeerRejected' and run.get('stage') == 'install'
                    and run.get('reason') == 'unverified_pe_import' for run in runs))


def check_work_directory(directory, identity):
    assert os.path.samestat(identity, directory.stat(follow_symlinks=False)), 'replacement identity changed'
    assert not any(directory.iterdir()), 'replacement contents changed'


def check_handshake_budget(remaining_ms, elapsed_ms):
    assert elapsed_ms >= 500, 'handshake hold was too short'
    assert 0 < remaining_ms <= 3000 - elapsed_ms, (remaining_ms, elapsed_ms)


def console_worker(args):
    # Run only in a newly allocated, hidden console. Do not touch the operator's console.
    import ctypes
    import msvcrt
    import struct
    from ctypes import wintypes
    kernel = ctypes.WinDLL('kernel32', use_last_error=True)
    with ExitStack() as stack:
        keyboard = os.open('CONIN$', os.O_RDWR)
        stack.callback(os.close, keyboard)
        screen = os.open('CONOUT$', os.O_RDWR)
        stack.callback(os.close, screen)
        source = wintypes.HANDLE(msvcrt.get_osfhandle(keyboard))
        target = wintypes.HANDLE(msvcrt.get_osfhandle(screen))
        text = ctypes.create_unicode_buffer(32768)
        count = wintypes.DWORD()
        with subprocess.Popen(args, stdin=keyboard, stderr=screen, stdout=sys.stdout) as child:
            try:
                deadline = time.monotonic() + 35
                answered = False
                while True:
                    if not kernel.ReadConsoleOutputCharacterW(target, text, len(text), 0, ctypes.byref(count)):
                        raise ctypes.WinError(ctypes.get_last_error())
                    prompt = text[:count.value].rstrip()
                    if child.poll() is not None:
                        assert answered or child.returncode, 'missing local confirmation'
                        break
                    if time.monotonic() >= deadline:
                        raise TimeoutError('missing local confirmation')
                    if '[yes/no]' in prompt:
                        if args[2] == 'select':
                            assert '第三方' in prompt and args[7] in prompt
                        records = b''.join(struct.pack('<H2xiHHHHi', 1, 1, 1, ord(c.upper()), 0, ord(c), 0)
                                           for c in 'yes\r')
                        if not kernel.WriteConsoleInputW(source, records, 4, ctypes.byref(count)) or count.value != 4:
                            raise ctypes.WinError(ctypes.get_last_error())
                        answered = True
                        child.wait(timeout=35)
                        continue
                    time.sleep(.05)
            finally:
                if child.poll() is None:
                    child.kill()
        # Distinguish actual command rejection from a broken console driver.
        print(json.dumps([child.returncode, rejection_reason(prompt)]), file=sys.stderr)


def windows_confirm(args, root, env):
    startup = subprocess.STARTUPINFO()
    startup.dwFlags |= subprocess.STARTF_USESHOWWINDOW
    worker = ('import sys; sys.path.insert(0, sys.argv[1]); '
              'from community_live import console_worker; console_worker(sys.argv[2:])')
    result = subprocess.run([sys.executable, '-B', '-X', 'utf8', '-c', worker, Path(__file__).parent, *args],
                            cwd=root, env=env, stdin=subprocess.DEVNULL, capture_output=True, timeout=80,
                            startupinfo=startup, creationflags=subprocess.CREATE_NEW_CONSOLE, check=True)
    code, reason = json.loads(result.stderr)
    return code, result.stdout.decode('utf-8'), reason


class ToolModel(GitDialogueModel):
    """Use the fixed local model's tool round trip for both foreground modes."""

    turn_label = 'Community sandbox QA'
    tool_prefix = 'toolu_sandbox'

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
        launch_root = root if sys.platform == 'win32' else server.parent.parent
        with tempfile.TemporaryDirectory(dir=launch_root, prefix='ipc-') as launch, \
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
        assert (cancel / 'cancelled').read_text() == json.loads((cancel / 'request').read_text(encoding='utf-8'))['execution_id']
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
    windows = sys.platform == 'win32'
    if windows:
        # Inherit the private installation's DACL. Python 3.13+ replaces it for 0700.
        root.mkdir()
    else:
        root.mkdir(mode=0o700)
    cli = server.with_name('aleph' + server.suffix)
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

        if windows:
            # The legacy CLI searches for a suffixless sibling, then falls back to PATH.
            env['ALEPH_SERVER_BIN'] = str(server)

        def command(*args, reject=False, confirm=False):
            if confirm and windows:
                code, stdout, reason = windows_confirm(args, root, env)
                if code and reason and not reject:
                    raise PeerRejected(reason)
                assert (code != 0) == reject, (args[2], code)
                return stdout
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
                                      capture_output=True, encoding='utf-8', timeout=35)
                stdout, stderr = proc.stdout, proc.stderr
            if proc.returncode and not reject and (reason := rejection_reason(stderr)):
                raise PeerRejected(reason)
            assert (proc.returncode != 0) == reject, (args, proc.returncode, stdout, stderr)
            return stdout

        def admin(action, *args, reject=False):
            text = command(cli, 'sandbox', action, *args, reject=reject, confirm=action not in ('inspect', 'status'))
            return None if reject else json.loads(text)

        def install(case):
            (package / 'control').write_text(f'{case}\n{output}', encoding='utf-8', newline='\n')
            try:
                if plugin:
                    command(server, 'plugins', 'install', package)
                else:
                    assert admin('register', descriptor)['id'] == 'demo'
            except PeerRejected as error:
                error.stage = 'install'
                raise

        def authorize():
            review = admin('inspect', 'demo', *scope)
            assert review['manifest'] == manifest and review['trust_notice']
            reviewed_path = review['workspace']['path']
            if windows:
                # Rust canonicalize returns a verbatim path. Reset matches the persisted spelling.
                assert workspace.samefile(reviewed_path)
                scope[1] = reviewed_path
            else:
                assert reviewed_path == str(workspace)
            assert bool(review['source']['plugin']) == plugin
            select = ['select', 'demo', *scope, '--digest', review['digest'], '--revision', str(review['revision'])]
            admin(*select[:-1], str(review['revision'] + 1), reject=True)
            admin(*select[:5], '0' * 64, *select[6:], reject=True)
            command(cli, 'sandbox', *select, reject=True)
            admin(*select)
            admin(*select, reject=True)
            assert not (output / 'pid').exists()

        async def handshake_budget(call):
            identity = output.stat(follow_symlinks=False)
            async with asyncio.TaskGroup() as group:
                args = {'cmd': 'echo sample', 'working_dir': 'sub', 'timeout': 3}
                pending = group.create_task(turn(call, model, arguments=args))
                await wait_for(lambda: (output / 'hello').exists() or pending.done())
                assert not pending.done(), pending.result()
                start = time.monotonic_ns()
                await asyncio.sleep(.5)
                elapsed = (time.monotonic_ns() - start) // 1_000_000
                assert not (output / 'request').exists()
                release_peer(output, identity, output / 'continue')
            assert pending.result().get('success'), pending.result()
            request = json.loads((output / 'request').read_text(encoding='utf-8'))
            check_handshake_budget(request['remaining_ms'], elapsed)
            assert_reaped(int((output / 'pid').read_text()))
            for name in ('request', 'pid', 'hello', 'continue'):
                (output / name).unlink()
            return {'held_ms': elapsed, 'remaining_ms': request['remaining_ms']}

        async def before_write(call, *, revoke):
            identity = output.stat(follow_symlinks=False)
            async with asyncio.TaskGroup() as group:
                pending = group.create_task(turn(call, model))
                await wait_for(lambda: (output / 'hello').exists() or pending.done())
                assert not pending.done(), pending.result()
                if revoke:
                    await asyncio.to_thread(admin, 'revoke', 'demo')
                else:
                    # The foreground request uses sub as both cwd and policy root.
                    (workspace / 'sub').rename(workspace / 'original')
                    replacement = workspace / 'sub'
                    replacement.mkdir()
                    replaced = replacement.stat(follow_symlinks=False)
                    check_work_directory(replacement, replaced)
                release_peer(output, identity, output / 'continue')
            if not revoke:
                check_work_directory(replacement, replaced)
            refused = pending.result()
            assert refused.get('is_error') or refused.get('success') is False, refused
            assert 'selection unavailable or' in str(refused).lower(), refused
            assert not (output / 'request').exists()
            assert_reaped(int((output / 'pid').read_text()))
            status = admin('status')
            assert not status['running'] and not status['cleanup_unconfirmed'], status
            for name in ('pid', 'hello', 'continue'):
                (output / name).unlink()

        async def timeout_case(call):
            failed = await turn(call, model, arguments={'cmd': 'echo sample', 'working_dir': 'sub', 'timeout': 3})
            assert failed.get('is_error') or failed.get('success') is False, failed
            assert 'timed out' in str(failed).lower(), failed
            request = json.loads((output / 'request').read_text(encoding='utf-8'))
            assert 0 < request['remaining_ms'] <= 3000, request
            assert (output / 'cancelled').read_text() == request['execution_id']
            assert_reaped(int((output / 'pid').read_text()))
            status = admin('status')
            assert not status['running'] and not status['cleanup_unconfirmed'], status
            for name in ('request', 'pid', 'cancelled'):
                (output / name).unlink()
            return request['remaining_ms']

        def serving():
            return channel(server, root, config, env, port, desktop, digest)

        command(cli, 'sandbox', 'info')
        legacy = ([Path(os.environ['SystemRoot']) / 'System32/cmd.exe', '/d', '/c', 'echo legacy']
                  if windows else ['/bin/echo', 'legacy'])
        command(cli, 'sandbox', 'run', '--network', 'none', '--', *legacy)
        command(cli, '--server', 'ws://127.0.0.1:1', 'sandbox', 'register', descriptor, reject=True, confirm=True)
        command(cli, '--config', config, 'sandbox', 'register', descriptor, reject=True, confirm=True)
        command(server, '--config', config, 'sandbox-admin', '{"action":"status"}', reject=True)
        command(server, 'sandbox-admin', '{"action":"status","root":"."}', reject=True)
        # Local consent cannot authorize an unsafe registry.
        registry = config.parent / 'data/community-sandbox'
        registry.parent.mkdir(parents=True, exist_ok=True)
        if windows:
            # A file in the state directory chain must fail before registration.
            registry.touch(exist_ok=False)
        else:
            registry.mkdir(exist_ok=True)
            registry.chmod(0o755)
        try:
            register = json.dumps({'action': 'register', 'manifest': str(descriptor)})
            command(server, 'sandbox-admin', register, reject=True, confirm=True)
            assert not (registry / 'registry.json').exists()
        finally:
            if windows:
                registry.unlink()
            else:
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
            probe = ("Set-Content -LiteralPath '" + str(marker).replace("'", "''") + "' -Value probe -ErrorAction Stop"
                     if windows else f'/usr/bin/touch "{marker}"')
            blocked = await turn(call, model, arguments={'cmd': probe})
            assert blocked.get('is_error') or blocked.get('success') is False, blocked
            assert not marker.exists() and before == admin('status')
            executable = "& '" + str(cli).replace("'", "''") + "'" if windows else str(cli)
            interactive = await turn(call, model, arguments={
                'cmd': f'{executable} sandbox revoke demo', 'interactive': True,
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
            frame = json.loads((output / 'request').read_text(encoding='utf-8'))
            assert frame['mode'] == 'bash' and frame['cwd'] == 'sub' and not frame['env'], frame
            assert frame['filesystem']['read'] == frame['filesystem']['write'] == ['sub'], frame
            assert 'sub/.git' in frame['filesystem']['protected_write_paths']
            assert all(tag in external['advisory'] for tag in ['third-party', 'demo', frame['execution_id']]), external
            (output / 'request').unlink()
            if windows:
                assert_reaped(int((output / 'pid').read_text()))
                (output / 'pid').unlink()
            code = await turn(call, model, arguments={'language': 'java_script', 'code': '1+1'})
            assert code.get('success') and code['stdout_truncated_bytes'] == 2, code
            assert code['stdout'] == 'abcdef' * 128 and code['truncated'], code
            js = json.loads((output / 'request').read_text(encoding='utf-8'))
            assert js['mode'] == 'code_exec' and js['program'] == 'node' and not js['env'], js
            assert js['execution_id'] != frame['execution_id'] and js['execution_id'] in code['advisory']
            if windows:
                assert_reaped(int((output / 'pid').read_text()))
            for name in ('request', 'pid'):
                (output / name).unlink()
        async with serving() as call:
            assert (await community(call))['authorized']
            checks = {}
            if plugin:
                if windows:
                    command(server, 'plugins', 'disable', 'demo')
                    disabled = await community(call)
                    assert disabled['selected'] and not disabled['enabled'] and not disabled['available'], disabled
                    checks['plugin_disabled'] = True
                    command(server, 'plugins', 'enable', 'demo')
                    assert not (await community(call))['authorized']
                command(server, 'plugins', 'uninstall', 'demo')
                removed = await community(call)
                assert removed['selected'] and not removed['declared'] and not removed['available'], removed
            if windows:
                install('before-send')
                authorize()
                checks['handshake_budget'] = await handshake_budget(call)
                await before_write(call, revoke=False)
                checks['directory_replacement_refused'] = True
                await before_write(call, revoke=True)
                checks['revoked_before_write'] = True
                if plugin:
                    command(server, 'plugins', 'uninstall', 'demo')
            install('wait')
            assert not (await community(call))['authorized']
            authorize()
            if windows:
                checks['timeout_remaining_ms'] = await timeout_case(call)
            await turn(call, model, cancel=output)
            if windows:
                assert_reaped(int((output / 'pid').read_text()))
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
            if windows or not plugin:
                if plugin:
                    command(server, 'plugins', 'uninstall', 'demo')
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
                assert_reaped(int((output / 'pid').read_text()))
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
        if windows:
            actions = {event['action'] for event in final['audit']}
            assert {'select', 'begin', 'finished', 'revoke', 'cleanup-unconfirmed', 'ack-cleanup', 'reset'} <= actions
        return {**checks, 'desktop_ipc': desktop, 'plugin': plugin, 'execution_id': frame['execution_id'],
                'code_exec': js['execution_id'], 'agent_write_denied': not marker.exists(),
                'interactive_refused_revision': before['revision'], 'rejected_rpc': rejected_rpc,
                'native_before': native['stdout'].strip(),
                'selected_idle': selected, 'revoked_after_restart': revoked,
                'cancelled': (output / 'cancelled').read_text(), 'revision': final['revision'],
                'audit': [event['action'] for event in final['audit']], 'native_after': restored['stdout'].strip()}


def run_matrix(server, work, peer, evidence):
    for desktop in (False, True):
        for plugin in (False, True):
            try:
                run = asyncio.run(exercise(server, work / f'{int(desktop)}{int(plugin)}', peer,
                                           evidence['server'], desktop, plugin))
            except Exception as error:
                if sys.platform != 'win32':
                    raise
                run = {'desktop_ipc': desktop, 'plugin': plugin, 'error': type(error).__name__}
                if isinstance(error, PeerRejected):
                    run['reason'] = str(error)
                    run['stage'] = error.stage
                for frame, line in traceback.walk_tb(error.__traceback__):
                    if frame.f_globals is globals():
                        run['line'] = line
            print(json.dumps(run), flush=True)
            evidence['runs'].append(run)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ('server', 'cli', 'provider', 'peer', 'receipt', 'work-root'):
        parser.add_argument('--' + key, type=Path, required=True)
    args = parser.parse_args()
    if sys.platform not in ('darwin', 'win32') or not __debug__:
        parser.error('requires macOS or Windows and Python assertions')
    work_root = args.work_root.resolve()
    qa = Path(__file__).resolve().parents[2] / 'target/qa'
    if sys.platform == 'win32':
        windows_package(args.server, args.cli, args.provider)
        installation = args.server.resolve().parent.parent
        if not work_root.is_relative_to(installation) or work_root == installation:
            parser.error('--work-root must be a new directory under the prepared installation')
    elif not work_root.is_relative_to(qa.resolve()):
        parser.error('--work-root must be inside target/qa')
    if not args.receipt.resolve().is_relative_to(work_root):
        parser.error('--receipt must be inside --work-root')
    work_root.mkdir(parents=True, exist_ok=sys.platform != 'win32')
    evidence = {key: sha256(getattr(args, key)) for key in ('server', 'cli', 'provider', 'peer')}
    evidence['runs'] = []
    if sys.platform == 'win32':
        run_matrix(args.server.resolve(), work_root, args.peer.resolve(), evidence)
        evidence['core_import_refused'] = import_refused(evidence['runs'])
        with args.receipt.open('x', encoding='utf-8') as file:
            json.dump(evidence, file, indent=2)
        if any('error' in run for run in evidence['runs']):
            raise SystemExit(1)
        return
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
        run_matrix(server, Path(work), args.peer.resolve(), evidence)
    args.receipt.write_text(json.dumps(evidence, indent=2) + '\n')


if __name__ == '__main__':
    main()
