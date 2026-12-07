import argparse
import base64
from contextlib import closing, contextmanager, nullcontext
import hashlib
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import signal
import sqlite3
import subprocess
import tempfile
from threading import Thread
import tomllib

from run import Gateway, fixture_port, pairing_ticket, start_reverse_proxy, stop, write_config


@contextmanager
def provider_fixture():
    requests = []

    class Endpoint(BaseHTTPRequestHandler):
        def log_message(self, *_args):
            pass

        def reply_json(self, encoded):
            self.send_response(200)
            self.send_header('Content-Type', 'application/json')
            self.send_header('Content-Length', str(len(encoded)))
            self.end_headers()
            self.wfile.write(encoded)

        def do_POST(self):
            payload = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
            requests.append((self.path, payload.get('model'), len(payload.get('documents', []))))
            self.reply_json(b'{"results":[{"index":0,"relevance_score":0.8}]}')

        def do_GET(self):
            requests.append((self.path, self.headers.get('Authorization') == 'Bearer fixture-generation-key'))
            self.reply_json(b'{"data":[]}')

    with HTTPServer(('127.0.0.1', 0), Endpoint) as server:
        worker = Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            yield (f'http://127.0.0.1:{server.server_port}/v1', requests)
        finally:
            server.shutdown()
            worker.join()


