"""Run an isolated structured answer and optional Web sheet round trip against a packaged macOS or paired Web release."""
import argparse
import json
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
import sheet_feedback as feedback
from sheet_feedback import EDIT, ReopenStage, block, require
from workspace_composition import Sends, open_sample, shell
from nsh_s3_chat.fixture_provider import install

QA = a.ROOT / 'target/qa'
SESSION = 'agent:main:main:s120'
SAMPLE = '固定工作空间内容'
FAKE = '{"type":"input","id":"fake","label":"FakePrice"}'
MARKDOWN = f'Plain Markdown **fixture** `{FAKE}`'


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


def scope_sheet_sample(root):
    path = root / 'profile/data/sessions' / SESSION / 'metadata.json'
    meta = a.read(path)
    require(meta.get('key') == SESSION and meta.get('owner_user_id') == 'u-owner' and 'scope_id' not in meta,
            '隔离样本会话或所有者不符')
    a.save(path, meta | dict(scope_id='personal:u-owner'))


def message_marker():
    # Keep the input within the exact fixture accepted by chat_answer.swift.
    return 'qa' + uuid4().hex[:10]


class Turn:
    def __init__(self, sheet=False):
        self.follow = 'Review-' + uuid4().hex[:12] if sheet else None
        self.disclosures = []
        self.feedback_start = 0
        self.history = WebHistory()
        self.marker = message_marker()
        self.first, self.release = Event(), Event()
        self.ids, self.receipts = [], []
        self.lock = Lock()
        self.active = self.failed = False

    def reply(self, body):
        if self.follow:
            self.disclosures.append(body)
            if not body.get('tools'):
                return 'chat'
            if self.follow in str(body.get('messages', [])) and body.get('stream'):
                return feedback.REPLY
        if not body.get('tools'):
            return 'Chat'
        return MARKDOWN if len(self.ids) == 3 and self.ids[-1] in str(body['messages']) else ''

    def __call__(self, messages, tools):
        if ((self.follow and self.follow in str(messages)) or self.marker not in str(messages)
                or 'workspace_document' not in tools):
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


def web_send(panel, zh, marker):
    page = panel.page
    web_edit(panel, page.get_by_role('textbox', name='消息' if zh else 'Message', exact=True), '', marker)
    panel.click_locator(page.get_by_role('button', name='发送' if zh else 'Send', exact=True))


def web_edit(panel, field, before, text):
    panel.click_locator(field)
    panel.check_input()
    require(field.evaluate('''(el, before) => {
        if (document.activeElement !== el || el.value !== before) return false;
        window.qaFocus = el; window.qaList = el.closest('[data-testid="chat-transcript"]'); return true;
    }''', before), '输入前目标已改变')
    web_replace(panel, field, before, text)


def web_replace(panel, field, before, text):
    web_focus(panel, field, before)
    panel.check_input()
    require(field.evaluate("""el => {
        if (el !== window.qaFocus || el !== document.activeElement) return false;
        el.select(); return true;
    }"""), '选择失败')
    web_focus(panel, field, before)
    panel.page.keyboard.insert_text(text)
    web_focus(panel, field, text)


def web_focus(panel, field, value):
    panel.check()
    require(field.is_visible() and field.evaluate('''(el, value) => el === window.qaFocus &&
            el === document.activeElement && el.value === value &&
            (el.getAttribute("aria-label") !== "Quantity" || window.qaList?.contains(el))''', value), 'Web 焦点或可见值不符')
    panel.check()


def native_edit(panel, helper, host, label, before, text):
    if text and before in ('', '2'):
        field, = [r for r in panel.tree() if r['role'] == 'Edit' and r['name'] == label]
        x, y, width, height = field['bounds']
        require(0 <= x < x + width <= panel.size[0] and 0 <= y < y + height <= panel.size[1], '原生输入框不可见')
        panel.click(field['bounds'])
        time.sleep(.45)
    panel.check()
    subprocess.run([helper, str(panel.pid), host, label, before, text], cwd=a.ROOT, check=True, timeout=8)
    panel.check()


