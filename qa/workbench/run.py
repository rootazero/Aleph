"""Isolated renderer fixtures. Results never authorize a production renderer."""
import argparse
from contextlib import contextmanager, ExitStack
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import hashlib
from html import escape
import os
from pathlib import Path
import platform
import secrets
import shutil
import signal
import socket
import subprocess as sp
import sys
import threading
import time
from urllib.parse import quote
from urllib.request import urlopen

from metrics import Content, e6_passes, lifecycle_passes, platform_status, restart_status, schedule, screenshot_status, summarize, verdict

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE.parent / 'browser_dual'))
from drive import pinned_obscura_tag, obscura_version  # noqa: E402

HTML = (HERE / 'fixture.html').read_text()
HOST = '127.0.0.1'
VARIANTS = ('native', 'html', 'origin', 'obscura', 'chromium')


def save(path, data):
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + '\n')


def port():
    with socket.socket() as sock:
        sock.bind((HOST, 0))
        return sock.getsockname()[1]


def wait(check):
    for _ in range(100):
        value = check()
        if value:
            return value
        time.sleep(.1)
    raise TimeoutError(check.__name__)


@contextmanager
def process(folder, name, command):
    with (folder / (name + '.log')).open('w') as log:
        options = {} if os.name == 'nt' else {'process_group': 0}
        proc = sp.Popen(command, cwd=folder, stdout=log, stderr=sp.STDOUT, **options)
        try:
            yield proc
        finally:
            if proc.poll() is None:
                if os.name == 'nt':
                    sp.run(['taskkill', '/T', '/F', '/PID', str(proc.pid)], timeout=8, stdout=log)
                else:
                    os.killpg(proc.pid, signal.SIGTERM)
                try:
                    proc.wait(4)
                except sp.TimeoutExpired:
                    if os.name == 'nt':
                        proc.kill()
                    else:
                        os.killpg(proc.pid, signal.SIGKILL)
                    proc.wait()
            (folder / (name + '.exit')).write_text(str(proc.returncode))


