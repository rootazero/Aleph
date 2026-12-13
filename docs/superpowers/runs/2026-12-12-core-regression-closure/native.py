import contextlib
import http.server
import json
import os
import pathlib
import socket
import subprocess
import tempfile
import threading
import time
import urllib.request
from websockets.sync.client import connect

ROOT = pathlib.Path('target/evidence').resolve()
ROOT.mkdir(parents=True, exist_ok=True)
PAGE = b'''<!doctype html><input id="first" value="original"><input id="second"><input id="hidden" style="display:none"><div id="host"><input id="light"></div><iframe src="/frame"></iframe><template><input id="template"></template>'''

class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        page = b'<input id="frame">' if self.path == '/frame' else PAGE
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.end_headers()
        self.wfile.write(page)
    def log_message(self, *_):
        pass

@contextlib.contextmanager
def launch(engine):
    with socket.socket() as listener:
        listener.bind(('127.0.0.1', 0))
        port = listener.getsockname()[1]
    with tempfile.TemporaryDirectory(dir=ROOT, prefix=f'{engine}-') as path:
        if engine == 'chromium':
            args = ['/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', '--headless=new', '--use-mock-keychain', f'--user-data-dir={path}', f'--remote-debugging-port={port}', 'about:blank']
        else:
            args = [os.environ['OBSCURA_PROBE_BIN'], 'serve', '--port', str(port), '--storage-dir', path, '--allow-private-network']
        with subprocess.Popen(args, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as process:
            try:
                for _ in range(100):
                    try:
                        with urllib.request.urlopen(f'http://127.0.0.1:{port}/json/version', timeout=0.5) as result:
                            version = json.load(result)
                    except OSError:
                        time.sleep(0.1)
                        continue
                    ws = version['webSocketDebuggerUrl']
                    yield f'ws://127.0.0.1:{port}{ws[ws.index("/devtools"):]}', version['Browser']
                    return
                raise RuntimeError('engine start timeout')
            finally:
                process.terminate()
                process.wait(5)


def probe(engine, url):
    with launch(engine) as (endpoint, version), connect(endpoint, max_size=50_000_000) as wire:
        serial = 0
        session = None
        dom_events = []
        def cdp(method, **params):
            nonlocal serial
            serial += 1
            request = dict(id=serial, method=method, params=params)
            if session:
                request['sessionId'] = session
            wire.send(json.dumps(request))
            while True:
                response = json.loads(wire.recv(timeout=15))
                if response.get('method', '').startswith('DOM.'):
                    dom_events.append(response['method'])
                if response.get('id') == serial:
                    if 'error' in response:
                        raise ValueError(f'{method}: {response["error"]}')
                    return response['result']

        target = cdp('Target.createTarget', url='about:blank')['targetId']
        session = cdp('Target.attachToTarget', targetId=target, flatten=True)['sessionId']
        cdp('Page.navigate', url=url)
        def js(script):
            result = cdp('Runtime.evaluate', expression=script, returnByValue=True)
            assert 'exceptionDetails' not in result, result
            return result['result'].get('value')
        for _ in range(100):
            if js("Boolean(document.getElementById('second'))"):
                break
            time.sleep(0.05)
        else:
            raise RuntimeError('page not loaded')

        def snapshot_ids():
            snapshot = cdp('DOMSnapshot.captureSnapshot', computedStyles=[], includeDOMRects=False, includePaintOrder=False)
            strings = snapshot['strings']
            nodes = {strings[attrs[i+1]]: backend_id
                     for doc in snapshot['documents']
                     for attrs, backend_id in zip(doc['nodes']['attributes'], doc['nodes']['backendNodeId'])
                     for i in range(0, len(attrs), 2) if strings[attrs[i]] == 'id'}
            return nodes, snapshot['documents'][0]['nodes']['backendNodeId'][0]

        def tree_ids(doc_root):
            ids = set()
            roots = [doc_root]
            visited = set()
            while roots:
                root_id = roots.pop()
                if root_id in visited:
                    continue
                visited.add(root_id)
                pending = [cdp('DOM.describeNode', backendNodeId=root_id, depth=32, pierce=True)['node']]
                while pending:
                    node = pending.pop()
                    ids.add(node['backendNodeId'])
                    children = node.get('children', [])
                    if node['backendNodeId'] != root_id and node.get('childNodeCount', 0) > len(children):
                        roots.append(node['backendNodeId'])
                    pending.extend(children)
                    pending.extend(node.get('shadowRoots', []))
                    if 'contentDocument' in node:
                        pending.append(node['contentDocument'])
            return ids, visited

        js('''window.hits = 0; const first = document.querySelector('#first'); Object.defineProperty(first, 'isConnected', {get(){ window.hits++; first.value = 'getter ran'; return true; }}); true''')
        before, _ = snapshot_ids()
        if engine == 'chromium':
            js('''document.querySelector('#host').attachShadow({mode:'closed'}).innerHTML='<input id="shadow"><span><slot name="named"><input id="fallback"></slot></span>'; true''')
        js("window.retained = document.querySelector('#second'); window.retained.remove(); true")
        after, root = snapshot_ids()
        print(f'{engine} ({version}): snapshot before={sorted(before)} after={sorted(after)}')
        assert before['first'] == after['first'] and 'second' in before and 'second' not in after
        if engine == 'chromium':
            described = cdp('DOM.describeNode', backendNodeId=before['second'])
            assert described['node']['backendNodeId'] == before['second']
            print(f'{engine}: DOM.describeNode still describes detached node directly')
            assert {'hidden', 'shadow', 'frame', 'fallback'} <= after.keys(), after
            assert 'light' in before and 'light' not in after
            document_ids, _ = tree_ids(root)
            print(f'{engine}: document subtree contains light={before["light"] in document_ids}, frame={after["frame"] in document_ids}, detached={before["second"] in document_ids}')
            assert {before['light'], after['frame'], after['shadow'], after['fallback']} <= document_ids and before['second'] not in document_ids
            js("document.querySelector('template').content.appendChild(window.retained); true")
            template_snapshot, root = snapshot_ids()
            template_tree, _ = tree_ids(root)
            assert 'second' not in template_snapshot and before['second'] not in template_tree
            print(f'{engine}: retained node inside template content remains excluded')
        else:
            js("const tail = document.createElement('div'); for (let i = 0; i < 20500; i++) tail.appendChild(document.createElement('span')); const inner = document.createElement('section'); tail.appendChild(inner); let depth = inner; for (let i = 0; i < 70; i++) { const next = document.createElement('div'); depth.appendChild(next); depth = next; } depth.insertAdjacentHTML('beforeend', '<input id=tail>'); document.body.appendChild(tail); true")
            limited, root = snapshot_ids()
            document_ids, visited = tree_ids(root)
            tail_id = cdp('DOM.querySelector', nodeId=0, selector='#tail')['nodeId']
            print(f'{engine}: tail missing from capped snapshot, {len(visited)} subtree calls found tail={tail_id}; detached={before["second"] in document_ids}')
            assert 'tail' not in limited and len(visited) > 1 and {before['first'], before['hidden'], tail_id} <= document_ids and tail_id != 0 and before['second'] not in document_ids
        state = js("[window.hits, document.querySelector('#first').value]")
        assert state == [0, 'original'], state
        getter_control = js("document.querySelector('#first').isConnected; [window.hits, document.querySelector('#first').value]")
        assert getter_control == [1, 'getter ran'], getter_control
        print(f'{engine}: native read preserved page state {state}, getter control {getter_control}, DOM events={dom_events}')
        assert not dom_events

with http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f'http://127.0.0.1:{server.server_port}/'
    for engine in ('chromium', 'obscura'):
        probe(engine, url)
    server.shutdown()