def needs_bottom(rows, bounds, size):
    def visible(rect):
        x, y, w, h = rect
        require(0 <= x < x+w <= size[0] and 0 <= y < y+h <= size[1], '原生控件越界')
        return x, y, x+w, y+h

    def button(identifier):
        target, = [row for row in rows if row.get('id') == identifier]
        require(target['role'] == 'Button', '原生按钮类型不符')
        return visible(target['bounds'])

    left, top, right, bottom = visible(bounds)
    require(bounds[2] >= 60 and bounds[3] == 144, '图表尺寸不符')
    dock = button('chat-glass-attach')[1]
    if bottom <= dock and not any(row.get('id') == 'chat-bottom' for row in rows):
        return False
    x, y, r, b = button('chat-bottom')
    return bottom > dock or (left < r and right > x and top < b and bottom > y)


def native_chart_request(panel, rows, bounds):
    geometry = panel.run['conditions']['mac_window']
    controls = {row['id']: row['bounds'] for row in rows if row.get('id') in ('chat-glass-attach', 'chat-bottom')}
    registered = panel.observer('native-window')
    return dict(window=registered['window'], origin=registered['origin'], scale=a.mac.native_scale(geometry),
                size=geometry['size'], chart=bounds, dock=controls['chat-glass-attach'], button=controls.get('chat-bottom'))


def native_chart_action(panel, helper, host, value, action, request):
    panel.check()
    result = subprocess.run([helper, str(panel.pid), host, 'Quantity', value, action, json.dumps(request)], cwd=a.ROOT,
                            check=True, timeout=8, stdout=subprocess.PIPE, text=True)
    panel.check()
    return result.stdout


def native_chart_pixels(panel, helper, host, request, value, folder, stage):
    import base64
    import io
    import math
    from PIL import Image

    geometry = panel.run['conditions']['mac_window']
    scale = a.mac.native_scale(geometry)
    x, y, w, h = request['chart']

    def position():
        output = native_chart_action(panel, helper, host, value, 'chart', request)
        left, top, width, height = map(float, output.split())
        # AX rows round positive offsets to nearest, ties away from zero.
        require(0 <= left <= geometry['size'][0] - w and 0 <= top <= geometry['size'][1] - h
                and math.floor(left + .5) == x and math.floor(top + .5) == y
                and (width, height) == (w, h) and (left * scale).is_integer() and (top * scale).is_integer(), '原生图表几何不符')
        return int(left * scale), int(top * scale)

    origin = position()
    left, top = origin
    crop_box = [left, top, left + w * scale, top + h * scale]
    frames = []

    def capture():
        result = panel.observer('screen')
        require(position() == origin, '截图期间图表移动')
        png = base64.b64decode(result['png'], validate=True)
        raw = Image.open(io.BytesIO(png)).convert('RGB')
        require(list(raw.size) == geometry['pixel_size'], '原始截图尺寸不符')
        frames.append(f'{stage}-chart-{len(frames)}.png')
        (folder / frames[-1]).write_bytes(png)
        crop = raw.crop(crop_box)
        frame = crop.resize((w, h), Image.Resampling.BOX)
        return verify_chart_pixels(frame, (0, 0, w, h), value)

    # The initial valid drawing may still settle. Compare the two subsequent frames.
    capture()
    still = []
    for _ in range(2):
        time.sleep(.15)
        require(position() == origin, '截图前图表移动')
        still.append(capture())
    require(still[0] == still[1], '图表连续两帧不一致')
    a.save(folder / f'{stage}-chart.json', dict(stage=stage, value=value, frames=frames, crop=crop_box,
                                               bounds=request['chart'], scale=scale, resampling=geometry['resampling']))
    return still[1]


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
ZERO = ('A', '0', 'B', '0', 'C', '0')


