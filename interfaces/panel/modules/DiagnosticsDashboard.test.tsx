import { expect, open, test } from "nsh/test";

const CONNECTED = { state: "connected", endpoint: "https://aleph.test", subject: "0123456789abcdef0123456789abcdef", pairing: false };
type RpcCall = { method: string; params: unknown };

async function openDashboard(section: "trace" | "logs" | "runtimes", methods: Record<string, (params: unknown) => unknown>) {
  const app = await open("../App.tsx", {
    platform: "macos", width: 1024, height: 768,
    storage: { [`aleph.panel.layout.v1:${CONNECTED.endpoint}:${CONNECTED.subject}`]: JSON.stringify({
      version: 1, order: [], hidden: [], active: { plugin_id: "aleph", tab_id: "overview" },
    }) },
    host: { handlers: {
      "aleph.connection": () => CONNECTED,
      "aleph.rpc": async ({ method, params }: RpcCall) => {
        if (method === "health") return { result: { status: "healthy" } };
        if (method === "general_config.get") return { result: { language: null } };
        if (method === "panel.capabilities.snapshot") return { result: { revision: 1, declarations: [], project_context: { project_id: null, generation: 0 } } };
        const handler = methods[method];
        if (!handler) return { error: { code: -32601, message: "fixture RPC unavailable" } };
        const answer = await handler(params);
        if (answer && typeof answer === "object" && "error" in answer) return answer;
        return { result: answer };
      },
    } },
  });
  await app.waitFor("Gateway: healthy");
  await app.press(section === "trace" ? "label:Open Agent Trace" : section === "logs" ? "label:Open Gateway logs" : "label:Open runtimes");
  return app;
}

test("Dashboard Trace clears live rows and offers 8×", async () => {
  const app = await openDashboard("trace", { "trace.get": () => ({ traces: [
    { step: 1, event: { kind: "tool_summary", iteration: 0, summary: "Replay one" } },
    { step: 2, event: { kind: "tool_summary", iteration: 1, summary: "Replay two" } },
  ] }) });
  await app.waitFor("Agent Trace");
  await app.host.send("aleph.event", { topic: "stream.agent_trace", data: {
    run_id: "run-1", seq: 1, event: { kind: "tool_summary", iteration: 0, summary: "Before clear" },
  } });
  await app.waitFor("Tool summary: Before clear");
  await app.press("Clear live trace");
  await app.waitFor("Waiting for agent trace events…");
  expect(app.shows("Tool summary: Before clear")).toBe(false);
  await app.host.send("aleph.event", { topic: "stream.agent_trace", data: {
    run_id: "run-1", seq: 2, event: { kind: "tool_summary", iteration: 0, summary: "After clear" },
  } });
  await app.waitFor("Tool summary: After clear");
  await app.type("label:Trace task ID", "task-1");
  await app.press("Load replay");
  await app.waitFor("Replay speed");
  await app.press("label:8×");
  expect(app.shows("8×")).toBe(true);
});

