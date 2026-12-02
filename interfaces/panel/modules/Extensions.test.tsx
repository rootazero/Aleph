import { expect, open, test } from "nsh/test";

const CONNECTED = { state: "connected", endpoint: "https://aleph.test", subject: "0123456789abcdef0123456789abcdef", pairing: false };

test("Extensions manages the real MCP provider route through config and lifecycle RPCs", async () => {
  let provider: {
    state: string;
    enabled: boolean;
    desired_revision: string;
    actual_revision: string | null;
    error: string | null;
  } = {
    state: "provider_running",
    enabled: false,
    desired_revision: "revision-2",
    actual_revision: "revision-1",
    error: null as string | null,
  };
  const calls: Array<{ method: string; params: unknown }> = [];
  const handlers = {
    "aleph.connection": () => CONNECTED,
    "aleph.rpc": async ({ method, params }: { method: string; params: unknown }) => {
      calls.push({ method, params });
      if (method === "health") return { result: { status: "healthy" } };
      if (method === "panel.capabilities.snapshot") return { result: { revision: 1, declarations: [], project_context: { project_id: null, generation: 0 } } };
      if (method === "extensions.installed") return { result: { extensions: [] } };
      if (method === "mcp_config.provider_status") return { result: provider };
      if (method === "config.patch") {
        expect(params).toEqual({ path: "mcp_provider", patch: { enabled: true } });
        provider = { ...provider, enabled: true, desired_revision: "revision-3" };
        return { result: { status: "ok" } };
      }
      if (method === "mcp_config.provider_start") {
        expect(params).toEqual({});
        provider = { ...provider, state: "ready", actual_revision: provider.desired_revision };
        return { result: provider };
      }
      if (method === "mcp_config.provider_stop") {
        expect(params).toEqual({});
        provider = { ...provider, state: "stopped", actual_revision: null };
        return { result: provider };
      }
      return { error: { code: -32601, message: "fixture RPC unavailable" } };
    },
  };
  const app = await open("../App.tsx", { platform: "macos", width: 1024, height: 768, host: { handlers } });
  await app.waitFor("Gateway: healthy");
  await app.press("Open Extensions");
  await app.waitFor("MCP Provider");
  await app.waitFor("State · provider_running");
  await app.waitFor("Desired revision · revision-2");
  await app.waitFor("Actual revision · revision-1");

  await app.press("label:Enable MCP Provider");
  await app.waitFor("Desired revision · revision-3");
  expect(calls.filter(call => call.method === "config.patch").map(call => call.params))
    .toEqual([{ path: "mcp_provider", patch: { enabled: true } }]);

  await app.press("label:Start MCP Provider");
  await app.waitFor("State · ready");
  await app.press("label:Stop MCP Provider");
  await app.waitFor("State · stopped");
  expect(calls.filter(call => call.method === "mcp_config.provider_start").map(call => call.params)).toEqual([{}]);
  expect(calls.filter(call => call.method === "mcp_config.provider_stop").map(call => call.params)).toEqual([{}]);
});

test("Extensions shows MCP provider errors from status and lifecycle receipts", async () => {
  let provider = {
    state: "provider_failed",
    enabled: true,
    desired_revision: "target-4",
    actual_revision: "actual-3",
    error: "Fixture provider failed to start",
  };
  const handlers = {
    "aleph.connection": () => CONNECTED,
    "aleph.rpc": async ({ method }: { method: string }) => {
      if (method === "health") return { result: { status: "healthy" } };
      if (method === "panel.capabilities.snapshot") return { result: { revision: 1, declarations: [], project_context: { project_id: null, generation: 0 } } };
      if (method === "extensions.installed") return { result: { extensions: [] } };
      if (method === "mcp_config.provider_status") return { result: provider };
      if (method === "mcp_config.provider_start") return { result: { ...provider, error: "Fixture start receipt error" } };
      return { error: { code: -32601, message: "fixture RPC unavailable" } };
    },
  };
  const app = await open("../App.tsx", { platform: "macos", width: 1024, height: 768, host: { handlers } });
  await app.waitFor("Gateway: healthy");
  await app.press("Open Extensions");
  await app.waitFor("Provider error · Fixture provider failed to start");
  await app.press("label:Start MCP Provider");
  await app.waitFor("Fixture start receipt error");
});
