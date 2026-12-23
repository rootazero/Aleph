"""Run an NSH Web package against an isolated Gateway and loopback provider."""

import argparse
import json
from pathlib import Path
import subprocess
import sys
from unittest.mock import patch

import test_handoff_live as live

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import model_usage_gateway as qa


def run(panel, expanded_limits, check_new, check_prompt=False):
    write_config = qa.write_config

    def with_panel(aleph, port, _, **options):
        write_config(aleph, port, panel, **options)
        # As in nsh_s2_shell/diagnostics.py, allow a burst of Web UI reads.
        if expanded_limits:
            print('Using temporary Gateway rpc_default.max_requests = 4096', flush=True)
            with (aleph / 'config.toml').open('a') as config:
                config.write('\n[gateway.rate_limit.rpc_default]\nmax_requests = 4096\n')

    with patch.object(qa, 'write_config', with_panel), live.live('file') as (gateway, model):
        fixture = {
            'origin': f'https://127.0.0.1:{gateway.port}',
            'certificate': (gateway.root / 'aleph/data/tls/cert.pem').read_text(),
            'ticket': qa.pairing_ticket(gateway.server, gateway.root, gateway.env),
            'checkNew': check_new,
            'checkPrompt': check_prompt,
        }
        subprocess.run(['node', Path(__file__).with_suffix('.cjs')], input=json.dumps(fixture),
                       check=True, timeout=90, text=True)

    if any('stale draft' in json.dumps(body) for body in model.all_requests):
        raise AssertionError('stale draft reached a model request')
    turns = [('main', 'panel first'), ('explore', 'panel second payload'), ('explore', 'panel third')]
    history = []
    for i, (body, (agent, prompt)) in enumerate(zip(model.requests, turns, strict=True), 1):
        history.append(('user', prompt))
        live.check_model(body, gateway.root, agent, history)
        history.append(('assistant', f'{agent} reply {i}'))
    print('Verified three chat requests, workspaces and full history. No model request contained the stale draft.')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('panel', type=Path, help='NSH Web package directory containing index.html')
    limits = parser.add_mutually_exclusive_group()
    limits.add_argument('--expanded-limits', action='store_true', help='raise the test Gateway RPC quota to 4096')
    limits.add_argument('--default-limits', action='store_false', dest='expanded_limits',
                        help='keep the default Gateway RPC quota (default)')
    parser.add_argument('--check-new', action='store_true', help='also require /new on Web v1')
    parser.add_argument('--check-prompt', action='store_true',
                        help='resize the transcript, open the workspace and jump to a pinned message')
    args = parser.parse_args()
    run(args.panel.resolve(strict=True), args.expanded_limits, args.check_new, args.check_prompt)
