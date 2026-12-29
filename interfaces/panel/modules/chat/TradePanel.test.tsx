import { expect, open, test } from "nsh/test";
import type { Bar } from "./TradeChart";
import { budgetFor, prepare, confirm, sendTrade, type TradeProposal } from "./TradePanel";

const key = { session: "s", kind: "simulation" as const, id: "a" };
const base = { key, session_instance: "one", dataset_id: "sample", base_revision: "2", cursor: 3 };
const proposal: TradeProposal = { symbol: "AAA", side: "buy", type: "limit", quantity: "2", limit: "10" };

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
function pauseReply() {
  let release!: () => void, start!: () => void;
  const started = new Promise<void>(resolve => { start = resolve; });
  const pending = new Promise<void>(resolve => { release = resolve; });
  return { started, release, wait: () => { start(); return pending; } };
}

async function tradeApp(width: number, readOnly = false, failure?: "place" | "detach" | "create" | "delayed" | "history") {
  const view = readOnly ? { ...declaration, descriptor: { ...declaration.descriptor, permissions: [] } } : declaration;
  const endpoint = "https://aleph.test";
  const subject = "0123456789abcdef0123456789abcdef";
  let finish!: () => void, start!: () => void;
  const dispatched = new Promise<void>(resolve => { start = resolve; });
  const response = new Promise(resolve => { finish = () => resolve({ error: { code: -32090, message: "connection lost" } }); });
  const calls: string[] = [];
  const records = failure === "history" ? [key, { ...key, id: "b" }] : [key];
  const reads: string[] = [];
  const delay: { list?: () => Promise<void>; get?: () => Promise<void>; output?: () => Promise<void> } = {};
  const state = { unavailable: false, revision: "1", instance: "one", editable: !readOnly, receipt: false, absent: false, conflict: "", busy: false, limited: "", subject, endpoint };
  const submitted: { base_revision: string; request_id: string }[] = [];
  const requests: { request_id: string; key: typeof key }[] = [], queries: unknown[] = [];
  const connection = () => ({ state: "connected", endpoint: state.endpoint, subject: state.subject, pairing: false, workspace_v1: true });
  const body = { source: "sample", cursor: 3, playing: false, initial_cash: "100", cash: { total: "100", frozen: "0" },
    positions: { AAA: { total: "0", frozen: "0" }, BBB: { total: "0", frozen: "0" } }, orders: [],
    fills: [] as { order_id: number; price: string; timestamp: Bar["timestamp"] }[],
    bars: [{ symbol: "AAA", timestamp: 0, open: "8", close: "8", high: "9", low: "7", volume: "1" }, { symbol: "AAA", timestamp: 1, open: "8", close: "9", high: "11", low: "6", volume: "1" },
      { symbol: "BBB", timestamp: 1, open: "7", close: "8", high: "10", low: "6", volume: "1" }] as Bar[] };
  const app = await open("../../App.tsx", { platform: "macos", width, height: 800,
    storage: { [`aleph.panel.layout.v1:${endpoint}:${subject}`]: JSON.stringify({ version: 1, order: [], hidden: [], active: { plugin_id: "aleph", tab_id: "overview" } }) },
    host: { handlers: {
      "aleph.connection": connection,
      "aleph.rpc": async ({ method, params }: { method: string; params: any }) => {
        const ok = (result: unknown) => ({ result });
        switch (method) {
          case "panel.capabilities.snapshot": return ok({ revision: 1, declarations: [view], project_context: { project_id: null, generation: 0 } });
          case "agents.list": return ok({ agents: [{ id: "main", name: "Main Agent" }], default_id: "main" });
          case "sessions.directory": return ok({ state: "default", revision: 0 });
          case "sessions.list": return ok({ sessions: [{ key: "s", label: "Trade room", message_count: 1 }], count: 1 });
          case "chat.history": return ok({ session_key: "s", messages: [
            ...(failure === "history" ? [{ role: "tool", message_id: "prior", run_id: "old", timestamp: "t0", content: "{}",
              tool_call: { name: "workspace_document", call_id: "older", run_id: "old", status: "succeeded", observed_through: 2, delivery_missing: false } }] : []),
            { role: "assistant", content: "Trade ready", timestamp: "t0", run_id: "old" }], total: 1, active_run: failure === "history" ? "run" : null });
          case "trace.tool_output": {
            const text = JSON.stringify({ key, revision: "2" });
            await delay.output?.();
            return ok({ tool_call_id: "older", source: "inline", text, total_bytes: text.length, truncated: false, offset: 0 });
          }
          case "workbench.list":
            if (delay.list) await delay.list();
            return ok({ session_instance: state.instance, keys: records });
          case "workbench.get":
            reads.push(params.key.id);
            if (delay.get) await delay.get();
            if (state.unavailable) return { error: { code: -32090, message: "Offline" } };
            return ok({ session_instance: state.instance, document: { key: params.key, body: failure === "history" ? { ...body, source: params.key.id } : body, revision: state.revision }, can_edit: state.editable });
          case "workbench.receipt":
            queries.push(params);
            if (state.conflict === "receipt") return { error: { code: -32031, message: "receipt failed" } };
            if (state.absent) return ok(null);
            if (state.limited === "receipt") return { error: { code: -32002, message: "rate limited" } };
            return state.receipt ? ok({ ...params, revision: "2" }) : { error: { code: -32090, message: "offline" } };
          case "workbench.trade": {
            const type = params.command.type;
            calls.push(type);
            if (params.request_id) submitted.push(params);
            if (state.busy) return { error: { code: -32099, message: "busy", data: { outcome: "not_executed" } } };
            if (params.request_id) requests.push({ request_id: params.request_id, key: params.key });
            if (state.conflict === type) return { error: { code: -32031, message: "revision conflict" } };
            if (state.limited === type) return { error: { code: -32002, message: "rate limited" } };
            if (type === "place" && failure === "delayed") { start(); return response; }
            if (failure === type && calls.filter(c => c === type).length === 1) return { error: { code: -32090, message: "lost" } };
            return ok(null);
          }
          default: return { error: { code: -32601, message: "Unavailable" } };
        }
      },
    } } });
  async function directory() {
    await app.setLocaleSettings({ languages: ["en-US"] });
    await app.waitUntil(() => app.shows("Dashboard menu") || app.shows("label:Open sessions") || app.shows("label:Open chat Trade room") || app.shows("Trade ready"));
    if (!app.shows("Trade ready")) {
      if (app.shows("Dashboard menu")) await app.press("Dashboard menu");
      if (!app.shows("label:Open chat Trade room")) await app.press("label:Open sessions");
      await app.press("label:Open chat Trade room");
      await app.waitFor("Trade ready");
    }
    if (!app.shows("a")) {
      await app.press("label:Open workspace");
      await app.press("label:Workspace views >> Simulated trading");
    }
    await app.waitFor("a");
    await app.setLocaleSettings({ languages: ["zh-CN"] });
  }
  async function reconnect() {
    await app.host.send("aleph.connection", { ...connection(), state: "disconnected", subject: null });
    await app.host.send("aleph.connection", connection());
    await directory();
  }
  await directory();
  return { app, body, state, calls, requests, submitted, queries, reconnect, dispatched, finish, connection, directory, records, reads, delay };
}

