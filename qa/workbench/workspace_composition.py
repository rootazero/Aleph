"""Exercise a packaged Panel in paired Chrome with CDP or macOS input method composition."""
import argparse
import re
import subprocess
import sys
import tempfile
import time
import uuid
from contextlib import contextmanager
from pathlib import Path

import adaptive

sys.path.insert(0, str(adaptive.HERE.parent))
from nsh_s2_shell import run as shell


@contextmanager
def launch_gateway(server, root, env, port, endpoint, log, identity, extra_features=()):
    mac = sys.platform == 'darwin'
    features = ['live_events', 'chat_transcript', 'workspace_v1', 'workspace_sheet_v1', *extra_features]
    gateway = subprocess.Popen([server, '--config', str(root / 'profile/config.toml'), '--bundled-content-only',
                                '--desktop-ipc', endpoint, '--bind', '127.0.0.1', '--port', str(port),
                                '--desktop-shutdown-stdin', 'start'], cwd=root, env=env, stdin=subprocess.PIPE,
                               stdout=log, stderr=subprocess.STDOUT, creationflags=0 if mac else subprocess.CREATE_NO_WINDOW)
    try:
        if mac:
            adaptive.mac.process(gateway.pid, server)
            deadline = time.monotonic() + 120
            while not Path(endpoint).is_socket() or not (root / 'profile/data/tls/cert.pem').is_file():
                if gateway.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError('隔离 Gateway 未就绪')
                time.sleep(.05)
        with shell.desktop_rpc(endpoint, child=gateway, expected=identity['server_sha256'],
                               features=features) as rpc:
            yield gateway, rpc
    finally:
        try:
            gateway.communicate(input=b'\n', timeout=60)
        finally:
            shell.stop(gateway)


@contextmanager
def panel_fixture(web, core, folder, *, run=None, args=None, sends=None):
    mac = sys.platform == 'darwin'
    if mac and (not web.is_relative_to(adaptive.ROOT / 'target/qa') or not (web / 'source').is_dir()
                or (web / 'source').is_symlink()):
        raise ValueError('请指定 target/qa 下已有的 macOS 生产归档')
    package = web / 'source' / adaptive.WEB_DIR
    revision = (web / 'archive.commit').read_text().strip()
    options = {}
    if mac:
        if adaptive.resolve(revision) != revision:
            raise ValueError('无效的归档提交')
        source = adaptive.archive(revision, web)
        identity = adaptive.mac_build(source, revision, package)
        server = source / 'target/release/aleph-server'
        run.update(revision=revision, build=identity)
        run['conditions'].update(adaptive.mac.probe()('preflight'))
        options.update(viewport={'width': args.width, 'height': 844}, locale=args.locale,
                       native_ime=args.native_ime, observe_sent=sends.sent)
    else:
        adaptive.web_manifest(package, web, revision)
        server, identity = adaptive.release_server(core, adaptive.resolve(adaptive.OLD))
        run = {'revision': revision, 'conditions': {'host': 'web'}, 'rows': []}
    with (adaptive.capture_paths(folder, 'composition') as (root, pipe),
          (folder / 'fixture.log').open('wb') as log):
        port = shell.fixture_port()
        env = adaptive.profile_for_capture(root, port, package)
        if mac:
            config = root / 'profile/config.toml'
            text = config.read_text()
            if text.count('[general]\nlanguage = "en"') != 1:
                raise ValueError('隔离语言配置不符')
            config.write_text(text.replace('[general]\nlanguage = "en"', f'[general]\nlanguage = "{args.locale}"'))

        def launch(endpoint=pipe):
            return launch_gateway(server, root, env, port, endpoint, log, identity)

        def browser(gateway, **extra):
            return adaptive.web_client(gateway, server, root, env, port, folder, run, 'composition', **options, **extra)

        yield launch, browser, lambda: shell.pairing_ticket(server, root, env), Path(pipe)


@contextmanager
def paired_panel(web, core, folder, *, run=None, args=None, sends=None):
    with panel_fixture(web, core, folder, run=run, args=args, sends=sends) as (launch, browser, _, _):
        with launch() as (gateway, _), browser(gateway) as panel:
            yield panel


