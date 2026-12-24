#!/usr/bin/env python3
# /// script
# requires-python = ">=3.11"
# dependencies = ["websockets>=15", "Pillow", "tree-sitter>=0.25", "tree-sitter-rust", "tree-sitter-typescript"]
# ///
"""Measure a fixed Git revision with Cargo, NSH and Chrome on macOS or Linux."""
import argparse
import asyncio
import hashlib
import json
import math
import os
from contextlib import contextmanager
from pathlib import Path
import platform
import re
import runpy
import shutil
import ssl
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace

ROOT = Path(__file__).resolve().parents[2]
QA = ROOT / 'qa'
sys.path[:0] = [str(QA / name) for name in ('project_cwd', 'terminal', 'browser_live')]
import dual
import measure
import provider_authorization as browser
import provider_lifecycle as terminal
from auto_mode_gateway import start_desktop
from chat_session_activity import network


def run(*args, cwd=ROOT):
    return subprocess.check_output(args, cwd=cwd, text=True).strip()


def samples(values, n):
    if len(values) != n + 1 or any(type(value) not in (float, int) or not math.isfinite(value) or value <= 0 for value in values):
        raise ValueError(f'Expected one cold and {n} positive warm timings, got {values!r}')
    return {'cold_ms': values[0], 'warm_ms': values[1:], **measure.summary(values[1:])}


def machine_identity():
    if sys.platform == 'darwin':
        model = run('sysctl', '-n', 'hw.model')
        info = run('ioreg', '-rd1', '-c', 'IOPlatformExpertDevice')
        match = re.search(r'"IOPlatformUUID"\s*=\s*"([0-9A-Fa-f-]+)"', info)
        identifier = match[1] if match else ''
    else:
        product = Path('/sys/class/dmi/id/product_name')
        model = product.read_text().strip() if product.exists() else platform.machine()
        identifier = Path('/etc/machine-id').read_text().strip()
    if not model or not identifier:
        raise ValueError('Missing hardware model or machine identifier')
    digest = hashlib.sha256(('aleph-worktree-benchmark:' + identifier.lower()).encode()).hexdigest()
    return {'hardware_model': model, 'machine_id': digest}


def build(source, out, report, *, with_subagents=False, server=None):
    providers = ['cargo', 'build', '--locked', '-p', 'aleph-sandbox-provider',
                 '-p', 'aleph-terminal-provider', '-p', 'aleph-browser-provider']
    if with_subagents:
        providers.extend(['-p', 'aleph-subagents-provider'])
    commands = [['cargo', 'build', '--locked', '-p', 'alephcore', '--bin', 'aleph-server'],
                providers,
                ['bash', 'scripts/stage_dev_provider.sh', 'debug', 'sandbox']]
    report.update(build=commands, rustc=run('rustc', '-Vv'), cargo=run('cargo', '-V'),
                  nsh=run('nsh', '--version'), host=platform.platform(), cpu=platform.processor(), **machine_identity(),
                  flags={key: os.environ.get(key) for key in ('RUSTFLAGS', 'CARGO_PROFILE_DEV_DEBUG',
                                                              'CARGO_BUILD_JOBS', 'CARGO_TARGET_DIR')})
    if server is None:
        for command in commands:
            subprocess.run(command, cwd=source, check=True)
    else:
        report['build'] = []
        report['reused'] = {}
        binaries = [server, *(server.parent / name for name in providers if name.startswith('aleph-'))]
        for binary in binaries:
            with binary.open('rb') as stream:
                report['reused'][binary.name] = hashlib.file_digest(stream, 'sha256').hexdigest()
    metadata = json.loads(run('cargo', 'metadata', '--locked', '--no-deps', '--format-version', '1',
                              cwd=source))
    target = server.parent if server else Path(metadata['target_directory']) / 'debug'
    version = next(pkg['version'] for pkg in metadata['packages'] if pkg['name'] == 'aleph-terminal-provider')
    report['terminal_revision'] = os.environ.get('ALEPH_TERMINAL_PROVIDER_REVISION', version)
    binary, _ = terminal.installed(out, server or target / 'aleph-server', target / 'aleph-terminal-provider',
                                   report['terminal_revision'])
    shutil.copytree(target / 'aleph-providers/sandbox', binary.parent / 'aleph-providers/sandbox')
    if with_subagents:
        helpers = runpy.run_path(str(QA / 'subagents/provider_lifecycle.py'))
        revision = 'qa-worktrees'
        worker = helpers['stage'](binary.parent, target / 'aleph-subagents-provider', revision)
        helpers['select_default'](worker.parent.parent, revision)
    provider = binary.parent / 'aleph-browser-provider'
    shutil.copy2(target / provider.name, provider)
    return binary, provider


