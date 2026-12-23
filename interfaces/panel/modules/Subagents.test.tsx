import { expect, open, test } from "nsh/test";

const CONNECTED = { state: "connected", endpoint: "https://aleph.test", subject: "0123456789abcdef0123456789abcdef", pairing: false };
const node = {
  node_id: "root", parent_id: null, root_session: "session-a", task: "Inspect latency",
  lifecycle: "running", tool_count: 3, started_at_ms: 1, elapsed_ms: 74000, depth: 1,
  model: "fixture-model", last_tool: "read", last_activity: "tool_called", total_tokens: 2340,
  result_preview: "Latency evidence", child_session: "child-a",
};
type Method = (params: unknown) => unknown;
async function openSubagents(methods: Record<string, Method>, width = 1440, chinese = false) {
  const calls: { method: string; params: unknown }[] = [];
  const app = await open("../App.tsx", {
    platform: "linux", locale: "en-US", width, height: 1400,
    storage: { [`aleph.panel.layout.v1:${CONNECTED.endpoint}:${CONNECTED.subject}`]: JSON.stringify({
      version: 1, order: [], hidden: [], active: { plugin_id: "aleph", tab_id: "overview" },
    }) },
    host: { handlers: {
      "aleph.connection": () => CONNECTED,
      "aleph.rpc": async ({ method, params }: { method: string; params: unknown }) => {
        calls.push({ method, params });
        if (method === "health") return { result: { status: "healthy" } };
        if (method === "general_config.get") return { result: { language: chinese ? "zh-CN" : null } };
        if (method === "panel.capabilities.snapshot") return { result: { revision: 1, declarations: [], project_context: { project_id: null, generation: 0 } } };
        if (method === "sessions.list") return { result: { sessions: [{ key: "session-a", label: "Latency conversation" }] } };
        const handler = methods[method];
        try { return handler ? { result: await handler(params) } : { error: { code: -32601, message: "fixture RPC unavailable" } }; }
        catch (error) { return { error: { code: error instanceof Error && error.message === "Forbidden" ? -32000 : -32001, message: String(error) } }; }
      },
    } },
  });
  await app.waitFor(chinese ? "Gateway 状态：healthy" : "Gateway: healthy");
  const section = chinese ? "label:子 Agent" : "label:Open subagents";
  const menu = chinese ? "仪表盘菜单" : "Dashboard menu";
  if (!app.shows(section) && app.shows(menu)) await app.press(menu);
  await app.waitFor(section);
  await app.press(section);
  return { app, calls, reads: () => calls.filter((call) => call.method === "chat.history") };
}

test("Subagents restores lifecycle symbols, historical row metadata and Rust depth distribution", async () => {
  const states = ["running", "completed", "failed", "cancelled", "timed_out"];
  const { app, reads } = await openSubagents({ "subagent.tree": () => ({ nodes: states.map((lifecycle, index) => ({
    ...node, node_id: `node-${index}`, task: `Work ${lifecycle}`, lifecycle,
  })) }) });
  await app.waitFor("Work timed_out");
  for (const glyph of ["●", "✓", "✗", "⊘", "⌛"]) expect(app.shows(`text:${glyph}`)).toBe(true);
  expect(app.shows("fixture-model · 2.3k tokens · 1m 14s")).toBe(true);
  expect(app.shows("Latest tool · read")).toBe(true);
  expect(app.shows("→ Latency evidence")).toBe(true);
  expect(app.shows("label:Agent depth distribution")).toBe(true);
  expect(reads().length).toBe(0);
  await app.press("label:Show subagent details · Work running");
  await app.waitFor("Model · fixture-model");
  expect(app.shows("id:subagents-list")).toBe(true);
  expect(app.shows("id:subagents-detail")).toBe(true);
  expect(reads().length).toBe(0);
});