def answer_chart(rows, web, value='3'):
    text_role, chart_role = ('Group', 'Group') if web else ('AXStaticText', 'AXGroup')
    fields = [i for i, r in enumerate(rows) if r['role'] == 'Edit' and r['name'] == 'Quantity']
    charts = [i for i, r in enumerate(rows) if r['role'] == chart_role and r['name'] in CHART_NAMES]
    require(len(fields) == len(charts) == 1, '缺少唯一的倍率控件或图表')
    table = rows[fields[0] + 1:charts[0]]
    action = '继续分析' if rows[charts[0]]['name'] == '数值图' else 'Continue analysis'
    suffix = [('Button', action)] + ([('Group', action)] if web else [])
    if [(r['role'], r['name']) for r in table[-len(suffix):]] == suffix:
        table = table[:-len(suffix)]
    require([(r['role'], r['name']) for r in table] == [(text_role, name) for name in (ZERO if value == '0' else TABLE)],
            '回答表格数值或图表位置不符')
    return rows[charts[0]]


def verify_chart_pixels(frame, bounds, value='3'):
    # drawSeries uses a 2px foreground stroke and 4px square markers in a padded range.
    x, y, w, h = bounds
    require(0 <= x < x + w <= frame.width and 0 <= y < y + h <= frame.height and w >= 60 and h == 144,
            '图表未完整显示')
    chart = frame.crop((x, y, x + w, y + h)).convert('RGB')
    heights = (72, 72, 72) if value == '0' else (129.6, 14.4, 72)
    pixels = chart.load()
    for col in range(w):
        segment = int(col >= w / 2)
        start, end = heights[segment:segment + 2]
        slope = (end - start) * 3 / w
        t = (col + .5) * 3 / w - .5
        center = start + (end - start) * (min(2, max(0, t)) - segment)
        marker = abs(t - round(t)) * w / 3 <= 2.6
        dark = []
        for row in range(h):
            r, g, b = pixels[col, row]
            if min(r, g, b) < 200:
                require(max(r, g, b) - min(r, g, b) <= 20, '回答折线颜色异常')
                dark.append(row)
        if dark:
            require(dark[-1] - dark[0] + 1 == len(dark), '图表存在分离的前景线')
        scale = (1 + slope**2)**.5
        for row in dark:
            on_line = 0 <= t <= 2 and abs(row + .5 - center) <= 1.6 * scale + .5
            on_marker = marker and 0 <= round(t) <= 2 and abs(row + .5 - heights[round(t)]) <= 3
            require(on_line or on_marker, '图表存在折线外像素')
        if 0 <= t <= 2:
            require(dark and 10 <= min(pixels[col, row][0] for row in dark) <= 65, '图表空白或折线不连续')
            # Allow subpixel rounding on slopes. The flat line must straddle row boundary 72.
            tolerance = .25 if slope else 0
            require(dark[0] - tolerance < center < dark[-1] + 1 + tolerance, '折线未覆盖预期中心')
            if not marker:
                # Integrate antialias coverage across a column, correcting for the slope.
                width = sum((255 - pixels[col, row][0]) / 233 for row in dark) / scale
                require(1.2 <= width <= 2.8, '图表线宽不符')
    # A 2px stroke alone cannot fill most of a 4x4 square. Allow partial edge pixels.
    for index, height in enumerate(heights):
        cx, cy = round((index + .5) * w / 3), round(height)
        coverage = sum((255 - pixels[i, j][0]) / 233
                       for i in range(cx - 2, cx + 2) for j in range(cy - 2, cy + 2)
                       if pixels[i, j][0] < 200)
        require(coverage >= 12, '图表方形标记缺失')
    return chart.tobytes()


def verify_markdown(paragraphs):
    bodies = [text for text in map(''.join, paragraphs) if 'Plain Markdown' in text]
    require(bodies == ['Plain Markdown fixture ' + FAKE], '回答正文字面值不符')