def processes(roots):
    if os.name == 'nt':
        import psutil
        found = {}
        for pid in roots:
            try:
                root = psutil.Process(pid)
                for proc in [root, *root.children(recursive=True)]:
                    found[proc.pid] = [proc.memory_info().rss // 1024, proc.name()]
            except psutil.NoSuchProcess:
                continue
        return found
    lines = sp.check_output(['ps', '-axo', 'pid=,ppid=,rss=,comm='], text=True)
    rows = [line.split(None, 3) for line in lines.splitlines()]
    selected = set(roots)
    while True:
        children = {int(pid) for pid, parent, *_ in rows if int(parent) in selected}
        if children <= selected:
            break
        selected.update(children)
    return {int(pid): [int(rss), Path(name).name] for pid, _, rss, name in rows if int(pid) in selected}


class Pixels(Content):
    requests = 0
    seq = 0

    def connect(self, endpoint, origin):
        import websocket
        def page():
            try:
                with urlopen(f'http://{HOST}:{endpoint}/json/list', timeout=1) as response:
                    return next((p['webSocketDebuggerUrl'] for p in json.load(response) if p['type'] == 'page'), None)
            except OSError:
                return None
        url = wait(page)
        if not url.startswith(f'ws://{HOST}:{endpoint}/'):
            raise ValueError('non-local content')
        if url.endswith('/page-1'):
            url = f'ws://{HOST}:{endpoint}/devtools/browser'
        self.ws = websocket.create_connection(url, timeout=4, suppress_origin=True)
        self.attach()
        self.session = {}
        if url.endswith('/browser'):
            target = self.call('Target.createTarget', url='about:blank')['targetId']
            self.session = self.call('Target.attachToTarget', targetId=target, flatten=True)
        self.call('Page.navigate', url=origin + '/sheet')
        time.sleep(.4)

    def call(self, method, **params):
        self.seq += 1
        self.ws.send(json.dumps(dict(id=self.seq, method=method, params=params, **self.session)))
        while True:
            reply = json.loads(self.ws.recv())
            if reply.get('id') == self.seq:
                if 'error' in reply:
                    raise RuntimeError(reply['error'])
                return reply['result']

    def render(self, action):
        instance = self.instance
        if action:
            kind, *args = action
            if kind == 'text' and len(args) == 1 and isinstance(args[0], str) and 0 < len(args[0]) <= 32:
                self.call('Input.insertText', text=args[0])
            elif kind in ('mousePressed', 'mouseMoved', 'mouseReleased') and len(args) == 2 and 0 <= args[0] < 640 and 0 <= args[1] < 320:
                self.call('Input.dispatchMouseEvent', type=kind, x=args[0], y=args[1], button='left',
                          buttons=0 if kind == 'mouseReleased' else 1, clickCount=1)
                if kind != 'mouseMoved':
                    return b''
            else:
                raise ValueError('invalid gesture')
        self.requests += 1
        frame = self.call('Page.captureScreenshot', format='png', clip=dict(x=0, y=0, width=640, height=320, scale=1))['data'].encode()
        if not self.accept(instance, frame):
            raise RuntimeError('detached')
        return frame


@contextmanager
def server(folder, pixels):
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, fmt, *args):
            with (folder / 'http.log').open('a') as log:
                print(time.monotonic_ns(), fmt % args, file=log)

        def do_GET(self):
            if self.headers.get('Host') != authority:
                return self.send_error(404)
            saved = getattr(pixels, 'saved', None)
            if self.path == '/saved' and saved is not None:
                self.send_response(200)
                self.send_header('Cache-Control', 'no-store')
                self.end_headers()
                self.wfile.write(saved.encode())
                return
            if self.path not in ('/sheet', '/viewer'):
                return self.send_error(404)
            self.send_response(200)
            self.send_header('Content-Type', 'text/html; charset=utf-8')
            self.end_headers()
            body = HTML if saved is None else HTML.replace('value="ALE"', f'value="{escape(saved)}"')
            self.wfile.write(body.encode())

        def do_POST(self):
            if (self.path != '/frame' or self.headers.get('Origin') != origin or
                    self.headers.get('Host') != authority or pixels.instance is None or
                    not 0 < int(self.headers.get('Content-Length', 0)) <= 128):
                return self.send_error(403)
            try:
                action = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
                self.log_message('action %r', action)
                data = pixels.render(action)
            except Exception as exc:
                self.log_message('error %r', exc)
                return self.send_error(502)
            self.send_response(200)
            if action and action[0] == 'text':
                result = pixels.call('Runtime.evaluate', expression="document.querySelector('input').value", returnByValue=True)
                self.send_header('X-Cell', quote(result['result']['value']))
            self.end_headers()
            self.wfile.write(data)

    with ThreadingHTTPServer((HOST, 0), Handler) as http:
        authority = f'{HOST}:{http.server_port}'
        origin = 'http://' + authority
        thread = threading.Thread(target=http.serve_forever, args=(.05,), daemon=True)
        thread.start()
        try:
            yield origin
        finally:
            http.shutdown()
            thread.join()


def engine_command(variant, folder, endpoint):
    profile = str(folder / 'profile')
    if variant == 'obscura':
        binary = Path(os.getenv('ALEPH_QA_OBSCURA', ROOT / 'target/workbench/obscura')).resolve()
        if not binary.is_file() or obscura_version(str(binary)) != pinned_obscura_tag().lstrip('v'):
            raise RuntimeError('missing pinned Obscura ' + pinned_obscura_tag())
        return [binary, 'serve', '--host', HOST, '-p', str(endpoint), '--allow-private-network', '--storage-dir', profile]
    chrome = '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome' if sys.platform == 'darwin' else shutil.which('chromium') or shutil.which('google-chrome')
    if not chrome:
        raise FileNotFoundError('Chromium unavailable')
    return [chrome, '--headless=new', '--no-first-run',
            '--disable-background-networking', '--user-data-dir=' + profile, '--remote-debugging-address=' + HOST,
            f'--remote-debugging-port={endpoint}', '--window-size=640,400', 'about:blank']


