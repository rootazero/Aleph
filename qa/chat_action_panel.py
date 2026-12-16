"""把实时的授权目录送入 NSH 的真实聊天组件，所有业务调用只到本地拒绝夹具。"""

import json
import os
import re
import shutil
import subprocess
import tempfile
from pathlib import Path

PANEL = Path("interfaces/panel")

SPEC = """
import { shellCommands, menuCommands, deviceActions, resolveKeys } from "./shell/commands";
const liveCatalog = CATALOG;
test("action_dispatch observed registered commands in Shortcuts", async () => {
  const app = await openChat(chatGateway().handlers);
  await app.keyboard.press("mod+,");
  await app.press("label:Settings page: Shortcuts");
  await app.waitFor("label:Shortcut for Stop reply");
  const labels = app.texts().flatMap((text, i, rows) => text === "Record shortcut" ? [rows[i - 2]] : []);
  const expected = deviceActions.filter(a => a.names.length).map(a => a.id === "chat.sessions" ? "Find conversation" : a.id === "chat.stop" ? "Stop reply" : `/${a.names[0]}`);
  const shell = shellCommands({focusFilter() {}, settings() {}, toggleScheme() {}, reconnect() {}, openSlot() {}}, false, false);
  expect(labels.filter(label => !label.startsWith("Open ") || label.startsWith("Open menu entry ")).sort()).toEqual(
    [...expected, ...shell.map(c => c.label), "Toggle tool groups"].sort());
  expect(labels.includes("Open Chat")).toBe(true);
  expect(labels.includes("Open Notes")).toBe(true);
  const editable = [ ...shell.map(c => [c.id,c.label]),
    ...deviceActions.filter(a => a.names.length && a.default_keys.length).map(a => a.id === "chat.sessions"
      ? ["aleph:chat/find-conversation", "Find conversation"] : [`aleph:chat/${a.names[0]}`,`/${a.names[0]}`]),
    ["aleph:chat/expand", "Toggle tool groups"] ];
  for (const [id,label] of editable) {
    const saved = async () => JSON.parse((await app.storage())[PREFS_KEY] ?? "{}").keybindings?.[id];
    const editor = `label:Shortcut for ${label}`;
    await app.press(`label:Record shortcut for ${label}`);
    await app.keyboard.press("escape");
    expect(await saved()).toBeUndefined();
    await app.type(editor, id === "shell.palette" ? "mod+," : "mod+k");
    await app.submit(editor);
    expect(await saved()).toBeUndefined();
    await app.clear(editor);
    await app.type(editor,"alt+g");
    await app.submit(editor);
    expect(await saved()).toEqual({key:"alt+g"});
    await app.press(`label:Clear shortcut for ${label}`);
    expect(await saved()).toBe("cleared");
    await app.press(`label:Reset shortcut for ${label}`);
    expect(await saved()).toBeUndefined();
  }
  for (const c of shell) {
    const resolve = (binding?: "cleared" | {key: string}) => resolveKeys(shell, JSON.stringify({version:1, keybindings:binding ? {[c.id]:binding} : {}})).find(r => r.id === c.id)!;
    const original = resolve();
    expect(resolve({key:"alt+g"}).source).toBe("user");
    expect(resolve("cleared").key).toBe(null);
    expect(resolve()).toEqual(original);
  }
});
test("action_dispatch stale alias and rebound key reject same-name plugin replacement", async () => {
  let target = "plugin.first";
  const app = await openChat(chatGateway({
    "commands.list": () => ({ commands: ["sample-plugin", "alias-plugin"].map(name => ({name, source_type:"plugin", internal_id:target, hint:"Example"})) }),
  }).handlers, { storage: { [PREFS_KEY]: JSON.stringify({version:1,keybindings:{"aleph:chat/rpc:plugin:plugin.first":{key:"mod+j"}}}) } });
  await app.type("label:Message", "/alias-p");
  await app.press("label:/alias-plugin");
  target = "plugin.replacement";
  await app.submit("label:Message");
  await app.waitFor("Unavailable command /alias-plugin");
  await app.clear("label:Message");
  await app.keyboard.press("mod+j");
  expect(rpcCalls(app,"chat.send")).toBe(0);
});
test("action_dispatch keyboard and IME ownership exclude global handlers", async () => {
  const app = await openChat(chatGateway(thinkingFixture()).handlers);
  await app.compose("label:Message", "nihao");
  for (const key of ["ctrl+d", "ctrl+p", "ctrl+j", "f1", "shift+tab"]) await app.keyboard.press(key);
  await app.compose("label:Message", "");
  expect(rpcCalls(app,"sessions.patch")).toBe(0);
  expect(rpcCalls(app,"chat.send")).toBe(0);
  expect(app.host.calls().filter(c => c.name === "aleph.disconnect")).toHaveLength(0);
  await app.press("label:Choose reasoning depth");
  await app.waitFor("label:Reasoning High");
  for (const key of ["ctrl+d", "ctrl+p", "ctrl+j", "f1"]) await app.keyboard.press(key);
  await app.keyboard.press("escape");
  expect(app.value("label:Message")).toBe("");
  expect(app.host.calls().filter(c => c.name === "aleph.disconnect")).toHaveLength(0);
  expect(rpcCalls(app,"chat.abort")).toBe(0);
});
test("action_dispatch macOS focused input owns printable Option chords", async () => {
  const app = await openChat({ ...chatGateway().handlers, "aleph.disconnect": () => null }, {
    platform: "macos", storage: { [PREFS_KEY]: JSON.stringify({version:1, keybindings:{"aleph:chat/quit":{key:"alt+g"}}}) },
  });
  await app.type("label:Message", "x");
  await app.clear("label:Message");
  await app.keyboard.press("alt+g");
  expect(app.host.calls().filter(c => c.name === "aleph.disconnect")).toHaveLength(0);
  await app.clear("label:Message");
  await app.type("label:Message", "/quit");
  await app.submit("label:Message");
  await app.waitUntil(() => app.host.calls().filter(c => c.name === "aleph.disconnect").length === 1);
});
test("action_dispatch rebound scheme and reconnect", async () => {
  const app = await openPanel({ host: { handlers: { ...gateway(), "aleph.windowScheme": () => null } },
    storage: { [LAYOUT_KEY]: OVERVIEW_LAYOUT, [PREFS_KEY]: JSON.stringify({version:1,keybindings:{"shell.scheme":{key:"alt+g"},"shell.reconnect":{key:"alt+r"}}}) } });
  await app.waitFor("Gateway: healthy");
  const calls = (name: string) => app.host.calls().filter(c => c.name === name);
  const before = calls("aleph.windowScheme").length;
  await app.keyboard.press("alt+g");
  await app.waitUntil(() => calls("aleph.windowScheme").length === before + 1);
  await app.keyboard.press("alt+r");
  await app.waitUntil(() => calls("aleph.connect").length === 1);
});
for (const web of [false, true]) test(`action_dispatch shell callbacks web=${web}`, () => {
  const seen: string[] = [];
  const commands = shellCommands({
    focusFilter: () => seen.push("shell.palette"), settings: () => seen.push("shell.settings"),
    toggleScheme: () => seen.push("shell.scheme"), reconnect: () => seen.push("shell.reconnect"),
    openSlot: n => seen.push(`shell.slot.${n + 1}`),
  }, web, false);
  const slots = liveCatalog.actions.filter(a => a.id.startsWith("shell."));
  expect(commands.map(c => c.id).sort()).toEqual(slots.map(a => a.id).sort());
  for (const command of commands) {
    const slot = slots.find(s => s.id === command.id)!;
    expect(command.defaultKey ?? null).toBe(web && command.id.startsWith("shell.slot.") ? null : slot.default_keys[0] ?? null);
    command.run();
    expect(seen.pop()).toBe(command.id);
  }
  const available = Array.from({length:9}, (_,index) => `module${index + 1}`);
  const menu = menuCommands({ slots: [{ state: "unavailable", key: "removed", renderer: "tsx" },
    ...available.map(key => ({state:"live" as const, key, renderer:"tsx" as const}))],
    tabs: [], revision: 1, projectGeneration: 0, voiceAvailable: false, layout: { order: available, hidden: [], active: available[0] },
    stored: "", repair: null, projectionError: null }, key => seen.push(key));
  expect(menu.map(c => c.id)).toEqual(available.map(key => `open:${key}`));
  for (const [n,entry] of menu.entries()) {
    entry.run();
    expect(seen.pop()).toBe(available[n]);
  }
  expect(deviceActions.map(a => a.id).sort()).toEqual(liveCatalog.actions.filter(a => a.target === "local").map(a => a.id).sort());
});
test("action_dispatch grouped tools respond to the registered chord", async () => {
  const app = await openChat(chatGateway().handlers);
  await app.type("label:Message", "Read both files");
  await app.press("Send");
  await app.waitFor("Stop");
  for (const id of [1, 2]) {
    await app.host.send("aleph.event", toolEvent({ tool_call_id: `r-${id}`, change: { kind: "started", display_name: "Read", args_text: `file${id}` } }, id));
  }
  await app.waitFor("▸ Explored 2 calls");
  await app.keyboard.press("ctrl+o");
  await app.waitFor("▾ Explored 2 calls");
  await app.keyboard.press("ctrl+o");
  await app.waitFor("▸ Explored 2 calls");
  expect(rpcCalls(app, "chat.send")).toBe(1);
});
for (const text of ["/btw probe", "/btw promote"]) test(`action_dispatch special ${text}`, async () => {
  const app = await openChat(chatGateway({
    "commands.list": () => liveCatalog,
    "chat.send": () => { throw new Error("fixture denied"); },
  }).handlers);
  await app.type("label:Message", text);
  await app.press("Send");
  expect(rpcParams(app, "chat.send")[0].message).toBe(text);
  expect(rpcParams(app, "chat.send")[0].session_key).toBe("s-1");
  await app.waitFor("A send may have reached Aleph. Check Sessions before sending again.");
});
for (const [id, word, mode] of CASES as [string, string, boolean][]) {
  test(`action_dispatch ${id} ${word}`, async () => {
    const fail = () => { throw new Error("fixture denied"); };
    const app = await openChat(chatGateway({
      "commands.list": () => liveCatalog,
      "config.get_tool_permissions": () => ({ mode: "auto", modes: ["auto", "chat", "code", "work", "design"].map(id => ({ id })) }),
      "chat.history": () => ({ session_key: "s-1", session: { mode: null }, messages: [{role:"assistant", content:"Earlier answer"}] }),
      "chat.send": fail, "sessions.patch": fail,
    }).handlers);
    const spec = liveCatalog.actions.find(a => a.id === id)!;
    expect(spec.contexts).toEqual(["chat"]);
    const examples: Record<string, string> = { "[topic]": " release review", "<skill-id>": " fixture.skill", "[on|off|status]": " status", "<objective>": " review release notes", "<report-id>": " fixture-42" };
    const text = `/${word}${examples[spec.argument_hint ?? ""] ?? ""}`;
    await app.type("label:Message", text);
    await app.press("Send");
    const method = mode ? "sessions.patch" : "chat.send";
    const sent = rpcParams(app, method);
    expect(sent).toHaveLength(1);
    expect(sent[0].session_key).toBe("s-1");
    if (!mode) {
      expect(sent[0].message).toBe(text);
    } else {
      expect((sent[0].metadata as { session_mode: string }).session_mode).toBe(word);
    }
    await app.waitFor(mode ? "Could not confirm the conversation’s mode." : "A send may have reached Aleph. Check Sessions before sending again.");
    console.log("PANEL_RECEIVED", JSON.stringify([method, sent[0]]));
    console.log("PANEL_EFFECT", JSON.stringify([id, word, mode ? text : sent[0].message, mode ? method : "turn", sent[0].session_key]));
    if (mode) return;
    const accepted = await openChat(chatGateway({ "commands.list": () => liveCatalog }).handlers);
    await accepted.type("label:Message", text);
    await accepted.press("Send");
    await accepted.waitFor("Aleph · replying");
    expect(rpcParams(accepted, "chat.send")[0].message).toBe(text);
    expect(accepted.value("label:Message")).toBe("");
  });
}
"""


