"""Run one isolated structured answer against a packaged macOS or paired Web release."""
import argparse
import re
import subprocess
import sys
import tempfile
import time
from contextlib import ExitStack
from pathlib import Path
from threading import Event, Lock
from uuid import uuid4

import adaptive as a
from workspace_composition import Sends, open_sample, shell
from nsh_s3_chat.fixture_provider import install

QA = a.ROOT / 'target/qa'
SESSION = 'agent:main:main:s120'
SAMPLE = '固定工作空间内容'
FAKE = '{"type":"input","id":"fake","label":"FakePrice"}'
MARKDOWN = f'Plain Markdown **fixture** `{FAKE}`'


def require(condition, message):
    if not condition:
        raise ValueError(message)


def release(folder, web):
    folder = folder.absolute()
    source = folder / 'source'
    marker = folder / 'archive.commit'
    require(folder.is_relative_to(QA) and source.resolve() == source and source.is_dir()
            and marker.is_file() and not marker.is_symlink(), '需要 target/qa 内的独立生产归档')
    revision = marker.read_text().strip()
    require(re.fullmatch('[0-9a-f]{40}', revision) and a.resolve(revision) == revision
            and a.archive(revision, folder) == source, '归档不符')
    package = source / a.WEB_DIR if web else None
    build = a.mac_build(source, revision, package)
    return source / 'target/release', package, build


def block(complete):
    components = [dict(type='input', id='count', label='Quantity')]
    series = []
    if complete:
        components.extend(dict(type=kind, id=kind, reference='prices') for kind in ('table', 'chart'))
        series.append(dict(id='prices', multiplier='count', rows=[
            dict(label='A', value=20), dict(label='B', value=40), dict(label='C', value=30)]))
    return dict(catalog_version=2, id='estimate', fallback='QA price', complete=complete,
                layout=[dict(id=c['id']) for c in components], components=components,
                inputs=dict(count='2'), series=series)


class Turn:
    def __init__(self):
        self.marker = 'qa' + uuid4().hex[:10]
        self.first, self.release = Event(), Event()
        self.ids, self.receipts = [], []
        self.lock = Lock()
        self.active = self.failed = False

    def reply(self, body):
        if not body.get('tools'):
            return 'Chat'
        return MARKDOWN if len(self.ids) == 3 and self.ids[-1] in str(body['messages']) else ''

    def __call__(self, messages, tools):
        if self.marker not in str(messages) or 'workspace_document' not in tools:
            return
        # Keep failures visible even when the HTTP handler runs in another thread.
        with self.lock:
            if self.active or self.failed:
                self.failed = True
                raise ValueError('上一请求失败或重入')
            self.active = True
        try:
            result = self.advance(messages)
        except BaseException:
            with self.lock:
                self.failed = True
                self.active = False
            raise
        with self.lock:
            self.active = False
        return result

    def advance(self, messages):
        if self.ids:
            results = [p for m in messages for p in m.get('content', []) if isinstance(p, dict)
                       and p.get('type') == 'tool_result' and p.get('tool_use_id') == self.ids[-1]]
            require(len(results) == 1 and len(self.receipts) + 1 == len(self.ids), '工具回执重复或缺失')
            self.receipts.append(results[0])
            if len(self.ids) == 1:
                self.first.set()
                require(self.release.wait(60), '等待用户修改超时')
        if len(self.ids) < 3:
            self.ids.append('answer_' + uuid4().hex)
            return self.ids[-1], 'workspace_document', dict(action='present_answer', block=block(len(self.ids) == 3))

    def verify(self, version):
        with self.lock:
            require(not self.failed and not self.active, '存在失败或未完成的请求')
            self.verify_receipts(version)

    def verify_receipts(self, version):
        require(len(self.ids) == 3 and self.ids == [r['tool_use_id'] for r in self.receipts]
                and all(r.get('is_error', False) is (version == 1) and r.get('content') for r in self.receipts),
                '工具调用顺序、结果或错误状态不符')
        for receipt, revision in zip(self.receipts, ('1', '1', '2'), strict=True):
            content = receipt['content']
            if version == 1:
                require('present_answer' in content and 'unknown variant' in content, '未收到旧版未知动作错误')
            else:
                require(re.findall(r'"revision"\s*:\s*"(\d+)"', content) == [revision], '工具回执版本不符')


