"""Exercise a packaged Panel in paired Chrome with CDP composition and real mouse input."""
import argparse
import subprocess
import sys
import tempfile
import uuid
from contextlib import contextmanager
from pathlib import Path

import adaptive

sys.path.insert(0, str(adaptive.HERE.parent))
from nsh_s2_shell import run as shell


@contextmanager
def paired_panel(web, core, folder):
    package = web / 'source' / adaptive.WEB_DIR
    revision = (web / 'archive.commit').read_text().strip()
    adaptive.web_manifest(package, web, revision)
    server, identity = adaptive.release_server(core, adaptive.resolve(adaptive.OLD))
    run = {'revision': revision, 'conditions': {'host': 'web'}, 'rows': []}
    with tempfile.TemporaryDirectory(dir=folder) as tmp, (folder / 'fixture.log').open('wb') as log:
        root = Path(tmp)
        port = shell.fixture_port()
        env = adaptive.profile_for_windows(root, port, package)
        pipe = r'\\.\pipe\aleph-composition-' + uuid.uuid4().hex
        gateway = subprocess.Popen([server, '--config', str(root / 'profile/config.toml'), '--bundled-content-only',
                                    '--desktop-ipc', pipe, '--bind', '127.0.0.1', '--port', str(port),
                                    '--desktop-shutdown-stdin', 'start'], cwd=root, env=env, stdin=subprocess.PIPE,
                                   stdout=log, stderr=subprocess.STDOUT, creationflags=subprocess.CREATE_NO_WINDOW)
        try:
            with shell.desktop_rpc(pipe, child=gateway, expected=identity['server_sha256'],
                                   features=['live_events', 'chat_transcript', 'workspace_v1', 'workspace_sheet_v1']):
                with adaptive.web_client(gateway, server, root, env, port, folder, run, 'composition') as panel:
                    yield panel
        finally:
            try:
                gateway.communicate(input=b'\n', timeout=60)
            finally:
                shell.stop(gateway)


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


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('stage')
    parser.add_argument('width', type=int, choices=[390, 1320])
    args = parser.parse_args()
    qa = adaptive.ROOT / 'target/qa'
    output = qa / 'workspace-composition' / uuid.uuid4().hex
    output.mkdir(parents=True)
    print(output, flush=True)
    with paired_panel(qa / args.stage / 'web', qa / 'before/windows', output) as client:
        check(client, args.width)
