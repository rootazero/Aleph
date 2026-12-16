"""在临时 NSH 副本和接收记录上验证门禁会拒绝错误分派。"""

import json
import subprocess
import sys
import tempfile
from pathlib import Path

from chat_action_panel import BYPASS_TESTS, SPEC, instrument_panel, trace_keys, unknown_tests
from chat_action_routes import PANEL, check_parser, observe, receiver_routes, command_tree


def negative_run(output, name, source, labels):
    with tempfile.NamedTemporaryFile(mode="w", dir=PANEL, prefix="BrokenDispatch", suffix=".test.tsx") as temp:
        temp.write(source)
        temp.flush()
        result = subprocess.run(["nsh", "test", temp.name, "--filter", "action_dispatch"],
                                text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    (output / name).write_text(result.stdout)
    assert result.returncode != 0 and f"{len(labels)} failed" in result.stdout, result.stdout[-1000:]
    for label in labels:
        assert any(line.startswith("✗") and label in line for line in result.stdout.splitlines()), label
        print("真实 NSH 拒绝", label)
    return result.stdout


def broken_shell(output, catalog):
    body = SPEC.split("for (const web of", 1)[1].split('test("action_dispatch grouped tools', 1)[0]
    scenarios = {
        "extra": 'commands.push({...commands[0], id:"shell.extra"});',
        "missing": "commands.splice(0, 1);",
        "dead": "commands[0].run = () => {};",
    }
    source = (
        'import { expect, test } from "nsh/test";\n'
        'import { shellCommands, menuCommands, deviceActions } from "./shell/commands";\n'
        f"const liveCatalog = {json.dumps(catalog)};\n"
    )
    for label, mutation in scenarios.items():
        source += "for (const web of" + body.replace("[false, true]", "[false]").replace(
            "shell callbacks", label).replace("const slots =", mutation + "\n  const slots =")
    negative_run(output, "negative-shell.log", source, scenarios)


def broken_chat(output, catalog):
    with tempfile.TemporaryDirectory(dir=PANEL, prefix="BrokenChat") as stage:
        directory = Path(stage)
        instrument_panel(directory)
        chat = directory / "modules/Chat.tsx"
        text = chat.read_text()
        anchor = "const text = input.trim();"
        assert text.count(anchor) == 1
        text = text.replace(anchor, anchor + '''
    if (["/onlyhere"].includes(text)) return;
    if (text === "/extra") return;
    if (text === "/resume") return sendDraftMessage(text);''')
        text = text.replace('const forceInsert =', '''cleanup(keymap.bind(["ctrl", "y"].join("+"), () => focusComposer()));
  cleanup(keymap.bind({"ctrl+z": () => { void send(); }}, {when: "always", overFocused: true}));
  const forceInsert =''')
        chat.write_text(text)
        actions = directory / 'modules/chat/chatActions.ts'
        anchor = 'case "providers": {'
        source = actions.read_text()
        assert source.count(anchor) == 1
        actions.write_text(source.replace(anchor, anchor + ' return;'))
        trace_keys(directory)
        source = (PANEL / "App.test.tsx").read_text().replace('open("./App.tsx"', f'open("./{directory.name}/App.tsx"')
        source += BYPASS_TESTS.replace('ctrl+y', 'ctrl+z') + unknown_tests(directory, catalog)
        source += '''
test("action_dispatch providers must reach the catalog", async () => {
  const app = await openChat(chatGateway({"providers.catalog": () => ({items: []})}).handlers);
  await app.type("label:Message", "/providers");
  await app.press("Send");
  expect(rpcParams(app, "providers.catalog")).toEqual([{view: "all"}]);
});
'''
        return negative_run(output, "negative-chat.log", source,
                            ["unknown extra", "resume never", "ctrl+z cannot", "unknown /onlyhere", "unknown /extra", "providers must reach"])


def rejected(label, check, *args):
    try:
        check(*args)
    except AssertionError as error:
        print(f"拒绝 {label}，{error}")
        return
    raise AssertionError(f"漏检 {label}")


def verify_rebindings(specs, tui, generated):
    binding = "\nPANEL_BINDING aleph:chat/find-conversation mod+shift+k user ctrl+y"
    registration = "\nPANEL_REGISTER chat.sessions ctrl+y"
    callback = "\nPANEL_KEY chat.sessions ctrl+y"
    baseline = observe(specs, tui, generated)
    assert observe(specs, tui, generated + binding + registration + callback) == baseline
    for label, extra in [
        ("已有动作单端额外注册", registration),
        ("已有动作单端额外回调", callback),
        ("chat.sessions ctrl+y 无来源", registration + callback),
        ("其他动作的改绑", "\nPANEL_BINDING aleph:chat/help f1 user ctrl+y" + registration + callback),
        ("同动作其他键的改绑", binding.replace("ctrl+y", "ctrl+z") + registration + callback),
        ("改绑回调缺少注册", binding + callback),
    ]:
        rejected(label, observe, specs, tui, generated + extra)


def verify(output):
    catalog = json.loads((output / "tui.json").read_text())
    specs = {action["id"]: action for action in catalog["actions"]}
    member = json.loads((output / "member.json").read_text())
    tui = (output / "tui-actions.log").read_text()
    generated = (output / "panel-dispatch.log").read_text()
    verify_rebindings(specs, tui, generated)
    received = receiver_routes(catalog, member, tui, generated)
    parsed = json.loads((output / 'parser.json').read_text())
    check_parser(received, parsed)
    parsed['PANEL']['/report-alias fixture-42']['tool'] = 'other-plugin'
    rejected('插件别名误投', check_parser, received, parsed)
    broken_shell(output, catalog)
    extra = broken_chat(output, catalog)
    for key in ("ctrl+y", "ctrl+z"):
        registration = next(row for row in extra.splitlines() if row == f"PANEL_REGISTER unowned {key}")
        rejected(key, observe, specs, tui, generated + "\n" + registration)
    for name, snapshot in [("接收目标", catalog), ("成员可见性", member)]:
        command = command_tree(snapshot)["agent create"]
        original = command["internal_id"]
        command["internal_id"] = "wrong-target"
        rejected(name, receiver_routes, catalog, member, tui, generated)
        command["internal_id"] = original
    rejected("丢失请求", receiver_routes, catalog, member, tui, generated.replace("PANEL_RECEIVED ", "", 1))
    compact = next(line for line in generated.splitlines() if 'PANEL_CALL ["/compact a topic","session.compact"' in line)
    for label, before, after in [
        ("TUI 已注册但无处理结果", "TUI_KEY chat.help f1", ""),
        ("TUI 处理结果无注册", "TUI_REGISTER chat.help f1", ""),
        ("Panel 处理器未运行", "PANEL_HANDLER providers", ""),
        ("Panel 缺少回调", "PANEL_KEY chat.newline ctrl+j", ""),
        ("Panel 缺少注册", "PANEL_REGISTER chat.newline ctrl+j", ""),
        ("Panel 改投错误会话", compact, compact.replace('"session_key":"s-1"', '"session_key":"s-2"')),
        ("Panel 刷新错误提供方", 'PANEL_REFRESH {"provider":"fixture-match"}', 'PANEL_REFRESH {"provider":"other"}'),
        ("Panel 缺少本地别名分派", "PANEL_LOCAL resume chat.sessions", ""),
    ]:
        rejected(label, observe, specs, tui.replace(before, after), generated.replace(before, after))


if __name__ == "__main__":
    verify(Path(sys.argv[1]))