test("switching symbols clears the cursor even at the same timestamp", async () => {
  const { app, calls } = await tradeApp(1300);
  await app.press("a");
  const cursor = () => app.texts().some(t => t.includes("光标参考价"));
  await app.drag("label:模拟行情图", { x: 40 });
  expect(cursor()).toBe(true);
  await app.press("BBB");
  expect(app.shows("1 · 开 7 高 10 低 6 收 8 量 1")).toBe(true);
  expect(cursor()).toBe(false);
  await app.press("AAA");
  expect(cursor()).toBe(false);
  expect(calls).toEqual(["attach"]);
});

test("a legacy numeric timestamp outside safe precision cannot misidentify a candle", async () => {
  const { app, body, calls } = await tradeApp(1300);
  body.bars[1].timestamp = 2 ** 53;
  await app.press("a");
  await app.waitUntil(() => app.shows("label:模拟行情图") || app.texts().some(t => t.includes("请升级 Core")));
  expect(app.shows("label:模拟行情图")).toBe(false);
  expect(calls).toEqual([]);
});

test("adjacent decimal timestamps select distinct candles and retain their line", async () => {
  const { app, body, calls } = await tradeApp(1300);
  body.bars = body.bars.slice(0, 2).map((bar, i) => ({ ...bar, timestamp: String(9007199254740992n + BigInt(i)) }));
  body.cursor = 2;
  body.fills.push({ order_id: 1, price: "9", timestamp: "9007199254740993" });
  await app.press("a");
  expect(app.shows("来源 sample · 进度 2 · 时间 9007199254740993")).toBe(true);
  expect(app.shows("成交 #1 · 价格 9 · 时间 9007199254740993")).toBe(true);
  await app.drag("label:模拟行情图", { x: -80 });
  expect(app.shows("9007199254740992 · 开 8 高 9 低 7 收 8 量 1")).toBe(true);
  await app.drag("label:模拟行情图", { x: 80 });
  expect(app.shows("9007199254740993 · 开 8 高 11 低 6 收 9 量 1")).toBe(true);
  await app.press("画线");
  await app.drag("label:模拟行情图", { x: -80, y: 20 });
  expect(app.enabled("清线")).toBe(true);
  await app.press("BBB");
  expect(app.shows("跟随进度 · 十字光标")).toBe(true);
  expect(app.enabled("清线")).toBe(false);
  await app.press("AAA");
  expect(app.enabled("清线")).toBe(true);
  expect(calls).toEqual(["attach"]);
});

