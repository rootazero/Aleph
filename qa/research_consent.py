#!/usr/bin/env python3
"""Observe actual outgoing search terms and publication through a disposable desktop Core."""
import argparse
import base64
from contextlib import contextmanager
from functools import partial
from http.server import BaseHTTPRequestHandler, HTTPServer
import ipaddress
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
from threading import Thread
from unittest.mock import patch
from urllib.parse import parse_qs, urlsplit

import research_dual as dual
from research_experiment import wait


class Model(dual.ResearchModel):
    retry = False
    private = False
    original = 'unreviewed fixture'
    edited = 'approved fixture'

    def reply(self, body):
        self.request.step = None
        if 'Usage mode: research' not in str(body.get('system')):
            return 'fixture answer'
        if self.private:
            if len(self.steps) == int(self.retry):
                action = dict(query=self.edited if self.retry else self.original, providers=['alpha'])
                self.request.step = (f'lookup_{len(self.steps)}', 'search', action)
                self.steps.append(action)
                return ''
            return 'Lookup attempted.'
        if len(self.steps) < 5:
            return super().reply(body)
        if len(self.steps) == 5:
            snapshot = json.loads(dual.tool_result(body['messages'], self.steps[-1]['call_id']))
            if isinstance(snapshot, str):
                snapshot = json.loads(snapshot)
            [report] = snapshot['reports']
            action = {k: report[k] for k in ('title', 'content')}
            self.request.step = ('publish', 'artifact_publish', action)
            self.steps.append(action)
            return ''
        return 'Publication attempted.'


def fixture_host():
    # Use the same local RFC 1918 fixture as qa/web_search/run.sh.
    host = os.environ.get('QA_SEARX_HOST')
    if not host:
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as route:
            route.connect(('192.0.2.1', 9))
            host = route.getsockname()[0]
    address = ipaddress.ip_address(host)
    if not any(address in ipaddress.ip_network(net) for net in ('10.0.0.0/8', '172.16.0.0/12', '192.168.0.0/16')):
        raise ValueError('Set QA_SEARX_HOST to a local RFC 1918 IPv4 address')
    return str(address)


@contextmanager
def fixture(binary, out, model):
    seen = []
    host = fixture_host()

    class Provider(HTTPServer):
        def verify_request(self, request, client_address):
            return client_address[0] == host

    class SearchHandler(BaseHTTPRequestHandler):
        def do_GET(self):
            url = urlsplit(self.path)
            if url.path != '/search':
                self.send_error(404)
                return
            seen.append(parse_qs(url.query)['q'][0])
            data = json.dumps(dict(results=[dict(title='Lead', url='https://example.org/lead',
                                                content='Sample result')], unresponsive_engines=[])).encode()
            self.send_response(200)
            self.send_header('Content-Type', 'application/json')
            self.send_header('Content-Length', str(len(data)))
            self.end_headers()
            self.wfile.write(data)

    config = dual.gateway.write_config

    def setup(home, *args, **kwargs):
        config(home, *args, **kwargs)
        subprocess.run([sys.executable, Path(__file__).parent / 'web_search/patch_search.py',
                        home / 'config.toml', '--default', 'alpha', '--searxng', f'alpha={server.server_port}'],
                       env=dict(os.environ, QA_SEARX_HOST=host), check=True)

    routes = {key: ','.join([os.getenv(key, ''), host, '127.0.0.1']) for key in ('NO_PROXY', 'no_proxy')}
    with patch.dict(os.environ, routes), Provider((host, 0), SearchHandler) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        try:
            install = partial(dual.gateway.install, tool_turn=model.tool_turn)
            with patch.object(dual.gateway, 'install', install), patch.object(dual.gateway, 'write_config', setup), \
                    dual.dual.desktop_core(binary, out, model.reply) as (rpc, *_):
                yield rpc, seen
        finally:
            server.shutdown()


