"""Exercise repeated workspace toggles and a real Gateway restart in isolated Chrome."""
import argparse
import sys
import tempfile
from contextlib import ExitStack
from dataclasses import dataclass
from pathlib import Path

import adaptive
import workspace_composition as composition

DRAFT = 'QA cycle 草稿'


@dataclass
class Connection:
    number: int
    closed: bool = False
    read: bool = False


class Connections:
    def __init__(self):
        self.connections = []
        self.events = []

    def listen(self, socket):
        if not socket.url.endswith('/v1/ws'):
            return
        connection = Connection(len(self.connections) + 1)
        self.connections.append(connection)
        pending = set()

        def record(event):
            self.events.append({'socket': connection.number, 'event': event})

        def sent(frame):
            request = adaptive.decode_frame(frame)
            params = request.get('params') or {}
            if request.get('method') == 'artifacts.summary' and params.get('session_key') == adaptive.SHEET['session']:
                pending.add(request['id'])

        def received(frame):
            reply = adaptive.decode_frame(frame)
            if reply.get('id') not in pending:
                return
            pending.remove(reply['id'])
            result = reply.get('result') or {}
            if (reply.get('error') or result.get('session_key') != adaptive.SHEET['session']
                    or result.get('items') != []):
                record('invalid')
                return
            connection.read = True
            record('read')

        def closed(*_):
            connection.closed = True
            record('close')

        record('open')
        socket.on('framesent', sent)
        socket.on('framereceived', received)
        socket.on('close', closed)

    def current(self):
        if (not self.connections or self.connections[-1].closed or not self.connections[-1].read
                or any(item['event'] == 'invalid' for item in self.events)):
            raise RuntimeError('缺少当前连接的有效样本会话读取')
        return self.connections[-1]

    def require_closed(self, old):
        if not old.closed:
            raise RuntimeError('重启前已配对的 WebSocket 未关闭')

    def recovered(self, old, checkpoint):
        self.require_closed(old)
        new = self.current()
        if new.number <= checkpoint:
            raise RuntimeError('重新配对后未在新连接读取样本文件')


def draft_result(value):
    return 'same' if value == DRAFT else ('empty' if not value else 'changed')


def exit_code(report):
    return 0 if report['complete'] and report.get('draft_result') == 'same' else 1


def pair_again(panel, ticket, trace):
    page = panel.page
    slot = page.get_by_placeholder('Pairing ticket or device token')
    slot.wait_for(state='visible')
    panel.check()
    value = ticket()
    panel.check()
    panel.click_locator(slot)
    if not slot.evaluate('n => n === document.activeElement && document.hasFocus() && !n.value'):
        raise RuntimeError('重新配对输入框不可用')
    panel.check()
    page.keyboard.insert_text(value)
    panel.check()
    checkpoint = None

    def paired(response):
        nonlocal checkpoint
        if response.url != panel.panel_origin + 'v1/session' or response.status != 204:
            return False
        checkpoint = len(trace.connections)
        trace.events.append({'event': 'paired', 'after_socket': checkpoint})
        return True

    with page.expect_response(paired):
        panel.click_locator(page.get_by_text('Pair with ticket', exact=True))
    slot.wait_for(state='hidden')
    panel.check()
    return checkpoint


