"""核对双端实际按键、命令分派与本地接收夹具的路由。"""

import json
from pathlib import Path

PANEL = Path("interfaces/panel")


def same(label, left, right):
    if left != right:
        raise AssertionError(f"{label}: {left - right=} {right - left=}")


def records(log, tag):
    # Cargo prefixes the first message with the test name under --nocapture.
    for line in log.splitlines():
        _, found, data = line.partition(tag + " ")
        if found:
            yield data


def pairs(log, tag):
    return {tuple(row.split()) for row in records(log, tag)}


def panel_id(action):
    if not action.startswith("aleph:chat/"):
        return action
    name = action.removeprefix("aleph:chat/")
    return "chat.sessions" if name == "find-conversation" else "chat." + name


def normalized(key):
    return key.replace("mod+", "ctrl+").replace("cmd+", "ctrl+").replace("shift+ctrl+", "ctrl+shift+")


def panel_bindings(log, specs):
    defaults = set()
    for row in set(records(log, "PANEL_BINDING")):
        raw, factory, source, chord = row.split()
        if raw.startswith(("open:", "aleph:chat/rpc:")):
            assert source == "user" and factory == "-", row
            continue
        action = panel_id(raw)
        assert action in specs, row
        keys = specs[action]["default_keys"]
        if action.startswith("shell.slot.") and factory == "-":
            assert source == "user", row
            continue
        assert keys == ([] if factory == "-" else [factory]), row
        if source == "default":
            assert normalized(chord) == normalized(factory), row
            defaults.add(action)
        else:
            assert source == "user", row
    return defaults


def panel_keys(log, specs, tag):
    observed = set()
    for action, key in pairs(log, tag):
        if action.startswith(("shell.slot.", "open:", "aleph:chat/rpc:")):
            continue
        action = panel_id(action)
        assert action in specs, (tag, action, key)
        key = normalized(key)
        # Separate the settings recorder's temporary user overrides from defaults.
        if action.startswith("chat.") and not specs[action]["names"] and action != "chat.expand":
            assert key in specs[action]["default_keys"], (action, key)
        observed.add((action, key))
    return observed


def local_calls(tui_log, generated_log):
    expected = [
        ["/new closing topic", "sessions.new", {"session_key": "s-1", "topic": "closing topic"}],
        ["/compact a topic", "session.compact", {"session_key": "s-1", "instructions": "a topic"}],
        ["/compress another", "session.compact", {"session_key": "s-1", "instructions": "another"}],
        ["/usage", "session.usage", {"session_key": "s-1"}],
        ["/memory-mode off", "sessions.patch", {"session_key": "s-1", "metadata": {"memory_mode": "off"}}],
        ["/replays", "trace.list", {"limit": 10}],
        ["/replay abc", "trace.get", {"task_id": "abc"}],
        ["/providers", "providers.catalog", {"view": "all"}],
        ["/undo", "chat.history", {"session_key": "s-1"}],
    ]
    result = {}
    for face, log in [("TUI", tui_log), ("PANEL", generated_log)]:
        rows = [json.loads(row) for row in records(log, face + "_CALL")]
        for row in expected:
            matches = [r for r in rows if r[:2] == row[:2]]
            assert matches and all(r == row for r in matches), (face, row, matches)
        result[face] = rows
    return result


