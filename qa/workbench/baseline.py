"""Archive, package and observe the macOS Panel without changing checkout."""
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
sys.path.insert(0, str(QA))
from nsh_s3_chat.run import native_control, native_press, native_text, s2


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


BASELINE = '13fe52357f17e7e4bd8ccf78ece04aaeb48c0e11'
LEGACY = ('files', 'canvas', 'research', 'browser', 'design', 'tray', 'activity', 'approvals')
TITLES = ('Conversation files|会话文件', 'Canvas library|画布库', 'Research|研究', 'Browser workspace|浏览器',
          'Prototype preview|原型预览', 'File tray|文件托盘', 'Conversation activity|会话活动', 'Execution approvals|执行审批')


def legacy_labels(source: Path) -> dict[str, tuple[str, str]]:
    directory = source / 'interfaces/panel/modules'
    path = directory / 'chat/Workbench.tsx'
    callbacks = []
    if path.exists():
        text = path.read_text(encoding='utf-8').partition('const labels = {')[2].partition('\n}')[0]
        callbacks = re.findall(r'^\s*(\w+):\s*\[\(t: Translator\) => t\("([^"]+)"\)', text, re.M)
        if callbacks:
            rows = [(key, title) for key, title in callbacks if key in LEGACY]
        else:
            rows = [(key, (zh, en)) for key, en, zh in re.findall(r'^  (\w+): \["([^"]+)", "([^"]+)"', text, re.M)
                    if key in LEGACY]
    else:
        text = (directory / 'Chat.tsx').read_text(encoding='utf-8').split('const workspaceTabs =', 1)[1].split('  ];', 1)[0]
        rows = [(key, (zh, en)) for key, zh, en in re.findall(
            r'key: "(\w+)" as const, label: chinese\(\) \? "([^"]+)" : "([^"]+)"', text) if key in LEGACY]
    if len(rows) != len(LEGACY) or {key for key, _ in rows} != set(LEGACY):
        raise ValueError('Expected eight legacy workspace declarations')
    if not callbacks:
        return dict(rows)

    translations = {}
    for locale in ('zh-Hans', 'en'):
        path = source / 'locales' / locale / 'workbench.json'
        translations[locale] = json.loads(path.read_text(encoding='utf-8')).get('panel', {})

    def translate(locale, title):
        prefix = 'workbench.panel.'
        value = translations[locale].get(title[len(prefix):]) if title.startswith(prefix) else None
        if not isinstance(value, str) or not value.strip():
            raise ValueError(f'Missing {locale} translation for {title}')
        return value

    return {key: (translate('zh-Hans', title), translate('en', title)) for key, title in rows}


def source_scope(source: Path) -> dict:
    path = Path('interfaces/panel/modules/chat/Workbench.tsx')
    if not (source / path).exists():
        path = Path('interfaces/panel/modules/Chat.tsx')
    tabs = [(key, zh, en) for key, (zh, en) in legacy_labels(source).items()]
    return dict(path=str(path), declarations=tabs)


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


def title_region(anchor, row):
    # The ready frame gives the pane title position for this window and scale.
    return abs(row['x'] - anchor['x']) < .08 and abs(row['y'] - anchor['y']) < .02


def sample(desktop, pid, name, receipt, index=0):
    key, zh, en = next(row for row in receipt['scope']['declarations'] if row[0] == LEGACY[index])
    before = tree(desktop, pid)
    if workspace_order(before, receipt['scope']['declarations']):
        raise AssertionError('Workspace already open')
    if index:
        native_press(desktop, pid, 'Open conversation files', '打开会话文件')
        anchor = native_text(desktop, pid, name + '-ready', re.compile(TITLES[0], re.I), chinese=True)
    shot = desktop.out / f'{name}.png'
    start = time.time_ns()
    if index:
        native_press(desktop, pid, en, zh)
    else:
        native_press(desktop, pid, 'Open conversation files', '打开会话文件')
    title = re.compile(f'^(?:{TITLES[index]})$', re.I)
    match = native_text(desktop, pid, name, title, chinese=True,
                        where=(lambda row: title_region(anchor, row)) if index else None)
    captured = shot.stat().st_mtime_ns
    if not start < captured <= time.time_ns():
        raise AssertionError('Stale capture or invalid timestamp')
    opened = tree(desktop, pid)
    (desktop.out / f'{name}-tree.json').write_text(json.dumps(opened, ensure_ascii=False, indent=2))
    if not any('panel-workspace-pane' in row['labels'] and any(title.fullmatch(text) for text in row['labels'])
               for row in opened):
        raise AssertionError(f'Unexpected workspace pane for {key}')
    order = workspace_order(opened, receipt['scope']['declarations'])
    if order != [tab[0] for tab in receipt['scope']['declarations']]:
        raise AssertionError(f'Missing workspace tabs: {order}')
    close = [('Close conversation files', '关闭会话文件'), ('Close Canvas library', '关闭画布库'),
             ('Close research', '关闭研究'), ('Back to Chat', '返回对话'), ('Close preview', '关闭预览')]
    native_press(desktop, pid, *(close[index] if index < len(close) else ('Close workspace', '关闭工作区')))
    time.sleep(.3)
    closed = tree(desktop, pid)
    (desktop.out / f'{name}-closed.json').write_text(json.dumps(closed, ensure_ascii=False, indent=2))
    focus = [node['labels'] for node in closed if node.get('focused')]
    if workspace_order(closed, receipt['scope']['declarations']):
        raise AssertionError('Workspace did not close')
    return dict(sample=name, view=key, order=order, focus_after_open=[node['labels'] for node in opened if node.get('focused')],
                focus_after_close=focus, screenshot=str(shot.relative_to(desktop.out.parent)),
                match=match, first_correct_capture_ms=round((captured - start) / 1e6, 3))