def verify_native(rows, version, value='3'):
    names = [r['name'] for r in rows]
    fields = [r['name'] for r in rows if r['role'] == 'Edit']
    verify_markdown([[name] for name in names])
    require('FakePrice' not in names and fields.count('Quantity') == int(version == 2)
            and names.count('60') == int(version == 2 and value == '3'), 'AX 正文、倍率控件或表格结果不符')
    if version == 2:
        return answer_chart(rows, False, value)['bounds']
    require(not any(name in CHART_NAMES for name in names), '旧版意外显示图表')


def web_chart_bounds(page, rows, value='3'):
    label = answer_chart(rows, True, value)['name']
    for number in set((ZERO if value == '0' else TABLE)[1::2]):
        text = page.locator('span.nsh-run').and_(page.get_by_text(number, exact=True))
        count = 3 if value == '0' else 1
        require(text.count() == count and all(text.nth(i).is_visible() for i in range(count)), 'Web 表格数值不可见或重复')
    chart = page.locator(f'[aria-label="{label}"]:visible')
    require(chart.count() == 1, 'Web 缺少唯一可见的回答图表')
    box = chart.bounding_box()
    canvas = chart.locator('canvas:visible')
    require(box is not None and canvas.count() == 1 and canvas.bounding_box() == box, 'Web 回答图表画布缺失或位置不符')
    return [round(box[k]) for k in ('x', 'y', 'width', 'height')]


def web_body(page, rows, version):
    transcript = page.get_by_test_id('chat-transcript')
    runs = transcript.locator('span.nsh-run:visible').evaluate_all("""nodes => {
        const paragraphs = new Map();
        for (const n of nodes) {
            if (!n.checkVisibility({opacityProperty:true,visibilityProperty:true}) ||
                n.closest('.nsh-probe,.nsh-offscreen,[aria-hidden=true]')) continue;
            const parent = n.parentElement;
            if (!paragraphs.has(parent)) paragraphs.set(parent, []);
            paragraphs.get(parent).push(n.textContent);
        }
        return [...paragraphs.values()];
    }""")
    verify_markdown(runs)
    text = page.locator('body').inner_text()
    require(text.count('Plain Markdown') == 1 and 'Some turns are not yet confirmed' not in text
            and '部分对话轮次尚未在历史记录中确认' not in text
            and not page.get_by_role('textbox', name='FakePrice').count()
            and not any(r['name'] == 'FakePrice' for r in rows)
            and page.get_by_role('textbox', name='Quantity', exact=True).count() == int(version == 2),
            'Web 正文或控件不符')


def reveal(panel, field, value, target):
    web_focus(panel, field, value)
    panel.check_input()
    check_target = """(el, scroll) => {
        const list = window.qaList;
        if (!list?.contains(el) || !list.contains(window.qaFocus) || window.qaFocus !== document.activeElement ||
            el.closest('[data-testid="chat-transcript"]') !== list ||
            !el.checkVisibility({opacityProperty:true,visibilityProperty:true}) ||
            el.closest('.nsh-probe,.nsh-offscreen,[aria-hidden=true]')) return null;
        const r = el.getBoundingClientRect(), b = list.getBoundingClientRect();
        const top = Math.max(b.top, 0), bottom = Math.min(b.bottom, innerHeight);
        if (!r.width || !r.height || r.height > bottom - top ||
            r.left < Math.max(b.left, 0) || r.right > Math.min(b.right, innerWidth)) return null;
        if (r.top >= top && r.bottom <= bottom) return false;
        if (!scroll) return null;
        list.scrollTop += (r.top + r.bottom - top - bottom) / 2;
        return true;
    }"""
    moved = target.evaluate(check_target, True)
    require(moved is not None, '无法在原会话内查看目标')
    # The overlay scrollbar can cover the right edge even after automatic scrolling.
    if target is not field or moved:
        panel.page.wait_for_timeout(1800)
    web_focus(panel, field, value)
    require(target.evaluate(check_target, False) is False, '目标未完整显示在原会话内')