def observe(specs, tui_log, generated_log):
    local_calls(tui_log, generated_log)
    local = {(a["id"], word) for a in specs.values() if a["target"] == "local" for word in a["names"]}
    same("Panel 实际分派", {(action, word) for word, action in pairs(generated_log, "PANEL_LOCAL")}, local)
    same("TUI 实际分派", {("chat." + key, word) for key, word in pairs(tui_log, "TUI_LOCAL")}, local)
    for face, log in [("PANEL", generated_log), ("TUI", tui_log)]:
        assert list(records(log, face + "_REFRESH")) == ['{"provider":"fixture-match"}'], face
    excluded = {f"shell.slot.{n}" for n in range(1, 10)}
    defaults = {
        (a["id"], key.replace("mod+", "ctrl+"))
        for a in specs.values() if a["id"] not in excluded for key in a["default_keys"]
    }
    expected = defaults | {("shell.scheme", "alt+g"), ("shell.reconnect", "alt+r")}
    same("Panel 处理器", set(records(generated_log, 'PANEL_HANDLER')),
         {specs[action]['names'][0] for action, _ in local} - {'config', 'theme', 'cwd', 'tier', 'mode'})
    same("Panel 默认绑定", panel_bindings(generated_log, specs),
         {action for action, _ in defaults if action.startswith('shell.') or specs[action]['names'] or action == 'chat.expand'} | excluded)
    registered = panel_keys(generated_log, specs, "PANEL_REGISTER")
    fired = panel_keys(generated_log, specs, "PANEL_KEY")
    same("Panel 回调缺注册", fired - registered, set())
    same("Panel 缺注册", expected - registered, set())
    same("Panel 缺按键效果", expected - fired, set())
    tui = pairs(tui_log, "TUI_KEY")
    context = pairs(tui_log, "TUI_CONTEXT")
    same("TUI 注册", pairs(tui_log, "TUI_REGISTER") | context, defaults)
    same("双端按键", tui, fired & expected)
    same("无名称的控制动作", {a["id"] for a in specs.values() if not a["names"]} - excluded,
         {i for i, _ in tui if not specs[i]["names"]})
    same("TUI 可改绑处理器", set(records(tui_log, "TUI_BINDABLE")) | {i for i, _ in context},
         {a["id"] for a in specs.values() if a["target"] == "local" and a["id"] not in excluded})
    return sorted(tui)


def check_parser(received, parsed):
    for face in ('TUI', 'PANEL'):
        expected = {}
        for word, row in received[face].items():
            if row['operation'] == 'mode':
                continue
            source, internal_id = row['target']
            tool = internal_id.removeprefix('builtin:') if source == 'builtin' else internal_id
            text = f"/{word} {row['args']}".rstrip()
            expected[text] = dict(id=internal_id, tool=tool, args=row['args'], member_visible=row['member_visible'])
        same(face + ' 解析请求', set(parsed[face]), set(expected))
        for text, target in expected.items():
            assert parsed[face][text] == target, (face, text, parsed[face][text], target)


def command_tree(snapshot):
    routes = {}
    for root in snapshot["commands"]:
        if not root.get("is_namespace"):
            routes[root["name"]] = root
        for child in root.get("children", []):
            routes[root["name"] + " " + child["name"]] = child
    return routes


def identity(entry):
    if not entry:
        return None
    return (entry.get("source_type", "builtin"), entry.get("internal_id", entry["name"]))


def receiver_routes(owner, member, tui, panel):
    # Resolve only wire data against commands.list's tree. The client action
    # table is the independent oracle, never an input to the fixture router.
    tree, limited = command_tree(owner), command_tree(member)
    expected = {name: a for a in owner["actions"] if a["id"].startswith("rpc:")
                and a["id"] != "rpc:builtin:thinking.select" for name in a["names"]}
    allowed = {name: a["target"]["authorized"] for a in member["actions"] if a["id"].startswith("rpc:") for name in a["names"]}
    result = {}
    for face, log, turn, field in [("PANEL", panel, "chat.send", "message"), ("TUI", tui, "agent.run", "input")]:
        rows = {}
        for raw in records(log, face + "_RECEIVED"):
            method, params = json.loads(raw)
            assert params["session_key"] == "s-1", (face, params)
            if method == "sessions.patch":
                word = params["metadata"]["session_mode"]
                assert tree[word]["mode_action"] == {"kind": "set", "id": word}
                args = ""
            else:
                assert method == turn and params[field].startswith("/"), (face, method, params)
                text = params[field][1:]
                root, _, tail = text.partition(" ")
                child = root + " " + tail.partition(" ")[0]
                word = child if child in tree else root
                args = text[len(word):].strip()
                assert not tree[word].get("mode_action"), word
            assert word in expected and word not in rows, (face, word)
            target = expected[word]["target"]["authorized"]
            actual = identity(tree[word])
            assert actual == (target["source"], target["internal_id"]), (face, word, actual, target)
            assert expected[word]["id"] == "rpc:" + ":".join(actual), word
            visible = identity(limited.get(word)) == actual
            assert visible == (allowed.get(word) == target), (face, word, visible)
            rows[word] = dict(target=actual, args=args, session=params["session_key"],
                              operation="mode" if method == "sessions.patch" else "turn", member_visible=visible)
        same(face + " 接收目标", set(rows), set(expected))
        result[face] = rows
    assert result["TUI"] == result["PANEL"]
    return result