def check(panel, width):
    page = panel.page
    panel.click(panel.locate('打开聊天 工作空间样本', 'Open chat 工作空间样本'))
    panel.locate('固定工作空间内容')
    page.set_viewport_size({'width': width, 'height': 844})
    page.set_default_timeout(5500)
    message = page.get_by_role('textbox', name='Message', exact=True)
    hint = page.get_by_text("Finish typing before opening the workspace.", exact=True)
    cdp = page.context.new_cdp_session(page)
    pane = page.get_by_test_id("panel-workspace-pane")
    close = page.get_by_role("button", name="Back to Chat" if width == 390 else "Close workspace", exact=True)
    search = page.get_by_role("textbox", name="Search workspace", exact=True)

    def closed():
        assert not pane.is_visible()
        assert not close.is_visible()
        assert not search.is_visible()

    try:
        for commit in (True, False):
            pane.wait_for(state="hidden")
            closed()
            field = message.element_handle()
            field.fill('草稿内容')
            field.press('Home')
            field.press('ArrowRight')
            field.press('Shift+ArrowRight')
            field.press('Shift+ArrowRight')
            assert field.evaluate('n=>[n.selectionStart,n.selectionEnd]') == [1, 3]
            field.evaluate('''n=>{ n.trace=[]; for (const k of ['compositionend','blur'])
                n.addEventListener(k, e=>n.trace.push([k,e.data]), {once:true}); }''')
            cdp.send('Input.imeSetComposition', {'text': 'zhong', 'selectionStart': 5, 'selectionEnd': 5})
            page.wait_for_timeout(150)
            panel.click(panel.locate('panel-workspace-toggle'))
            page.wait_for_timeout(450)
            state = field.evaluate('n=>[n.value,n===document.activeElement,n.selectionStart,n.selectionEnd,n.trace]')
            assert state == ['草zhong容', True, 6, 6, []], state
            closed()
            hint.wait_for(state="visible")
            if commit:
                cdp.send('Input.insertText', {'text': '中'})
            else:
                cdp.send('Input.imeSetComposition', {'text': '', 'selectionStart': 0, 'selectionEnd': 0})
            expected = '草中容' if commit else '草容'
            hint.wait_for(state="hidden")
            assert field.input_value() == expected
            panel.click(panel.locate('panel-workspace-toggle'))
            # The close button moves during the opening spring. Click only once stable.
            search.wait_for(state="visible")
            close.click()
            pane.wait_for(state="hidden")
            closed()
            panel.locate('固定工作空间内容')
            assert message.input_value() == expected
    finally:
        cdp.detach()


class Sends:
    def __init__(self):
        self.frames = self.count = 0
        self.invalid = False

    def sent(self, frame):
        try:
            request = adaptive.decode_frame(frame)
            # Web v1 accepts only requests here. Ping/Pong are transport controls.
            method, request_id = request.get('method'), request.get('id')
            self.count += method == 'chat.send'
            if (not isinstance(method, str) or not method.strip() or request.get('jsonrpc') != '2.0'
                    or not (isinstance(request_id, str) or type(request_id) is int and -(2**63) <= request_id < 2**64)):
                self.invalid = True
                return
            self.frames += 1
        except (ValueError, AttributeError, TypeError):
            self.invalid = True

    def verify(self):
        if not self.frames or self.invalid or self.count:
            raise RuntimeError(f'Web 帧缺失、无效或 chat.send 非零 ({self.count})')


def keys(source):
    if source == 'com.apple.inputmethod.SCIM.Shuangpin':
        return [45, 34, 4, 8]
    if source == 'com.apple.inputmethod.SCIM.ITABC':
        return [45, 34, 4, 0, 31]
    raise RuntimeError(f'当前输入源不是受支持的中文全拼或小鹤双拼 ({source})')


NATIVE_TRACE = """(n, codes) => {
    n.expectedCodes = codes;
    if (n.keys) { n.keys.length = 0; return; }
    n.keys = [];
    const observe = e => {
        const i = n.keys.length;
        if (i > n.expectedCodes.length * 2) return;
        const type = i % 2 ? 'keyup' : 'keydown';
        const matches = e.isTrusted && !e.repeat && e.type === type && e.code === n.expectedCodes[Math.floor(i/2)];
        n.keys.push(matches ? type : 'unexpected');
    };
    n.addEventListener('keydown', observe);
    n.addEventListener('keyup', observe);
}"""