def wait_for_workspace(desktop, pid, *, design=False):
    deadline = time.monotonic() + 12
    while time.monotonic() < deadline:
        labels = {label for row in tree(desktop, pid) for label in row['labels']}
        if labels.intersection({'Open conversation files', '打开会话文件'}) and (
                not design or labels.intersection({'Mode · Design', '模式 · 设计'})):
            return
        time.sleep(.1)
    raise AssertionError(f'Workspace did not become ready (design={design}): {sorted(labels)}')


def measure(shell, server, out, receipt, index):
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

                def seed(pid):
                    native_control(desktop, pid, 'submit-text', 'Message', '消息', value='Workbench sample',
                                   roles={'AXTextField', 'AXTextArea'})
                    native_text(desktop, pid, 'known-message', re.compile('Workbench sample', re.I))

                # Restore committed history before changing mode, outside the timed path.
                desktop.run('seed', ipc, settle=4, action=seed)

                def prepare(pid):
                    native_press(desktop, pid, 'Open chat Workbench sample')
                    wait_for_workspace(desktop, pid)
                    native_control(desktop, pid, 'submit-text', 'Message', '消息', value='/mode design',
                                   roles={'AXTextField', 'AXTextArea'})
                    wait_for_workspace(desktop, pid, design=True)
                    receipt['calibration'] = sample(desktop, pid, 'calibration', receipt)

                desktop.run('calibration', ipc, settle=4, action=prepare)
                def replay(pid):
                    native_press(desktop, pid, 'Open chat Workbench sample')
                    native_text(desktop, pid, f'restored-{index}', re.compile('Workbench sample', re.I))
                    wait_for_workspace(desktop, pid, design=True)
                    for view, key in enumerate(LEGACY):
                        for state in ('cold', 'warm'):
                            name = f'{state}-{key}-{index}'
                            try:
                                row = sample(desktop, pid, name, receipt, view)
                                row['processes'] = subprocess.check_output(
                                    ['ps', '-p', f'{pid},{gateway.child.pid}', '-o', 'pid=,%cpu=,rss='], text=True)
                                receipt['samples'].append(row)
                            except Exception as error:
                                receipt['failures'].append(dict(sample=name, error=str(error)))
                                if workspace_order(tree(desktop, pid), receipt['scope']['declarations']):
                                    native_press(desktop, pid, 'Close workspace', '关闭工作区', 'Close conversation files',
                                                 '关闭会话文件', 'Close Canvas library', '关闭画布库', 'Close research', '关闭研究',
                                                 'Back to Chat', '返回对话', 'Close preview', '关闭预览')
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
    builds = [(out, revision)]
    if revision != BASELINE:
        builds.insert(0, (out.parent / 'before', BASELINE))
    runs = []
    for folder, commit in builds:
        folder.mkdir(parents=True, exist_ok=True)
        shell, server = release(folder, commit)
        receipt = dict(commit=commit, samples=[], failures=[], passed=False, scope=source_scope(folder / 'source'),
                       artifacts={str(path.relative_to(folder)): s2.sha256(path) for path in (shell, server)})
        runs.append((folder, shell, server, receipt))
    for index in range(5):
        for folder, shell, server, receipt in runs:
            dest = folder / f'round-{index}'
            dest.mkdir(exist_ok=True)
            try:
                measure(shell, server, dest, receipt, index)
            except Exception as error:
                receipt['failures'].append(dict(round=index, error=str(error)))
            summary = {}
            for key in LEGACY:
                for state in ('cold', 'warm'):
                    values = [row['first_correct_capture_ms'] for row in receipt['samples']
                              if row['sample'].startswith(f'{state}-{key}-')]
                    summary[f'{state}-{key}'] = summarize(values) if values else None
            receipt['summary_ms'] = summary
            receipt['passed'] = not receipt['failures'] and len(receipt['samples']) == 5 * 2 * len(LEGACY)
            (folder / 'result.json').write_text(json.dumps(receipt, ensure_ascii=False, indent=2) + '\n')
    if not all(row[-1]['passed'] for row in runs):
        raise SystemExit(1)


if __name__ == '__main__':
    main()