BYPASS_TESTS = r'''
test("action_dispatch unknown extra reaches the normal message path", async () => {
  const app = await openChat(chatGateway({"commands.list": () => ({commands: []})}).handlers);
  await app.type("label:Message", "/extra");
  await app.press("Send");
  await app.waitUntil(() => rpcCalls(app, "chat.send") === 1);
  expect(rpcParams(app, "chat.send")[0]?.message).toBe("/extra");
});
test("action_dispatch resume never opens a new turn", async () => {
  const app = await openChat(chatGateway().handlers);
  await app.type("label:Message", "/resume");
  await app.press("Send");
  expect(rpcCalls(app, "chat.send")).toBe(0);
  await app.waitFor("label:Search conversations");
});
test("action_dispatch ctrl+y cannot submit a draft", async () => {
  const app = await openChat(chatGateway().handlers);
  await app.type("label:Message", "keep this draft");
  await app.keyboard.press("ctrl+y");
  expect(rpcCalls(app, "chat.send")).toBe(0);
  expect(app.value("label:Message")).toBe("keep this draft");
});
'''


def unknown_tests(directory, snapshot):
    # Source literals only supply candidate inputs. Acceptance depends on what
    # the mounted composer sends, including branches outside the catalog.
    known = {"/" + word for a in snapshot["actions"] for word in a["names"]}
    words = {
        token for path in chat_modules(directory) for quote in ('"', "'", '`')
        for token in path.read_text().split(quote)
        if token.startswith('/') and token[1:].replace('-', '').replace('_', '').isalnum()
    }
    return '''
for (const word of WORDS) test(`action_dispatch unknown ${word}`, async () => {
  const app = await openChat(chatGateway({"commands.list": () => ({commands: []})}).handlers);
  await app.type("label:Message", word);
  await app.press("Send");
  expect(rpcParams(app, "chat.send").map(call => call.message)).toEqual([word]);
});
'''.replace('WORDS', json.dumps(sorted(words - known)))