def native_step(current, steps, code, prefix):
    index = len(steps) + 1
    pair = ['keydown', 'keyup']
    step = dict(code=code, key_events=len(current['keys']), focused=current['focused'],
                updates=current['events'].count('compositionupdate'))
    steps.append(step)
    if current['keys'] != pair * index:
        raise RuntimeError(f'第 {index} 步原生按键事件不符')
    if prefix is not None:
        preedit(current, True)
        last_updates = steps[-2]['updates'] if index > 1 else 0
        spaced = prefix.replace('nih', 'ni h')
        if step['updates'] <= last_updates or current['draft'] not in (f'草{prefix}容', f'草{spaced}容'):
            raise RuntimeError(f'第 {index} 步预编辑未推进或内容不符')


def native_key(panel, state, expected, helper, source, code):
    panel.check()
    # state() checks the foreground before taking the last DOM snapshot.
    current = state()
    if not current['focused'] or 'blur' in current['events']:
        raise RuntimeError('DOM 消息输入框失焦')
    if current != expected:
        raise RuntimeError(f'原生按键 {code} 前组合状态变化')
    result = subprocess.run([helper, str(panel.pid), source, str(code)], capture_output=True, text=True, timeout=5)
    panel.check()
    if result.returncode:
        raise RuntimeError(result.stdout.strip() or '原生输入失败')
    panel.page.wait_for_timeout(1250)
    panel.check()


def preedit(state, native):
    events, draft = state['events'], state['draft']
    if (not state['focused'] or events.count('compositionstart') != 1 or 'compositionupdate' not in events
            or 'compositionend' in events or 'blur' in events or not re.fullmatch('草.+容', draft)
            or (not native and draft != '草nihao容')):
        raise RuntimeError('未触发预编辑、组合中断、草稿变化或失焦')


def overlaps(lines, controls):
    return [name for name, (x, y, w, h) in controls.items()
            if any(x < a + c and a < x + w and y < b + d and b < y + h for a, b, c, d in lines)]


def validate_hint(lines, clip):
    left, top, right, bottom = clip
    if not lines or any(w <= 0 or h <= 0 or x < left or y < top or x+w > right or y+h > bottom
                        for x, y, w, h in lines):
        raise RuntimeError('提示不可读或被裁切')


HINT_GEOMETRY = '''node => {
    const range = document.createRange();
    const lines = [], walker = document.createTreeWalker(node, NodeFilter.SHOW_TEXT);
    while (walker.nextNode()) {
        range.selectNodeContents(walker.currentNode);
        for (const r of range.getClientRects()) lines.push([r.x,r.y,r.width,r.height]);
    }
    let l=0, t=0, r=innerWidth, b=innerHeight;
    for (let n=node; n; n=n.parentElement) {
        const s=getComputedStyle(n), box=n.getBoundingClientRect();
        if (s.visibility!=='visible' || +s.opacity===0) throw Error('hidden hint');
        const x=box.left+n.clientLeft, y=box.top+n.clientTop;
        if (s.overflowX!=='visible') { l=Math.max(l,x); r=Math.min(r,x+n.clientWidth); }
        if (s.overflowY!=='visible') { t=Math.max(t,y); b=Math.min(b,y+n.clientHeight); }
    }
    return {lines,clip:[l,t,r,b]};
}'''


def rect(locator):
    box = locator.bounding_box()
    if not box or box['width'] <= 0 or box['height'] <= 0:
        raise RuntimeError('缺少可见控件')
    return [box[k] for k in ('x', 'y', 'width', 'height')]


def blocked_click(panel, toggle):
    # Disabled during composition. The host intercepts pointerdown before the button.
    panel.check()
    box = rect(toggle)
    if not toggle.evaluate('''(n,[x,y,w,h]) => n.contains(document.elementFromPoint(x+w/2,y+h/2))''', box):
        raise RuntimeError('工作空间入口被遮挡')
    panel.click(box)
    panel.check()
def open_sample(panel, zh, *, expected='固定工作空间内容'):
    page = panel.page
    chat = page.get_by_role('button', name=('打开聊天 ' if zh else 'Open chat ') + '工作空间样本', exact=True)
    panel.open_sessions(sample=chat)
    panel.click_locator(chat)
    panel.locate(expected)
    panel.check()