test("history is local through pan, zoom, drag and two market updates", async () => {
  const { app, body, state, calls } = await tradeApp(1300);
  const bar = body.bars[0];
  body.bars = Array.from({ length: 8 }, (_, timestamp) => ({ ...bar, timestamp }));
  body.cursor = 8;
  await app.press("a");
  await app.press("平移");
  await app.drag("label:模拟行情图", { x: 100 });
  expect(app.shows("历史视口 · 平移")).toBe(true);
  for (let i = 0; i < 4; i++) await app.press("放大");
  expect(app.enabled("放大")).toBe(false);
  const candle = () => app.texts().find(t => t.includes(" · 开 "));
  const history = candle();
  expect(!!history && !history.startsWith("7 ·")).toBe(true);
  await app.press("拖限价");
  await app.drag("label:模拟行情图", { y: 30 });
  expect(Number(app.value("label:限价")) > 0).toBe(true);
  expect(app.shows("来源 sample · 进度 8 · 时间 7")).toBe(true);
  for (const timestamp of [8, 9]) {
    body.bars.push({ ...bar, timestamp });
    body.cursor++;
    state.revision = String(timestamp);
    await app.host.send("aleph.event", { topic: "workbench.changed", data: { session_key: "s", kind: "simulation", id: key.id, revision: state.revision } });
    await app.waitFor(`来源 sample · 进度 ${timestamp + 1} · 时间 ${timestamp}`);
    expect(candle()).toBe(history);
    expect(app.enabled("放大")).toBe(false);
  }
  await app.press("缩小");
  expect(app.enabled("放大")).toBe(true);
  await app.press("最新");
  expect(candle()).toBe("9 · 开 8 高 9 低 7 收 8 量 1");
  expect(calls).toEqual(["attach"]);
});

