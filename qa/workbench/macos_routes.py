"""Check workspace entry points in one isolated macOS release host."""
import argparse
from pathlib import Path
import platform
import sys
import tempfile
import time
from unittest.mock import patch

import adaptive
import workspace_composition as composition


NATIVE = {
    '文件': '会话文件', '画布': '画布库', '研究': '研究', '浏览器': '浏览器', '设计预览': '原型预览',
    '托盘': '文件托盘', '活动': '会话活动', '审批': '执行审批', '表格': '表格', '设计稿': '设计稿',
    '文档': '文档', '模拟交易': '模拟交易', '表单与仪表盘': '表单与仪表盘', '上下文': '上下文',
}
WEB = {
    'Files': 'Conversation files', 'Canvas': 'Canvas library', 'Research': 'Research',
    'Tray': 'File tray', 'Activity': 'Conversation activity', 'Approvals': 'Execution approvals',
    'Sheets': 'Sheets', 'Design drafts': 'Design drafts', 'Documents': 'Documents',
    'Simulated trading': 'Simulated trading', 'Forms': 'Forms and dashboards', 'Context': 'Context',
}


def check_picker(names, expected):
    if sorted(names) != sorted(expected):
        raise RuntimeError(f'工作区入口不符 {names}')


def check_title(titles, expected, search):
    if search or titles != [expected]:
        raise RuntimeError(f'预期打开 {expected}，实际标题 {titles}，搜索框可见 {search}')


def native_picker(rows):
    views = [r['bounds'] for r in rows if r['role'] == 'AXGroup' and r['name'] == '工作区视图']
    if len(views) != 1:
        raise RuntimeError('工作区视图缺失或重复')
    left, top, width, height = views[0]

    def inside(row):
        x, y, w, h = row['bounds']
        return left <= x < x + w <= left + width and top <= y < y + h <= top + height

    if not any(r['role'] == 'Edit' and r['name'] == '搜索工作区' and inside(r) for r in rows):
        raise RuntimeError('缺少工作区搜索框')
    buttons = [r for r in rows if r['role'] == 'Button' and inside(r)]
    check_picker([r['name'] for r in buttons], [*NATIVE, '取消'])
    return {r['name']: r['bounds'] for r in buttons if r['name'] in NATIVE}


class RoutesComplete(Exception):
    pass


def native_routes(panel):
    if panel.size != [1180, 800]:
        raise RuntimeError('需要 1180 × 800 原生窗口')

    def capture(step):
        panel.check()
        time.sleep(.77)
        rows = panel.tree()
        panel.screen().save(panel.folder / f'{step}.png')
        panel.check()
        return rows

    for index, (name, expected) in enumerate(NATIVE.items(), 1):
        panel.check()
        panel.show_picker()
        buttons = native_picker(capture(f'picker-{index}'))
        adaptive.save(panel.folder / f'picker-{index}.json', buttons)
        panel.activate(buttons[name], (name,))
        rows = capture(index)
        titles = [r['name'] for r in rows if r['id'] == 'workspace-title' and r['role'] == 'Button']
        search = any(r['name'] in adaptive.SEARCH and r['role'] == 'Edit' for r in rows)
        adaptive.save(panel.folder / f'{index}.json', dict(entry=name, titles=titles, search=search))
        check_title(titles, expected, search)
    panel.collapse()
    panel.check()
    panel.locate('固定工作空间内容')
    capture('returned')
    raise RoutesComplete(panel.gateway)


def native(release, out, run):
    revision = adaptive.resolve((release / 'archive.commit').read_text().strip())
    source = adaptive.archive(revision, release)
    build = adaptive.mac_build(source, revision, None)
    run.update(revision=revision, build=build)
    run['conditions'].update(adaptive.mac.probe()('preflight'))
    binaries = source / 'target/release'
    try:
        with patch.object(adaptive, 'LOAD', dict(adaptive.LOAD, cold=0)), \
                patch.object(adaptive.MacPanel, 'drags', native_routes):
            adaptive.session(binaries / 'aleph-server', binaries / 'aleph-nsh-shell', build, None, out, run)
    except RoutesComplete as complete:
        gateway, = complete.args
        if gateway.returncode != 0 or run['errors']:
            raise RuntimeError(f'原生复验未正常结束，Gateway 退出码 {gateway.returncode}')
        run.update(returned=True, gateway_exit=gateway.returncode)
        return
    raise RuntimeError('未完成原生入口复验')


def web(release, out, run):
    args = argparse.Namespace(locale='en', width=1320, native_ime=False)
    sends = composition.Sends()
    with composition.paired_panel(release, None, out, run=run, args=args, sends=sends) as panel:
        page = panel.page
        page.set_default_timeout(9000)
        composition.open_sample(panel, False)
        pane = page.get_by_test_id('panel-workspace-pane')
        search = pane.get_by_role('textbox', name='Search workspace', exact=True)
        message = page.get_by_role('textbox', name='Message', exact=True)
        draft = 'QA draft 草稿'

        def button(name):
            return pane.get_by_role('button', name=name, exact=True)

        def capture(step):
            panel.check()
            page.wait_for_timeout(650)
            panel.check()
            panel.screen().save(out / f'{step}.png')
            sends.verify()
            if message.input_value() != draft:
                raise RuntimeError('Web 草稿变化')
            panel.check()

        panel.click_locator(message)
        panel.check()
        sends.verify()
        message.fill(draft)
        panel.click_locator(page.get_by_test_id('panel-workspace-toggle'))
        heading = page.get_by_role('heading', level=2)
        for index, (name, expected) in enumerate(WEB.items(), 1):
            search.wait_for(state='visible')
            capture(f'picker-{index}')
            # Reopening the picker can leave a title button named like a route.
            controls = ['More workspace actions', 'Close workspace', 'Cancel', *WEB]
            names = [label for label in controls if button(label).filter(has_not=heading).count() == 1]
            total = pane.get_by_role('button').filter(has_not=heading).count()
            adaptive.save(out / f'picker-{index}.json', dict(names=names, total=total))
            check_picker(names, controls)
            if total != len(controls):
                raise RuntimeError('Web 选择器含额外入口')
            panel.click_locator(button(name).filter(has_not=heading))
            capture(index)
            titles = pane.get_by_role('heading', level=2).all_inner_texts()
            visible = search.is_visible()
            adaptive.save(out / f'{index}.json', dict(entry=name, titles=titles, search=visible))
            check_title(titles, expected, visible)
            panel.click_locator(button(expected if index < len(WEB) else 'Close workspace'))
        pane.wait_for(state='hidden')
        capture('returned')
    sends.verify()
    run.update(returned=True, draft_preserved=True, sends=sends.count)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('archive', type=Path)
    parser.add_argument('host', choices=('macos', 'web'))
    args = parser.parse_args()
    root = adaptive.ROOT / 'target/qa'
    release = args.archive.resolve()
    source = release / 'source'
    if (sys.platform != 'darwin' or not release.is_relative_to(root) or not source.is_dir()
            or source.is_symlink() or not (release / 'archive.commit').is_file()):
        raise ValueError('需要当前工作树 target/qa 下完整的 macOS 生产归档')
    out = Path(tempfile.mkdtemp(prefix=f'routes-{args.host}-', dir=root))
    print(out, flush=True)
    run = dict(diagnostic=True, run=out.name, conditions=dict(host=args.host, device=platform.node()),
               rows=[], errors=[], completed=False)
    try:
        (native if args.host == 'macos' else web)(release, out, run)
        run['completed'] = True
    finally:
        adaptive.save(out / 'routes.json', run)


if __name__ == '__main__':
    main()