def verify_history(rows, marker, version, run_id, instance):
    require(isinstance(run_id, str) and run_id.strip() and isinstance(instance, str) and instance.strip()
            and [m['content'] for m in rows if m['role'] == 'user'] == [SAMPLE, marker]
            and rows[0]['role'] == rows[1]['role'] == 'user' and rows[-1]['role'] == 'assistant'
            and rows[-1]['content'] == MARKDOWN and not any('answer' in m or MARKDOWN in str(m['content'])
                                                           for m in rows[:-1]), '消息重复、跨轮或缺少最终正文')
    if version == 1:
        require('answer' not in rows[-1], '旧版不应持久化结构化回答')
    else:
        require(rows[-1].get('answer') == dict(run_id=run_id, session_instance=instance, revision='2', block=block(True)),
                '最终回答与当前轮次或完整快照不符')


def verify_frames(frames, marker):
    require(len(frames) == 1 and frames[0]['method'] == 'chat.send'
            and frames[0]['params'].get('message') == marker and frames[0]['params'].get('session_key') == SESSION,
            'Web 发送次数、目标或内容不符，或有额外写入')


def web_edit(panel, field, before, text):
    panel.click_locator(field)
    panel.check_input()
    require(field.evaluate('''(el, before) => {
        if (document.activeElement !== el || el.value !== before) return false;
        window.qaFocus = el; el.select(); return true;
    }''', before), '输入前目标已改变')
    web_focus(panel, field, before)
    panel.page.keyboard.insert_text(text)
    web_focus(panel, field, text)


def web_focus(panel, field, value):
    panel.check()
    require(field.is_visible() and field.evaluate('''(el, value) => el === window.qaFocus &&
            el === document.activeElement && el.value === value''', value), 'Web 焦点或可见值不符')
    panel.check()


def native_edit(panel, helper, host, label, before, text):
    if text:
        field, = [r for r in panel.tree() if r['role'] == 'Edit' and r['name'] == label]
        x, y, width, height = field['bounds']
        require(0 <= x < x + width <= panel.size[0] and 0 <= y < y + height <= panel.size[1], '原生输入框不可见')
        panel.click(field['bounds'])
        time.sleep(.45)
    panel.check()
    subprocess.run([helper, str(panel.pid), host, label, before, text], cwd=a.ROOT, check=True, timeout=8)
    panel.check()


def loaded_bundle(page, package):
    app, = package.glob('app.*.js')
    actual = page.evaluate('''async name => {
        const entry = performance.getEntriesByType('resource').find(e => e.name.endsWith('/' + name));
        if (!entry || new URL(entry.name).origin !== location.origin) return null;
        const response = await fetch(entry.name);
        const hash = await crypto.subtle.digest('SHA-256', await response.arrayBuffer());
        return Array.from(new Uint8Array(hash), x => x.toString(16).padStart(2, '0')).join('');
    }''', app.name)
    require(actual == a.digest(app), 'Web 运行包与归档不符')
    return actual


def verify_stream(events, version, run_id, instance):
    expected = [dict(type='chat_answer', session_key=SESSION, session_instance=instance, run_id=run_id,
                     revision=str(i + 1), block=block(bool(i))) for i in range(2)] if version == 2 else []
    require(events == expected, '回答流缺帧、重复、乱序或跨轮')


CHART_NAMES = ('数值图', 'Value chart')
TABLE = ('A', '60', 'B', '120', 'C', '90')