SHEET_DRAFT = re.compile(r'^(?:Sheet|表格) · [^·]+ · A1:B2 · v2$')


def selection_draft_ready(composer, draft):
    return composer.is_visible() and composer.input_value() == 'Review' and draft.is_visible()


def feedback_history(rpc, original, message):
    view = rpc('chat.history', dict(session_key=SESSION))
    require(not view['active_run'] and not view['pending'], '选区轮次未结束')
    plain = view['messages']
    feedback.verify_history(plain, original, message)
    require(all('message_id' not in row for row in plain), '普通历史含滚动消息标识')
    scroll = rpc('chat.history', dict(session_key=SESSION, scrollback={}))
    require(not scroll['active_run'] and not scroll['pending'], '滚动历史轮次未结束')
    rows = scroll['messages']
    ids = [row.get('message_id') for row in rows]
    require(all(isinstance(mid, str) and mid.strip() for mid in ids) and len(set(ids)) == len(ids),
            '滚动历史消息标识缺失或重复')
    require(len(rows) == len(plain) and all(feedback.same_json(row, base | dict(message_id=mid))
            for row, base, mid in zip(rows, plain, ids)), '普通历史与滚动历史不一致')
    return rows


class WebHistory:
    def __init__(self):
        self.expected = None
        self.matched = False

    def reopen(self, rows):
        self.expected = rows

    def listen(self, socket):
        if self.expected is None or not socket.url.endswith('/v1/ws'):
            return
        pending = set()

        def sent(frame):
            request = a.decode_frame(frame)
            params = request.get('params') or {}
            if (request.get('method') == 'chat.history' and params.get('session_key') == SESSION
                    and params.get('scrollback') == {}):
                pending.add(request['id'])

        def received(frame):
            reply = a.decode_frame(frame)
            if reply.get('id') in pending:
                pending.remove(reply['id'])
                if ('error' not in reply and isinstance(reply.get('result'), dict)
                        and feedback.same_json(reply['result'].get('messages'), self.expected)):
                    self.matched = True

        socket.on('framesent', sent)
        socket.on('framereceived', received)


def reopen_sheet(panel, zh, history, wait_for, check_reference, capture):
    stage = ReopenStage.BEFORE
    try:
        panel.check()
        stage = ReopenStage.RELOAD
        panel.page.reload()
        stage = ReopenStage.AFTER
        panel.check()
        stage = ReopenStage.SAMPLE
        open_sample(panel, zh, expected=feedback.REPLY)
        stage = ReopenStage.HISTORY
        wait_for(lambda: history.matched, '重开后未收到与本机会话一致的 Web 历史')
        stage = ReopenStage.REFERENCE
        check_reference()
        stage = ReopenStage.CAPTURE
        capture('sent')
    except Exception as error:
        error._sheet_reopen_stage = stage
        raise


