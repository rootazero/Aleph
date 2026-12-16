"""把实时的授权目录送入 NSH 的真实聊天组件，所有业务调用只到本地拒绝夹具。"""

import json
import os
import subprocess
import tempfile
from pathlib import Path

PANEL = Path("interfaces/panel")

SPEC = """
import { shellCommands, menuCommands, deviceActions } from "./shell/commands";
const liveCatalog = CATALOG;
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
  const menu = menuCommands({ slots: [{ state: "live", key: "chat", renderer: "tsx" }, { state: "unavailable", key: "removed", renderer: "tsx" }],
    tabs: [], revision: 1, projectGeneration: 0, voiceAvailable: false, layout: { order: ["chat"], hidden: [], active: "chat" },
    stored: "", repair: null, projectionError: null }, key => seen.push(key));
  expect(menu.map(c => c.id)).toEqual(["open:chat"]);
  menu[0].run();
  expect(seen).toEqual(["chat"]);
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
    const text = `/${word}${mode ? "" : " probe"}`;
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
    ) as temp:
        source = (PANEL / "App.test.tsx").read_text()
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
            "saved focus-filter shortcuts keep their identifier",
            "Chat activity visible receipt keeps offscreen and unmatched results unread",
            "Dashboard disconnect uses the current Host and can reconnect",
        ]:
            assert source.count(title) == 1, title
            source = source.replace(title, "action_dispatch " + title)
        temp.write(source + spec)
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
    lines = log.read_text().splitlines()
    for action, word, _ in cases:
        assert any(
            line.startswith("✓") and f"action_dispatch {action} {word} (" in line
            for line in lines
        ), word
    return {(a, word) for a, word, _ in cases}