async def project(binary, out, n, report):
    async with dual.profile(out, dual.Provider(out)) as (home, port):
        path = home.parent / 'workspaces/project'
        subprocess.run(['git', 'init', '-q', '-b', 'main', path], check=True)
        (path / 'example.rs').write_text('fn main() {}\n')
        run('git', 'add', 'example.rs', cwd=path)
        run('git', '-c', 'user.name=QA', '-c', 'user.email=qa@example.invalid', 'commit', '-qm', 'fixture', cwd=path)
        with (home / 'config.toml').open('a') as config:
            config.write('\n[policies.terminal]\nenabled = true\n')
        start = time.monotonic()
        with start_desktop(binary, home, out) as (local, _):
            report['startup_ms'] = dual.elapsed(start)
            network(local, True, 'cwd')
            ticket = local('gateway.ticket.create', {})['ticket']
            tls = ssl.create_default_context(cafile=str(home / 'data/tls/cert.pem'))
            async with dual.panel(port, tls, 'cwd-owner', bootstrap_ticket=ticket) as (web, _):
                async def ipc(method, params):
                    return await asyncio.to_thread(local, method, params)

                await check_projects(ipc, web.result, path, n, report)


async def probe_project(call, room, key, directory, iterations, barrier=None):
    spawned = await call('pty.spawn', {'command': '/bin/sh', 'cwd': str(directory)})
    session = {'session_id': spawned['session_id']}
    reopen, attach = [], []
    try:
        for _ in range(iterations):
            if barrier:
                await barrier.wait()
            start = time.monotonic()
            result = await call('projects.room_session', room)
            reopen.append(dual.elapsed(start))
            if result['session_key'] != key:
                raise ValueError('Room session changed during reopen')
            if barrier:
                await barrier.wait()
            start = time.monotonic()
            result = await call('pty.attach', session)
            attach.append(dual.elapsed(start))
            if 'scrollback_len' not in result:
                raise ValueError('Missing PTY snapshot')
    finally:
        await call('pty.close', session)
    return reopen, attach


async def check_projects(ipc, gateway, path, n, report):
    projects = []
    for name, call in [('desktop', ipc), ('gateway', gateway)]:
        project_id = (await call('projects.create', {'name': name}))['project']['id']
        directory = path if name == 'desktop' else path.parent / 'second'
        if directory != path:
            shutil.copytree(path, directory)
        await call('projects.bind_workspace', {'id': project_id, 'path': str(directory)})
        room = {'id': project_id, 'agent_id': 'main'}
        key = (await call('projects.room_session', room))['session_key']
        projects.append((call, room, key, directory))
        reopen, attach = await probe_project(call, room, key, directory, n + 1)
        report[name] = {'project_reopen': samples(reopen, n), 'pty_attach': samples(attach, n)}

    # Keep simultaneous requests and their fresh PTYs out of both timing series.
    if len({room['id'] for _, room, _, _ in projects}) != 2 or len({key for _, _, key, _ in projects}) != 2:
        raise ValueError('Desktop and Gateway must use distinct projects and room sessions')
    barrier = asyncio.Barrier(2)
    async with asyncio.TaskGroup() as group:
        for args in projects:
            group.create_task(probe_project(*args, 1, barrier))
    report['parallel_projects'] = True


async def first_frame(binary, provider, chrome, root, n, source):
    root.mkdir()
    server = browser.stage(root, SimpleNamespace(server=binary, provider=provider, require_epochs=False), source=source)
    prompt = 'QA open baseline'
    turns, failures = {}, []
    fixture = await asyncio.start_server(lambda r, w: browser.serve_fixture(r, w, turns, failures), browser.HOST, 0)
    async with fixture, asyncio.timeout(300):
        url = f'http://{browser.HOST}:{fixture.sockets[0].getsockname()[1]}'
        port = browser.socket_port()
        config, env = browser.configuration(root, chrome, port, url)
        turns[prompt] = ('browser_open', {'url': url + '/old', 'engine': 'chromium'})
        async with browser.gateway(root, server, config, env, port) as (owner, origin):
            await owner.result('events.subscribe', {'topics': ['browser.live.*', 'stream.tool_start'], 'except': []})
            resource = await browser.publish(owner, prompt)
            timings = []
            for _ in range(n + 1):
                start = time.monotonic()
                async with browser.viewer(owner, origin, resource, ('frames',), 'old') as (client, _):
                    async with asyncio.timeout(browser.WAIT), client.condition:
                        await client.condition.wait_for(lambda: client.frames or client.closed_at is not None)
                        client.require_live()
                        timings.append(1000 * (client.frames[0].received - start))
            if failures:
                raise ValueError(failures[0])
            return samples(timings, n)


