import { expect, open, test } from "nsh/test";

const CONNECTED = { state: "connected", endpoint: "https://aleph.test", subject: "0123456789abcdef0123456789abcdef", pairing: false };
type RpcCall = { method: string; params: unknown };

async function openDashboard(section: "trace" | "logs" | "runtimes", methods: Record<string, (params: unknown) => unknown>, width = 1024) {
  const app = await open("../App.tsx", {
    platform: "macos", width, height: 768,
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
  if (width === 390) await app.press("Dashboard menu");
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

test("Server Logs restores the bounded filters and exact log text", async () => {
  const calls: unknown[] = [];
  const path = "logs/aleph-test.log";
  const line = `2026-12-08T12:00:00Z WARN  ${"逐字保留 🚀 /".repeat(20)}`;
  const app = await openDashboard("logs", { "daemon.logs": params => {
    calls.push(params);
    return { file: path, logs: [line] };
  } });
  await app.waitFor(path);
  expect(app.texts()).toContain(line);
  expect(calls).toEqual([{ lines: 100 }]);
  await app.press("label:Log level");
  await app.waitFor("role:option[Warn]");
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("role:option[Warn]"));
  await app.wait(60);
  await app.keyboard.press("enter");
  await app.waitFor("role:option[Warn]");
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("role:option[Warn]"));
  await app.wait(60);
  await app.keyboard.press("tab");
  const border = () => app.viewStyle("label:Log level")?.borderColors?.[0];
  const resting = border();
  for (let step = 0; step < 40 && border() === resting; step++) await app.keyboard.press("tab");
  expect(border()).not.toBe(resting);
  await app.keyboard.press("enter");
  await app.waitFor("role:option[Error]");
  await app.keyboard.press("down");
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("role:option[Warn]"));
  expect(calls).toEqual([{ lines: 100 }]);
  await app.wait(60);
  await app.keyboard.press("enter");
  await app.waitFor("role:option[Warn]");
  await app.keyboard.press("down");
  await app.keyboard.press("down");
  await app.keyboard.press("enter");
  await app.waitUntil(() => calls.length === 2);
  await app.press("label:Log lines");
  await app.press("role:option[500]");
  await app.waitUntil(() => calls.length === 3);
  expect(calls).toEqual([{ lines: 100 }, { lines: 100, level: "warn" }, { lines: 500, level: "warn" }]);
  await app.waitFor(path);
  expect(app.texts()).toContain(line);
});

test("Compact Dashboard keeps both diagnostic pages in the shared menu", async () => {
  const app = await openDashboard("logs", {
    "daemon.logs": () => ({ logs: ["Compact log entry"] }),
    "runtimes.list": () => ({ runtimes: [] }),
  }, 390);
  await app.waitFor("Compact log entry");
  await app.press("Back to Dashboard menu");
  await app.press("label:Open runtimes");
  await app.waitFor("No runtimes listed by the Gateway.");
  await app.press("Back to Dashboard menu");
  await app.waitFor("Server Logs");
});

test("Server Logs keeps the current tail during a manual refresh and clears it on failure", async () => {
  let reply: ((result: null) => void) | undefined;
  let calls = 0;
  const app = await openDashboard("logs", {
    "daemon.logs": () => ++calls === 1
      ? { file: "refresh-fixture.log", logs: ["Refresh fixture entry"] }
      : new Promise<null>(resolve => { reply = resolve; }),
  });
  await app.waitFor("Refresh fixture entry");
  const refreshing = app.press("Refresh Gateway logs");
  await app.waitUntil(() => reply !== undefined);
  try {
    await app.waitFor("Loading Gateway logs…");
    expect(app.shows("refresh-fixture.log")).toBe(true);
    expect(app.shows("Refresh fixture entry")).toBe(true);
  } finally {
    reply?.(null);
    await refreshing;
  }
  await app.waitFor("Could not load Gateway logs. Request fewer lines or choose a specific level.");
  expect(app.shows("refresh-fixture.log")).toBe(false);
  expect(app.shows("Refresh fixture entry")).toBe(false);
});

test("Runtimes explains manual installation on unsupported gateways", async () => {
  const app = await openDashboard("runtimes", { "runtimes.list": () => ({ runtimes: [
    { name: "fixture-runtime", status: "missing", deps: [], supported_on_current_os: false },
    { name: "manually-installed-runtime", status: "ready", bin_path: "/fixture/bin/runtime", supported_on_current_os: false },
  ] }) });
  await app.waitFor("fixture-runtime");
  await app.waitFor("Manual installation required. Automatic installation is unavailable on this Gateway.");
  await app.waitFor("/fixture/bin/runtime");
  await app.waitFor("Ready");
  expect(app.shows("Install fixture-runtime")).toBe(false);
});