def exercise(panel, args, branch, sends, record, helper):
    page, zh = panel.page, args.locale == 'zh-Hans'
    def button(en, cn):
        return page.get_by_role('button', name=cn if zh else en, exact=True)

    message = page.get_by_role('textbox', name='消息' if zh else 'Message', exact=True)
    toggle = page.get_by_test_id('panel-workspace-toggle')
    model = button('Choose chat model', '选择对话模型')
    hint = page.get_by_text('请先完成输入，再打开工作区。' if zh else
                            'Finish typing before opening the workspace.', exact=True)
    pane = page.get_by_test_id('panel-workspace-pane')
    close = button('Back to Chat', '返回对话') if args.width == 390 else button('Close workspace', '关闭工作区')
    search = page.get_by_role('textbox', name='搜索工作区' if zh else 'Search workspace', exact=True)

    def closed():
        panel.check()
        if any(n.is_visible() for n in (pane, close, search)):
            raise RuntimeError('工作区意外打开')
        sends.verify()

    def capture(name):
        panel.screen().save(panel.folder / f'{branch}-{name}.png')
        panel.check()

    closed()
    panel.click_locator(message)
    field = message.element_handle()
    panel.check()
    field.fill('草容' if helper else '草稿内容')
    panel.check()
    field.evaluate('''(n,end)=>{
        n.setSelectionRange(1,end);
        if (n.trace) { n.trace.length = 0; return; }
        n.trace = [];
        for (const k of ['compositionstart','compositionupdate','compositionend','blur'])
            n.addEventListener(k,()=>n.trace.push(k));
    }''', 1 if helper else 3)

    def state():
        panel.check()
        return field.evaluate('''n=>({draft:n.value,focused:n.isConnected && n===document.activeElement && document.hasFocus(),
                                      events:n.trace,...(n.keys ? {keys:n.keys} : {}),selection:[n.selectionStart,n.selectionEnd]})''')

    def cdp_input(method, params, *, finishing=False):
        current = state()
        if not current['focused'] or 'blur' in current['events']:
            raise RuntimeError('DOM 消息输入框失焦')
        if finishing:
            preedit(current, False)
        panel.capture_session.send(method, params)
        panel.check()

    commit = branch == 'commit'
    if helper:
        if not state()['focused']:
            raise RuntimeError('输入框未获得焦点')
        source = record['input_source'] = subprocess.check_output([helper], text=True, timeout=5).strip()
        codes = keys(source)
        letters = 'nihc' if source.endswith('Shuangpin') else 'nihao'
        steps = record['steps'] = []
        field.evaluate(NATIVE_TRACE, ['Key' + c.upper() for c in letters] + ['Space' if commit else 'Escape'])
        previous = state()
        if (not previous['focused'] or previous['events'] or previous['keys'] or previous['draft'] != '草容'
                or previous['selection'] != [1, 1]):
            raise RuntimeError('输入框失焦或初始草稿不符')
        for index, code in enumerate(codes, 1):
            native_key(panel, state, previous, helper, source, code)
            previous = state()
            native_step(previous, steps, code, letters[:index])
    else:
        cdp_input('Input.imeSetComposition', {'text': 'nihao', 'selectionStart': 5, 'selectionEnd': 5})
    page.wait_for_timeout(150)
    before = state()
    if helper and before != previous:
        raise RuntimeError('原生预编辑状态变化')
    record['before'] = before
    preedit(before, bool(helper))
    if not helper and before['selection'] != [6, 6]:
        raise RuntimeError('预编辑光标位置不符')
    record['hint_visible_before_click'] = hint.is_visible()
    if record['hint_visible_before_click']:
        raise RuntimeError('点击前提示已可见')
    blocked_click(panel, toggle)
    page.wait_for_timeout(450)
    closed()
    hint.wait_for(state='visible')
    after = state()
    preedit(after, bool(helper))
    if before != after:
        raise RuntimeError('点击改变了组合、光标或草稿')
    record['blocked'] = after
    capture('blocked')
    geometry = record['hint'] = hint.evaluate(HINT_GEOMETRY)
    controls = record['controls'] = {'model': rect(model), 'draft': rect(field), 'workspace': rect(toggle)}
    record['overlaps'] = overlaps(geometry['lines'], controls)
    if record['overlaps']:
        print('提示相交', record['overlaps'], flush=True)
    validate_hint(**geometry)
    panel.check()
    if helper:
        finish = 49 if commit else 53
        native_key(panel, state, after, helper, source, finish)
    elif commit:
        cdp_input('Input.insertText', {'text': '你好'}, finishing=True)
    else:
        cdp_input('Input.imeSetComposition', {'text': '', 'selectionStart': 0, 'selectionEnd': 0}, finishing=True)
    panel.check()
    page.wait_for_timeout(250)
    ended = state()
    if helper:
        native_step(ended, steps, finish, None)
    expected = '草你好容' if commit else '草容'
    if (not ended['focused'] or 'blur' in ended['events'] or ended['events'].count('compositionend') != 1
            or ended['draft'] != expected):
        raise RuntimeError('候选不是“你好”、取消未还原草稿、失焦或组合未结束')
    record['ended'] = ended
    hint.wait_for(state='hidden')
    closed()
    capture('ended')
    panel.click_locator(toggle)
    close.wait_for(state='visible')
    files = button('Files', '文件')
    title = button('Conversation files', '会话文件')
    search.or_(title).first.wait_for(state='visible')
    if search.is_visible():
        panel.click_locator(files)
    panel.locate(*adaptive.EMPTY_FILES)
    capture('files')
    panel.click_locator(close)
    pane.wait_for(state='hidden')
    close.wait_for(state='hidden')
    panel.locate('固定工作空间内容')
    closed()
    returned = message.input_value()
    if returned != expected or hint.is_visible():
        raise RuntimeError('返回后草稿或提示不符')
    record['returned'] = returned
    capture('returned')
    sends.verify()