def resume_after_history(binary, out):
    class LateQuery(Model):
        resume = False
        private = True

        def reply(self, body):
            if self.resume:
                return super().reply(body)
            self.request.step = None
            return 'No conclusion yet.'

    model = LateQuery({})
    with fixture(binary, out, model) as (rpc, seen):
        sent = rpc('chat.send', dict(message=dual.BRIEF, mode='research', stream=True))
        session = {'session_key': sent['session_key']}
        wait(rpc, session)
        [study] = rpc('research.list', session)['items']
        assert study['state'] == 'partial' and not seen
        rpc('chat.send', dict(session, message='Private note ' + model.original, mode='chat', stream=True))
        wait(rpc, session)
        model.resume = True
        rpc('research.update', dual.command(study, 'continue', kind='resume'))
        wait(rpc, session)
        result = rpc('research.get', dual.target(study))
        (out / 'receipt.json').write_text(json.dumps(dict(study=result, received=seen,
                                                         server_sha256=dual.sha256(binary)), indent=2) + '\n')
        assert not seen and result['state'] == 'awaiting_approval', (seen, result)
        [decision] = result['decisions']
        assert decision['destination'] == 'search:alpha' and decision['detail'] == model.original
        assert decision['status'] == 'pending' and len(model.steps) == 1


def run(binary, out, publication, deny=False):
    model = Model({})
    model.private = not publication
    with fixture(binary, out, model) as (rpc, seen):
        params = dict(message=dual.BRIEF, stream=True, mode='research')
        if model.private:
            params['attachments'] = [dict(name='notes.txt', mime_type='text/plain',
                                          data=base64.b64encode(b'fixture notes').decode())]
        session = {'session_key': rpc('chat.send', params)['session_key']}
        wait(rpc, session)
        [study] = rpc('research.list', session)['items']
        if publication:
            [report] = study['reports']
            assert not report['private']
            artifacts = rpc('artifacts.summary', session)['items']
            assert len(artifacts) == 1, (study, artifacts, model.steps)
            saved = rpc('artifacts.read_text', dict(session, id=artifacts[0]['id']))
            assert dual.FINDING in saved['content'] and dual.REPORT in saved['content'], saved
        else:
            assert not seen and study['state'] == 'awaiting_approval', (seen, study)
            [attachment] = study['sources']
            assert attachment['private'] and attachment['locator'].startswith('attachment:///')
            [decision] = study['decisions']
            assert decision['destination'] == 'search:alpha' and decision['detail'] == model.original
            if deny:
                model.edited = model.original
            actions = [] if deny else [('edit_query', dict(terms=model.edited))]
            actions.append(('decide_query', dict(approve=not deny)))
            for kind, extra in actions:
                study = rpc('research.update', dual.command(study, kind, kind=kind, id=decision['id'], **extra))
                assert not seen, seen
            model.retry = True
            rpc('research.update', dual.command(study, 'resume', kind='resume'))
            wait(rpc, session)
            study = rpc('research.get', dual.target(study))
            assert [step['query'] for step in model.steps] == [model.original, model.edited]
            if deny:
                assert not seen and study['sources'] == [attachment], (seen, study)
                assert [d['status'] for d in study['decisions']] == ['denied'], study
            else:
                assert seen == [model.edited], (seen, study)
                assert any(s['lead_only'] and 'example.org/lead' in s['locator'] for s in study['sources']), study
            assert not rpc('artifacts.summary', session)['items']
    (out / 'receipt.json').write_text(json.dumps(dict(study=study, received=seen,
                                                      server_sha256=dual.sha256(binary)), indent=2) + '\n')


if __name__ == '__main__':
    if not __debug__:
        raise RuntimeError('assertions required')
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('output', type=Path)
    cases = parser.add_mutually_exclusive_group()
    cases.add_argument('--publication', action='store_true')
    cases.add_argument('--deny', action='store_true')
    cases.add_argument('--resume-history', action='store_true')
    args = parser.parse_args()
    if args.resume_history:
        resume_after_history(args.binary.resolve(), args.output.resolve())
    else:
        run(args.binary.resolve(), args.output.resolve(), args.publication, args.deny)