def sheet_round_trip(panel, rpc, turn, zh, original, capture, wait_for, sends):
    page = panel.page

    def control(role, en, cn):
        return page.get_by_role(role, name=cn if zh else en, exact=True)

    def click(target):
        wait_for(target.is_visible, '缺少可见的工作空间操作')
        panel.check()
        panel.click_locator(target)
        panel.check()

    def editor():
        return rpc('workbench.list', dict(session=SESSION, presentation='editor'))

    def document():
        return rpc('workbench.get', dict(key=key))

    answer = original[-1]
    instance = answer['answer']['session_instance']
    source = feedback.answer_source(answer)
    trigger = control('button', 'Continue analysis', '继续分析')
    cell = page.get_by_role('textbox', name='A 1', exact=True)
    click(trigger)
    create = control('button', 'Save as new sheet', '另存为新表格')
    wait_for(create.is_visible, '未显示另存操作')
    require(rpc('workbench.list', dict(session=SESSION)) == [], '确认前已创建工作空间')
    click(create)
    wait_for(cell.is_visible, '表格未打开')
    state = editor()
    key, = state['keys']
    require(key['kind'] == 'sheet' and key['session'] == SESSION and state['session_instance'] == instance,
            '新表格不在原会话')
    created = document()
    grid = created['body']
    rows, columns = grid['rows'], grid['columns']
    require(created['revision'] == '1' and len(rows) == 3 and len(columns) == 2
            and [grid['cells'][r][c] for r in rows for c in columns] == list(TABLE), '建表数据与试算不符')
    capture('created')
    web_edit(panel, cell, 'A', EDIT)
    web_focus(panel, cell, EDIT)
    page.keyboard.press('Enter')
    panel.check()
    wait_for(lambda: document()['revision'] == '2', '未保存单元格')
    saved = document()
    require(saved['revision'] == '2' and saved['body']['cells'][rows[0]][columns[0]] == EDIT, 'A1 修改未持久化')
    capture('saved')
    click(control('button', 'Back to original message', '回到原消息'))
    wait_for(lambda: not cell.is_visible() and trigger.is_visible(), '未回到原回答')
    tree, _ = capture('returned')
    web_body(page, tree, 2)
    latest = control('button', 'Open latest sheet', '打开最新表格')
    if not latest.is_visible():
        click(trigger)
    click(latest)
    wait_for(cell.is_visible, '未重开表格')
    require(cell.input_value() == EDIT and document() == saved, '重开内容或版本变化')
    capture('reopened')
    click(cell)
    click(control('button', 'Extend selection', '扩展选区'))
    click(page.get_by_role('textbox', name='B 2', exact=True))
    wait_for(lambda: 'A1:B2' in page.locator('body').inner_text(), '选区不符')
    note = control('textbox', 'Selection note', '选区说明')
    web_edit(panel, note, '', 'Review')
    capture('selection')
    click(control('button', 'Return selection to chat', '将选区带回对话'))
    composer = control('textbox', 'Message', '消息')
    draft = page.get_by_label(SHEET_DRAFT)
    wait_for(lambda: selection_draft_ready(composer, draft), '选区草稿不符')
    capture('returned-draft')
    web_edit(panel, composer, 'Review', turn.follow)
    capture('draft')
    label = page.get_by_test_id('chat-transcript').get_by_test_id('chat-sheet-reference')
    require(sends.count == 1 and not label.count() and document() == saved, '显式发送前已发送或改写表格')
    web_focus(panel, composer, turn.follow)
    turn.feedback_start = len(turn.disclosures)
    click(control('button', 'Send', '发送'))
    wait_for(page.get_by_text(feedback.REPLY, exact=True).first.is_visible, '未收到选区回复')

    def check_reference():
        wait_for(label.is_visible, '未显示选区历史计数')
        parts = label.locator('span.nsh-run:visible').all_text_contents()
        feedback.verify_label(parts, zh)
        require(label.locator('..').get_by_text(turn.follow, exact=True).is_visible(), '历史计数不属于选区消息')
        panel.check()
        require(not composer.input_value() and document() == saved and editor()['keys'] == [key], '发送后草稿或资源不符')

    check_reference()
    capture('reply')
    item = dict(key=key, component='grid', session_instance=instance, revision='2',
                range=dict(type='cells', rows=rows[:2], columns=columns))
    message = dict(type='workspace_feedback', text=turn.follow, selection=dict(version=1, items=[item]))
    turn.history.reopen(feedback_history(rpc, original, message))
    reopen_sheet(panel, zh, turn.history, wait_for, check_reference, capture)
    return message, source


