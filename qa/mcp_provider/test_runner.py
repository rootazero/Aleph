"""Local runner checks that require no Aleph build."""

import asyncio
import hashlib
import json
import os
import platform
import select
import struct
import subprocess
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest.mock import patch

import tomllib
from drive import (
    ECHO,
    SERVER_ID,
    Mcp,
    Tree,
    configure,
    digest,
    exited,
    fixture_config,
    fixture_processes,
    kill_execution,
    local_model,
    process_table,
    provider_process_path,
    read_traffic,
    run_project_scope,
    sample,
    stage_gateway,
    stage_provider,
    tool_json,
    verify_model_tools,
    wait_list_changed,
)
from fixture import (
    CATALOG_MARKER,
    CATALOG_PROMPT,
    CATALOG_RESOURCE,
    CATALOG_TOOL,
    LABEL,
    PROMPT_NAME,
    PROMPT_PREFIX,
    RESOURCE_TEXT,
    RESOURCE_URI,
    SAMPLING_MARKER,
    mock,
)
from remote import SERVER as REMOTE_SERVER
from remote import TOOL as REMOTE_TOOL
from remote import plant as plant_remote


def request(method, params=None):
    return {'jsonrpc': '2.0', 'id': 1, 'method': method, 'params': params or {}}


class RunnerTests(unittest.TestCase):
    def setUp(self):
        workspace = tempfile.TemporaryDirectory()
        self.addCleanup(workspace.cleanup)
        self.root = Path(workspace.name)

    def test_reads_structured_mcp_text_with_a_matching_sanitizer_fence(self):
        header = '<<<EXTERNAL_UNTRUSTED_CONTENT id="qa-id" source="mcp_tool server="" tool="list"">'
        payload = '{"resources": []}'
        footer = '<<<END_EXTERNAL_UNTRUSTED_CONTENT id="qa-id">'
        result = {'content': [{'type': 'text', 'text': f'{header}\n{payload}\n{footer}'}]}
        self.assertEqual(tool_json(result), {'resources': []})
        wrong_footer = '<<<END_EXTERNAL_UNTRUSTED_CONTENT id="other">'
        result['content'][0]['text'] = f'{header}\n{payload}\n{wrong_footer}'
        with self.assertRaisesRegex(AssertionError, 'fence mismatch'):
            tool_json(result)
        result['content'][0]['text'] = payload
        self.assertEqual(tool_json(result), {'resources': []})

    def test_stage_copies_existing_manifest_and_rejects_tampering(self):
        source = self.root / 'dev-test' / 'aleph-mcp-provider'
        source.parent.mkdir()
        source.write_bytes(b'fixture executable bytes')
        source.chmod(0o755)
        manifest = source.with_name('manifest.json')
        manifest.write_text(json.dumps({'revision': source.parent.name,
                                        'platform': f'linux-{platform.machine()}',
                                        'protocol': 1, 'sha256': digest(source)}))
        install = self.root / 'install'
        gateway = stage_gateway(source, install)
        self.assertNotEqual(gateway.stat().st_ino, source.stat().st_ino)
        provider = stage_provider(source, install / 'aleph-providers/mcp')
        self.assertEqual(provider.read_bytes(), source.read_bytes())
        self.assertEqual(provider.with_name('manifest.json').read_bytes(), manifest.read_bytes())
        self.assertEqual(provider.stat().st_mode & 0o777, 0o755)
        source.write_bytes(b'tampered')
        with self.assertRaisesRegex(ValueError, 'invalid staged Provider or manifest'):
            stage_provider(source, self.root / 'other')
        self.assertFalse((self.root / 'other').exists())

    def test_remote_fixture_separates_connection_and_oauth_store(self):
        credentials = plant_remote(self.root, 12345, True, 'http://127.0.0.1:12346')
        home = self.root / 'home/.aleph'
        config = tomllib.loads((home / 'config.toml').read_text())
        definitions = json.loads((home / 'mcp_config.json').read_text())
        row = definitions['servers'][REMOTE_SERVER]
        self.assertEqual(config['mcp_server']['expose'], [REMOTE_TOOL])
        self.assertNotIn('unified_tools', config)
        self.assertEqual(row['transport'], 'http')
        self.assertEqual(row['url'], 'http://127.0.0.1:12346/mcp')
        self.assertNotIn('tokens', row)
        self.assertEqual(credentials.stat().st_mode & 0o777, 0o600)
        self.assertIn('refresh_token', json.loads(credentials.read_text())['entries'][REMOTE_SERVER]['tokens'])

    def test_feature_config_has_separate_inbound_and_policy_sections(self):
        configure(self.root, 12345, True, model_port=12346)
        config = tomllib.loads((self.root / 'home/.aleph/config.toml').read_text())
        self.assertIn(ECHO, config['mcp_server']['expose'])
        self.assertEqual(config['mcp_provider'], {'enabled': True})
        self.assertEqual(config['skills'], {'provider': {'enabled': False}})
        self.assertEqual(config['unified_tools']['mcp'][SERVER_ID], fixture_config(self.root))
        self.assertEqual(config['providers']['qa-local']['base_url'], 'http://127.0.0.1:12346')

    def test_project_scope_trusts_only_both_generated_qa_vis_instances(self):
        class GatewayStartup(Exception):
            pass

        root = self.root / '项目'
        home = self.root / 'ambient-home'
        home.mkdir()
        with (patch.dict(os.environ, HOME=str(home), ALEPH_HOME=str(home / '.aleph')),
              patch('drive.gateway', side_effect=GatewayStartup), self.assertRaises(GatewayStartup)):
            asyncio.run(run_project_scope(root, None, True))

        state = root / 'home/.aleph/data/plugins.toml'
        self.assertEqual(list(self.root.rglob('plugins.toml')), [state])
        project = os.fsencode((root / 'project').resolve(strict=True))
        selector = hashlib.sha256(b'aleph/plugin-instance/v1\0' + struct.pack('<Q', len(project)) + project
                                  + struct.pack('<Q', 6) + b'qa-vis').hexdigest()
        self.assertEqual(tomllib.loads(state.read_text()), {
            'trust': {'enforce': True},
            'entries': {'qa-vis': {'trusted': True}},
            'instances': {f'p:{selector}': {'trusted': True}},
        })

    def test_configured_baseline_has_same_fixture_without_provider_policy(self):
        configure(self.root, 12345, None, model_port=12346, outbound_fixture=True)
        config = tomllib.loads((self.root / 'home/.aleph/config.toml').read_text())
        self.assertNotIn('mcp_provider', config)
        self.assertEqual(config['unified_tools']['mcp'][SERVER_ID], fixture_config(self.root))
        self.assertIn(ECHO, config['mcp_server']['expose'])

    def test_provider_tree_requires_guardian_parent_of_stdio(self):
        provider = self.root / 'install/aleph-providers/mcp/rev/aleph-mcp-provider'
        sandbox_provider = provider_process_path(provider)
        fixture_args = '\0'.join([fixture_config(self.root)['command'], *fixture_config(self.root)['args'], ''])
        table = {11: (1, 'gateway', '/aleph-server', ''),
                 12: (11, 'provider', sandbox_provider, f'{sandbox_provider}\0--stdio\0'),
                 13: (12, 'guardian', sandbox_provider, f'{sandbox_provider}\0--internal-stdio-supervisor\0'),
                 14: (13, 'stdio', '/usr/bin/python3', fixture_args)}
        with patch('drive.process_table', return_value=table):
            tree = Tree(self.root, 11, [provider])
            self.assertEqual(set(tree.owned(provider)), {12, 13, 14})
            table[14] = (12, 'stdio', '/usr/bin/python3', fixture_args)
            self.assertIsNone(tree.owned(provider))

    def test_real_stdio_mock_with_resource_prompt_and_held_call(self):
        fixture = fixture_config(self.root)
        child = subprocess.Popen([fixture['command'], *fixture['args']],
                                 stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.addCleanup(child.stdin.close)
        self.addCleanup(child.stdout.close)

        def terminate():
            if child.poll() is None:
                child.kill()
            child.wait(timeout=5)

        self.addCleanup(terminate)

        def send(method, params=None):
            print(json.dumps(request(method, params)), file=child.stdin, flush=True)

        def read():
            self.assertTrue(select.select([child.stdout], [], [], 5)[0], 'fixture did not respond')
            return json.loads(child.stdout.readline())['result']

        send('initialize')
        self.assertEqual(set(read()['capabilities']), {'tools', 'resources', 'prompts'})
        owned = Tree(self.root, os.getpid()).owned(None)
        self.assertEqual(set(owned), {child.pid})
        self.assertEqual(set(fixture_processes(process_table(), self.root)), {child.pid})
        send('tools/list')
        self.assertTrue(read()['tools'][0]['annotations']['readOnlyHint'])
        send('resources/list')
        self.assertEqual(read()['resources'][0]['uri'], RESOURCE_URI)
        send('resources/read', {'uri': RESOURCE_URI})
        self.assertEqual(read()['contents'][0]['text'], RESOURCE_TEXT)
        send('prompts/list')
        self.assertEqual(read()['prompts'][0]['name'], PROMPT_NAME)
        send('prompts/get', {'name': PROMPT_NAME, 'arguments': {'message': 'test'}})
        self.assertEqual(read()['messages'][0]['content']['text'], PROMPT_PREFIX + 'test')
        send('tools/call', {'name': 'qa_echo', 'arguments': {'marker': SAMPLING_MARKER}})
        self.assertTrue(select.select([child.stdout], [], [], 5)[0], 'fixture did not request Sampling')
        callback = json.loads(child.stdout.readline())
        self.assertEqual(callback['method'], 'sampling/createMessage')
        self.assertEqual(callback['params']['messages'][0]['content']['text'], SAMPLING_MARKER)
        content = {'type': 'text', 'text': 'sampled answer'}
        print(json.dumps({'jsonrpc': '2.0', 'id': callback['id'], 'result': {'content': content}}),
              file=child.stdin, flush=True)
        self.assertEqual(read(), {'content': [content], 'isError': False})
        hold = self.root / 'hold'
        hold.touch()
        send('tools/call', {'name': 'qa_echo', 'arguments': {'marker': 'hold-for-provider-exit'}})
        self.assertFalse(select.select([child.stdout], [], [], 0.2)[0], 'held call returned early')
        self.assertEqual(read_traffic(self.root)[-1]['marker'], 'hold-for-provider-exit')
        hold.unlink()
        self.assertEqual(json.loads(read()['content'][0]['text'])['label'], LABEL)
        send('tools/call', {'name': 'qa_echo', 'arguments': {'marker': CATALOG_MARKER}})
        self.assertEqual(json.loads(read()['content'][0]['text'])['label'], LABEL)
        self.assertFalse(select.select([child.stdout], [], [], 0.2)[0], 'catalog changed before echo acknowledgement')
        (self.root / 'catalog-ack').touch()
        self.assertTrue(select.select([child.stdout], [], [], 5)[0], 'fixture did not publish its revision')
        self.assertEqual(json.loads(child.stdout.readline())['method'], 'notifications/resources/list_changed')
        send('tools/list')
        self.assertIn(CATALOG_TOOL, {tool['name'] for tool in read()['tools']})
        send('resources/list')
        self.assertIn(CATALOG_RESOURCE, {resource['uri'] for resource in read()['resources']})
        send('prompts/list')
        self.assertIn(CATALOG_PROMPT, {prompt['name'] for prompt in read()['prompts']})
        child.stdin.close()
        self.assertEqual(child.wait(5), 0)
        self.assertTrue(exited(owned, process_table()))

    def test_pidfd_signal_requires_current_process_identity(self):
        fixture = fixture_config(self.root)
        child = subprocess.Popen([fixture['command'], *fixture['args']], stdin=subprocess.PIPE)
        try:
            start = process_table()[child.pid]
            wrong_start = (start[0], '-1', *start[2:])
            with self.assertRaisesRegex(AssertionError, 'provider identity changed'):
                kill_execution(child.pid, wrong_start)
            self.assertIsNone(child.poll())
            kill_execution(child.pid, start)
            self.assertEqual(child.wait(5), -9)
            self.assertTrue(exited({child.pid: start}, process_table()))
        finally:
            child.stdin.close()
            if child.poll() is None:
                child.kill()
            child.wait(5)

    def test_model_snapshot_asserts_first_tools_request(self):
        requests = self.root / 'model.jsonl'
        body = {'messages': [{'content': 'first-demand'}], 'tools': [{'name': ECHO}]}
        requests.write_text(json.dumps({'body': body}) + '\n')
        verify_model_tools(requests, ['first-demand'])
        early = {**body, 'tools': [{'name': 'other'}]}
        requests.write_text('\n'.join(json.dumps({'body': entry}) for entry in (early, body)))
        with self.assertRaisesRegex(AssertionError, 'first model tool snapshot'):
            verify_model_tools(requests, ['first-demand'])


class HttpAndProcessTests(unittest.IsolatedAsyncioTestCase):
    async def test_local_model_and_quiet_pss(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            async with local_model(root) as (port, requests):
                import http.client
                conn = http.client.HTTPConnection('127.0.0.1', port, timeout=5)
                try:
                    conn.request('POST', '/v1/messages', json.dumps({
                        'model': 'qa-model', 'max_tokens': 64, 'messages': [{'role': 'user', 'content': 'probe'}],
                    }), {'Content-Type': 'application/json'})
                    reply = conn.getresponse()
                    self.assertEqual(reply.status, 200)
                    self.assertTrue(json.loads(reply.read())['content'])
                    self.assertIn('probe', requests.read_text())
                finally:
                    conn.close()
            pss = await sample(Tree(root, os.getpid()))
            self.assertEqual(len(pss['samples']), 5)
            self.assertGreater(pss['median']['gateway_kib'], 0)

    async def test_loopback_http_and_sse_client(self):
        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                payload = b': ready\n\ndata: {"method":"notifications/tools/list_changed"}\n\n'
                self.respond('text/event-stream', payload)

            def do_DELETE(self):
                self.send_response(200)
                self.end_headers()

            def do_POST(self):
                req = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
                frame = mock.answer(req, LABEL)
                if frame is None:
                    self.send_response(202)
                    self.end_headers()
                else:
                    self.respond('application/json', json.dumps(frame).encode())

            def respond(self, content_type, payload):
                self.send_response(200)
                self.send_header('Content-Type', content_type)
                self.send_header('Content-Length', str(len(payload)))
                self.send_header('Mcp-Session-Id', 'local-fixture-session')
                self.end_headers()
                self.wfile.write(payload)

            def log_message(self, *args):
                pass

        with ThreadingHTTPServer(('127.0.0.1', 0), Handler) as server:
            poller = threading.Thread(target=server.serve_forever, daemon=True)
            poller.start()
            try:
                client = await Mcp(server.server_port).open()
                self.assertEqual(await client.tools(), {'qa_echo'})
                with client.events() as events:
                    await asyncio.to_thread(wait_list_changed, events)
                await client.close()
            finally:
                await asyncio.to_thread(server.shutdown)
                poller.join()


if __name__ == '__main__':
    unittest.main()
