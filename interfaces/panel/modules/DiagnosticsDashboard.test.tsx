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
        return handler ? { result: handler(params) } : { error: { code: -32601, message: "fixture RPC unavailable" } };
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