for (const { width, readOnly } of [{ width: 1300, readOnly: false }, { width: 540, readOnly: false }, { width: 540, readOnly: true }])
test(`native trade from chat at ${width}, readOnly=${readOnly}`, async () => {
  const { app, state, calls } = await tradeApp(width, readOnly);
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
  state.revision = "2";
  await app.host.send("aleph.event", { topic: "workbench.changed", data: { session_key: "s", kind: "simulation", id: key.id, revision: state.revision } });
  await app.waitFor("已过期，请重新核对委托");
  expect(calls).toEqual(["attach"]);
  await app.press("核对委托");
  await app.press("确认模拟委托");
  await app.waitUntil(() => calls.includes("place"));
  await app.press("记录");
  await app.waitUntil(() => calls.includes("detach"));
  expect(calls).toEqual(["attach", "place", "detach"]);
});

for (const operation of ["place", "create"] as const) test(`trade recovers ${operation} by original receipt after connection replacement`, async () => {
  const { app, state, queries, requests, reconnect } = await tradeApp(1300, false, operation);
  if (operation === "place") {
    await app.press("a");
    await app.press("限价 ⇄");
    await app.press("核对委托");
    await app.press("确认模拟委托");
  } else await app.press("创建示例");
  await app.waitUntil(() => queries.length === 1);
  await reconnect();
  if (operation === "place") await app.press("a");
  await app.waitFor("核对原回执");
  expect(queries).toEqual([requests[0], requests[0]]);
  expect(app.enabled(operation === "place" ? "核对委托" : "创建示例")).toBe(false);
  expect(app.shows("确认模拟委托")).toBe(false);
  expect(requests).toHaveLength(1);
  state.receipt = true;
  await app.press("核对原回执");
  await app.waitFor("已查到原操作回执");
  expect(queries).toEqual([requests[0], requests[0], requests[0]]);
  expect(requests).toHaveLength(1);
});

test("trade restores drafts and history after leaving and reconnecting, never the confirmation", async () => {
  const { app, state, reconnect, requests } = await tradeApp(1300);
  await app.press("a");
  await app.type("label:限价", "8.25");
  await app.type("label:数量", "2");
  const quantity = app.value("label:数量");
  await app.press("历史");
  await app.press("画线");
  await app.drag("label:模拟行情图", { x: 40, y: 20 });
  await app.press("核对委托");
  await app.setLocaleSettings({ languages: ["en-US"] });
  await app.press("id:workspace-close");
  await app.press("label:Open workspace");
  await app.waitFor("Source sample · Progress 3 · Time 1");
  expect(app.shows("label:Workspace views")).toBe(false);
  await app.setLocaleSettings({ languages: ["zh-CN"] });
  expect(app.shows("确认模拟委托")).toBe(false);
  await app.waitFor("label:限价");
  expect(app.value("label:限价")).toBe("8.25");
  expect(app.value("label:数量")).toBe(quantity);
  await app.press("BBB");
  expect(app.value("label:限价")).toBe("");
  await app.type("label:限价", "7.5");
  await app.press("AAA");
  expect(app.value("label:限价")).toBe("8.25");
  expect(app.shows("确认模拟委托")).toBe(false);
  await app.press("限价 ⇄");
  await app.type("label:市买预算", "0");
  const budget = app.value("label:市买预算");
  await app.press("核对委托");
  state.revision = "2";
  await reconnect();
  await app.press("a");
  await app.waitFor("label:市买预算");
  expect(app.value("label:市买预算")).toBe(budget);
  expect(app.shows("历史视口 · 十字光标")).toBe(true);
  await app.press("BBB");
  expect(app.value("label:限价")).toBe("7.5");
  await app.press("放弃草稿");
  expect(app.value("label:限价")).toBe("");
  expect(app.shows("确认模拟委托")).toBe(false);
  expect(requests).toHaveLength(0);
});