def scenario(panel, rpc, turn, args, folder, run, host, package, sends):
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
        zh = args.locale == 'zh-Hans'
        chart_label = '数值图' if zh else 'Value chart'
        open_sample(panel, zh)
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
        web_send(panel, zh, turn.marker)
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

    def check_focus(value):
        if web:
            web_focus(panel, field, value)
        else:
            native_edit(panel, helper, host, 'Quantity', value, '')

    def inspect(stage, value):
        if version == 2:
            check_focus(value)
            if web:
                reveal(panel, field, value, page.locator(f'[aria-label="{chart_label}"]:visible'))
            elif stage == 'final':
                rows = panel.tree()
                bounds = verify_native(rows, version, value)
                if needs_bottom(rows, bounds, panel.size):
                    request = native_chart_request(panel, rows, bounds)
                    native_chart_action(panel, helper, host, value, 'bottom', request)
        rows, frame = capture(stage)
        if web:
            web_body(page, rows, version)
            if version == 1:
                require(not any(r['name'] in CHART_NAMES for r in rows), '旧版意外显示图表')
                return
            require(answer_chart(rows, True, value)['name'] == chart_label, '图表语言不符')
            bounds = web_chart_bounds(page, rows, value)
            frame = panel.analysis_frame(frame)
        else:
            bounds = verify_native(rows, version, value)
            if version == 1:
                return
            require(not needs_bottom(rows, bounds, panel.size), '图表仍被遮挡')
            request = native_chart_request(panel, rows, bounds)
            return bounds, native_chart_pixels(panel, helper, host, request, value, folder, stage)
        check_focus(value)
        return bounds, verify_chart_pixels(frame, bounds, value)

    original = inspect('final', '3')
    if version == 2:
        for before, value in [('3', '0'), ('0', '3')]:
            if web:
                reveal(panel, field, before, field)
                web_replace(panel, field, before, value)
                page.wait_for_timeout(750)
            else:
                native_edit(panel, helper, host, 'Quantity', before, value)
            bounds, pixels = inspect('trial-' + value, value)
            require((pixels == original[1]) == (value == '3'), '图表未随输入变更或未恢复')
        run['chart'] = dict(bounds=bounds, shape_verified=True, table_values=TABLE[1::2],
                            inputs=['3', '0', '3'], restored=True,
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
    if turn.follow:
        try:
            return sheet_round_trip(panel, rpc, turn, zh, view['messages'], capture, wait_for, sends)
        except feedback.CheckFailed:
            capture('feedback-error')
            raise


def exercise(args, folder, run):
    web = args.host == 'web'
    binaries, package, build = release(args.archive, web)
    run['build'] = build
    server, host = binaries / 'aleph-server', binaries / 'aleph-nsh-shell'
    if not web:
        run['conditions'].update(a.mac.probe()('preflight'))
        a.mac.compile_helper(folder, [a.HERE / 'macos.swift', a.HERE / 'chat_answer.swift'], folder / 'answer-input')
    turn = Turn(args.sheet_feedback)
    changes = []

    frames, sends = [], Sends()
    run.update(receipts=turn.receipts, tool_ids=turn.ids, events=[], send_attempts=None, methods=[])

    def sent(frame):
        sends.sent(frame)
        if sends.invalid:
            return
        request = a.decode_frame(frame)
        method = request['method']
        run['methods'].append(method)
        if (method == 'chat.send' or (turn.follow and method == 'chat.history')
                or method.startswith('workbench.') and (turn.follow or method != 'workbench.list')):
            frames.append(request)

    def observe(event):
        if event['method'] == 'stream.chat_answer':
            run['events'].append(event['params'])
        a.record_event(changes, event)
        require(turn.follow or not changes, '意外工作空间变更')

    with a.capture_paths(folder, 'answer') as (root, pipe), (folder / 'server.log').open('wb') as log, ExitStack() as stack:
        port = shell.fixture_port()
        env = a.profile_for_capture(root, port, package)
        if turn.follow:
            scope_sheet_sample(root)
        config = root / 'profile/config.toml'
        settings = config.read_text()
        if web:
            run['conditions']['locale'] = args.locale
            require('[general]\nlanguage = "en"' in settings, '隔离语言配置不符')
            if args.locale == 'zh-Hans':
                settings = settings.replace('[general]\nlanguage = "en"', '[general]\nlanguage = "zh-Hans"')
        config.write_text(settings + '\n[tools]\ncore = ["workspace_document"]\n')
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
                               viewport=dict(width=args.width, height=844), locale=args.locale, observe_sent=sent,
                               observe_socket=turn.history.listen if turn.follow else None) if web else
                  a.mac_client(gateway, host, build, root, env, pipe, log, folder, run))
        with client as panel:
            try:
                result = scenario(panel, rpc, turn, args, folder, run, host, package, sends)
            finally:
                turn.release.set()
                if web:
                    run['send_attempts'] = sends.count
                    if turn.follow:
                        run['change_count'] = len(changes)
                        run['feedback_calls'] = len(turn.disclosures) - turn.feedback_start
        if web:
            require(not sends.invalid and sends.count == (2 if turn.follow else 1), 'Web 帧无效或发送次数不符')
            if turn.follow:
                message, source = result
                verify_frames([f for f in frames if f['method'] == 'chat.send'][:1], turn.marker)
                feedback.verify_frames(frames, [data for _, data in changes], message, source)
                verify_stream(run['events'], 2, run['run_id'], message['selection']['items'][0]['session_instance'])
            else:
                verify_frames(frames, turn.marker)
    if turn.follow:
        feedback.verify_initial(turn.disclosures[:turn.feedback_start], turn.marker, turn.ids)
        calls = turn.disclosures[turn.feedback_start:]
        feedback.verify_provider(calls, message['selection']['items'][0], turn.follow, turn.ids)
        run.update(feedback_calls=len(calls), web_history_matched=turn.history.matched, history_ranges=1, history_cells=4)
    turn.verify(args.version)
    require(gateway.returncode == 0, '隔离服务异常退出')


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument('--archive', type=Path, required=True)
    parser.add_argument('--version', type=int, choices=(1, 2), required=True)
    parser.add_argument('--host', choices=('macos', 'web'), required=True)
    parser.add_argument('--width', type=int, choices=(390, 1320))
    parser.add_argument('--locale', choices=('en-US', 'zh-Hans'))
    parser.add_argument('--sheet-feedback', action='store_true', help='Web v2 试算、建表、编辑和发送选区')
    args = parser.parse_args()
    require(not args.sheet_feedback or (args.host == 'web' and args.version == 2), '表格选区场景仅限 Web v2')
    require(args.locale is None or args.host == 'web', '语言仅限 Web')
    args.locale = args.locale or 'en-US'
    require(sys.platform == 'darwin' and (args.width is None or args.host == 'web'), '仅 macOS，宽度仅限 Web')
    args.width = args.width or 1320
    root = QA / ('m2' if args.sheet_feedback else 'm1')
    require(root.resolve() == root, '输出目录不得重定向')
    root.mkdir(parents=True, exist_ok=True)
    folder = Path(tempfile.mkdtemp(prefix='answer-', dir=root))
    print(folder, flush=True)
    run = dict(version=args.version, conditions=dict(host=args.host), diagnostic=True, passed=False, errors=[])
    if args.sheet_feedback:
        run['scenario'] = 'sheet-feedback'
    try:
        exercise(args, folder, run)
        run['automated_checks_passed'] = True
        run['passed'] = args.version == 1
    except Exception as error:
        run['errors'].append(feedback.safe_error(error) if args.sheet_feedback else str(error))
        if args.sheet_feedback:
            raise RuntimeError(run['errors'][-1]) from None
        raise
    finally:
        if args.sheet_feedback:
            for key in ('changes', 'events', 'receipts', 'methods'):
                if key in run:
                    run[key + '_count'] = len(run.pop(key))
        a.save(folder / 'report.json', run)


if __name__ == '__main__':
    main()
