import { expect, open, test } from "nsh/test";
import { chartWindow, pan, previewPrice } from "./TradeChart";
import { budgetFor, prepare, confirm, sendTrade, type TradeProposal } from "./TradePanel";

const key = { session: "s", kind: "simulation" as const, id: "a" };
const base = { key, session_instance: "one", dataset_id: "sample", base_revision: "2", cursor: 3 };
const proposal: TradeProposal = { symbol: "AAA", side: "buy", type: "limit", quantity: "2", limit: "10" };

test("history is local", () => {
  const playhead = base.cursor;
  const bars = [1, 2, 3];
  const history = pan(bars.length, { end: null, count: 2 }, -1);
  expect(chartWindow([...bars, 4], history)).toEqual([1, 2]);
  const playheadAfterPan = base.cursor;
  expect(playheadAfterPan).toBe(playhead);
});

test("stale confirmation refuses", () => {
  const orders: unknown[] = [];
  const card = prepare(base, proposal);
  const ordersBeforeConfirm = orders.slice();
  expect(ordersBeforeConfirm).toHaveLength(0);
  for (const change of [{ cursor: 4 }, { base_revision: "3" }, { session_instance: "two" },
    { dataset_id: "other" }, { key: { ...key, session: "another" } }]) {
    confirm(card, { ...base, ...change }, request => orders.push(request));
  }
  const ordersAfterStaleConfirm = orders.slice();
  expect(ordersAfterStaleConfirm).toHaveLength(0);
  confirm(card, base, request => orders.push(request.command));
  expect(orders).toEqual([{ type: "place", symbol: "AAA", quantity: "2", kind: { kind: "limit_buy", limit: "10" } }]);
});

test("drag never submits", () => {
  const commandsDuringDrag: unknown[] = [];
  let limit = "";
  previewPrice(120, { low: 1, high: 3 }, price => { limit = price; });
  expect(limit).toBe("2");
  expect(commandsDuringDrag).toEqual([]);
});

test("exact market budget and invalid precision", () => {
  expect(budgetFor("0.00000001", "0.00000001")).toBe("0.0000000000000001");
  expect(budgetFor("9007199254740993.1", "2")).toBe("18014398509481986.2");
  expect(budgetFor("1.000000001", "2")).toBe("");
  expect(budgetFor("0", "2")).toBe("");
  expect(budgetFor("9999999999999999999999", "999999999999999")).toBe("");
});

test("unknown result reads original receipt once", async () => {
  const calls: string[] = [];
  const request = { ...base, request_id: "req", command: { type: "advance" } };
  const receipt = { key, request_id: "req", revision: "3" };
  expect(await sendTrade(async (method, params) => {
    calls.push(method);
    if (method === "workbench.trade") throw Error("lost response");
    expect(params).toEqual({ key, request_id: "req" });
    return receipt;
  }, request)).toEqual(receipt);
  expect(calls).toEqual(["workbench.trade", "workbench.receipt"]);
});