for (const change of ["subject", "instance", "endpoint", "editable"] as const) test(`trade reauthorizes recovery after ${change} changes`, async () => {
  const { app, state, queries, calls, reconnect } = await tradeApp(1300, false, "place");
  await app.press("a");
  await app.type("label:限价", "8.25");
  await app.press("核对委托");
  await app.press("确认模拟委托");
  await app.waitUntil(() => queries.length === 1);
  if (change === "editable") state.editable = false;
  else state[change] = change === "endpoint" ? "https://other.test" : "other";
  await reconnect();
  await app.press("a");
  await app.waitFor("label:模拟行情图");
  expect(queries).toHaveLength(1);
  expect(app.shows("核对原回执")).toBe(false);
  if (state.editable) expect(app.value("label:限价")).toBe("");
  else {
    expect(app.shows("核对委托")).toBe(false);
    expect(calls.filter(type => type === "attach")).toHaveLength(1);
  }
});

test("trade retries failed viewer release after the record closes", async () => {
  const { app, calls } = await tradeApp(1300, false, "detach");
  await app.press("a");
  await app.waitFor("label:模拟行情图");
  await app.press("记录");
  await app.wait(600);
  expect(calls).toEqual(["attach", "detach", "detach"]);
});


test("trade remembers a committed request even if the connection changes before its reply", async () => {
  const { app, state, connection, requests, queries, dispatched, finish, directory } = await tradeApp(1300, false, "delayed");
  await app.press("a");
  await app.press("限价 ⇄");
  await app.press("核对委托");
  const submit = app.press("确认模拟委托");
  try {
    await dispatched;
    await app.host.send("aleph.connection", { ...connection(), state: "disconnected", subject: null });
    state.revision = "2";
    state.receipt = true;
    await app.host.send("aleph.connection", connection());
  } finally {
    finish();
    await submit;
  }
  await directory();
  await app.press("a");
  await app.waitFor("已查到原操作回执");
  expect(queries).toEqual([requests[0]]);
  expect(requests).toHaveLength(1);
  expect(app.shows("确认模拟委托")).toBe(false);
});

test("read-only trade restores local chart per symbol, on reopen and on reconnect", async () => {
  const { app, reconnect, calls, queries } = await tradeApp(1300, true);
  await app.press("a");
  await app.press("历史");
  for (let i = 0; i < 4; i++) await app.press("放大");
  await app.press("画线");
  await app.drag("label:模拟行情图", { x: 40, y: 20 });
  await app.press("十字光标");
  const restored = () => {
    expect(app.shows("历史视口 · 十字光标")).toBe(true);
    expect(app.enabled("放大")).toBe(false);
    expect(app.enabled("清线")).toBe(true);
    expect(app.shows("label:数量")).toBe(false);
    expect(app.enabled("拖限价")).toBe(false);
  };
  await app.press("BBB");
  await app.press("AAA");
  restored();
  await app.press("BBB");
  expect(app.enabled("清线")).toBe(false);
  expect(app.enabled("放大")).toBe(true);
  await app.press("AAA");
  await app.setLocaleSettings({ languages: ["en-US"] });
  await app.press("id:workspace-close");
  await app.press("label:Open workspace");
  await app.waitFor("Source sample · Progress 3 · Time 1");
  expect(app.shows("label:Workspace views")).toBe(false);
  await app.setLocaleSettings({ languages: ["zh-CN"] });
  expect(app.shows("确认模拟委托")).toBe(false);
  restored();
  await reconnect();
  await app.press("a");
  restored();
  await app.press("清线");
  expect(app.enabled("清线")).toBe(false);
  await app.press("记录");
  expect(calls).toEqual([]);
  expect(queries).toEqual([]);
});

test("read-only trade keeps the chart but hides an existing order draft", async () => {
  const { app, state, reconnect, calls, queries } = await tradeApp(1300);
  await app.press("a");
  await app.type("label:限价", "8.25");
  await app.press("历史");
  await app.press("画线");
  await app.drag("label:模拟行情图", { x: 40, y: 20 });
  state.editable = false;
  await reconnect();
  await app.press("a");
  expect(app.shows("历史视口 · 十字光标")).toBe(true);
  expect(app.enabled("清线")).toBe(true);
  expect(app.shows("AAA · 最近收盘 9 · 限价 —")).toBe(true);
  expect(app.shows("label:限价")).toBe(false);
  await app.press("BBB");
  await app.press("AAA");
  expect(app.shows("AAA · 最近收盘 9 · 限价 —")).toBe(true);
  expect(calls).toEqual(["attach"]);
  expect(queries).toEqual([]);
});