test("Dashboard Trace pages history with the exact cursor and opens projected detail", async () => {
  const calls: { method: string; params: unknown }[] = [];
  const firstCursor = { last_timestamp: 1700000000, task_id: "task-first" };
  const app = await openDashboard("trace", {
    "trace.list": (params) => {
      calls.push({ method: "trace.list", params });
      return (params as { before?: unknown }).before
        ? { traces: [{ task_id: "task-oldest", status: "completed", started_at: null, last_timestamp: 1699998000, event_count: 2 }], next_cursor: null }
        : { traces: [{ task_id: "task-first", status: "running", started_at: 1700000000, last_timestamp: 1700000000, event_count: 3 }], next_cursor: firstCursor };
    },
    "trace.get": () => ({ traces: [{ step: 7, event: { kind: "tool_summary", iteration: 2, summary: "Projected trace detail" } }] }),
  });
  await app.waitFor("Browse trace history");
  expect(calls).toEqual([]);
  await app.press("Browse trace history");
  await app.waitFor("task-first");
  const event = { topic: "stream.agent_trace", data: {
    run_id: "run-during-directory", seq: 1, event: { kind: "tool_summary", iteration: 0, summary: "Captured during history" },
  } };
  await app.host.send("aleph.event", event);
  await app.press("Load older traces");
  await app.waitFor("task-oldest");
  expect(calls).toEqual([
    { method: "trace.list", params: { limit: 50 } },
    { method: "trace.list", params: { limit: 50, before: firstCursor } },
  ]);
  await app.press("label:Trace task task-first, running, 3 events");
  await app.press("Clear live trace");
  await app.waitFor("Load this trace");
  await app.host.send("aleph.event", event);
  await app.host.send("aleph.event", event);
  await app.press("Load this trace");
  await app.waitFor("Step 1 of 1");
  expect(app.shows("id:agent-trace-detail")).toBe(false);
  await app.press("label:Replay step 7: tool_summary, info");
  await app.waitFor("id:agent-trace-detail");
  await app.waitFor("Step · 7");
  await app.press("Live trace");
  await app.waitFor("Tool summary: Captured during history");
  expect(app.count("Tool summary: Captured during history")).toBe(1);
});

test("Dashboard Trace reports an operator directory denial", async () => {
  const calls: string[] = [];
  const app = await openDashboard("trace", {
    "trace.get": () => ({ traces: [] }),
    "trace.list": () => {
      calls.push("trace.list");
      return { error: { code: -32000, message: "Permission denied" } };
    },
  });
  await app.type("label:Trace task ID", "manual-task");
  await app.press("Load replay");
  await app.waitFor("Browse trace history");
  expect(calls).toEqual([]);
  await app.press("Browse trace history");
  await app.waitFor("Trace history requires operator access.");
  expect(calls).toEqual(["trace.list"]);
  expect(app.shows("Load replay")).toBe(true);
});

test("Dashboard Trace drops a replay reply after switching to Live", async () => {
  let finishReplay!: (value: unknown) => void;
  const app = await openDashboard("trace", {
    "trace.get": () => new Promise((resolve) => { finishReplay = resolve; }),
  });
  await app.type("label:Trace task ID", "slow-task");
  const load = app.press("Load replay");
  await app.waitUntil(() => finishReplay !== undefined);
  await app.waitFor("Loading trace…");
  const live = app.press("Live trace");
  await app.waitFor("Waiting for agent trace events…");
  finishReplay({ traces: [{ step: 1, event: { kind: "tool_summary", iteration: 0, summary: "Stale replay" } }] });
  await load;
  await live;
  await app.host.send("aleph.event", { topic: "stream.agent_trace", data: {
    run_id: "run-live", seq: 1, event: { kind: "tool_summary", iteration: 0, summary: "Current live" },
  } });
  await app.waitFor("Tool summary: Current live");
  expect(app.shows("Stale replay")).toBe(false);
});

test("Gateway logs distinguish severity without changing log text", async () => {
  const errorLine = "2026-12-07T12:00:00Z ERROR database connection failed";
  const warningLine = "2026-12-07T12:00:01Z WARN retrying connection";
  const app = await openDashboard("logs", { "daemon.logs": () => ({ logs: [errorLine, warningLine] }) });
  await app.waitFor(errorLine);
  await app.waitFor(warningLine);
  expect(app.texts()).toContain(errorLine);
  expect(app.texts()).toContain(warningLine);
});

test("Runtimes explains manual installation on unsupported gateways", async () => {
  const app = await openDashboard("runtimes", { "runtimes.list": () => ({ runtimes: [
    { name: "fixture-runtime", status: "missing", deps: [], supported_on_current_os: false },
  ] }) });
  await app.waitFor("fixture-runtime");
  await app.waitFor("Manual installation required. Automatic installation is unavailable on this Gateway.");
  expect(app.shows("Install fixture-runtime")).toBe(false);
});
