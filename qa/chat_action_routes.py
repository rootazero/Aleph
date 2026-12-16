"""从真实处理器、成功的键盘事件用例和分派日志核验两端入口。"""

import re
from pathlib import Path

PANEL = Path("interfaces/panel")
TUI = Path("interfaces/tui/src/tui")


def same(label, left, right):
    if left != right:
        raise AssertionError(f"{label}: {left - right=} {right - left=}")


def compare_routes(specs, panel, tui, registrations):
    excluded = {f"shell.slot.{n}" for n in range(1, 10)}
    expected = {
        (a["id"], key.replace("mod+", "ctrl+"))
        for a in specs.values()
        if a["id"] not in excluded
        for key in a["default_keys"]
    }
    # Exercise commands with no factory shortcut using the same user bindings.
    expected.update({("shell.scheme", "alt+g"), ("shell.reconnect", "alt+r")})
    same("Panel 与 TUI 分派", panel, tui)
    same("按键与协议", panel, expected)
    same(
        "无名称的控制动作",
        {a["id"] for a in specs.values() if not a["names"]} - excluded,
        {i for i, _ in tui if not specs[i]["names"]},
    )
    same("TUI 注册后无键盘效果", registrations - tui, set())
    return sorted(expected)


def panel_keys(panel_log, generated_log, generated_source):
    # Read the key from the keyboard driver in a passing effect test. A renamed,
    # skipped or removed assertion scenario must not silently count as coverage.
    source = (PANEL / "App.test.tsx").read_text() + generated_source
    passed = [
        line
        for line in (panel_log + "\n" + generated_log).splitlines()
        if line.startswith("✓")
    ]
    effects = {
        "keyboard preserves drafts": ["chat.quit"],
        "keyboard request and help": ["chat.requests", "chat.help"],
        "keyboard cancels only": ["chat.dismiss-request"],
        "keyboard composer newline": ["chat.newline"],
        "keyboard model refresh": ["chat.refresh-provider"],
        "find conversation keeps": ["chat.sessions"],
        "thinking_picker keyboard selects once": [
            "chat.save-default",
            "chat.cycle",
            "chat.cancel",
        ],
        "grouped tools respond": ["chat.expand"],
        "activity visible receipt keeps offscreen": ["chat.bottom"],
        "palette replacement focuses the visible pane": ["shell.palette"],
        "observed registered commands in Shortcuts": ["shell.settings"],
        "rebound scheme and reconnect": ["shell.scheme", "shell.reconnect"],
    }
    routes = set()
    for scenario, actions in effects.items():
        assert any(scenario in line for line in passed), scenario
        body = source.split(scenario, 1)[1].split("\n});", 1)[0]
        keys = dict.fromkeys(
            re.findall(
                r'keyboard\.press\("((?:mod\+|ctrl\+|shift\+|alt\+)[^"]+|f1)"', body
            )
        )
        routes.update(
            (action, key.replace("mod+", "ctrl+"))
            for action, key in zip(actions, keys, strict=True)
        )
    return routes


def check_sources(specs):
    local = {
        a["names"][0] for a in specs.values() if a["target"] == "local" and a["names"]
    }
    parser = (
        (TUI / "slash.rs")
        .read_text()
        .split("pub fn parse_input(")[1]
        .split("pub fn local_commands")[0]
    )
    same(
        "TUI 本地解析分支",
        set(re.findall(r'"/([\w-]+)"', parser)),
        local | {"think", "thinking"},
    )
    chat = (PANEL / "modules/Chat.tsx").read_text()
    view = chat.split("const actionView =")[1].split("const send =")[0]
    handlers = (PANEL / "modules/chat/chatActions.ts").read_text()
    same(
        "Panel 本地分派分支",
        set(re.findall(r'case "([\w-]+)":', view + handlers)),
        local - {"config", "theme", "mode", "tier", "cwd"},
    )
    controls = chat + "\n".join(
        path.read_text()
        for path in (PANEL / "modules/chat").glob("*.tsx")
        if ".test." not in path.name
    )
    ids = set(re.findall(r'defaultKey\("([\w.-]+)"\)', controls))
    same(
        "Panel 上下文注册",
        ids,
        {
            a["id"]
            for a in specs.values()
            if a["id"].startswith("chat.") and not a["names"]
        }
        | {"chat.sessions"},
    )
    # Plain navigation keys are scoped to their widgets. Modified shortcuts must
    # pass through the catalog, including shortcuts added to a new widget.
    direct = set(re.findall(r'keymap\.bind\(\s*"([^"]+)"', controls))
    same(
        "Panel 绕过注册的快捷键",
        {key for key in direct if "+" in key or re.fullmatch(r"f\d+", key)},
        set(),
    )
    keys = (TUI / "keys.rs").read_text().split("#[cfg(test)]", 1)[0]
    branches = set(re.findall(r'Some\("((?:shell|chat)\.[\w.-]+)"\)', keys))
    same("TUI 未登记快捷键分支", branches - specs.keys(), set())
    for line in keys.splitlines():
        if "KeyCode::Char('" in line and "KeyModifiers::CONTROL" in line:
            key = "ctrl+" + line.split("KeyCode::Char('")[1][0]
            assert any(key in a["default_keys"] for a in specs.values()), line


def observe(specs, tui_log, panel_log, generated_log, generated_source):
    check_sources(specs)
    panel = panel_keys(panel_log, generated_log, generated_source)
    tui = set(re.findall(r"TUI_KEY (\S+) (\S+)", tui_log))
    registrations = set(re.findall(r"TUI_REGISTER (\S+) (\S+)", tui_log))
    bindable = set(re.findall(r"TUI_BINDABLE (\S+)", tui_log))
    context = set(re.findall(r"TUI_CONTEXT (\S+) (\S+)", tui_log))
    same(
        "TUI 改绑、上下文与实际效果",
        registrations | context,
        {(i, k) for i, k in tui if specs[i]["default_keys"]},
    )
    same(
        "TUI 可改绑处理器",
        bindable | {i for i, _ in context},
        {
            a["id"]
            for a in specs.values()
            if a["target"] == "local" and not a["id"].startswith("shell.slot.")
        },
    )
    return compare_routes(specs, panel, tui, registrations)