KEY_TRACE = '''
function traceBind(key: any, callback: any, options?: any) {
  const wrap = (raw: string, fn: any) => {
    const [chord, id] = raw.split("|");
    if (!chord.includes("+") && !/^f[0-9]+$/i.test(chord)) return [chord, fn];
    console.log("PANEL_REGISTER", id ?? "unowned", chord);
    return [chord, (...args: any[]) => {
      console.log("PANEL_KEY", id ?? "unowned", chord);
      return fn(...args);
    }];
  };
  if (typeof key === "string") {
    const [chord, run] = wrap(key, callback);
    return keymap.bind(chord, run, options);
  }
  return keymap.bind(Object.fromEntries(Object.entries(key).map(([k, fn]) => wrap(k, fn))), callback);
}
'''


def chat_modules(directory):
    yield directory / 'modules/Chat.tsx'
    yield from (directory / 'modules/chat').rglob('*.ts*')


def trace_keys(directory):
    for path in chat_modules(directory):
        source = path.read_text()
        if 'keymap.bind(' not in source:
            continue
        source = source.replace('keymap.bind(', 'traceBind(')
        if 'defaultKey(' in source:
            source = source.replace('traceBind(defaultKey(', 'traceBind(tagKey(').replace('[defaultKey(', '[tagKey(')
            source += '\nfunction tagKey(id: string) { return defaultKey(id) + "|" + id; }\n'
        path.write_text(source + KEY_TRACE)
    path = directory / 'shell/commands.ts'
    anchor = 'unbinders.push(keymap.bind(entry.key, () => { if (active) command.run(); }));'
    source = path.read_text()
    assert source.count(anchor) == 1
    path.write_text(source.replace(anchor, '''
      const chord = entry.key;
      console.log("PANEL_BINDING", command.id, command.defaultKey ?? "-", entry.source, chord);
      console.log("PANEL_REGISTER", command.id, chord);
      unbinders.push(keymap.bind(chord, () => {
        if (active) {
          console.log("PANEL_KEY", command.id, chord);
          command.run();
        }
      }));'''))