test("Subagents separates branch expansion from selection and invalidates a hidden descendant", async () => {
  const child = { ...node, node_id: "child", parent_id: "root", depth: 2, task: "Nested inspection", lifecycle: "completed" };
  const { app, reads } = await openSubagents({ "subagent.tree": () => ({ nodes: [node, child] }) });
  await app.waitFor(child.task);
  expect(app.shows("text:└─")).toBe(true);
  expect(app.shows("2 agents in branch")).toBe(true);
  await app.press("label:Show subagent details · Nested inspection");
  await app.waitFor("Open transcript");
  await app.press("label:Collapse branch · Inspect latency");
  expect(app.shows("id:subagents-detail")).toBe(false);
  expect(app.shows(child.task)).toBe(false);
  await app.press("label:Expand branch · Inspect latency");
  await app.waitFor(child.task);
  expect(app.shows("id:subagents-detail")).toBe(false);
  expect(reads().length).toBe(0);
});

test("Subagents keeps selected progress and rename updates without rereading a transcript", async () => {
  let current = { ...node, last_activity: "llm_thinking" };
  const { app, reads } = await openSubagents({
    "subagent.tree": () => ({ nodes: [current] }),
    "chat.history": () => ({ session_key: "child-a", messages: [{ role: "assistant", content: "Child evidence" }] }),
  });
  await app.waitFor(node.task);
  await app.press(`label:Show subagent details · ${node.task}`);
  expect(reads().length).toBe(0);
  await app.press("Open transcript");
  await app.waitFor("Child evidence");
  expect(reads()[0].params).toEqual({ session_key: "child-a", limit: 50 });
  expect(app.shows("Thinking…")).toBe(true);
  current = { ...current, lifecycle: "completed", tool_count: 8, result_preview: "New result" };
  await app.host.send("aleph.event", { topic: "run.subagent_tree", data: {} });
  await app.waitFor("New result");
  expect(app.shows("Thinking…")).toBe(false);
  expect(app.shows("Latest tool · read")).toBe(true);
  await app.host.send("aleph.event", { topic: "stream.session_updated", data: { session_key: "session-a" } });
  await app.waitFor("Child evidence");
  await app.press("Duration");
  await app.waitFor("Child evidence");
  expect(reads().length).toBe(1);
  await app.press("Failed");
  await app.waitFor("No subagents match this filter.");
  expect(app.shows("id:subagents-detail")).toBe(false);
  expect(app.shows("Child evidence")).toBe(false);
});

test("Subagents compact Back restores focus and ArrowRight reaches the child", async () => {
  const child = { ...node, node_id: "child", parent_id: node.node_id, depth: 2, task: "Nested inspection", model: "nested-model" };
  const { app } = await openSubagents({ "subagent.tree": () => ({ nodes: [node, child] }) }, 390);
  await app.waitFor(node.task);
  await app.press(`label:Show subagent details · ${node.task}`);
  await app.waitFor("Back to subagents");
  expect(app.shows("id:subagents-list")).toBe(false);
  await app.press("Back to subagents");
  await app.waitFor(`label:Show subagent details · ${node.task}`);
  await app.keyboard.press("right");
  await app.keyboard.press("Enter");
  await app.waitFor("Model · nested-model");
});

test("i18n_subagent_errors_switch Subagents distinguishes missing child, empty history, failure and denied retry", async () => {
  let current = { ...node, child_session: null as string | null };
  let attempt = 0;
  const { app, reads } = await openSubagents({
    "subagent.tree": () => ({ nodes: [current] }),
    "chat.history": () => {
      if (++attempt === 1) return { session_key: "child-a", messages: [] };
      throw new Error(attempt === 2 ? "Unavailable" : "Forbidden");
    },
  });
  await app.waitFor(node.task);
  await app.press(`label:Show subagent details · ${node.task}`);
  await app.waitFor("No child session was recorded.");
  expect(app.shows("Open transcript")).toBe(false);
  expect(reads().length).toBe(0);
  current = { ...current, child_session: "child-a" };
  await app.host.send("aleph.event", { topic: "run.subagent_tree", data: {} });
  await app.press("Open transcript");
  await app.waitFor("No text in the child transcript.");
  await app.press("Refresh transcript");
  await app.waitFor("Child transcript could not be loaded.");
  await app.press("Refresh transcript");
  await app.waitFor("This account cannot read the child transcript.");
  await app.setLocaleSettings({ languages: ["zh-CN"] });
  await app.waitFor("当前账号无权读取子会话记录。");
  await app.setLocaleSettings({ languages: ["en-US"] });
  await app.waitFor("This account cannot read the child transcript.");
  expect(reads().length).toBe(3);
});

