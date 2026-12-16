"""以成功门禁的实际产物为输入，逐项破坏入口，证明门禁确实失败。"""

import json
import subprocess
import sys
import tempfile
from pathlib import Path
from unittest.mock import patch

from chat_action_panel import BYPASS_TESTS, SPEC, instrument_panel
from chat_action_routes import PANEL, TUI, observe


def broken_shell(output, catalog):
    # Mutate the returned registration array, never a production file. The same
    # callbacks and assertions must turn red for each independent mutation.
    body = SPEC.split("for (const web of", 1)[1].split(
        'test("action_dispatch grouped tools', 1
    )[0]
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
        source += "for (const web of" + body.replace(
            "[false, true]", "[false]"
        ).replace("action_dispatch shell callbacks", f"broken_shell {label}").replace(
            "const slots =", mutation + "\n  const slots ="
        )
    with tempfile.NamedTemporaryFile(
        mode="w", dir=PANEL, prefix="BrokenShell", suffix=".test.tsx"
    ) as temp:
        temp.write(source)
        temp.flush()
        result = subprocess.run(
            ["nsh", "test", temp.name, "--filter", "broken_shell"],
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
        )
    (output / "negative-shell.log").write_text(result.stdout)
    assert result.returncode != 0 and "3 failed" in result.stdout, result.stdout[-1000:]
    for label in scenarios:
        assert any(
            line.startswith("✗") and f"broken_shell {label}" in line
            for line in result.stdout.splitlines()
        ), label
        print(f"真实 NSH 拒绝 {label}")


def broken_chat(output):
    with tempfile.TemporaryDirectory(dir=PANEL, prefix="BrokenChat") as stage, tempfile.NamedTemporaryFile(
        mode="w", dir=PANEL, prefix="BrokenDispatch", suffix=".test.tsx"
    ) as temp:
        directory = Path(stage)
        instrument_panel(directory)
        chat = directory / "modules/Chat.tsx"
        text = chat.read_text()
        anchor = "const text = input.trim();"
        assert text.count(anchor) == 1
        text = text.replace(anchor, anchor + '''
    if (text === "/extra") return;
    if (text === "/resume") return sendDraftMessage(text);''')
        text = text.replace('const forceInsert =', 'cleanup(keymap.bind({"ctrl+y": () => { void send(); }}, {when: "always", overFocused: true}));\n  const forceInsert =')
        chat.write_text(text)
        source = (PANEL / "App.test.tsx").read_text().replace('open("./App.tsx"', f'open("./{directory.name}/App.tsx"')
        temp.write(source + BYPASS_TESTS)
        temp.flush()
        result = subprocess.run(["nsh", "test", temp.name, "--filter", "action_dispatch"], text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        (output / "negative-chat.log").write_text(result.stdout)
        assert result.returncode != 0 and "3 failed" in result.stdout, result.stdout[-1000:]
        for label in ["unknown extra", "resume never", "ctrl+y cannot"]:
            assert any(line.startswith("✗") and label in line for line in result.stdout.splitlines()), label
            print("真实 NSH 拒绝", label)


def verify(output):
    catalog = json.loads((output / "tui.json").read_text())
    specs = {action["id"]: action for action in catalog["actions"]}
    tui, panel, generated = [
        (output / file).read_text()
        for file in ["tui-actions.log", "panel-actions.log", "panel-dispatch.log"]
    ]
    observe(specs, tui, panel, generated, SPEC)
    broken_shell(output, catalog)
    broken_chat(output)
    read = Path.read_text
    for path, before, after in [
        (PANEL / "modules/Chat.tsx", 'const text = input.trim();', 'const text = input.trim(); if (text === "/extra") return;'),
        (PANEL / "modules/Chat.tsx", 'const text = input.trim();', 'const text = input.trim(); if (text === "/resume") return sendDraftMessage(text);'),
        (PANEL / "modules/Chat.tsx", 'const send = async', 'keymap.bind({"ctrl+y": () => focusComposer()}); const send = async'),
        (PANEL / "modules/Chat.tsx", 'case "todo":', 'case "extra": case "todo":'),
        (PANEL / "modules/Chat.tsx", 'case "agents":', 'case "lost":'),
        (TUI / "slash.rs", '"/agents" =>', '"/extra" | "/agents" =>'),
        (TUI / "slash.rs", '"/replay" =>', '"/lost" =>'),
        (PANEL / "modules/Chat.tsx", 'defaultKey("chat.newline")', '"ctrl+z"'),
        (TUI / "keys.rs", 'Some("chat.expand")', 'Some("chat.extra")'),
        (
            PANEL / "App.test.tsx",
            'keyboard.press("ctrl+p")',
            'keyboard.press("ctrl+y")',
        ),
    ]:
        original = read(path)
        assert before in original
        mutated = original.replace(before, after)
        with patch.object(
            Path, "read_text", lambda self: mutated if self == path else read(self)
        ):
            try:
                observe(specs, tui, panel, generated, SPEC)
            except AssertionError as error:
                print(f"拒绝 {path} {after} — {error}")
                continue
        raise AssertionError(f"漏检 {path} {after}")
    compact = next(line for line in generated.splitlines() if 'PANEL_CALL ["/compact a topic","session.compact"' in line)
    assert '"session_key":"s-1"' in compact
    for label, t, p, g in [
        (
            "TUI 已注册但无处理结果",
            tui.replace("TUI_KEY chat.help f1", ""),
            panel,
            generated,
        ),
        (
            "TUI 处理结果无注册",
            tui.replace("TUI_REGISTER chat.help f1", ""),
            panel,
            generated,
        ),
        (
            "Panel 处理器无副作用",
            tui,
            panel.replace("keyboard composer newline", "skipped"),
            generated.replace("keyboard composer newline", "skipped"),
        ),
        (
            "Panel 改投错误会话",
            tui,
            panel,
            generated.replace(compact, compact.replace('"session_key":"s-1"', '"session_key":"s-2"')),
        ),
        (
            "Panel 刷新错误提供方",
            tui,
            panel,
            generated.replace('PANEL_REFRESH {"provider":"fixture-match"}', 'PANEL_REFRESH {"provider":"other"}'),
        ),
        (
            "Panel 缺少本地别名分派",
            tui,
            panel,
            generated.replace("PANEL_LOCAL resume chat.sessions", "skipped"),
        ),
        (
            "Panel 缺少真实注册",
            tui,
            panel,
            generated.replace("observed registered commands in Shortcuts", "skipped"),
        ),
    ]:
        try:
            observe(specs, t, p, g, SPEC)
        except AssertionError as error:
            print(f"拒绝 {label} — {error}")
            continue
        raise AssertionError(f"漏检 {label}")


if __name__ == "__main__":
    verify(Path(sys.argv[1]))