def instrument_panel(directory):
    # Preserve the production module graph and host capabilities. Only the test
    # copy emits traces, and only for the synthetic inputs of this fixture.
    for name in ["modules", "shell", "ui", "web"]:
        shutil.copytree(PANEL / name, directory / name, ignore=shutil.ignore_patterns("target", "node_modules", "dist", "*.test.*"))
    for name in ["theme.json", "App.tsx"]:
        shutil.copy(PANEL / name, directory)
    config = json.loads((PANEL / "nsh.json").read_text())
    config["rust"] = ".."
    (directory / "nsh.json").write_text(json.dumps(config))
    path = directory / "modules/Chat.tsx"
    text = path.read_text()
    for anchor, trace in [
        ('if (appearance) {', 'console.log("PANEL_LOCAL", input.trim().split(/\\s/)[0].slice(1).toLowerCase(), "chat." + input.trim().split(/\\s/)[0].slice(1).toLowerCase());'),
        ('const row = result.providers.find(item => item.provider === current.selected);', 'console.log("PANEL_REFRESH", JSON.stringify({provider: current.selected}));'),
        ('if (cwdArgument !== null) {', 'console.log("PANEL_LOCAL cwd chat.cwd");'),
        ('if (tier) return runTierCommand(tier[1]);', None),
        ('const command = parseModeCommand(text);', 'if (command) console.log("PANEL_LOCAL mode chat.mode");'),
        ('actionPending = true;\n      const session = sessionKey();', 'console.log("PANEL_LOCAL", word, action.id);'),
        ('const mode = entry?.mode_action;', '''if (entry) {
          const leaf = selectedChild ?? entry;
          console.log("PANEL_RPC", `rpc:${leaf.source_type ?? "builtin"}:${leaf.internal_id ?? leaf.name}`, selectedChild ? `${entry.name} ${selectedChild.name}` : entry.name);
        }'''),
    ]:
        assert text.count(anchor) == 1, anchor
        if trace is None:
            text = text.replace(anchor, 'if (tier) console.log("PANEL_LOCAL tier chat.tier");' + anchor)
        else:
            text = text.replace(anchor, anchor + '\n      ' + trace)
    callback = 'invoke: (method, params) => sdk.invoke(method, params), reload: () => load(),'
    assert text.count(callback) == 1
    text = text.replace(callback, '''invoke: (method, params) => {
            console.log("PANEL_CALL", JSON.stringify([text, method, params]));
            return sdk.invoke(method, params);
          }, reload: () => load(),''')
    path.write_text(text)
    actions = directory / 'modules/chat/chatActions.ts'
    source = actions.read_text()
    anchor = 'switch (name) {'
    assert source.count(anchor) == 1
    actions.write_text(source.replace(anchor, 'console.log("PANEL_HANDLER", name);\n  ' + anchor))