for (const operation of ["create", "place"] as const) test(`trade allows manual ${operation} after pre-execution rate limiting`, async () => {
  const { app, state, requests, queries, reconnect } = await tradeApp(1300);
  state.limited = operation;
  if (operation === "place") {
    await app.press("a");
    await app.press("限价 ⇄");
    await app.press("核对委托");
    await app.press("确认模拟委托");
  } else await app.press("创建示例");
  expect(queries).toEqual([]);
  expect(app.shows("Error: rate limited")).toBe(true);
  const button = operation === "place" ? "核对委托" : "创建示例";
  expect(app.enabled(button)).toBe(true);
  state.limited = "";
  await reconnect();
  if (operation === "place") await app.press("a");
  expect(app.shows("核对原回执")).toBe(false);
  await app.press(button);
  if (operation === "place") {
    expect(requests).toHaveLength(1);
    await app.press("确认模拟委托");
  }
  expect(requests).toHaveLength(2);
  expect(requests[0].request_id).not.toBe(requests[1].request_id);
  expect(queries).toEqual([]);
});

test("rate limiting only the receipt keeps the original trade pending", async () => {
  const { app, state, queries, requests, reconnect } = await tradeApp(1300, false, "place");
  state.limited = "receipt";
  await app.press("a");
  await app.press("限价 ⇄");
  await app.press("核对委托");
  await app.press("确认模拟委托");
  await reconnect();
  await app.press("a");
  await app.waitFor("核对原回执");
  expect(app.enabled("核对委托")).toBe(false);
  expect(queries).toEqual([requests[0], requests[0]]);
  state.limited = "";
  state.receipt = true;
  await app.press("核对原回执");
  await app.waitFor("已查到原操作回执");
  expect(queries).toEqual([requests[0], requests[0], requests[0]]);
  expect(requests).toHaveLength(1);
});

for (const action of ["place", "create"] as const) test(`trade retries a missing ${action} only on explicit confirmation with the frozen request`, async () => {
  const { app, state, submitted, reconnect } = await tradeApp(1300, false, action);
  state.absent = true;
  if (action === "place") {
    await app.press("a");
    await app.press("限价 ⇄");
    await app.press("核对委托");
    await app.press("确认模拟委托");
  } else await app.press("创建示例");
  await app.waitFor("核对原回执");
  await reconnect();
  if (action === "place") await app.press("a");
  expect(submitted).toHaveLength(1);
  expect(app.shows("确认重试原操作")).toBe(true);
  await app.press("确认重试原操作");
  expect(submitted).toEqual([submitted[0], submitted[0]]);
  expect(app.shows("核对原回执")).toBe(false);
});

test("trade clears only a known pre-execution busy outcome", async () => {
  const { app, state, queries } = await tradeApp(1300);
  state.busy = true;
  await app.press("创建示例");
  expect(queries).toEqual([]);
  expect(app.enabled("创建示例")).toBe(true);
  const request = { ...base, request_id: "req", command: { type: "advance" } };
  const memory = { pending: undefined };
  try {
    await sendTrade(async method => {
      if (method === "workbench.trade") throw { code: -32099 };
      return null;
    }, request, memory);
  } catch { /* No receipt yet. */ }
  expect(memory.pending).toEqual(request);
});

