import { expect, test } from "nsh/test";
import { createPanelI18n } from "../../i18n";
import { createChatSends, createSdk, type ShellAccess } from "../../shell/sdk";
import { isCurrent, retryDelay, retryMessage, statusLabel, type ViewToken } from "./selection";

test("worktree_switch_drops_late_reply", () => {
  const before: ViewToken = { connection: {}, subject: "owner", project: "p", tree: "A", generation: 1 };
  expect(isCurrent(before, { ...before })).toBe(true);
  for (const change of [{ connection: {} }, { subject: "member" }, { project: "q" }, { tree: "B" },
    { tree: "B", generation: 2 }, { tree: "A", generation: 3 }]) {
    const after = { ...before, ...change };
    expect(isCurrent(before, after)).toBe(false);
  }
});

test("worktree_refresh_respects_core_delay", () => {
  expect(retryDelay({ code: -32002, data: { retry_after_ms: 51000 } })).toBe(51000);
  expect(retryDelay({ code: -32002 })).toBe(60000);
  expect(retryDelay({ code: -32031 })).toBe(0);
});

test("worktree_chat_rejects_room_and_sibling_targets_and_drops_late_ack", async () => {
  let generation = 1;
  const sent: unknown[] = [];
  let acknowledge = () => {};
  const shell = {
    ...createChatSends(() => 1, () => true, () => {}),
    generation: () => 1,
    connection: () => ({ state: "connected" }),
    rpc(method: string, params: unknown) {
      sent.push([method, params]);
      return new Promise(resolve => { acknowledge = () => resolve({ session_key: "s", run_id: "r" }); });
    },
  } as unknown as ShellAccess;
  const chat = createSdk("aleph:chat", 1, shell, {
    room_project_id: "project", worktree_id: "A", session_key: "s", roomGeneration: 1, current: () => generation === 1,
  });
  const target = { session_key: "s", worktree_id: "A" };
  expect(chat.intent()).toEqual(target);
  for (const change of [{ session_key: "other" }, { worktree_id: "B" }, { project_id: "project" }]) {
    expect(await chat.sendChat({ ...target, ...change }).then(() => false, () => true)).toBe(true);
  }
  expect(sent).toEqual([]);
  const pending = chat.sendChat(target);
  expect(sent).toEqual([["chat.send", target]]);
  generation = 3;
  acknowledge();
  expect(await pending.catch((error: Error) => error.message)).toBe("disposed");
  expect(chat.intent()).toBe(null);
  chat.dispose();
});

test("Worktree Chat reads and updates the Shell composer used by its send lease", () => {
  let text = "restored";
  const shell = {
    generation: () => 1, connection: () => ({ state: "connected" }),
    chatComposer: () => ({ text, files: [] }),
    rememberChatComposer: (_: string, state: { text: string }) => { text = state.text; },
  } as unknown as ShellAccess;
  const sdk = createSdk("aleph:chat", 1, shell, {
    room_project_id: "p", worktree_id: "a", session_key: "s", roomGeneration: 0, current: () => true,
  });
  expect(sdk.chatComposer("s")?.text).toBe("restored");
  sdk.rememberChatComposer("s", { text: "edited", files: [] });
  sdk.rememberChatComposer("other", { text: "wrong", files: [] });
  expect(text).toBe("edited");
  sdk.dispose();
});

test("Worktree status and pending retry follow the Panel locale and preserve unknown states", () => {
  const { t, setGatewayLanguage } = createPanelI18n(() => "en");
  const retry = retryMessage(1001);
  expect(statusLabel("approval", t)).toBe("Awaiting approval");
  expect(t(retry)).toBe("Rate limited. Automatic retry in 2s");
  setGatewayLanguage("zh");
  expect(statusLabel("approval", t)).toBe("等待批准");
  expect(statusLabel("unknown_state", t)).toBe("unknown_state");
  expect(t(retry)).toBe("请求过于频繁，稍后自动刷新 2s");
  setGatewayLanguage(null);
  expect(statusLabel("approval", t)).toBe("Awaiting approval");
});