def answer_chart(rows, web):
    text_role, chart_role = ('Group', 'Group') if web else ('AXStaticText', 'AXGroup')
    fields = [i for i, r in enumerate(rows) if r['role'] == 'Edit' and r['name'] == 'Quantity']
    charts = [i for i, r in enumerate(rows) if r['role'] == chart_role and r['name'] in CHART_NAMES]
    require(len(fields) == len(charts) == 1, '缺少唯一的倍率控件或图表')
    table = rows[fields[0] + 1:charts[0]]
    require([(r['role'], r['name']) for r in table] == [(text_role, name) for name in TABLE],
            '回答表格数值或图表位置不符')
    return rows[charts[0]]


def verify_chart_pixels(frame, bounds):
    # drawSeries pads the range by 1/8 on both sides and centers each point in its bin.
    x, y, w, h = bounds
    require(0 <= x < x + w <= frame.width and 0 <= y < y + h <= frame.height and w >= 60 and h == 144,
            '图表未完整显示')
    chart = frame.crop((x, y, x + w, y + h)).convert('L')
    background = chart.getpixel((5, 5))
    for segment, (start, end) in enumerate(((.9, .1), (.1, .5))):
        for step in range(11):
            t = step / 10
            px = round(w * (segment + .5 + t) / 3)
            py = round(h * (start + (end - start) * t))
            low, high = chart.crop((px - 2, py - 2, px + 3, py + 3)).getextrema()
            require(max(background - low, high - background) > 45, '图表空白或折线形状不符')
            require(abs(chart.getpixel((px, 5)) - background) < 30, '图表背景异常')


def verify_native(rows, version):
    names = [r['name'] for r in rows]
    fields = [r['name'] for r in rows if r['role'] == 'Edit']
    require(sum('Plain Markdown' in name for name in names) == 1 and any(FAKE in name for name in names)
            and 'FakePrice' not in fields and fields.count('Quantity') == int(version == 2)
            and names.count('60') == int(version == 2), 'AX 正文、倍率控件或表格结果不符')
    if version == 2:
        return answer_chart(rows, False)['bounds']
    require(not any(name in CHART_NAMES for name in names), '旧版意外显示图表')


def web_chart_bounds(page, rows):
    label = answer_chart(rows, True)['name']
    for value in TABLE[1::2]:
        text = page.locator('span.nsh-run').and_(page.get_by_text(value, exact=True))
        require(text.count() == 1 and text.is_visible(), 'Web 表格数值不可见或重复')
    chart = page.locator(f'[aria-label="{label}"]:visible')
    require(chart.count() == 1, 'Web 缺少唯一可见的回答图表')
    box = chart.bounding_box()
    canvas = chart.locator('canvas:visible')
    require(box is not None and canvas.count() == 1 and canvas.bounding_box() == box, 'Web 回答图表画布缺失或位置不符')
    return [round(box[k]) for k in ('x', 'y', 'width', 'height')]