test("only a confirmed trade retry conflict unlocks the record across reopening", async () => {
  const { app, state, submitted, reconnect } = await tradeApp(1300, false, "place");
  state.conflict = "receipt";
  await app.press("a");
  await app.press("限价 ⇄");
  await app.press("核对委托");
  await app.press("确认模拟委托");
  await reconnect();
  await app.press("a");
  await app.waitFor("核对原回执");
  expect(app.enabled("核对委托")).toBe(false);
  state.revision = "2";
  state.conflict = "place";
  await app.press("确认重试原操作");
  expect(submitted).toEqual([submitted[0], submitted[0]]);
  expect(app.shows("核对原回执")).toBe(false);
  expect(app.shows("已查到原操作回执")).toBe(false);
  expect(app.shows("原操作版本冲突，请核对最新记录后重新确认")).toBe(true);
  state.conflict = "";
  await app.press("核对委托");
  expect(submitted).toHaveLength(2);
  await app.press("确认模拟委托");
  expect(submitted).toHaveLength(3);
  expect(submitted[2].base_revision).toBe("2");
  expect(submitted[2].request_id).not.toBe(submitted[0].request_id);
  await reconnect();
  await app.press("a");
  expect(app.shows("核对原回执")).toBe(false);
  expect(app.enabled("核对委托")).toBe(true);
  expect(submitted).toHaveLength(3);
});

test("i18n_chat_trade_switch keeps the market data source while changing labels", async () => {
  const { app } = await tradeApp(390);
  await app.setLocaleSettings({ languages: ["zh-CN"] });
  await app.waitFor("label:行情来源");
  await app.type("label:行情来源", "行情 <sample>");
  await app.setLocaleSettings({ languages: ["en-US"] });
  await app.waitFor("label:Market data source");
  expect(app.value("label:Market data source")).toBe("行情 <sample>");
  expect(app.layout("label:Market data source")!.clipped).toBe(false);
  await app.setLocaleSettings({ languages: ["zh-CN"] });
  await app.waitFor("label:行情来源");
  expect(app.value("label:行情来源")).toBe("行情 <sample>");
});

for (const change of ["deleted", "recreated", "temporarily unavailable"]) test(`workspace simulation opens exact record when B is ${change}`, async () => {
  const { app, records, state, reads } = await tradeApp(1300, false, "history");
  await app.setLocaleSettings({ languages: ["en-US"] });
  await app.press("id:workspace-close");
  const send = (topic: string, seq: number, payload: object) => app.host.send("aleph.event", { topic,
    data: { run_id: "run", session_key: "s", seq, ...payload } });
  await send("stream.chat_tool", 1, { type: "chat_tool", tool_call_id: "list", change: { kind: "started", display_name: "Workbench", args_text: "" } });
  await send("stream.agent_trace", 2, { event: { kind: "tool_call_completed", call: { tool_name: "workspace_document", tool_id: "list" },
    result: { Success: { output: JSON.stringify(records) } } } });
  await send("stream.chat_tool", 3, { type: "chat_tool", tool_call_id: "list", change: { kind: "finished", success: true, duration_ms: 1, presentation_omitted: false } });
  await app.waitFor("Open result b");
  await app.press("Open result b");
  await app.waitFor("Source b · Progress 3 · Time 1");
  await app.press("id:workspace-close");
  if (change === "deleted") records.pop();
  else if (change === "recreated") state.instance = "new";
  else state.unavailable = true;
  await app.press("Open result b");
  await app.waitFor("Cannot open this resource");
  expect(reads.includes("a")).toBe(false);
  expect(app.shows("Source b · Progress 3 · Time 1")).toBe(false);
  if (state.unavailable) {
    state.unavailable = false;
    await app.press("Retry");
    await app.waitFor("Source b · Progress 3 · Time 1");
    expect(reads.includes("a")).toBe(false);
  }
});