const declaration = {
  descriptor: { key: { plugin_id: "aleph", tab_id: "trade" }, icon: "trade", label: "trade", order: 8, entry: "./workspace/trade",
    api_major: 1, trust: "verified", permissions: ["workbench.trade"], status: "enabled", status_detail: null, slot: "workspace", view_id: "trade",
    renderer: "native", document_kind: "simulation", accepts: ["simulation"], capability: "trade", availability: "session", context: ["session", "project"] },
  origin: "builtin", plugin_version: "1.0.0", asset_integrity: null, public_base: "./workspace/", source_revision: 1,
};
for (const { width, readOnly } of [{ width: 1300, readOnly: false }, { width: 540, readOnly: false }, { width: 540, readOnly: true }])
test(`native trade from chat at ${width}, readOnly=${readOnly}`, async () => {
  const view = readOnly ? { ...declaration, descriptor: { ...declaration.descriptor, permissions: [] } } : declaration;
  const endpoint = "https://aleph.test";
  const subject = "0123456789abcdef0123456789abcdef";
  const calls: string[] = [];
  let revision = "1";
  const body = { source: "sample", cursor: 1, playing: false, initial_cash: "100", cash: { total: "100", frozen: "0" },
    positions: { AAA: { total: "0", frozen: "0" } }, orders: [], fills: [],
    bars: [{ symbol: "AAA", timestamp: 1, open: "8", close: "9", high: "11", low: "6", volume: "1" }] };
  const app = await open("../../App.tsx", { platform: "macos", width, height: 800,
    storage: { [`aleph.panel.layout.v1:${endpoint}:${subject}`]: JSON.stringify({ version: 1, order: [], hidden: [], active: { plugin_id: "aleph", tab_id: "overview" } }) },
    host: { handlers: {
      "aleph.connection": () => ({ state: "connected", endpoint, subject, pairing: false, workspace_v1: true }),
      "aleph.rpc": ({ method, params }: { method: string; params: any }) => {
        const ok = (result: unknown) => ({ result });
        switch (method) {
          case "panel.capabilities.snapshot": return ok({ revision: 1, declarations: [view], project_context: { project_id: null, generation: 0 } });
          case "agents.list": return ok({ agents: [{ id: "main", name: "Main Agent" }], default_id: "main" });
          case "sessions.directory": return ok({ state: "default", revision: 0 });
          case "sessions.list": return ok({ sessions: [{ key: "s", label: "Trade room", message_count: 1 }], count: 1 });
          case "chat.history": return ok({ session_key: "s", messages: [{ role: "assistant", content: "Trade ready", timestamp: "t0" }], total: 1, active_run: null });
          case "workbench.list": return ok({ session_instance: "one", keys: [key] });
          case "workbench.get": return ok({ session_instance: "one", document: { key, body, revision }, can_edit: true });
          case "workbench.trade": calls.push(params.command.type); return ok(null);
          default: return { error: { code: -32601, message: "Unavailable" } };
        }
      },
    } } });
  await app.waitUntil(() => app.shows("Dashboard menu") || app.shows("label:Open sessions"));
  if (app.shows("Dashboard menu")) await app.press("Dashboard menu");
  await app.press("label:Open sessions");
  await app.press("label:Open chat Trade room");
  await app.waitFor("Trade ready");
  await app.press("label:Open workspace");
  await app.waitFor("a");
  expect(app.shows("创建示例")).toBe(!readOnly);
  await app.press("a");
  await app.waitFor("label:模拟行情图");
  if (readOnly) {
    expect(app.shows("核对委托")).toBe(false);
    await app.press("十字光标");
    await app.drag("label:模拟行情图", { x: 10 });
    await app.press("记录");
    expect(calls).toEqual([]);
    return;
  }
  await app.press("拖限价");
  await app.drag("label:模拟行情图", { y: 30 });
  expect(Number(app.value("label:限价")) > 0).toBe(true);
  const commandsDuringDrag = calls.filter(type => type !== "attach");
  expect(commandsDuringDrag).toEqual([]);
  await app.press("历史");
  await app.press("放大");
  await app.press("限价 ⇄");
  expect(app.value("label:市买预算")).toBe("9");
  await app.press("核对委托");
  await app.press("取消确认");
  expect(calls).toEqual(["attach"]);
  await app.press("核对委托");
  revision = "2";
  await app.host.send("aleph.event", { topic: "workbench.changed", data: { session_key: "s", kind: "simulation", id: key.id, revision } });
  await app.waitFor("已过期，请重新核对委托");
  expect(calls).toEqual(["attach"]);
  await app.press("核对委托");
  await app.press("确认模拟委托");
  await app.waitUntil(() => calls.includes("place"));
  await app.press("记录");
  await app.waitUntil(() => calls.includes("detach"));
  expect(calls).toEqual(["attach", "place", "detach"]);
});