# Keep both revisions on the same set of original modules and migration files.
MODULES = ('src/projects', 'src/gateway/pty', 'src/gateway/handlers/pty.rs',
           'src/gateway/handlers/projects.rs', 'src/gateway/handlers/browser_viewer.rs',
           'shared/protocol/src/projects.rs', 'shared/protocol/src/browser_workspace.rs',
           'interfaces/panel/modules/Terminal.tsx', 'interfaces/panel/modules/ProjectWorkspace.tsx',
           'interfaces/panel/modules/chat/BrowserWorkspace.tsx', 'interfaces/panel/modules/chat/Diff.tsx')
BASE = '9908d56957'
MIGRATION_FILES = set(Path(__file__).with_name('migration-files.txt').read_text().splitlines())


def added_line_numbers(revision, name):
    diff = measure.git('diff', '--no-color', '--no-ext-diff', '--no-textconv', '--no-renames',
                       '--unified=0', '--inter-hunk-context=0', BASE, revision, '--', f':(literal){name}')
    numbers = set()
    for start, count in re.findall(rb'^@@ -[0-9,]+ \+(\d+)(?:,(\d+))? @@', diff, re.MULTILINE):
        numbers.update(range(int(start), int(start) + int(count or 1)))
    return numbers


def production(revision, *, comparison=None):
    from mode_profiles_size import production_line_numbers
    from tree_sitter import Language, Parser, Query, QueryCursor
    import tree_sitter_typescript as ts

    def files(command, *args):
        return set(measure.git(command, '-z', *args).decode().split('\0')) - {''}

    frozen = files('ls-tree', '-r', '--name-only', BASE, '--', *MODULES)
    scope = sorted(frozen | MIGRATION_FILES)
    changed = files('diff', '--name-only', '--no-renames', BASE, comparison or revision, '--', *scope)
    added = files('diff', '--name-only', '--no-renames', '--diff-filter=A', BASE, revision, '--', *scope)
    present = files('ls-tree', '-r', '--name-only', revision, '--', *scope)
    counts, additions = {}, {}
    for name in measure.scope(frozen, changed)['production']:
        if name not in present:
            continue
        source = measure.git('show', f'{revision}:{name}')
        if name.endswith('.rs'):
            lines = production_line_numbers(source)
        elif name.endswith(('.ts', '.tsx', '.js', '.jsx')):
            lang = Language(ts.language_tsx() if name.endswith('x') else ts.language_typescript())
            tree = Parser(lang).parse(source)
            code = bytearray(source)
            for comment in QueryCursor(Query(lang, '(comment) @c')).captures(tree.root_node).get('c', []):
                code[comment.start_byte:comment.end_byte] = re.sub(rb'[^\n]', b' ', comment.text)
            lines = {number for number, line in enumerate(code.split(b'\n'), 1) if line.strip()}
        else:
            raise ValueError(f'Missing production line counter for {name}')
        counts[name] = len(lines)
        if name in changed and comparison is None:
            additions[name] = len(lines) if name in added else len(lines & added_line_numbers(revision, name))
    if not counts or not any(counts.get(p) for p in frozen):
        raise ValueError('Missing production sources')
    return {'files': counts, 'original_modules': sum(counts[p] for p in frozen & counts.keys()),
            'added_lines': sum(additions.values()), 'added_lines_by_file': additions,
            'new_files': sum(counts[p] for p in added & counts.keys()),
            'all_measured_files': sum(counts.values())}