def exercise_panel(snapshot, output, limit=None):
    modes = {item["name"] for item in snapshot["commands"] if item.get("mode_action")}
    cases = [
        (a["id"], word, word in modes)
        for a in snapshot["actions"]
        if a["id"].startswith("rpc:") and a["id"] != "rpc:builtin:thinking.select"
        for word in a["names"]
    ]
    if limit:
        cases = cases[:limit] + [c for c in cases if c[2]][:1]
    spec = SPEC.replace("CATALOG", json.dumps(snapshot)).replace(
        "CASES", json.dumps(cases)
    )
    # NSH resolves test imports and host declarations relative to the module.
    with tempfile.NamedTemporaryFile(
        mode="w", dir=PANEL, prefix="ActionFixture", suffix=".test.tsx"
    ) as temp, tempfile.TemporaryDirectory(dir=PANEL, prefix="ActionProbe") as stage:
        directory = Path(stage)
        instrument_panel(directory)
        source = (PANEL / "App.test.tsx").read_text().replace('open("./App.tsx"', f'open("./{directory.name}/App.tsx"')
        source = source.replace("action_parity ", "action_dispatch action_parity ")
        # Run the established host scenarios as well as the catalog-driven calls.
        for title in [
            "appearance_config keeps the theme alias and interactive choices local",
            "desktop composer directory keeps bad commands out of chat and preserves rejected drafts",
            "compact Chat mode commands use Core choices and read back persisted changes",
            "execution tier commands retain refused drafts",
            "thinking_picker commands and selection",
            "thinking_picker keyboard selects once",
            "recording owns the keyboard until cancelled or saved",
            "a reserved override disables only itself",
            "conflicting shortcuts are shown",
            "find conversation keeps its desktop shortcut",
            "a module command can be rebound in Settings",
            "palette replacement focuses the visible pane on wide Web",
            "Web opens a DOM-ABI community tab in its isolated frame",
            "saved focus-filter shortcuts keep their identifier",
            "Chat activity visible receipt keeps offscreen and unmatched results unread",
            "Dashboard disconnect uses the current Host and can reconnect",
        ]:
            assert source.count(title) == 1, title
            source = source.replace(title, "action_dispatch " + title)
        # Replay the same assertions through user bindings in a fresh Panel.
        for title, bindings in [
            (
                "keyboard request and help",
                [("requests", "ctrl+p", "mod+g"), ("help", "f1", "mod+h")],
            ),
            ("keyboard preserves drafts", [("quit", "ctrl+d", "mod+g")]),
            ("grouped tools respond", [("expand", "ctrl+o", "alt+g")]),
        ]:
            case = (source + spec).split(title, 1)[1].split("\n});", 1)[0]
            prefs = {}
            for action, original, replacement in bindings:
                assert f'keyboard.press("{original}")' in case
                case = case.replace(
                    f'keyboard.press("{original}")', f'keyboard.press("{replacement}")'
                )
                prefs["aleph:chat/" + action] = {"key": replacement}
            case = case.replace("await openChat(", "await reboundChat(")
            case = case.replace(
                "const app =",
                "const reboundChat = (h: Parameters<typeof openChat>[0]) => openChat(h, {storage:{[PREFS_KEY]:JSON.stringify({version:1,keybindings:"
                + json.dumps(prefs)
                + "})}});\n  const app =",
                1,
            )
            spec += '\ntest("action_dispatch rebound ' + title + case + "\n});\n"
        trace_keys(directory)
        temp.write(source + spec + BYPASS_TESTS + unknown_tests(directory, snapshot))
        temp.flush()
        log = output / "panel-dispatch.log"
        with log.open("w") as stream:
            env = {k: v for k, v in os.environ.items() if k != "CARGO_TARGET_DIR"}
            subprocess.run(
                ["nsh", "test", temp.name, "--filter", "action_dispatch"],
                env=env,
                stdout=stream,
                stderr=subprocess.STDOUT,
                check=True,
            )
    observed = set(re.findall(r"PANEL_RPC (\S+) ([^\r\n]+)", log.read_text()))
    expected = {(a, word) for a, word, _ in cases}
    assert expected <= observed, expected - observed
    return expected & observed