def exercise(panel, restart, ticket, trace, sends, report):
    page = panel.page
    composition.open_sample(panel, False)
    field = page.get_by_role('textbox', name='Message', exact=True)
    pane = page.get_by_test_id('panel-workspace-pane')
    toggle = page.get_by_test_id('panel-workspace-toggle')

    def button(name):
        return page.get_by_role('button', name=name, exact=True)

    def open_files():
        panel.click_locator(toggle)
        pane.wait_for(state='visible')
        search = pane.get_by_role('textbox', name='Search workspace', exact=True)
        search.or_(button('Conversation files')).first.wait_for(state='visible')
        if search.is_visible():
            panel.click_locator(pane.get_by_role('button', name='Files', exact=True))
        panel.locate(*adaptive.EMPTY_FILES)
        panel.check()
        sends.verify()
        return trace.current()

    panel.click_locator(field)
    panel.check()
    field.fill(DRAFT)
    old = None
    for index in range(4):
        current = open_files()
        if (old and current is not old) or field.input_value() != DRAFT:
            raise RuntimeError('展开时连接或草稿变化')
        old = current
        report['opens'] += 1
        if index < 3:
            panel.click_locator(button('Close workspace'))
            pane.wait_for(state='hidden')
            panel.check()
            sends.verify()
            if field.input_value() != DRAFT:
                raise RuntimeError('关闭时草稿变化')
            report['closes'] += 1

    panel.check()
    if trace.current() is not old:
        raise RuntimeError('重启前连接变化')
    trace.events.append({'socket': old.number, 'event': 'restart'})
    restart(panel)
    reconnect = button('Reconnect')
    reconnect.wait_for(state='visible')
    pane.wait_for(state='hidden')
    panel.check()
    trace.require_closed(old)
    report['disconnected'] = old.number
    panel.click_locator(reconnect)
    checkpoint = pair_again(panel, ticket, trace)
    report['paired_again'] = 204
    sample = page.get_by_text('固定工作空间内容', exact=True)
    if not sample.is_visible():
        composition.open_sample(panel, False)
    sample.wait_for(state='visible')
    field.wait_for(state='visible')
    panel.check()
    report['draft_result'] = draft_result(field.input_value())
    if pane.is_visible():
        raise RuntimeError('重连后工作空间意外展开')
    current = open_files()
    trace.recovered(old, checkpoint)
    report.update(reopened=current.number, same_instance=True)


def session_instance(rpc):
    result = rpc('workbench.list', {'session': adaptive.SHEET['session'], 'presentation': 'editor'})
    instance = result.get('session_instance')
    if not isinstance(instance, str) or not instance:
        raise RuntimeError('缺少样本会话实例')
    return instance


def run_probe(web, folder, report, sends, trace):
    args = argparse.Namespace(locale='en', width=1320, native_ime=False)
    with composition.panel_fixture(web, None, folder, run=report, args=args, sends=sends) as fixture:
        launch, browser, ticket, pipe = fixture
        with ExitStack() as servers:
            first, rpc = servers.enter_context(launch())
            original = session_instance(rpc)

            def restart(panel):
                if panel.gateway is not first or first.poll() is not None:
                    raise RuntimeError('重启对象不是本轮 Gateway')
                adaptive.mac.process(first.pid, first.args[0])
                servers.close()
                if first.returncode != 0:
                    raise RuntimeError('Gateway 未正常关闭')
                # Keep the same profile and port, but never reuse the old IPC socket.
                panel.gateway, new_rpc = servers.enter_context(launch(str(pipe.with_name('r.sock'))))
                panel.check()
                if session_instance(new_rpc) != original:
                    raise RuntimeError('重启后样本会话实例变化')
                report['gateway_pids'] = [first.pid, panel.gateway.pid]

            with browser(first, observe_socket=trace.listen, diagnostics=False) as panel:
                exercise(panel, restart, ticket, trace, sends, report)
        sends.verify()
        report['complete'] = True


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('web', type=Path)
    args = parser.parse_args()
    if sys.platform != 'darwin':
        parser.error('仅支持 macOS 真机')
    out = Path(tempfile.mkdtemp(prefix='reconnect-', dir=adaptive.ROOT / 'target/qa'))
    print(out, flush=True)
    sends, trace = composition.Sends(), Connections()
    report = {'conditions': {'host': 'web'}, 'complete': False, 'opens': 0, 'closes': 0}
    try:
        with tempfile.TemporaryDirectory(dir=out) as tmp:
            run_probe(args.web.resolve(), Path(tmp), report, sends, trace)
    except Exception as exc:
        report['complete'] = False
        report['failure'] = type(exc).__name__
        frame = exc.__traceback__
        while frame:
            if frame.tb_frame.f_code.co_filename == __file__:
                report['failure_line'] = frame.tb_lineno
            frame = frame.tb_next
    finally:
        report.get('build', {}).pop('web_package', None)
        report.update(sends=sends.count, frames=sends.frames, events=trace.events)
        adaptive.save(out / 'reconnect.json', report)
    return exit_code(report)


if __name__ == '__main__':
    sys.exit(main())
