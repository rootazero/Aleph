"""Archive, package and observe the pre-workbench macOS Panel without changing checkout."""
import argparse
import json
import math
import os
from pathlib import Path
import re
import statistics
import subprocess
import sys
import tempfile
import time

QA = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(QA / 'nsh_s3_chat'))
from run import native_control, native_press, native_text, s2


def release(out, revision):
    source = out / 'source'
    marker = out / 'archive.commit'
    if not source.exists():
        source.mkdir()
        with subprocess.Popen(['git', 'archive', revision], stdout=subprocess.PIPE) as archive:
            subprocess.run(['tar', '-xf', '-', '-C', source], stdin=archive.stdout, check=True)
            if archive.wait():
                raise RuntimeError('git archive failed')
        marker.write_text(revision + '\n')
    if marker.read_text().strip() != revision:
        raise ValueError('Use a separate output directory per revision')
    binaries = source / 'target/release'
    server = binaries / 'aleph-server'
    shell = binaries / 'aleph-nsh-shell'
    if not server.is_file():
        # NSH 0.10 check alone generates rust-describe, but web staging needs rust.
        if not (source / 'interfaces/panel/.nsh/rust/Cargo.toml').exists():
            with (out / 'archive-test.log').open('w') as log:
                subprocess.run(['nsh', 'test', 'interfaces/panel/App.test.tsx', '--filter', 'Nebula keeps its graph'],
                               cwd=source, stdout=log, stderr=subprocess.STDOUT)
        with (out / 'release.log').open('w') as log:
            subprocess.run(['bash', 'scripts/nsh_web_package.sh', '--stage-core'], cwd=source,
                           stdout=log, stderr=subprocess.STDOUT, check=True)
            version = (source / 'VERSION').read_text().strip()
            subprocess.run(['bash', '-ec', 'source scripts/build_release_binaries.sh; '
                            'build_release_binaries macos --features alephcore/bundled-web-panel'], cwd=source,
                           env=dict(os.environ, ALEPH_TERMINAL_PROVIDER_REVISION=version,
                                    ALEPH_BROWSER_PROVIDER_REVISION=version),
                           stdout=log, stderr=subprocess.STDOUT, check=True)
    if not shell.is_file():
        with (out / 'shell.log').open('w') as log:
            subprocess.run(['just', 'panel-tsx-bundle'], cwd=source, stdout=log, stderr=subprocess.STDOUT, check=True)
            subprocess.run(['cargo', 'build', '--locked', '--release', '-p', 'aleph-nsh-shell',
                            '--features', 'packaged-tsx-panel'], cwd=source, stdout=log, stderr=subprocess.STDOUT,
                           check=True)
    return shell, server


def source_scope(source):
    path = 'interfaces/panel/modules/Chat.tsx'
    lines = (source / path).read_text().splitlines()
    start = next(i for i, line in enumerate(lines) if 'const workspaceTabs =' in line)
    end = lines.index('  ];', start)
    tabs = re.findall(r'key: "(\w+)" as const, label: chinese\(\) \? "([^"]+)" : "([^"]+)"',
                      '\n'.join(lines[start:end]))
    if len(tabs) != 8:
        raise ValueError('Expected eight legacy workspace declarations')
    return dict(path=path, total_lines=len(lines), tabs_lines=[start + 1, end + 1], declarations=tabs)


def tree(desktop, pid):
    return json.loads(subprocess.check_output([desktop.session_ax, 'list', str(pid)], timeout=10))


def workspace_order(nodes, declarations):
    by_label = {label: key for key, zh, en in declarations for label in (zh, en)}
    order = []
    level = None
    for node in nodes:
        if level is None:
            if {'Workspace views', '工作区视图'}.intersection(node['labels']):
                level = node['level']
        elif node['level'] <= level:
            break
        else:
            for label in node['labels']:
                if label in by_label and by_label[label] not in order:
                    order.append(by_label[label])
    return order


def sample(desktop, pid, name, receipt):
    before = tree(desktop, pid)
    if workspace_order(before, receipt['scope']['declarations']):
        raise AssertionError('Workspace already open')
    shot = desktop.out / f'{name}.png'
    start = time.time_ns()
    native_press(desktop, pid, 'Open conversation files', '打开会话文件')
    match = native_text(desktop, pid, name, re.compile(r'Conversation files|会话文件', re.I), chinese=True)
    captured = shot.stat().st_mtime_ns
    if not start < captured <= time.time_ns():
        raise AssertionError('Stale capture or invalid timestamp')
    opened = tree(desktop, pid)
    (desktop.out / f'{name}-tree.json').write_text(json.dumps(opened, ensure_ascii=False, indent=2))
    order = workspace_order(opened, receipt['scope']['declarations'])
    if order != [tab[0] for tab in receipt['scope']['declarations']]:
        raise AssertionError(f'Missing workspace tabs: {order}')
    native_press(desktop, pid, 'Close conversation files', '关闭会话文件')
    time.sleep(.3)
    closed = tree(desktop, pid)
    (desktop.out / f'{name}-closed.json').write_text(json.dumps(closed, ensure_ascii=False, indent=2))
    focus = [node['labels'] for node in closed if node.get('focused')]
    if workspace_order(closed, receipt['scope']['declarations']):
        raise AssertionError('Workspace did not close')
    return dict(sample=name, order=order, focus_after_open=[node['labels'] for node in opened if node.get('focused')],
                focus_after_close=focus, screenshot=shot.name,
                match=match, first_correct_capture_ms=round((captured - start) / 1e6, 3))