def launch_view(stack, folder, title, variant, origin, connected=False):
    capabilities = {'webview': {'hosts': [HOST], 'runtimeOrigin': True}}
    if connected:
        capabilities['network'] = {'hosts': [HOST]}
    save(folder / 'nsh.json', dict(name=title, id='com.aleph.' + title, version='0.1.0', capabilities=capabilities))
    save(folder / 'tsconfig.json', {'extends': './.nsh/tsconfig.json'})
    (folder / 'App.tsx').write_text((HERE / 'fixture.tsx').read_text())
    # Use the production composition state machine without importing the Panel shell.
    sheet = (ROOT / 'interfaces/panel/modules/chat/SheetEditor.tsx').read_text()
    cell = sheet[sheet.index('export function cellInput('):sheet.index('function Cell(')]
    (folder / 'config.ts').write_text(
        f'export const variant: string="{variant}", origin="{origin}", connected={json.dumps(connected)}, html={json.dumps(HTML)};\n' + cell)
    nsh = stack.enter_context(process(folder, 'nsh', ['nsh', 'run', '.', '--port', str(port())]))
    def host():
        return next((pid for pid, (_, name) in processes([nsh.pid]).items()
                     if name.startswith('nsh-') and name.removesuffix('.exe').endswith('-host')), None)
    pid = wait(host)
    time.sleep(1)
    return pid


def experiment(folder, variant, drags):
    title = 'WB' + secrets.token_hex(5)
    pixels = Pixels()
    roots = set()
    def record(stage):
        procs = processes(roots)
        driver = processes([os.getpid()])[os.getpid()][0]
        roots.update(procs)
        with (folder / 'resources.jsonl').open('a') as log:
            print(json.dumps(dict(stage=stage, ns=time.monotonic_ns(), driver_kib=driver, children=procs,
                                  rss_kib=sum(p[0] for p in procs.values()), requests=pixels.requests,
                                  cdp=int(pixels.instance is not None))), file=log)
    try:
        with ExitStack() as stack:
            origin = stack.enter_context(server(folder, pixels))
            engine = None
            if variant in ('obscura', 'chromium'):
                endpoint = port()
                engine = stack.enter_context(process(folder, 'engine', engine_command(variant, folder, endpoint)))
                roots.add(engine.pid)
                pixels.connect(endpoint, origin)
                stack.callback(pixels.ws.close)
                stack.callback(pixels.detach)
            pid = launch_view(stack, folder, title, variant, origin)
            roots.add(pid)
            record('open')
            if sys.platform == 'darwin':
                command = [folder.parent / 'macos']
            elif sys.platform == 'win32':
                command = ['powershell', '-NoProfile', '-File', HERE / 'windows.ps1']
            else:
                command = [sys.executable, HERE / 'linux.py']
            command += [str(pid), title, str(drags), folder / 'screen.png']
            with (folder / 'events.jsonl').open('w') as log:
                result = sp.run(command, stdout=log, timeout=20 + drags, stderr=sp.STDOUT)
            record('dragged')
            for action, stage in ([('-1', 'hidden'), ('-2', 'shown')] if sys.platform == 'darwin' else []):
                change = sp.run(command[:3] + [action], timeout=5)
                time.sleep(.2)
                record(stage if not change.returncode else stage + '-failed')
            if engine:
                old = pixels.instance
                frame = pixels.frame
                pixels.ws.close()
                pixels.detach()
                record('disconnected')
                engine.kill()
                engine.wait()
                record('killed')
                endpoint = port()
                restart = stack.enter_context(process(folder, 'restart', engine_command(variant, folder, endpoint)))
                roots.add(restart.pid)
                pixels.connect(endpoint, origin)
                stack.callback(pixels.ws.close)
                stack.callback(pixels.detach)
                pixels.render([])
                save(folder / 'restart.json', dict(old_rejected=frame is not None and not pixels.accept(old, frame)))
                record('restarted')
            if result.returncode:
                raise RuntimeError('screen probe exit ' + str(result.returncode))
    finally:
        time.sleep(.2)
        record('disabled')


def observed(folder):
    path = folder / 'events.jsonl'
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text().splitlines() if line.startswith('{')]