test("Subagents fences a pending transcript after session replacement and node removal", async () => {
  let current = { ...node };
  let finish!: (value: unknown) => void;
  const held = new Promise((resolve) => { finish = resolve; });
  const { app, reads } = await openSubagents({
    "subagent.tree": () => ({ nodes: [current] }),
    "chat.history": () => held,
  });
  await app.waitFor(node.task);
  await app.press(`label:Show subagent details · ${node.task}`);
  const load = app.press("Open transcript");
  await app.waitUntil(() => reads().length === 1);
  await app.waitFor("Loading child transcript…");
  current = { ...current, child_session: "child-b" };
  const refresh = app.host.send("aleph.event", { topic: "run.subagent_tree", data: {} });
  await app.waitFor("Open transcript");
  finish({ session_key: "child-a", messages: [{ role: "assistant", content: "Stale child reply" }] });
  await load;
  await refresh;
  await app.press("Refresh subagents");
  expect(app.shows("Stale child reply")).toBe(false);
  expect(reads().length).toBe(1);
  current = { ...current, root_session: "session-b" };
  await app.host.send("aleph.event", { topic: "run.subagent_tree", data: {} });
  await app.waitFor("text:session-b");
  expect(app.shows("id:subagents-detail")).toBe(false);
});


test("Subagents localizes compact detail and preserves selection when resizing", async () => {
  const { app, reads } = await openSubagents({ "subagent.tree": () => ({ nodes: [node] }) }, 1440, true);
  await app.waitFor(node.task);
  await app.press(`label:查看子 Agent 详情 · ${node.task}`);
  await app.waitFor("打开会话记录");
  await app.setViewport(390, 1000);
  await app.waitFor("返回子 Agent 列表");
  expect(app.shows("id:subagents-list")).toBe(false);
  await app.setViewport(1440, 1000);
  await app.waitFor("id:subagents-list");
  expect(app.shows("id:subagents-detail")).toBe(true);
  expect(reads().length).toBe(0);
});


test("Subagents drops pending transcript replies across module cleanup and SDK replacement", async () => {
  for (const replaceSdk of [false, true]) {
    let finish!: (value: unknown) => void;
    const held = new Promise((resolve) => { finish = resolve; });
    const { app, reads } = await openSubagents({
      "subagent.tree": () => ({ nodes: [node] }),
      "chat.history": () => held,
    });
    await app.waitFor(node.task);
    await app.press(`label:Show subagent details · ${node.task}`);
    const load = app.press("Open transcript");
    await app.waitUntil(() => reads().length === 1);
    await app.waitFor("Loading child transcript…");
    const leave = replaceSdk
      ? app.host.send("aleph.connection", { state: "unavailable", endpoint: CONNECTED.endpoint, subject: null, pairing: true })
      : app.press("label:Open usage");
    await app.waitUntil(() => !app.shows("id:subagents-detail"));
    finish({ session_key: "child-a", messages: [{ role: "assistant", content: "Reply from an old mount" }] });
    await load;
    await leave;
    if (replaceSdk) {
      await app.host.send("aleph.connection", CONNECTED);
      await app.waitFor("Gateway: healthy");
    }
    await app.press("label:Open subagents");
    await app.waitFor(node.task);
    expect(app.shows("Reply from an old mount")).toBe(false);
    expect(app.shows("id:subagents-detail")).toBe(false);
    expect(reads().length).toBe(1);
  }
});

test("i18n_subagent_errors_switch keeps the tree refusal visible", async () => {
  const { app } = await openSubagents({ "subagent.tree": () => { throw new Error("Forbidden"); } });
  await app.waitFor("Subagents are unavailable for this account.");
  await app.setLocaleSettings({ languages: ["zh-CN"] });
  await app.waitFor("当前账号无权查看子 Agent。");
  await app.setLocaleSettings({ languages: ["en-US"] });
  await app.waitFor("Subagents are unavailable for this account.");
});