def main():
    parser = argparse.ArgumentParser(description='Verify an old TLS bookmark against the bundled NSH Panel.')
    parser.add_argument('server', type=Path)
    parser.add_argument('web', type=Path)
    parser.add_argument('out', type=Path)
    parser.add_argument('transport', choices=('native', 'proxy'))
    parser.add_argument('width', type=int, choices=(390, 1100))
    parser.add_argument('--external-assets', action='store_true',
                        help='use the supplied NSH Web package in place of the embedded package')
    parser.add_argument('--browser-baseline', action='store_true', help='exercise the old manual Browser form')
    parser.add_argument('--browser-samples', type=int, default=0, choices=range(31), metavar='0..30',
                        help='repeat the warm Browser route and timeout edit for timing')
    scenarios = parser.add_mutually_exclusive_group()
    scenarios.add_argument('--dashboard-bookmarks', action='store_true')
    scenarios.add_argument('--phone-alerts', action='store_true')
    scenarios.add_argument('--general-settings', action='store_true')
    scenarios.add_argument('--network-settings', action='store_true')
    scenarios.add_argument('--browser-settings', action='store_true')
    scenarios.add_argument('--workspace-settings', action='store_true')
    scenarios.add_argument('--mcp-settings', action='store_true')
    scenarios.add_argument('--acp-settings', action='store_true')
    scenarios.add_argument('--search-settings', action='store_true')
    scenarios.add_argument('--reranking-settings', action='store_true')
    scenarios.add_argument('--generation-settings', action='store_true')
    scenarios.add_argument('--policies', action='store_true')
    scenarios.add_argument('--security-settings', action='store_true')
    scenarios.add_argument('--channels-settings', action='store_true')
    scenarios.add_argument('--discord-settings', action='store_true')
    scenarios.add_argument('--bookmark-inventory', action='store_true')
    scenarios.add_argument('--primary-bookmark',
                           choices=('/agents/', '/chat/', '/dashboard/', '/projects/', '/settings/', '/teams/'))
    args = parser.parse_args()
    server, web, out = (path.resolve() for path in (args.server, args.web, args.out))
    out.mkdir(parents=True)
    proxy_exit = 0
    external = provider_fixture() if args.reranking_settings or args.generation_settings else nullcontext((None, []))
    with tempfile.TemporaryDirectory(prefix='aleph-bookmark-handoff-') as temporary, external as (provider_url, provider_requests):
        root = Path(temporary)
        home, aleph = root / 'home', root / 'aleph'
        for path in (home, aleph):
            path.mkdir(mode=0o700)
        env = dict(os.environ, HOME=str(home), ALEPH_HOME=str(aleph), NO_PROXY='localhost,127.0.0.1')
        port = fixture_port()
        write_config(aleph, port, web, reverse_proxy=args.transport == 'proxy',
                     memory_enabled=args.bookmark_inventory,
                     cron_enabled=args.bookmark_inventory,
                     preview_bookmarks=bool(args.dashboard_bookmarks or args.phone_alerts
                                            or args.primary_bookmark or args.general_settings
                                            or args.network_settings or args.browser_settings
                                            or args.workspace_settings or args.mcp_settings
                                            or args.acp_settings or args.search_settings
                                            or args.reranking_settings or args.generation_settings or args.policies
                                            or args.security_settings or args.channels_settings or args.discord_settings
                                            or args.bookmark_inventory))
        config = aleph / 'config.toml'
        if not args.external_assets:
            config.write_text(''.join(line for line in config.read_text().splitlines(keepends=True)
                                      if not line.startswith('panel_web_dir =')))
        if (args.general_settings or args.browser_settings or args.mcp_settings
                or args.reranking_settings or args.generation_settings):
            config.write_text(config.read_text() + '\n[general]\nlanguage = "en"\n')
        if args.mcp_settings:
            usage = aleph / 'data' / 'tool_usage.json'
            usage.parent.mkdir(exist_ok=True)
            usage.write_text(json.dumps({'mcp:nsh-mcp-fixture': {
                'call_count': 3, 'error_count': 1, 'tools': {'fixture': 3},
                'first_used_at': '2026-11-29T12:00:00Z', 'last_used_at': '2026-11-29T12:00:00Z',
            }}), encoding='utf-8')
        if args.acp_settings or args.bookmark_inventory:
            config.write_text(config.read_text().replace('[acp]\nenabled = false',
                                                         '[acp]\nenabled = true', 1))
        if args.external_assets or args.browser_settings or args.bookmark_inventory:
            config.write_text(config.read_text().replace('[gateway]\n', '[gateway]\npanel_web_root = true\n', 1))
        if args.browser_settings:
            config.write_text(config.read_text().replace('[gateway]\n', '[gateway]\nrequire_idempotency_key = true\n', 1))
        if args.bookmark_inventory:
            # Each original URL starts a new document, then repeats the handshake on reload.
            with config.open('a') as saved:
                saved.write('\n[gateway.rate_limit.auth]\nmax_requests = 256\n'
                            + '[gateway.rate_limit.rpc_default]\nmax_requests = 1024\n')
        with (out / 'gateway.log').open('w') as log:
            gateway = Gateway(server, root, env, port, log)
            proxy = None
            try:
                gateway.start()
                if args.transport == 'proxy':
                    with (out / 'proxy.log').open('w') as proxy_log:
                        proxy, browser_port, cert = start_reverse_proxy(root, port, proxy_log)
                else:
                    browser_port, cert = port, next(aleph.rglob('cert.pem'))
                operator = pairing_ticket(server, root, env)
                member = 'u-legacy-bookmark-fixture'
                with closing(sqlite3.connect(aleph / 'data/security.db')) as db, db:
                    db.execute('INSERT INTO users (user_id, display_name, role, status, created_at) VALUES (?, ?, ?, ?, ?)',
                               (member, 'Bookmark fixture', 'member', 'active', 1700000000))
                legacy = pairing_ticket(server, root, env, member)
                public_key = subprocess.check_output(['openssl', 'x509', '-in', cert, '-pubkey', '-noout'])
                der = subprocess.check_output(['openssl', 'pkey', '-pubin', '-outform', 'DER'], input=public_key)
                fixture = {
                    'origin': f'https://127.0.0.1:{browser_port}',
                    'spki': base64.b64encode(hashlib.sha256(der).digest()).decode(),
                    'legacy': legacy,
                    'operator': operator,
                    'out': str(out),
                    'width': args.width,
                    'transport': args.transport,
                    'dashboardBookmarks': args.dashboard_bookmarks,
                    'phoneAlerts': args.phone_alerts,
                    'generalSettings': args.general_settings,
                    'networkSettings': args.network_settings,
                    'browserSettings': args.browser_settings,
                    'browserBaseline': args.browser_baseline,
                    'browserSamples': args.browser_samples,
                    'workspaceSettings': args.workspace_settings,
                    'mcpSettings': args.mcp_settings,
                    'acpSettings': args.acp_settings,
                    'searchSettings': args.search_settings,
                    'rerankingUrl': provider_url if args.reranking_settings else None,
                    'generationUrl': provider_url if args.generation_settings else None,
                    'policies': args.policies,
                    'security': args.security_settings,
                    'channels': args.channels_settings,
                    'discord': args.discord_settings,
                    'bookmarkInventory': args.bookmark_inventory,
                    'primaryBookmark': args.primary_bookmark,
                }
                subprocess.run(['node', str(Path(__file__).with_suffix('.cjs'))], input=json.dumps(fixture),
                               text=True, check=True, timeout=720 if args.bookmark_inventory else 100)
                if args.mcp_settings:
                    assert 'mcp:nsh-mcp-fixture' not in json.loads(usage.read_text(encoding='utf-8'))
                    definitions = json.loads((aleph / 'mcp_config.json').read_text(encoding='utf-8'))
                    assert 'nsh-mcp-fixture' not in definitions['servers']
                if args.general_settings or args.browser_settings:
                    with config.open('rb') as saved:
                        persisted = tomllib.load(saved)
                    general = persisted['general']
                    if args.general_settings:
                        assert general['language'] == 'zh'
                    else:
                        browser = general['browser']['playwright_cli']
                        assert browser['nav_timeout_secs'] == 43
                        assert browser['action_timeout_secs'] == 17
                        assert persisted['policies']['browser']['enabled'] is False
                if args.search_settings:
                    with config.open('rb') as saved:
                        persisted = tomllib.load(saved)
                    assert persisted['search']['timeout_seconds'] == 23
                    assert persisted['fetch']['backends']['crawl4ai']['base_url'] == 'http://127.0.0.1:65534'
                if args.reranking_settings:
                    with config.open('rb') as saved:
                        persisted_reranking = tomllib.load(saved)['memory']['rerank']
                    assert persisted_reranking['provider'] == 'vllm'
                    assert persisted_reranking['api_base'] == provider_url
                    assert persisted_reranking['timeout_ms'] == 1234
                    assert persisted_reranking['verified'] is True
                    assert provider_requests == [('/v1/rerank', 'fixture-ranker', 3)] * 2, provider_requests
                if args.generation_settings:
                    with config.open('rb') as saved:
                        persisted_generation = tomllib.load(saved)['generation']
                    assert persisted_generation['background_task_threshold_seconds'] == 73
                    assert 'retirement-generation' not in persisted_generation.get('image_providers', {})
                    assert provider_requests == [('/v1/models', True)]
                if args.policies:
                    with config.open('rb') as saved:
                        persisted_policies = tomllib.load(saved)['policies']
                    assert persisted_policies['tool_permissions']['default'] == 'ask'
                    assert persisted_policies['mode'] == 'chat'
                if args.security_settings:
                    with config.open('rb') as saved:
                        persisted_security = tomllib.load(saved)
                    assert persisted_security['ssrf']['max_redirects'] == 6
            finally:
                if proxy is not None:
                    proxy_exit = stop(proxy)
                    print(f'Proxy fixture exit: {proxy_exit}', flush=True)
                core_running_at_stop = gateway.child is not None and gateway.child.poll() is None
                core_exit = gateway.stop() if gateway.child is not None else None
                print(f'Core fixture exit: {core_exit}', flush=True)
    # Windows implements SIGTERM through TerminateProcess with exit code 1.
    stopped = core_exit == 0 or (os.name == 'nt' and core_running_at_stop and core_exit == 1)
    return 0 if stopped and proxy_exit in (0, -signal.SIGTERM) else 1


if __name__ == '__main__':
    raise SystemExit(main())