def scenario(panel, rpc, turn, args, folder, run, host, package):
    web = package is not None
    helper = folder / 'answer-input'
    page = panel.page if web else None
    version = args.version

    def capture(stage):
        panel.check()
        rows = panel.tree()
        a.save(folder / f'{stage}.json', rows)
        frame = panel.screen()
        frame.save(folder / f'{stage}.png')
        panel.check()
        return rows, frame

    def history():
        return rpc('chat.history', dict(session_key=SESSION))

    def wait_for(predicate, label):
        deadline = time.monotonic() + 65
        while not predicate():
            require(time.monotonic() < deadline, label)
            panel.check()
            if web:
                page.wait_for_timeout(175)
            else:
                time.sleep(.2)

    if web:
        page.set_default_timeout(16000)
        open_sample(panel, False)
        run['app'] = loaded_bundle(page, package)
        run['width'] = args.width
        field = page.get_by_role('textbox', name='Quantity', exact=True)
    else:
        names = ('打开聊天 工作空间样本', 'Open chat 工作空间样本')
        panel.activate(panel.locate(*names), names)
        panel.locate(SAMPLE)
    capture('before')
    view = history()
    require(not view['active_run'] and not view['pending'] and len(view['messages']) == 1
            and view['messages'][0]['role'] == 'user' and view['messages'][0]['content'] == SAMPLE, '初始会话不符')
    instance = rpc('workbench.list', dict(session=SESSION, presentation='editor'))['session_instance']
    require(rpc('workbench.list', dict(session=SESSION)) == [], '初始工作空间非空')
    if web:
        web_edit(panel, page.get_by_role('textbox', name='Message', exact=True), '', turn.marker)
        panel.click_locator(page.get_by_role('button', name='Send', exact=True))
    else:
        message, = [r['name'] for r in panel.tree() if r['role'] == 'Edit' and r['name'] in ('消息', 'Message')]
        native_edit(panel, helper, host, message, '', turn.marker)
        button, = [r for r in panel.tree() if r['role'] == 'Button' and r['name'] in ('发送', '发送消息', 'Send')]
        panel.activate(button['bounds'], (button['name'],))
    panel.check()
    wait_for(turn.first.is_set, '没有收到首个工具回执')
    view = history()
    run_id = run['run_id'] = view['active_run']
    require(run_id and not view['pending'], '未观察到唯一活动轮次')
    require(len(run['events']) == int(version == 2), '调整前未观察到预期首帧')
    if version == 2:
        if web:
            field.wait_for()
        else:
            panel.locate('Quantity')
    rows, _ = capture('first')
    if version == 2:
        if web:
            web_edit(panel, field, '2', '3')
        else:
            native_edit(panel, helper, host, 'Quantity', '2', '3')
        capture('focused')
    else:
        require(not any(r['name'] == 'Quantity' for r in rows), '旧版显示了倍率控件')
    turn.release.set()
    wait_for(lambda: not history()['active_run'], '回答未完成')
    if web:
        page.get_by_text('Plain Markdown', exact=False).first.wait_for()
        page.wait_for_timeout(1300)
    else:
        time.sleep(2)
    rows, frame = capture('final')
    if web:
        text = page.locator('body').inner_text()
        require(text.count('Plain Markdown') == 1 and FAKE in text and 'Some turns are not yet confirmed' not in text
                and not page.get_by_role('textbox', name='FakePrice').count() and field.count() == int(version == 2),
                'Web 正文或控件不符')
        if version == 2:
            web_focus(panel, field, '3')
            bounds = web_chart_bounds(page, rows)
            frame = panel.analysis_frame(frame)
            web_focus(panel, field, '3')
        else:
            require(not any(r['name'] in CHART_NAMES for r in rows), '旧版意外显示图表')
    else:
        bounds = verify_native(rows, version)
        if version == 2:
            native_edit(panel, helper, host, 'Quantity', '3', '')
    if version == 2:
        verify_chart_pixels(frame, bounds)
        run['chart'] = dict(bounds=bounds, shape_verified=True, table_values=TABLE[1::2],
                            absolute_scale='pending', reason='图表按自身数据范围缩放，等比例旧值与新值像素相同')
    turn.verify(version)
    for index in range(2):
        view = history()
        a.save(folder / f'history-{index}.json', view)
        require(not view['active_run'] and not view['pending'], '存在额外轮次')
        verify_history(view['messages'], turn.marker, version, run_id, instance)
        require(rpc('workbench.list', dict(session=SESSION)) == [], '意外写入工作空间')
    verify_stream(run['events'], version, run_id, instance)
    panel.check()