def arguments(argv=None):
    parser = argparse.ArgumentParser(description='macOS stage 指 target/qa 下含 mac-release.json 的归档目录')
    parser.add_argument('stage')
    parser.add_argument('width', type=int, choices=[390, 1320])
    parser.add_argument('--locale', choices=['en', 'zh-Hans'], default='en')
    parser.add_argument('--branch', choices=['commit', 'cancel', 'both'], default='both')
    parser.add_argument('--native-ime', action='store_true')
    return parser.parse_args(argv)


def main():
    args = arguments()
    qa = adaptive.ROOT / 'target/qa'
    output = qa / 'workspace-composition' / uuid.uuid4().hex
    output.mkdir(parents=True)
    print(output, flush=True)
    if sys.platform != 'darwin':
        if args.native_ime or args.locale != 'en' or args.branch != 'both':
            raise ValueError('新增参数仅适用于 macOS')
        with paired_panel(qa / args.stage / 'web', qa / 'before/windows', output) as client:
            check(client, args.width)
        return
    run = {'conditions': {'host': 'web'}, 'options': vars(args), 'results': {}, 'passed': False}
    sends = Sends()
    try:
        with tempfile.TemporaryDirectory(dir=qa) as tmp:
            helper = None
            if args.native_ime:
                helper = Path(tmp) / 'ime'
                adaptive.mac.compile_helper(qa, [adaptive.HERE / 'macos.swift', adaptive.HERE / 'workspace_ime.swift'], helper)
            with paired_panel((qa / args.stage).resolve(), None, output, run=run, args=args, sends=sends) as panel:
                run['pid'] = panel.pid
                print('仅操作配对测试 Chrome PID', panel.pid, args.width, args.locale, flush=True)
                panel.page.set_default_timeout(10000)
                if panel.page.evaluate('[innerWidth,innerHeight]') != [args.width, 844]:
                    raise RuntimeError('初始视口不符')
                open_sample(panel, args.locale == 'zh-Hans')
                for branch in (['commit', 'cancel'] if args.branch == 'both' else [args.branch]):
                    record = run['results'][branch] = {}
                    exercise(panel, args, branch, sends, record, helper)
        sends.verify()
        if any(result['overlaps'] for result in run['results'].values()):
            raise RuntimeError('检测到提示相交，详见 composition.json')
        run['passed'] = True
    except Exception as exc:
        run['failure'] = str(exc).splitlines()[0] if isinstance(exc, (RuntimeError, ValueError)) and str(exc) else type(exc).__name__
        raise
    finally:
        if 'build' in run:
            run['build'].pop('web_package', None)  # The release receipt already pins every Web file.
        run.update(chat_send=sends.count, frames=sends.frames, invalid_frame=sends.invalid)
        adaptive.save(output / 'composition.json', run)


if __name__ == '__main__':
    main()