def render(panel, n):
    fixture = '''import { mount } from "nsh";
import { createTranslator } from "./i18n";
import { Diff } from "./modules/chat/Diff";
const lines = Array.from({length: 20}, (_, i) => ({tag: i % 2 ? "add" as const : "del" as const,
  old_no: i % 2 ? null : i / 2 + 1, new_no: i % 2 ? (i + 1) / 2 : null,
  spans: [{text: `fixed-line-${i}`, emphasis: false}]}));
const source = {splitAt: () => false, read: () => [{path: "example.rs", label: "", unavailable: null,
  lines, pairs: [], hidden: 0, hiddenHunks: 0}]};
mount(() => <Diff t={createTranslator(() => "en")} source={source} callKey={() => "fixed"} />);
'''
    test = '''import { open, test, expect } from "nsh/test";
test("fixed patch", async () => {
  for (let i = 0; i < SAMPLES; i++) {
    const start = Date.now();
    const app = await open("./Baseline.fixture.tsx", {platform: "web", width: 1024, height: 720});
    await app.waitFor("fixed-line-19");
    expect(app.layout("fixed-line-19")!.height).toBeGreaterThan(0);
    console.log("RENDER_MS", Date.now() - start);
  }
});
'''
    for name, text in [('Baseline.fixture.tsx', fixture), ('Baseline.test.tsx', test.replace('SAMPLES', str(n + 1)))]:
        with (panel / name).open('x') as file:
            file.write(text)
    try:
        result = subprocess.check_output(['nsh', 'test', 'Baseline.test.tsx'], cwd=panel,
                                         text=True, stderr=subprocess.STDOUT)
    except subprocess.CalledProcessError as error:
        print(error.output, file=sys.stderr)
        raise
    return {'fixture_sha256': hashlib.sha256(fixture.encode()).hexdigest(),
            **samples([float(ms) for ms in re.findall(r'RENDER_MS\s+([\d.]+)', result)], n)}


@contextmanager
def archive_target(revision):
    # Git archive preserves old mtimes. Cargo can otherwise reuse a different
    # revision's path dependencies, even in a freshly unpacked source tree.
    target = os.environ.get('CARGO_TARGET_DIR')
    if not target:
        yield
        return
    if not re.fullmatch('[0-9a-f]{40,64}', revision):
        raise ValueError('Expected a resolved commit for the archive build')
    os.environ['CARGO_TARGET_DIR'] = str(Path(target).resolve() / 'worktree-archives' / revision)
    try:
        yield
    finally:
        os.environ['CARGO_TARGET_DIR'] = target


def benchmark(revision, n, chrome, install, result, *, server=None, with_subagents=False):
    result.update(revision=revision, samples=n, chrome=run(chrome, '--version'))
    with archive_target(revision), tempfile.TemporaryDirectory(dir=ROOT / '.superpowers/worktree-baselines') as scratch:
        source = Path(scratch)
        with subprocess.Popen(['git', 'archive', revision], cwd=ROOT, stdout=subprocess.PIPE) as archive:
            subprocess.run(['tar', '-x', '-C', source], stdin=archive.stdout, check=True)
            if archive.wait():
                raise RuntimeError('git archive failed')
        binary, provider = build(source, install, result, with_subagents=with_subagents, server=server)
        result['production'] = counts = production(revision)
        if revision != run('git', 'rev-parse', BASE):
            before = production(BASE, comparison=revision)
            counts['net_lines'] = counts['all_measured_files'] - before['all_measured_files']
        asyncio.run(project(binary, install, n, result))
        result['browser_first_frame'] = asyncio.run(first_frame(binary, provider, chrome, install / 'browser', n, source))
        result['patch_render'] = render(source / 'interfaces/panel', n)
        result['complete'] = True
        return binary, provider


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--revision', required=True)
    parser.add_argument('--samples', type=int, default=30)
    parser.add_argument('--chrome', type=Path, default=shutil.which('google-chrome') or
                        shutil.which('chromium') or '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome')
    args = parser.parse_args()
    if not __debug__ or args.samples < 30 or not args.chrome.is_file():
        parser.error('Use Python without -O, at least 30 warm samples and an installed Chrome executable')
    # The profile directory must leave space for the macOS Unix socket suffix.
    if sys.platform == 'darwin':
        tempfile.tempdir = '/private/tmp'
    revision = run('git', 'rev-parse', '--verify', '--end-of-options', args.revision + '^{commit}')
    output = ROOT / '.superpowers/worktree-baselines'
    output.mkdir(parents=True, exist_ok=True)
    result = {}
    with tempfile.TemporaryDirectory() as staging:
        install = Path(staging).resolve()
        report = output / f'{revision[:10]}-{install.name}.json'
        print(report, flush=True)
        try:
            benchmark(revision, args.samples, args.chrome, install, result)
        except Exception as error:
            result.update(complete=False, error=type(error).__name__, message=str(error))
            raise
        finally:
            with report.open('x') as file:
                json.dump(result, file, indent=2)


if __name__ == '__main__':
    main()