def exercise(args, folder, run):
    web = args.host == 'web'
    binaries, package, build = release(args.archive, web)
    run['build'] = build
    server, host = binaries / 'aleph-server', binaries / 'aleph-nsh-shell'
    if not web:
        run['conditions'].update(a.mac.probe()('preflight'))
        a.mac.compile_helper(folder, [a.HERE / 'macos.swift', a.HERE / 'chat_answer.swift'], folder / 'answer-input')
    turn = Turn()
    frames, sends = [], Sends()
    run.update(receipts=turn.receipts, tool_ids=turn.ids, events=[], send_attempts=None, methods=[])

    def sent(frame):
        sends.sent(frame)
        if sends.invalid:
            return
        request = a.decode_frame(frame)
        method = request['method']
        run['methods'].append(method)
        if method == 'chat.send' or method.startswith('workbench.') and method != 'workbench.list':
            frames.append(request)

    def observe(event):
        if event['method'] == 'stream.chat_answer':
            run['events'].append(event['params'])
        elif event['method'] == 'workbench.changed' or event.get('params', {}).get('topic') == 'workbench.changed':
            raise ValueError('意外工作空间变更')

    with a.capture_paths(folder, 'answer') as (root, pipe), (folder / 'server.log').open('wb') as log, ExitStack() as stack:
        port = shell.fixture_port()
        env = a.profile_for_capture(root, port, package)
        config = root / 'profile/config.toml'
        config.write_text(config.read_text() + '\n[tools]\ncore = ["workspace_document"]\n')
        ready = root / 'release'
        ready.touch()
        provider = install(root / 'profile', root / 'ready', ready, ready, folder / 'provider.log',
                           reply_for=turn.reply, tool_turn=turn)
        stack.callback(provider.server_close)
        stack.callback(provider.shutdown)
        command = [server, '--config', config, '--bundled-content-only', '--desktop-ipc', pipe,
                   *(['--bind', '127.0.0.1', '--port', str(port)] if web else ['--desktop-ipc-only']),
                   '--desktop-shutdown-stdin', 'start']
        gateway = subprocess.Popen(command, cwd=root, env=env, stdin=subprocess.PIPE, stdout=log, stderr=subprocess.STDOUT)
        stack.callback(shell.stop, gateway)
        stack.callback(gateway.communicate, input=b'\n', timeout=90)
        a.mac.process(gateway.pid, server)
        deadline = time.monotonic() + 120
        while not Path(pipe).is_socket() or (web and not (root / 'profile/data/tls/cert.pem').is_file()):
            require(gateway.poll() is None and time.monotonic() < deadline, '隔离服务未就绪')
            time.sleep(.1)
        features = ['live_events', 'chat_transcript', 'workspace_v1', 'workspace_sheet_v1', 'workspace_catalog_v1']
        if args.version == 2:
            features.append('workspace_catalog_v2')
        rpc = stack.enter_context(shell.desktop_rpc(pipe, child=gateway, observe_event=observe,
                                                    expected=build['server_sha256'], features=features))
        require(set(features) <= set(rpc.hello['features']), '缺少所需协议')
        client = (a.web_client(gateway, server, root, env, port, folder, run, 'composition',
                               viewport=dict(width=args.width, height=844), observe_sent=sent) if web else
                  a.mac_client(gateway, host, build, root, env, pipe, log, folder, run))
        with client as panel:
            try:
                scenario(panel, rpc, turn, args, folder, run, host, package)
            finally:
                turn.release.set()
                if web:
                    run['send_attempts'] = sends.count
        if web:
            require(not sends.invalid and sends.count == 1, 'Web 帧无效或发送次数不符')
            verify_frames(frames, turn.marker)
    turn.verify(args.version)
    require(gateway.returncode == 0, '隔离服务异常退出')


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument('--archive', type=Path, required=True)
    parser.add_argument('--version', type=int, choices=(1, 2), required=True)
    parser.add_argument('--host', choices=('macos', 'web'), required=True)
    parser.add_argument('--width', type=int, choices=(390, 1320))
    args = parser.parse_args()
    require(sys.platform == 'darwin' and (args.width is None or args.host == 'web'), '仅 macOS，宽度仅限 Web')
    args.width = args.width or 1320
    root = QA / 'm1'
    require(root.resolve() == root, '输出目录不得重定向')
    root.mkdir(parents=True, exist_ok=True)
    folder = Path(tempfile.mkdtemp(prefix='answer-', dir=root))
    print(folder, flush=True)
    run = dict(version=args.version, conditions=dict(host=args.host), diagnostic=True, passed=False, errors=[])
    try:
        exercise(args, folder, run)
        run['automated_checks_passed'] = True
        run['passed'] = args.version == 1
    except Exception as error:
        run['errors'].append(str(error))
        raise
    finally:
        a.save(folder / 'report.json', run)


if __name__ == '__main__':
    main()