def measure(shell, server, out, receipt):
    with tempfile.TemporaryDirectory(dir=Path('target').resolve(), prefix='wb') as folder:
        root = Path(folder)
        home = root / 'home'
        aleph = home / '.aleph'
        aleph.mkdir(parents=True, mode=0o700)
        port = s2.fixture_port()
        s2.write_config(aleph, port, None)
        # Match the S3 restoration fixture for repeated startup RPCs.
        with (aleph / 'config.toml').open('a') as config:
            config.write('\n[gateway.rate_limit.rpc_default]\nmax_requests = 1000\n')
        env = dict(PATH=os.environ['PATH'], HOME=str(home), ALEPH_HOME=str(aleph), TMPDIR=str(root),
                   NO_PROXY='localhost,127.0.0.1', ALEPH_SHELL_PANEL='tsx', ALEPH_SHELL_HOTKEY='disabled')
        desktop = s2.Desktop(shell, out / 'winlist', root, env, out)
        desktop.session_ax = out / 'session-ax'
        desktop.native_view = out / 'native-view'
        for src, dest in [('nsh_s2_shell/winlist.swift', desktop.winlist),
                          ('nsh_s2_shell/session_restart_ax.swift', desktop.session_ax),
                          ('nsh_s3_chat/native-view.swift', desktop.native_view)]:
            subprocess.run(['swiftc', '-module-cache-path', out / 'swift-cache', QA / src, '-o', dest], check=True)
        # The checkout may have group-writable ancestors, forbidden for IPC.
        with (tempfile.TemporaryDirectory(dir='/tmp', prefix='wb') as runtime,
              (out / 'gateway.log').open('w') as log):
            gateway = s2.Gateway(server, root, env, port, log)
            try:
                gateway.start(Path(runtime) / 'g.sock')
                ipc = {'ALEPH_SHELL_PANEL_IPC': str(gateway.endpoint)}
                desktop.run('connected', ipc, settle=5)
                key, layout = desktop.layout()
                desktop.write_layout(key, {**layout, 'active': s2.tabs('chat')[0]})

                def prepare(pid):
                    native_control(desktop, pid, 'submit-text', 'Message', '消息', value='Workbench sample',
                                   roles={'AXTextField', 'AXTextArea'})
                    native_text(desktop, pid, 'known-message', re.compile('Workbench sample', re.I))
                    native_control(desktop, pid, 'submit-text', 'Message', '消息', value='/mode design',
                                   roles={'AXTextField', 'AXTextArea'})
                    receipt['calibration'] = sample(desktop, pid, 'calibration', receipt)

                desktop.run('calibration', ipc, settle=4, action=prepare)
                for index in range(5):
                    def replay(pid):
                        native_press(desktop, pid, 'Open chat Workbench sample')
                        native_text(desktop, pid, f'restored-{index}', re.compile('Workbench sample', re.I))
                        for state in ('cold', 'warm'):
                            receipt['samples'].append(sample(desktop, pid, f'{state}-{index}', receipt))
                    desktop.run(f'round-{index}', ipc, settle=4, action=replay)
            finally:
                gateway.stop()


def summarize(samples):
    values = sorted(samples)
    n = len(values)
    return dict(n=n, median=statistics.median(values), minimum=values[0], maximum=values[-1],
                p50=values[math.ceil(n * .5) - 1], p95=values[math.ceil(n * .95) - 1])


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--commit', required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    out = args.out.resolve()
    out.relative_to(Path('target/workbench').resolve())
    out.mkdir(parents=True, exist_ok=True)
    revision = subprocess.check_output(['git', 'rev-parse', '--verify', f'{args.commit}^{{commit}}'], text=True).strip()
    receipt = dict(commit=revision, samples=[], passed=False)
    try:
        shell, server = release(out, revision)
        receipt['scope'] = source_scope(out / 'source')
        receipt['artifacts'] = {str(path.relative_to(out)): s2.sha256(path)
                                for path in [shell, server]}
        measure(shell, server, out, receipt)
        receipt['summary_ms'] = {state: summarize(row['first_correct_capture_ms'] for row in receipt['samples']
                                                  if row['sample'].startswith(state)) for state in ('cold', 'warm')}
        receipt['passed'] = True
    except Exception as error:
        receipt['error'] = type(error).__name__
        raise
    finally:
        (out / 'result.json').write_text(json.dumps(receipt, ensure_ascii=False, indent=2) + '\n')


if __name__ == '__main__':
    main()
