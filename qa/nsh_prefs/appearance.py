"""Replay packaged Panel appearance workloads on Windows, without building the product."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import importlib.util
import json
import math
import os
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import sys
import tomllib

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
WARMUPS = 5
OPERATIONS = ('preference_read', 'theme_switch', 'paint', 'durable_save')


def load_script(name):
    spec = importlib.util.spec_from_file_location(name, HERE / f'{name}.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def profile(root):
    root.mkdir(parents=True)
    home = root / 'home'
    paths = dict(ALEPH_HOME=root / 'aleph', HOME=home, USERPROFILE=home,
                 APPDATA=home / 'AppData/Roaming', LOCALAPPDATA=home / 'AppData/Local')
    for path in paths.values():
        path.mkdir(parents=True, exist_ok=True)
    env = {key: value for key, value in os.environ.items() if not key.startswith('ALEPH_')}
    return dict(env, **{key: str(value) for key, value in paths.items()},
                NO_PROXY='127.0.0.1,localhost', RUST_LOG='info,alephcore::gateway::server::connection=debug')


def check_replay(saved, restored, chat_send_delta, windows=None):
    assert saved and restored == saved, (saved, restored)
    assert chat_send_delta == 0, chat_send_delta
    if windows is not None:
        assert isinstance(windows, list) and len(windows) >= 2
        assert all(isinstance(row, dict) and all(isinstance(row.get(key), str) and row[key].strip()
                   for key in ('window', 'outcome')) for row in windows)
        assert len({row['window'] for row in windows}) == len(windows)
        assert len({row['outcome'] for row in windows}) >= 2


def check_cross_surface(record):
    assert record['tui_saw_theme'] == 'amber' and record['desktop_saw_size'] == 23, record
    assert 'events.subscribe' in record['methods'] and 'chat.send' not in record['methods'], record

def summary(records):
    samples = [row for row in records if not row['warmup']]
    values = sorted(row['milliseconds'] for row in samples if 'error' not in row)
    return dict(samples=len(values), median_ms=statistics.median(values) if values else None,
                p95_ms=values[math.ceil(len(values) * .95) - 1] if values else None,
                errors=len(samples) - len(values))


def summarize(records, samples):
    result = {}
    for op in OPERATIONS:
        rows = [row for row in records if row['operation'] == op]
        assert [(row['sample'], row['warmup']) for row in rows] == [
            (i, i < WARMUPS) for i in range(WARMUPS + samples)], f'incomplete {op} samples'
        result[op] = summary(rows)
    return result


def sha256(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def snapshot(root, dest, server=None, shell=None, panel_web_dir=None):
    dest.mkdir(parents=True)
    source = panel_web_dir or root / 'target/nsh-web-panel'
    if not (source / 'index.html').is_file() or dest.is_relative_to(source):
        raise ValueError(f'invalid Web bundle or recursive snapshot: {source}')
    files = {'aleph-server.exe': server or root / 'target/debug/aleph-server.exe',
             'aleph-nsh-shell.exe': shell or root / 'target/debug/aleph-nsh-shell.exe'}
    files.update({f'nsh-web-panel/{path.relative_to(source).as_posix()}': path
                  for path in source.rglob('*') if path.is_file()})
    hashes = {}
    for name, path in files.items():
        target = dest / name
        target.parent.mkdir(parents=True, exist_ok=True)
        hashes[name] = sha256(path)
        shutil.copy2(path, target)
        if sha256(target) != hashes[name]:
            raise RuntimeError(f'changed during snapshot: {path}')
    return hashes


def write_json(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')


def web_replay(args, qa, out, env, port):
    fixture = out / 'fixture.json'
    root = out / 'profile'
    write_json(fixture, dict(origin=f'https://127.0.0.1:{port}', out=str(out), mode=args.mode,
                             samples=args.samples, warmups=WARMUPS,
                             certificate=(Path(env['ALEPH_HOME']) / 'data/tls/cert.pem').read_text(),
                             ticket=qa.s2.pairing_ticket(args.server, root, env)))
    # Playwright and its browser cache belong to the runner. Each browser uses a new context.
    try:
        with (out / 'playwright.log').open('w', encoding='utf-8') as log:
            subprocess.run(['node', HERE / 'web-prefs.cjs', fixture], stdout=log,
                           stderr=subprocess.STDOUT, check=True, timeout=180 + args.samples * 30)
    finally:
        fixture.unlink(missing_ok=True)
    return json.loads((out / 'web-report.json').read_text(encoding='utf-8'))


def replay(args, surface):
    import nsh_panel_gateway
    qa = load_script('windows-settings')
    out = args.out / surface
    root = out / 'profile'
    env = profile(root)
    aleph = Path(env['ALEPH_HOME'])
    web = surface == 'web'
    port = nsh_panel_gateway.free_port() if web else qa.s2.fixture_port()
    qa.s2.write_config(aleph, port, args.panel_web_dir if web else None, tls_enabled=web)
    with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
        config.write('\n[general]\nlanguage = "en"\n')
        for scope in ('auth', 'rpc_default', 'rpc_heavy', 'rpc_write'):
            config.write(f'\n[gateway.rate_limit.{scope}]\nmax_requests = 2000\n')
    argv = [args.server, '--bind', '127.0.0.1', '--port', str(port), '--bundled-content-only']
    with (out / 'gateway.log').open('w', encoding='utf-8') as log:
        core = subprocess.Popen([*argv, 'start'], env=env, cwd=root, stdout=log, stderr=subprocess.STDOUT)
        try:
            qa.until(lambda: core.poll() is not None or qa.port_is_open(port), 'Gateway startup', timeout=90)
            if core.poll() is not None:
                raise RuntimeError(f'Gateway exited with {core.returncode}, see {log.name}')
            if web:
                return web_replay(args, qa, out, env, port)
            env.update(ALEPH_SHELL_PANEL='tsx', ALEPH_SHELL_HOTKEY='disabled')
            return qa.appearance_replay(args, out, env, load_script('desktop-panel-benchmark'), port)
        finally:
            qa.stop(core)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--mode', required=True, choices=('baseline', 'bench', 'verify'))
    parser.add_argument('--revision', required=True)
    parser.add_argument('--samples', type=int, default=30)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--server', type=Path, default=ROOT / 'target/debug/aleph-server.exe')
    parser.add_argument('--shell', type=Path, default=ROOT / 'target/debug/aleph-nsh-shell.exe')
    parser.add_argument('--panel-web-dir', type=Path, default=ROOT / 'target/nsh-web-panel')
    parser.add_argument('--build-profile', default='debug')
    parser.add_argument('--host-outcomes', type=Path)
    parser.add_argument('--tui', type=Path, help='verify Windows Remote and TUI isolation in both directions')
    args = parser.parse_args(argv)
    if args.tui and args.mode != 'verify':
        parser.error('--tui requires verify mode')
    if args.samples < 1 or (args.host_outcomes and args.mode != 'verify'):
        parser.error('positive --samples required, --host-outcomes only applies to verify')
    if not __debug__:
        raise RuntimeError('run without -O to enable replay assertions')

    def git(*command):
        return subprocess.check_output(['git', *command], cwd=ROOT, text=True, encoding='utf-8').strip()

    revision = git('rev-parse', '--verify', '--end-of-options', args.revision + '^{commit}')
    versions = {'server': tomllib.loads(git('show', revision + ':Cargo.toml'))['workspace']['package']['version'],
                'shell': tomllib.loads(git('show', revision + ':desktop/nsh-shell/Cargo.toml'))['package']['version'],
                'python': platform.python_version(), 'node': subprocess.check_output(['node', '-v'], text=True).strip()}
    args.out = args.out.resolve()
    args.out.mkdir(parents=True)
    dest = args.out / 'snapshot'
    inputs = [path.resolve(strict=True) for path in (args.server, args.shell, args.panel_web_dir)]
    hashes = snapshot(ROOT, dest, *inputs)
    if args.tui:
        inputs.append(args.tui.resolve(strict=True))
        args.tui = dest / 'aleph-tui.exe'
        shutil.copyfile(inputs[-1], args.tui)
        hashes[args.tui.name] = sha256(args.tui)
    args.server, args.shell, args.panel_web_dir = (dest / name for name in (
        'aleph-server.exe', 'aleph-nsh-shell.exe', 'nsh-web-panel'))
    report = dict(mode=args.mode, revision=revision, build_profile=args.build_profile,
                  versions=versions, os=platform.platform(), inputs=list(map(str, inputs)), sha256=hashes,
                  samples=args.samples, warmups=WARMUPS, status='failed', host_outcomes='unverified')
    if args.mode == 'baseline':
        report['unsupported'] = ['local /config font', 'custom family and size', 'TUI host readback']
    receipt = args.out / 'report.json'
    write_json(receipt, report)
    sys.path.insert(0, str(HERE.parent))
    try:
        if args.mode == 'verify':
            with ThreadPoolExecutor(max_workers=2) as workers:
                jobs = {name: workers.submit(replay, args, name) for name in ('desktop', 'web')}
                for name, job in jobs.items():
                    report[name] = job.result()
                    data = report[name]
                    check_replay(data['saved'], data['restored'], data['chat_send_delta'])
            if args.tui:
                check_cross_surface(report['desktop']['cross_surface'])
            if args.host_outcomes:
                hosts = json.loads(args.host_outcomes.read_text(encoding='utf-8-sig'))
                check_replay(data['saved'], data['restored'], data['chat_send_delta'], hosts)
                report['host_outcomes'] = hosts
        else:
            for name in ('desktop', 'web'):
                report[name] = replay(args, name)
                report[name]['summary'] = summarize(report[name]['records'], args.samples)
                write_json(receipt, report)
        report['status'] = 'completed'
    finally:
        sys.path.pop(0)
        write_json(receipt, report)
    return report


if __name__ == '__main__':
    main()
