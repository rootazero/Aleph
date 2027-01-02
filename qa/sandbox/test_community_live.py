"""Check community fixture boundaries and turn correlation without a server."""

import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import community_live as live
from community_live import ToolModel, turn


class CommunityModelTests(unittest.IsolatedAsyncioTestCase):
    async def test_exercise_root_inherits_windows_parent_only(self):
        for platform, kwargs in [('win32', {}), ('darwin', {'mode': 0o700})]:
            with patch.object(sys, 'platform', platform), patch.object(Path, 'mkdir', side_effect=InterruptedError) as mkdir:
                with self.assertRaises(InterruptedError):
                    await live.exercise(Path('server'), Path('root'), Path('peer'), '', False, False)
                mkdir.assert_called_once_with(**kwargs)

    async def test_windows_package_and_transport(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            server = root / 'bin/aleph-server.exe'
            sandbox = server.parent / 'aleph-providers/sandbox'
            provider = sandbox / ('dev-' + '0' * 64) / 'aleph-sandbox-provider.exe'
            provider.parent.mkdir(parents=True)
            provider.write_bytes(b'provider')
            digest = live.sha256(provider)
            provider.parent.rename(sandbox / ('dev-' + digest))
            provider = sandbox / ('dev-' + digest) / provider.name
            (sandbox / 'default-revision').write_text(provider.parent.name)
            data = dict(protocol=5, platform='windows-x86_64', revision=provider.parent.name, sha256=digest)
            path = provider.parent / 'manifest.json'
            path.write_text(json.dumps(data))
            manifest = live.windows_package(server, server.with_name('aleph.exe'), provider)
            self.assertEqual(server.name, "aleph-server.exe")
            self.assertEqual(manifest["platform"], "windows-x86_64")
            for bad in ({'protocol': 4}, {'platform': 'macos-x86_64'}, {'sha256': '0' * 64}):
                path.write_text(json.dumps(data | bad))
                with self.assertRaises(ValueError):
                    live.windows_package(server, server.with_name('aleph.exe'), provider)
            if sys.platform == 'win32':
                with patch('nsh_desktop_ipc_smoke.subprocess.Popen', side_effect=RuntimeError('launch')) as start:
                    with self.assertRaisesRegex(RuntimeError, 'launch'):
                        async with live.channel(server, root, root / 'config', {}, 0, True, digest):
                            self.fail('unexpected launch')
                    argv = start.call_args.args[0]
                    self.assertTrue(argv[argv.index('--desktop-ipc') + 1].startswith('\\\\.\\pipe\\aleph-shell-'))

    async def test_replaced_directory_before_write(self):
        # This guards the observation directory, independently of Core rechecking the cwd.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sub = root / 'sub'
            sub.mkdir()
            marker = sub / 'continue'
            identity = sub.stat()
            sub.rename(root / 'old')
            sub.mkdir()
            with self.assertRaisesRegex(RuntimeError, 'directory changed'):
                live.release_peer(sub, identity, marker)
            self.assertFalse(marker.exists())
            live.release_peer(sub, sub.stat(), marker)
            self.assertTrue(marker.exists())

    def test_replacement_must_remain_empty_until_core_refuses(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sub = root / 'sub'
            sub.mkdir()
            identity = sub.stat()
            live.check_work_directory(sub, identity)
            (sub / 'unexpected').touch()
            with self.assertRaisesRegex(AssertionError, 'contents'):
                live.check_work_directory(sub, identity)
            sub.rename(root / 'moved')
            sub.mkdir()
            with self.assertRaisesRegex(AssertionError, 'identity'):
                live.check_work_directory(sub, identity)

    def test_handshake_delay_must_reduce_first_write_budget(self):
        live.check_handshake_budget(2500, 500)
        for remaining, elapsed in ((3000, 500), (2501, 500), (0, 500), (2500, 0)):
            with self.subTest(remaining=remaining, elapsed=elapsed), self.assertRaises(AssertionError):
                live.check_handshake_budget(remaining, elapsed)

    def test_only_core_registration_rejections_count_as_negative_admission(self):
        runs = [dict(desktop_ipc=d, plugin=p, error='PeerRejected', reason='unverified_pe_import',
                     stage='install') for d in (False, True) for p in (False, True)]
        self.assertTrue(live.import_refused(runs))
        for mismatch in ({'stage': 'preflight'}, {'reason': 'untrusted_owner'}, {'error': 'TimeoutError'},
                         {'error': None}, {'plugin': False}):
            self.assertFalse(live.import_refused([*runs[:-1], runs[-1] | mismatch]))
        self.assertFalse(live.import_refused(runs[1:]))

    @unittest.skipUnless(sys.platform == 'win32', 'Windows console')
    def test_private_console_verifies_consent_and_preserves_rejection(self):
        with tempfile.TemporaryDirectory() as tmp:
            script = Path(tmp) / 'prompt.py'
            script.write_text("""import sys
assert sys.stdin.isatty() and sys.stderr.isatty()
print('第三方 digest [yes/no]', file=sys.stderr, flush=True)
assert input() == 'yes'
print('unverified PE import', file=sys.stderr)
sys.exit(1)
""", encoding='utf-8')
            args = [sys.executable, script, 'select', 'demo', '--workspace', tmp, '--digest', 'digest']
            code, _, reason = live.windows_confirm(args, tmp, os.environ)
            self.assertEqual((code, reason), (1, 'unverified_pe_import'))
            with self.assertRaises(subprocess.CalledProcessError):
                live.windows_confirm([*args[:-1], 'wrong'], tmp, os.environ)

    def test_owner_and_import_errors_remain_distinct(self):
        self.assertEqual(live.rejection_reason('entry has an untrusted owner'), 'untrusted_owner')
        self.assertEqual(live.rejection_reason('unverified PE import'), 'unverified_pe_import')
        self.assertEqual(live.rejection_reason('DACL grants mutation rights outside the operator trust boundary'),
                         'untrusted_dacl')
        self.assertIsNone(live.rejection_reason('local terminal confirmation required'))

    @unittest.skipUnless(sys.platform == 'win32', 'Windows process handles')
    def test_reap_check_never_terminates_live_process(self):
        with self.assertRaisesRegex(AssertionError, 'still running'):
            live.assert_reaped(os.getpid())
        with subprocess.Popen([sys.executable, '-B', '-c', 'pass']) as child:
            self.assertEqual(child.wait(timeout=10), 0)
            live.assert_reaped(child.pid)

    def test_windows_matrix_redacts_assertion_details(self):
        async def fail(*args):
            raise AssertionError('private command and output')

        evidence = {'server': 'a' * 64, 'runs': []}
        with patch.object(sys, 'platform', 'win32'), patch.object(live, 'exercise', fail), \
                patch('sys.stderr', new_callable=io.StringIO) as stderr, patch('sys.stdout', new_callable=io.StringIO) as stdout:
            live.run_matrix(Path('server'), Path('work'), Path('peer'), evidence)
        self.assertNotIn('private', stderr.getvalue() + stdout.getvalue() + json.dumps(evidence))
        self.assertNotIn('Traceback', stderr.getvalue())
        self.assertEqual(len(evidence['runs']), 4)
        for run in evidence['runs']:
            self.assertEqual(run['error'], 'AssertionError')
            self.assertGreater(run['line'], 0)

    def test_windows_matrix_retains_failure_and_runs_both_channels(self):
        observed = []

        async def exercise(server, root, peer, digest, desktop, plugin):
            observed.append((desktop, plugin))
            if not desktop and not plugin:
                raise live.PeerRejected('unverified_pe_import')
            return {'desktop_ipc': desktop, 'plugin': plugin}

        evidence = {'server': 'a' * 64, 'runs': []}
        with patch.object(sys, 'platform', 'win32'), patch.object(live, 'exercise', exercise), \
                patch('builtins.print'):
            live.run_matrix(Path('aleph-server.exe'), Path('work'), Path('peer.exe'), evidence)
        self.assertEqual(observed, [(False, False), (False, True), (True, False), (True, True)])
        self.assertEqual(len(evidence['runs']), 4)
        self.assertEqual(evidence['runs'][0]['reason'], 'unverified_pe_import')
        self.assertTrue(all('error' not in run for run in evidence['runs'][1:]))

    def test_optimized_python_refused(self):
        args = [sys.executable, '-B', '-O', live.__file__]
        for name in ('server', 'cli', 'peer', 'provider', 'receipt', 'work-root'):
            args.extend(['--' + name, '.'])
        result = subprocess.run(args, capture_output=True, text=True)
        self.assertEqual(result.returncode, 2)
        self.assertIn('Python assertions', result.stderr)

    async def test_interactive_turn_does_not_depend_on_random_uuid_text(self):
        model = ToolModel()
        with patch('gateway_shell_interaction.uuid.uuid4', side_effect=AssertionError('random turn ID')):
            message, future = model.arm({'cmd': 'aleph sandbox revoke demo', 'interactive': True})
        self.assertEqual(message, 'Community sandbox QA turn 1.')
        self.assertEqual(model.tool_id, 'toolu_sandbox_1')
        request = {'model': 'qa-model', 'tools': [{'name': 'bash'}],
                   'messages': [{'role': 'user', 'content': message}]}
        self.assertIn(b'"name": "bash"', model.sse(request, '[]'))
        refusal = {'type': 'tool_result', 'tool_use_id': model.tool_id, 'is_error': True,
                   'content': 'invalid protected Bash request'}
        request['messages'] = [{'role': 'user', 'content': [refusal]}]
        model.sse(request, '[]')
        self.assertEqual(future.result(), refusal)

    async def test_other_turn_and_tool_result_cannot_complete_code_exec(self):
        model = ToolModel()
        message, future = model.arm({'language': 'java_script', 'code': '1+1'})
        request = {'model': 'qa-model', 'tools': [{'name': 'bash'}, {'name': 'code_exec'}],
                   'messages': [{'role': 'user', 'content': 'Community sandbox QA turn 10.'}]}
        model.sse(request, '[]')
        self.assertFalse(model.sent)
        request['messages'][0]['content'] = message
        self.assertIn(b'"name": "code_exec"', model.sse(request, '[]'))
        result = {'type': 'tool_result', 'tool_use_id': 'other', 'content': '{}'}
        request['messages'][0]['content'] = [result]
        model.sse(request, '[]')
        self.assertFalse(future.done())
        result['tool_use_id'] = model.tool_id
        model.sse(request, '[]')
        self.assertEqual(future.result(), result)
        self.assertEqual(model.arm({})[0], 'Community sandbox QA turn 2.')
        self.assertNotEqual(model.tool_id, result['tool_use_id'])

    async def test_timeout_keeps_failed_turn_and_reports_inactive_run(self):
        model = ToolModel()
        calls = []

        async def call(method, params):
            calls.append(method)
            if method == 'chat.send':
                model.future.set_exception(TimeoutError())
                return {'session_key': 'session', 'run_id': 'run-2'}
            return {'active_run': None}

        with self.assertRaisesRegex(TimeoutError, 'run-2.*toolu_.*sent=False active_run=None'):
            await turn(call, model, arguments={'cmd': 'aleph sandbox revoke demo', 'interactive': True})
        self.assertEqual(calls, ['chat.send', 'chat.history'])

    async def test_unavailable_receipt_fails_with_run_and_tool_context(self):
        model = ToolModel()
        calls = []

        async def call(method, params):
            calls.append(method)
            if method == 'chat.send':
                model.future.set_result({'type': 'tool_result', 'tool_use_id': model.tool_id,
                                         'content': '[Execution receipt only. Original unavailable. Do not repeat the action.]'})
                return {'session_key': 'session', 'run_id': 'run-5'}
            return {'active_run': None}

        with self.assertRaisesRegex(AssertionError, 'run-5.*toolu_.*Execution receipt only'):
            await turn(call, model, arguments={'language': 'java_script', 'code': '1+1'})
        self.assertEqual(calls, ['chat.send', 'chat.history'])


if __name__ == '__main__':
    unittest.main()