for (const change of ["switch", "refresh"]) test(`workspace simulation synchronizes ${change} with the active record`, async () => {
  const { app, state, reads, requests } = await prepareRecordB();
  await app.press("Open result b");
  await app.waitFor("Source b · Progress 3 · Time 1");
  await app.waitFor("Referenced v2 · Current v3");
  if (change === "refresh") {
    state.revision = "4";
    await app.host.send("aleph.event", { topic: "workbench.changed", data: { session_key: "s", kind: "simulation", id: "b", revision: "4" } });
    await app.waitFor("Referenced v2 · Current v4");
  } else {
    await app.press("Records");
    await app.waitFor("a");
    expect(app.shows("Referenced v2 · Current v3")).toBe(false);
    await app.press("a");
    await app.waitFor("Source a · Progress 3 · Time 1");
    await app.press("id:workspace-close");
    const before = reads.length;
    await app.press("label:Open workspace");
    await app.waitFor("Source a · Progress 3 · Time 1");
    expect(reads.slice(before).includes("b")).toBe(false);
    expect(app.shows("Referenced v2 · Current v3")).toBe(false);
  }
  expect(requests).toHaveLength(0);
});

async function prepareRecordB() {
  const fixture = await tradeApp(1300, false, "history");
  const { app, records, state } = fixture;
  await app.setLocaleSettings({ languages: ["en-US"] });
  await app.press("id:workspace-close");
  state.revision = "3";
  const send = (topic: string, seq: number, payload: object) => app.host.send("aleph.event", { topic,
    data: { run_id: "run", session_key: "s", seq, ...payload } });
  await send("stream.chat_tool", 1, { type: "chat_tool", tool_call_id: "get", change: { kind: "started", display_name: "Workbench", args_text: "" } });
  await send("stream.agent_trace", 2, { event: { kind: "tool_call_completed", call: { tool_name: "workspace_document", tool_id: "get" },
    result: { Success: { output: JSON.stringify({ key: records[1], revision: "2" }) } } } });
  await send("stream.chat_tool", 3, { type: "chat_tool", tool_call_id: "get", change: { kind: "finished", success: true, duration_ms: 1, presentation_omitted: false } });
  await app.waitFor("Open result b");
  return fixture;
}

for (const action of ["b", "Create example"]) test(`workspace simulation supersedes pending history on ${action}`, async () => {
  const { app, reads, delay, requests } = await tradeApp(1300, false, "history");
  await app.setLocaleSettings({ languages: ["en-US"] });
  const output = pauseReply(), record = pauseReply();
  delay.output = output.wait;
  delay.get = record.wait;
  const history = app.press("View result");
  try {
    await output.started;
    const select = app.press(action);
    await record.started;
    output.release();
    await history;
    const beforeRecordLoaded = [...reads];
    record.release();
    await select;
    expect(beforeRecordLoaded.includes("a")).toBe(false);
    const id = action === "b" ? "b" : requests[0].key.id;
    await app.waitFor(`Source ${id} · Progress 3 · Time 1`);
    expect(reads).toEqual([id]);
  } finally { output.release(); record.release(); }
});

for (const action of ["Records", "notification"]) test(`workspace simulation handles ${action} during historical directory read`, async () => {
  const { app, reads, delay, requests } = await prepareRecordB();
  const directory = pauseReply();
  delay.list = async () => {
    if (reads.includes("b")) { delay.list = undefined; await directory.wait(); }
  };
  const opening = app.press("Open result b");
  try {
    await directory.started;
    await app.waitFor("Referenced v2 · Current v3");
    if (action === "Records") {
      await app.press("Records");
      await app.waitFor("a");
      await app.press("a");
    } else {
      await app.host.send("aleph.event", { topic: "workbench.changed", data: { session_key: "s", kind: "simulation", id: "b", revision: "3" } });
    }
  } finally { directory.release(); await opening; }
  const id = action === "Records" ? "a" : "b";
  await app.waitFor(`Source ${id} · Progress 3 · Time 1`);
  expect(app.shows("Referenced v2 · Current v3")).toBe(id === "b");
  await app.press("id:workspace-close");
  const before = reads.length;
  await app.press("label:Open workspace");
  await app.waitFor(`Source ${id} · Progress 3 · Time 1`);
  expect(reads.slice(before).every(read => read === id)).toBe(true);
  expect(requests).toHaveLength(0);
});