test("Runtimes reads Core inventory after acceptance without progress events", async () => {
  let lists = 0;
  const runtime = { name: "fixture-runtime", status: "missing", deps: [], supported_on_current_os: true };
  const app = await openDashboard("runtimes", {
    "runtimes.list": () => ({ runtimes: [++lists === 1 ? runtime : { ...runtime, status: "ready", version: "fixture-version" }] }),
    "runtimes.install": () => ({ accepted: true }),
  });
  await app.waitFor("Install fixture-runtime");
  await app.press("Install fixture-runtime");
  await app.waitFor("fixture-version");
  expect(lists).toBe(2);
  expect(app.shows("Install fixture-runtime")).toBe(false);
});

test("Runtimes refreshes an in-flight install after an event gap", async () => {
  let lists = 0;
  const runtime = { name: "fixture-runtime", status: "missing", deps: [], supported_on_current_os: true };
  const app = await openDashboard("runtimes", {
    "runtimes.list": () => ({ runtimes: [{ ...runtime, status: ["missing", "bootstrapping", "ready"][lists++] }] }),
    "runtimes.install": () => ({ accepted: true }),
  });
  await app.waitFor("Install fixture-runtime");
  await app.press("Install fixture-runtime");
  await app.waitUntil(() => lists === 2);
  await app.waitFor("Installing");
  await app.host.send("aleph.event", { topic: "connection.stale", data: { dropped: 1 } });
  await app.waitFor("Ready");
  expect(lists).toBe(3);
});

test("Runtimes rescan keeps submission guarded when the probe still reports Missing", async () => {
  const runtime = { name: "fixture-runtime", status: "missing", deps: [], supported_on_current_os: true };
  let installs = 0;
  let lists = 0;
  let rescans = 0;
  let reply: ((result: { accepted: boolean }) => void) | undefined;
  const app = await openDashboard("runtimes", {
    "runtimes.list": () => {
      lists += 1;
      return { runtimes: [lists < 3 ? runtime : { ...runtime, status: "ready" }] };
    },
    "runtimes.refresh": () => { rescans += 1; return { runtimes: [runtime] }; },
    "runtimes.install": () => { installs += 1; return new Promise(resolve => { reply = resolve; }); },
  });
  await app.waitFor("Install fixture-runtime");
  const installing = app.press("Install fixture-runtime");
  await app.waitUntil(() => reply !== undefined);
  try {
    await app.host.send("aleph.event", { topic: "runtimes.install.progress", data: { step: runtime.name, status: "started" } });
    await app.press("Rescan runtimes");
    await app.waitUntil(() => rescans === 1 && !app.shows("Checking runtimes…"));
    expect(app.shows("Installing fixture-runtime…")).toBe(true);
    expect(app.shows("Install fixture-runtime")).toBe(false);
  } finally {
    reply?.({ accepted: true });
    await installing;
  }
  await app.waitUntil(() => lists === 2 && !app.shows("Checking runtimes…"));
  await app.press("Rescan runtimes");
  await app.waitUntil(() => rescans === 2 && !app.shows("Checking runtimes…"));
  expect(app.shows("Installing fixture-runtime…")).toBe(true);
  expect(app.shows("Install fixture-runtime")).toBe(false);
  await app.host.send("aleph.event", { topic: "runtimes.install.progress", data: { step: runtime.name, status: "done" } });
  await app.waitFor("Ready");
  expect(installs).toBe(1);
});

test("Runtimes keeps terminal failure when the install reply arrives late", async () => {
  const runtime = { name: "fixture-runtime", status: "missing", deps: [], supported_on_current_os: true };
  let lists = 0;
  let reply: ((result: { accepted: boolean }) => void) | undefined;
  const app = await openDashboard("runtimes", {
    "runtimes.list": () => { lists += 1; return { runtimes: [runtime] }; },
    "runtimes.install": () => new Promise(resolve => { reply = resolve; }),
  });
  await app.waitFor("Install fixture-runtime");
  const installing = app.press("Install fixture-runtime");
  await app.waitUntil(() => reply !== undefined);
  await app.waitFor("Installing fixture-runtime…");
  await app.host.send("aleph.event", { topic: "runtimes.install.progress", data: {
    step: runtime.name, status: "failed", stderr: "Fixture installer output",
  } });
  await app.waitFor("Fixture installer output");
  await app.waitUntil(() => lists === 2);
  reply?.({ accepted: false });
  await installing;
  await app.waitFor("Install fixture-runtime");
  expect(app.shows("Fixture installer output")).toBe(true);
  expect(lists).toBe(2);
});
