import { expect, open, test } from "nsh/test";

const CONNECTED = { state: "connected", endpoint: "https://aleph.test", subject: "0123456789abcdef0123456789abcdef", pairing: false };
type Status = { state: string; enabled: boolean; desired_revision: string | null; actual_revision: string | null; error: string | null };
type RpcCall = { method: string; params: unknown };

async function openExtensions(handlers: Record<string, unknown>) {
  const app = await open("../App.tsx", { platform: "macos", width: 1024, height: 768, host: { handlers } });
  await app.waitFor("Gateway: healthy");
  await app.press("Open Extensions");
  await app.waitFor("Extensions");
  return app;
}

const keyOf = (call: RpcCall) => (call.params as { idempotency_key?: unknown }).idempotency_key;

test("Extensions manages MCP Provider through the real App route and reports config application", async () => {
  let provider: Status = {
    state: "provider_running", enabled: false, desired_revision: "revision-2", actual_revision: "revision-1", error: null,
  };
  let statusUnavailable = false;
  const calls: RpcCall[] = [];
  const handlers = {
    "aleph.connection": () => CONNECTED,
    "aleph.rpc": async ({ method, params }: RpcCall) => {
      calls.push({ method, params });
      if (method === "health") return { result: { status: "healthy" } };
      if (method === "panel.capabilities.snapshot") return { result: { revision: 1, declarations: [], project_context: { project_id: null, generation: 0 } } };
      if (method === "extensions.installed") return { result: { extensions: [] } };
      if (method === "mcp_config.provider_status") {
        return statusUnavailable
          ? { error: { code: -32090, message: "Provider supervisor refresh unavailable" } }
          : { result: provider };
      }
      if (method === "config.patch") {
        const args = params as { path: string; patch: { enabled: boolean }; idempotency_key: string };
        expect(args.path).toBe("mcp_provider");
        expect(args.patch).toEqual({ enabled: true });
        expect(args.idempotency_key).toMatch(/^[0-9a-f-]{36}$/);
        statusUnavailable = true;
        return { result: { success: true, live_applied: ["mcp_provider"], warnings: ["Provider reload deferred"] } };
      }
      if (method === "mcp_config.provider_start") {
        expect(keyOf({ method, params })).toMatch(/^[0-9a-f-]{36}$/);
        provider = { ...provider, state: "ready", actual_revision: provider.desired_revision };
        return { result: provider };
      }
      if (method === "mcp_config.provider_stop") {
        expect(keyOf({ method, params })).toMatch(/^[0-9a-f-]{36}$/);
        provider = { ...provider, state: "stopped", actual_revision: null };
        return { result: provider };
      }
      return { error: { code: -32601, message: "fixture RPC unavailable" } };
    },
  };
  const app = await openExtensions(handlers);
  await app.waitFor("State · provider_running");
  await app.waitFor("Desired revision · revision-2");
  await app.waitFor("Actual revision · revision-1");

  await app.press("label:Enable MCP Provider");
  await app.waitFor("Provider configuration saved. Applied live: mcp_provider. Warning: Provider reload deferred");
  await app.waitFor("Provider status unavailable · Provider supervisor refresh unavailable");
  statusUnavailable = false;
  provider = { ...provider, enabled: true, desired_revision: "revision-3" };
  await app.press("label:Refresh MCP Provider status");
  await app.waitFor("Desired revision · revision-3");
  const configCall = calls.find(call => call.method === "config.patch")!;
  expect(configCall.params).toEqual({ path: "mcp_provider", patch: { enabled: true }, idempotency_key: keyOf(configCall) });

  await app.press("label:Start MCP Provider");
  await app.waitFor("State · ready");
  await app.press("label:Stop MCP Provider");
  await app.waitFor("State · stopped");
  for (const method of ["mcp_config.provider_start", "mcp_config.provider_stop"]) {
    const call = calls.find(item => item.method === method)!;
    expect(call.params).toEqual({ idempotency_key: keyOf(call) });
  }
});

test("Extensions keeps installed extensions visible when Provider status RPC is unavailable", async () => {
  const handlers = {
    "aleph.connection": () => CONNECTED,
    "aleph.rpc": async ({ method }: { method: string }) => {
      if (method === "health") return { result: { status: "healthy" } };
      if (method === "panel.capabilities.snapshot") return { result: { revision: 1, declarations: [], project_context: { project_id: null, generation: 0 } } };
      if (method === "extensions.installed") return { result: { extensions: [] } };
      if (method === "mcp_config.provider_status") return { error: { code: -32601, message: "Method not found" } };
      return { error: { code: -32601, message: "fixture RPC unavailable" } };
    },
  };
  const app = await openExtensions(handlers);
  await app.waitFor("No installed extensions");
  await app.waitFor("Provider status unavailable · Method not found");
  expect(app.count("No installed extensions")).toBe(1);
});