def cells(node):
    if node.get('AXRole') == 'AXTextField':
        yield node.get('AXValue')
    for child in node.get('children', []):
        yield from cells(child)


def gate_exit(checks):
    return {True: 0, False: 1, None: 2}[verdict(checks)]


def report(out):
    env = json.loads((out / 'environment.json').read_text())
    metadata = out / 'timing.json'
    timing = json.loads(metadata.read_text()) if metadata.exists() else env
    if timing.get('timing') not in ('post-after-ownership-checks', 'continuous-desktop'):
        raise ValueError('Legacy timing cannot be replayed. Capture a fresh run.')
    runs = json.loads((out / 'results.json').read_text())
    rows = []
    evidence = []
    for row in runs:
        folder = out / f"{row['round']}-{row['variant']}"
        samples = observed(folder)
        gestures = [e for e in samples if e.get('phase') == row['phase']]
        summary = summarize(gestures, env['drags'])
        if [e['index'] for e in gestures] != list(range(env['drags'])):
            summary['pass'] = False
        rows.append({**row, **summary})
        if row['phase'] != 'cold':
            continue
        resources = folder / 'resources.jsonl'
        snapshots = [json.loads(line) for line in resources.read_text().splitlines()] if resources.exists() else []
        stages = {item['stage']: item for item in snapshots}
        disabled = stages.get('disabled', {})
        restart = folder / 'restart.json'
        evidence.append(dict(
            run=folder.name, error=row['error'],
            ime={e['ime']: list(cells(e['tree'])) for e in samples if e.get('stage') == 'after'},
            keyboard=[list(cells(e['tree'])) for e in samples if 'keyboard' in e],
            screenshot=(folder / 'screen.png').is_file(), ax=any('tree' in e for e in samples),
            shown='shown' in stages, old_rejected=json.loads(restart.read_text()).get('old_rejected') if restart.exists() else None,
            disabled_kib=disabled.get('rss_kib'), open_kib=stages.get('open', {}).get('rss_kib')))
    save(out / 'evidence.json', evidence)
    save(out / 'measured.json', rows)
    by_variant = {}
    for variant in VARIANTS:
        trials = [r for r in rows if r['variant'] == variant]
        counts = {(r['phase'], r['round']) for r in trials}
        complete = env['rounds'] >= 5 and env['drags'] >= 100 and len(counts) == env['rounds'] * 2 == len(trials)
        proof = out / 'connected' / (variant + '.json')
        host = json.loads(proof.read_text()) if proof.exists() else {}
        trials_evidence = [e for e in evidence if e['run'].endswith('-' + variant)]
        recovery = restart_status(variant, trials_evidence, env['rounds'])
        platform = platform_status(host.get('local_connection'), host.get('platform_evidence', {}))
        screen = out / 'connected' / variant / 'reopened.png'
        observed_screen = screenshot_status(screen)
        by_variant[variant] = dict(
            E1=host.get('E1'),
            E2=complete and all(r['pass'] and not r['error'] for r in trials),
            **platform,
            E4=verdict([host.get('E4'), lifecycle_passes(host.get('life', {}), variant), observed_screen, recovery]))
    save(out / 'gates.json', by_variant)
    return gate_exit(row[key] for row in by_variant.values() for key in ('E1', 'E2', 'E3', 'E4'))


def connected(out, variants, binary):
    if sys.platform != 'darwin':
        return 2
    from connected import run_connected
    return run_connected(out / 'connected', variants, binary)


