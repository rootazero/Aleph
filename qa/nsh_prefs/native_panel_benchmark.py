"""Measure native macOS tab switching and filtering with the Web benchmark fixture."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from settings_routes import labels, press, s2, wait_label


def verify(args, desktop, pid):
    s2.require(subprocess.run([str(args.ax), 'size', str(pid), '1100', '760'], timeout=5).returncode == 0,
               'Could not set benchmark viewport')

    def nav(name, translated):
        direct = f'Open {name}'
        if direct in labels(args.ax, pid):
            press(args.ax, pid, direct)
        else:
            press(args.ax, pid, 'Chat tools and pages', '聊天工具与页面')
            press(args.ax, pid, f'More: {name}', f'更多：{translated}')

    def visible_rows():
        return {label for label in labels(args.ax, pid) if label.startswith('Open chat ')}

    def wait_rows(matches, description):
        deadline = time.monotonic() + 12
        while time.monotonic() < deadline:
            rows = visible_rows()
            if matches(rows):
                return len(rows)
            time.sleep(.03)
        raise RuntimeError(f'No {description}; visible window controls: {sorted(labels(args.ax, pid))}')

    def clear_or_fill(value):
        subprocess.run([str(args.ax), 'replace-text', str(pid), 'Search conversations', value],
                       check=True, capture_output=True, text=True, timeout=8)

    def record(operation, sample, started, visible):
        print(json.dumps({'operation': operation, 'sample': sample, 'warmup': sample <= 5,
                          'milliseconds': (time.perf_counter() - started) * 1000, 'visible': visible}), flush=True)

    nav('Chat', '对话')
    wait_rows(lambda rows: len(rows) >= 3, 'baseline conversations')
    for sample in range(1, 6 + args.samples):
        nav('Overview', '概览')
        wait_label(args.ax, pid, 'Gateway: healthy')
        started = time.perf_counter()
        nav('Chat', '对话')
        wait_label(args.ax, pid, 'Search conversations')
        record('tab-to-chat', sample, started, wait_rows(lambda rows: len(rows) >= 3, 'conversation results'))
        started = time.perf_counter()
        clear_or_fill('校准')
        record('input-to-results', sample, started, wait_rows(lambda rows: rows == {'Open chat 校准中文'}, 'matching rows'))
        clear_or_fill('Panel')
        wait_rows(lambda rows: len(rows) >= 3, 'reset filter')
        time.sleep(0.5)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ('server', 'shell', 'web', 'winlist', 'ax', 'out'):
        parser.add_argument(f'--{key}', required=True, type=lambda p: Path(p).resolve())
    parser.add_argument("--session-count", required=True, type=int, choices=(100, 1000))
    parser.add_argument("--samples", type=int, default=30)
    parser.add_argument('--cold-only', action='store_true', help='Measure process launch through a visible session row')
    args = parser.parse_args()
    if args.samples < 1:
        parser.error('--samples must be positive')
    args.out.mkdir(parents=True)
    with tempfile.TemporaryDirectory(prefix='aleph-nsh-native-bench-', dir='/tmp') as directory:
        scratch = Path(directory)
        home, aleph = scratch / 'home', scratch / 'aleph'
        home.mkdir(mode=0o700)
        aleph.mkdir(mode=0o700)
        port = s2.fixture_port()
        s2.write_config(aleph, port, args.web)
        with (aleph / 'config.toml').open('a', encoding='utf-8') as config:
            config.write('\n[general]\nlanguage = "en"\n')
            for scope in ('auth', 'rpc_default', 'rpc_heavy', 'rpc_write'):
                config.write(f'\n[gateway.rate_limit.{scope}]\nmax_requests = 2000\n')
        env = {'PATH': os.environ['PATH'], 'HOME': str(home), 'ALEPH_HOME': str(aleph),
               'RUST_LOG': 'info', 'NO_PROXY': '127.0.0.1,localhost'}
        desktop = s2.Desktop(args.shell, args.winlist, scratch,
                             {**env, 'ALEPH_SHELL_PANEL': 'tsx', 'ALEPH_SHELL_HOTKEY': 'disabled'}, args.out)
        with (args.out / 'gateway.log').open('w') as log:
            gateway = s2.Gateway(args.server, scratch, env, port, log)
            try:
                digest = s2.seed_panel_filter_sessions(aleph, args.session_count)
                print(json.dumps({'host': 'macOS native', 'count': args.session_count, 'fixture': digest,
                                  'shell_sha256': s2.sha256(args.shell), 'core_sha256': s2.sha256(args.server)}), flush=True)
                gateway.start('benchmark.sock')
                shell_env = {'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint)}
                if args.cold_only:
                    for sample in range(1, args.samples + 1):
                        started = time.perf_counter()
                        elapsed = None

                        def measure(pid):
                            nonlocal elapsed
                            deadline = time.monotonic() + 15
                            while time.monotonic() < deadline:
                                if any(label.startswith('Open chat ') for label in labels(args.ax, pid)):
                                    elapsed = (time.perf_counter() - started) * 1000
                                    return
                                time.sleep(.03)
                            raise RuntimeError('No conversation row after native startup')

                        error = None

                        try:
                            desktop.run(f'startup-{sample}', shell_env, 0, measure, capture_screen=False)
                        except RuntimeError as failure:
                            error = str(failure)
                        print(json.dumps({'operation': 'process-to-chat', 'sample': sample, 'warmup': False,
                                          'milliseconds': elapsed, 'error': error}), flush=True)
                else:
                    desktop.run('native-benchmark', shell_env, 0, lambda pid: verify(args, desktop, pid))
            finally:
                gateway.stop()
    receipt = {'ok': True, 'host': 'macOS native', 'samples': args.samples, 'warmups': 0 if args.cold_only else 5,
               'count': args.session_count, 'fixture': digest, 'viewport': [1100, 760],
               'core_sha256': s2.sha256(args.server), 'shell_sha256': s2.sha256(args.shell)}
    (args.out / 'report.json').write_text(json.dumps(receipt, indent=2) + '\n')


if __name__ == '__main__':
    main()