test("Extensions keeps Provider status visible when installed extensions fail and reports rejected writes", async () => {
  const calls: RpcCall[] = [];
  const handlers = {
    "aleph.connection": () => CONNECTED,
    "aleph.rpc": async ({ method, params }: RpcCall) => {
      calls.push({ method, params });
      if (method === "health") return { result: { status: "healthy" } };
      if (method === "panel.capabilities.snapshot") return { result: { revision: 1, declarations: [], project_context: { project_id: null, generation: 0 } } };
      if (method === "extensions.installed") throw new Error("Extension directory read failed");
      if (method === "mcp_config.provider_status") return { result: { state: "ready", enabled: true, desired_revision: "rev-2", actual_revision: "rev-2", error: null } };
      if (method === "mcp_config.provider_start") throw new Error("Provider start transport rejected");
      return { error: { code: -32601, message: "fixture RPC unavailable" } };
    },
  };
  const app = await openExtensions(handlers);
  await app.waitFor("State · ready");
  await app.waitFor("Installed extensions unavailable · Extension directory read failed");
  await app.press("label:Start MCP Provider");
  await app.waitFor("Provider action failed: Provider start transport rejected");
});

test("Extensions applies a lifecycle receipt before showing its operation error", async () => {
  let provider: Status = {
    state: "provider_failed", enabled: true, desired_revision: "target-4", actual_revision: "actual-3", error: "Previous start failed",
  };
  const handlers = {
    "aleph.connection": () => CONNECTED,
    "aleph.rpc": async ({ method }: { method: string }) => {
      if (method === "health") return { result: { status: "healthy" } };
      if (method === "panel.capabilities.snapshot") return { result: { revision: 1, declarations: [], project_context: { project_id: null, generation: 0 } } };
      if (method === "extensions.installed") return { result: { extensions: [] } };
      if (method === "mcp_config.provider_status") return { result: provider };
      if (method === "mcp_config.provider_start") {
        provider = { ...provider, state: "ready", actual_revision: "target-4", error: "Directory discovery failed" };
        return { result: provider };
      }
      return { error: { code: -32601, message: "fixture RPC unavailable" } };
    },
  };
  const app = await openExtensions(handlers);
  await app.waitFor("Provider error · Previous start failed");
  await app.press("label:Start MCP Provider");
  await app.waitFor("State · ready");
  await app.waitFor("Provider start reported an error: Directory discovery failed");
  await app.waitFor("Provider error · Directory discovery failed");
});

test("Extensions retains a delayed Start result across navigation in the same Gateway connection", async () => {
  let provider: Status = {
    state: "stopped", enabled: true, desired_revision: "target-5", actual_revision: null, error: null,
  };
  const calls: RpcCall[] = [];
  const handlers = {
    "aleph.connection": () => CONNECTED,
    "aleph.rpc": async ({ method, params }: RpcCall) => {
      calls.push({ method, params });
      if (method === "health") return { result: { status: "healthy" } };
      if (method === "panel.capabilities.snapshot") return { result: { revision: 1, declarations: [], project_context: { project_id: null, generation: 0 } } };
      if (method === "extensions.installed") return { result: { extensions: [] } };
      if (method === "mcp_config.provider_status") return { result: provider };
      if (method === "mcp_config.provider_start") return new Promise((resolve) => {
        setTimeout(() => {
          provider = { ...provider, state: "ready", actual_revision: "target-5", error: "Directory discovery failed" };
          resolve({ result: provider });
        }, 500);
      });
      return { error: { code: -32601, message: "fixture RPC unavailable" } };
    },
  };
  const app = await openExtensions(handlers);
  await app.waitFor("State · stopped");
  await app.press("label:Start MCP Provider");
  await app.waitUntil(() => calls.some(call => call.method === "mcp_config.provider_start"));
  await app.press("Back to Overview");
  await app.waitFor("Open Extensions");

  const startCall = calls.find(call => call.method === "mcp_config.provider_start")!;
  expect(keyOf(startCall)).toMatch(/^[0-9a-f-]{36}$/);
  await app.waitUntil(() => provider.state === "ready");
  await app.press("Open Extensions");
  await app.waitFor("State · ready");
  await app.waitFor("Provider start reported an error: Directory discovery failed");
});

test("Extensions cannot Start a disabled MCP Provider", async () => {
  const calls: RpcCall[] = [];
  const handlers = {
    "aleph.connection": () => CONNECTED,
    "aleph.rpc": async ({ method, params }: RpcCall) => {
      calls.push({ method, params });
      if (method === "health") return { result: { status: "healthy" } };
      if (method === "panel.capabilities.snapshot") return { result: { revision: 1, declarations: [], project_context: { project_id: null, generation: 0 } } };
      if (method === "extensions.installed") return { result: { extensions: [] } };
      if (method === "mcp_config.provider_status") return { result: { state: "stopped", enabled: false, desired_revision: "rev-1", actual_revision: null, error: null } };
      return { error: { code: -32601, message: "fixture RPC unavailable" } };
    },
  };
  const app = await openExtensions(handlers);
  await app.waitFor("State · stopped");
  await expect(app.press("label:Start MCP Provider")).rejects.toThrow("is disabled");
});