def experiment_sources():
    fixtures = {name: hashlib.sha256((HERE / name).read_bytes()).hexdigest()
                for name in ('fixture.tsx', 'fixture.html', 'macos.swift', 'run.py', 'metrics.py')}
    return dict(commit=sp.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
                fixtures=fixtures, python=platform.python_version(), node=sp.getoutput('node --version'),
                nsh=sp.getoutput('nsh --version'))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--suite', choices=['E1,E2,E3,E4', 'E6'], default='E1,E2,E3,E4')
    parser.add_argument('--replay', action='store_true', help='recompute metrics without launching fixtures')
    parser.add_argument('--connected-only', action='store_true', help='run live host checks after screen measurements')
    parser.add_argument('--binary', type=Path, default=None)
    parser.add_argument('--variants', default=','.join(VARIANTS))
    parser.add_argument('--rounds', type=int, default=5)
    parser.add_argument('--drags', type=int, default=100)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    out = args.out.resolve()
    variants = args.variants.split(',')
    if ROOT / 'target' not in out.parents or not set(variants) <= set(VARIANTS) or min(args.rounds, args.drags) < 1:
        parser.error('use target/ and positive counts for known variants')
    if args.suite == 'E6':
        if args.connected_only or args.replay:
            parser.error('E6 requires a live release server')
        commit = sp.check_output(['git', 'rev-parse', 'HEAD'], text=True).strip()
        release = ROOT / 'target/workbench/after'
        versioned = release.with_name(f'after-{commit}')
        if versioned.exists():
            release = versioned
        server = release / 'source/target/release/aleph-server'
        if args.binary and args.binary.resolve() != server:
            parser.error('E6 requires the candidate release binary')
        marker = release / 'archive.commit'
        if not server.is_file() or not marker.is_file() or marker.read_text().strip() != commit:
            parser.error('candidate archive and script revisions differ')
        out.mkdir(parents=True, exist_ok=True)
        with server.open('rb') as stream:
            digest = hashlib.file_digest(stream, 'sha256').hexdigest()
        results = []
        for case in ('resources', 'ledger'):
            status = sp.run([sys.executable, HERE.parent / 'workbench_dual.py', server, out / case,
                             '--case', case]).returncode
            results.append(dict(passed=False) if status else json.loads((out / case / 'result.json').read_text()))
        passed = e6_passes(*results, commit)
        save(out / 'result.json', dict(suite='E6', commit=commit, binary=str(server), sha256=digest, passed=passed,
                                      resources='resources/result.json', ledger='ledger/result.json'))
        return int(not passed)
    args.binary = args.binary or ROOT / 'target/debug/aleph-server'
    if args.replay:
        return report(out)
    out.mkdir(parents=True, exist_ok=True)
    env = dict(**experiment_sources(), platform=platform.platform(), build='nsh run fixture', suite=args.suite, rounds=args.rounds, drags=args.drags,
               timing='post-after-ownership-checks' if sys.platform == 'darwin' else 'continuous-desktop')
    if sys.platform == 'darwin':
        env['ime'] = sp.getoutput('defaults read com.apple.HIToolbox AppleEnabledInputSources')
        env['ios_simulators'] = sp.getoutput('xcrun simctl list devices available | grep -c iPhone')
        env['ios_devices_listed_including_disconnected'] = sp.getoutput('xcrun devicectl list devices | grep -c iPhone')
        env['chrome'] = sp.getoutput('/usr/libexec/PlistBuddy -c \"Print :CFBundleShortVersionString\" \"/Applications/Google Chrome.app/Contents/Info.plist\"')
        env['obscura'] = pinned_obscura_tag()
        program = out / ('macos-connected' if args.connected_only else 'macos')
        sp.run(['swiftc', '-parse-as-library', '-O', '-module-cache-path', out / 'cache',
                HERE / 'macos.swift', '-o', program], check=True)
    if args.connected_only:
        status = connected(out, variants, args.binary.resolve())
        return report(out) if (out / 'results.json').exists() else status
    save(out / 'environment.json', env)
    rows = []
    for number, variant in schedule(variants, args.rounds):
        folder = out / f'{number}-{variant}'
        folder.mkdir()
        error = None
        try:
            if os.name == 'nt' and variant in ('obscura', 'chromium'):
                raise RuntimeError('local pixel input excluded on Windows')
            experiment(folder, variant, args.drags)
        except Exception as exc:
            error = repr(exc)
        samples = observed(folder)
        for phase in ('cold', 'warm'):
            result = summarize([e for e in samples if e.get('phase') == phase], args.drags)
            rows.append(dict(round=number, variant=variant, phase=phase, error=error, **result))
            print(rows[-1], flush=True)
        save(out / 'results.json', rows)
    connected(out, variants, args.binary.resolve())
    return report(out)


if __name__ == '__main__':
    sys.exit(main())
