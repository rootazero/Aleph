import { expect, open, test } from "nsh/test";

const CONNECTED = { state: "connected", endpoint: "https://aleph.test", subject: "0123456789abcdef0123456789abcdef", pairing: false };
type Status = { state: string; enabled: boolean; desired_revision: string | null; actual_revision: string | null; error: string | null };
type RpcCall = { method: string; params: unknown };

async function openExtensions(handlers: Record<string, unknown>) {
  const app = await open("../App.tsx", {
    platform: "macos", width: 1024, height: 768, host: { handlers },
    storage: {
      [`aleph.panel.layout.v1:${CONNECTED.endpoint}:${CONNECTED.subject}`]: JSON.stringify({
        version: 1, order: [], hidden: [], active: { plugin_id: "aleph", tab_id: "overview" },
      }),
    },
  });
  await app.waitFor("Gateway: healthy");
  await app.press("Open Extensions");
  await app.waitFor("Extensions");
  return app;
}

const keyOf = (call: RpcCall) => (call.params as { idempotency_key?: unknown }).idempotency_key;

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { promise, resolve };
}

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

test("Extensions keeps confirmed Provider write result when catalog refresh fails", async () => {
  const handlers = {
    "aleph.connection": () => CONNECTED,
    "aleph.rpc": async ({ method }: { method: string }) => {
      if (method === "health") return { result: { status: "healthy" } };
      if (method === "panel.capabilities.snapshot") return { result: { revision: 1, declarations: [], project_context: { project_id: null, generation: 0 } } };
      if (method === "extensions.installed") return { result: { extensions: [] } };
      if (method === "mcp_config.provider_status") return { result: { state: "stopped", enabled: false, desired_revision: "rev-1", actual_revision: null, error: null } };
      if (method === "extensions.catalog") throw new Error("Catalog refresh failed");
      if (method === "config.patch") return { result: { success: true, live_applied: ["mcp_provider"], warnings: ["Reload deferred"] } };
      return { error: { code: -32601, message: "fixture RPC unavailable" } };
    },
  };
  const app = await openExtensions(handlers);
  await app.waitFor("State · stopped");
  await app.press("Browse catalog");
  await app.waitFor("Extension catalog unavailable · Catalog refresh failed");
  await app.press("label:Enable MCP Provider");
  await app.waitFor("Provider configuration saved. Applied live: mcp_provider. Warning: Reload deferred");
  await app.waitFor("Extension catalog unavailable · Catalog refresh failed");
});

test("Extensions keeps extension writes available when Provider status reads fail", async () => {
  let enabled = true;
  let toggles = 0;
  const handlers = {
    "aleph.connection": () => CONNECTED,
    "aleph.rpc": async ({ method }: { method: string }) => {
      if (method === "health") return { result: { status: "healthy" } };
      if (method === "panel.capabilities.snapshot") return { result: { revision: 1, declarations: [], project_context: { project_id: null, generation: 0 } } };
      if (method === "extensions.installed") return { result: { extensions: [{ id: "fixture", name: "Fixture", kind: "tool", enabled, installed: true, update_available: false }] } };
      if (method === "mcp_config.provider_status") return { error: { code: -32601, message: "Method not found" } };
      if (method === "extensions.toggle") { toggles += 1; enabled = !enabled; return { result: { ok: true } }; }
      return { error: { code: -32601, message: "fixture RPC unavailable" } };
    },
  };
  const app = await openExtensions(handlers);
  await app.waitFor("Fixture");
  await app.waitFor("Provider status unavailable · Method not found");
  await app.press("label:Disable Fixture");
  await app.waitFor("Disabled");
  await app.press("label:Enable Fixture");
  await app.waitFor("Enabled");
  expect(toggles).toBe(2);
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

test("Extensions keeps Provider writes available when installed-extension refresh fails", async () => {
  let provider: Status = { state: "ready", enabled: true, desired_revision: "rev-2", actual_revision: "rev-2", error: null };
  const handlers = {
    "aleph.connection": () => CONNECTED,
    "aleph.rpc": async ({ method }: { method: string }) => {
      if (method === "health") return { result: { status: "healthy" } };
      if (method === "panel.capabilities.snapshot") return { result: { revision: 1, declarations: [], project_context: { project_id: null, generation: 0 } } };
      if (method === "extensions.installed") throw new Error("Extension directory read failed");
      if (method === "mcp_config.provider_status") return { result: provider };
      if (method === "mcp_config.provider_start") {
        provider = { ...provider, state: "ready" };
        return { result: provider };
      }
      if (method === "mcp_config.provider_stop") {
        provider = { ...provider, state: "stopped", actual_revision: null };
        return { result: provider };
      }
      return { error: { code: -32601, message: "fixture RPC unavailable" } };
    },
  };
  const app = await openExtensions(handlers);
  await app.waitFor("State · ready");
  await app.waitFor("Installed extensions unavailable · Extension directory read failed");
  await app.press("label:Start MCP Provider");
  await app.waitFor("State · ready");
  await app.press("label:Stop MCP Provider");
  await app.waitFor("State · stopped");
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

for (const operation of ["start", "stop", "config"] as const) {
  test(`Extensions consumes delayed Provider ${operation} settlement after remount`, async () => {
    const method = operation === "config" ? "config.patch" : `mcp_config.provider_${operation}`;
    const button = { start: "Start", stop: "Stop", config: "Enable" }[operation];
    const before: Status = {
      state: operation === "stop" ? "ready" : "stopped", enabled: operation !== "config",
      desired_revision: "target-5", actual_revision: operation === "stop" ? "target-5" : null, error: null,
    };
    const after: Status = {
      ...before, state: operation === "start" ? "ready" : "stopped", enabled: true,
      desired_revision: "target-6", actual_revision: operation === "start" ? "target-6" : null,
      error: operation === "start" ? "Directory discovery failed" : null,
    };
    const writeStarted = deferred<void>();
    const receipt = deferred<{ result: unknown }>();
    const staleStatus = deferred<{ result: Status }>();
    const remountRead = deferred<void>();
    const calls: RpcCall[] = [];
    let statusReads = 0;
    const handlers = {
      "aleph.connection": () => CONNECTED,
      "aleph.rpc": async ({ method: called, params }: RpcCall) => {
        calls.push({ method: called, params });
        if (called === "health") return { result: { status: "healthy" } };
        if (called === "panel.capabilities.snapshot") return { result: { revision: 1, declarations: [], project_context: { project_id: null, generation: 0 } } };
        if (called === "extensions.installed" || called === "extensions.catalog") return { result: { extensions: [] } };
        if (called === method) {
          writeStarted.resolve();
          return receipt.promise;
        }
        if (called === "mcp_config.provider_status") {
          statusReads += 1;
          if (statusReads === 1) return { result: before };
          if (statusReads === 2) {
            remountRead.resolve();
            return staleStatus.promise;
          }
          if (operation === "config") return { result: after };
          return { error: { code: -32090, message: "Provider status temporarily unavailable" } };
        }
        return { error: { code: -32601, message: "fixture RPC unavailable" } };
      },
    };
    const app = await openExtensions(handlers);
    await app.waitFor(`State · ${before.state}`);
    const writing = app.press(`label:${button} MCP Provider`);
    await writeStarted.promise;
    expect(calls.some(call => call.method === method)).toBe(true);
    await app.press("Back to Chat");
    await app.waitFor("label:Aleph Hub");
    const reopening = app.press("label:Aleph Hub");
    await remountRead.promise;

    const write = calls.find(call => call.method === method)!;
    expect(keyOf(write)).toMatch(/^[0-9a-f-]{36}$/);
    receipt.resolve({ result: operation === "config" ? { success: true, live_applied: ["mcp_provider"] } : after });
    if (operation === "config") {
      await app.waitFor("Provider configuration saved. Applied live: mcp_provider.");
    } else {
      await app.waitFor(operation === "start"
        ? "Provider start reported an error: Directory discovery failed" : "Provider stop completed.");
      await app.waitFor("Provider status unavailable · Provider status temporarily unavailable");
    }
    await app.waitFor(`State · ${after.state}`);
    await app.waitFor("Desired revision · target-6");
    expect(statusReads).toBe(3);
    expect(calls.filter(call => call.method === "extensions.installed")).toHaveLength(2);

    staleStatus.resolve({ result: before });
    await Promise.all([writing, reopening]);
    await app.press("Browse catalog");
    await app.waitFor("No catalog matches");
    expect(app.count("Desired revision · target-6")).toBe(1);
    expect(app.count("Desired revision · target-5")).toBe(0);
    if (after.error) expect(app.count(`Provider error · ${after.error}`)).toBe(1);
  });
}

for (const delayed of ["extensions.installed", "mcp_config.provider_status"] as const) {
  test(`Extensions leaves the other lane usable while ${delayed} is pending`, async () => {
    const provider: Status = { state: "ready", enabled: true, desired_revision: "rev-1", actual_revision: "rev-1", error: null };
    const pending = deferred<void>();
    const reading = deferred<void>();
    const wrote = deferred<void>();
    let holdRead = false;
    let released = false;
    let providerState = provider;
    let enabled = true;
    const handlers = {
      "aleph.connection": () => CONNECTED,
      "aleph.rpc": async ({ method }: { method: string }) => {
        if (method === "health") return { result: { status: "healthy" } };
        if (method === "panel.capabilities.snapshot") return { result: { revision: 1, declarations: [], project_context: { project_id: null, generation: 0 } } };
        if (method === delayed && holdRead) {
          holdRead = false;
          reading.resolve();
          await pending.promise;
          released = true;
        }
        if (method === "extensions.installed") return { result: { extensions: [{ id: "fixture", name: "Fixture", kind: "tool", enabled, installed: true, update_available: false }] } };
        if (method === "mcp_config.provider_status") return { result: providerState };
        if (method === "extensions.toggle") {
          enabled = false;
          wrote.resolve();
          return { result: { ok: true } };
        }
        if (method === "mcp_config.provider_stop") {
          providerState = { ...providerState, state: "stopped", actual_revision: null };
          wrote.resolve();
          return { result: providerState };
        }
        return { error: { code: -32601, message: "fixture RPC unavailable" } };
      },
    };
    const app = await openExtensions(handlers);
    await app.waitFor("State · ready");
    await app.waitFor("Fixture");
    const providerWrite = delayed === "extensions.installed";
    holdRead = true;
    const refreshing = app.press(providerWrite ? "Refresh extensions" : "label:Refresh MCP Provider status");
    await reading.promise;
    const writing = app.press(providerWrite ? "label:Stop MCP Provider" : "label:Disable Fixture");
    try {
      await Promise.race([wrote.promise, writing]);
      expect(providerWrite ? providerState.state === "stopped" : !enabled).toBe(true);
      expect(released).toBe(false);
    } finally {
      pending.resolve();
    }
    await Promise.all([refreshing, writing]);
    await app.waitFor(providerWrite ? "State · stopped" : "Disabled");
  });
}

test("Extensions reuses an unknown Start idempotency key after same-connection remount", async () => {
  const calls: RpcCall[] = [];
  let starts = 0;
  let provider: Status = { state: "stopped", enabled: true, desired_revision: "rev-1", actual_revision: null, error: null };
  const handlers = {
    "aleph.connection": () => CONNECTED,
    "aleph.rpc": async ({ method, params }: RpcCall) => {
      calls.push({ method, params });
      if (method === "health") return { result: { status: "healthy" } };
      if (method === "panel.capabilities.snapshot") return { result: { revision: 1, declarations: [], project_context: { project_id: null, generation: 0 } } };
      if (method === "extensions.installed") return { result: { extensions: [] } };
      if (method === "mcp_config.provider_status") return { result: provider };
      if (method === "mcp_config.provider_start") {
        starts += 1;
        if (starts === 1) return { error: { code: -32090, message: "Gateway connection unavailable" } };
        provider = { ...provider, state: "ready", actual_revision: "rev-1" };
        return { result: provider };
      }
      return { error: { code: -32601, message: "fixture RPC unavailable" } };
    },
  };
  const app = await openExtensions(handlers);
  await app.waitFor("State · stopped");
  await app.press("label:Start MCP Provider");
  await app.waitFor("The provider action outcome is unknown. Refresh provider status before retrying.");
  await app.press("Back to Chat");
  await app.waitFor("label:Aleph Hub");
  await app.press("label:Aleph Hub");
  await app.waitFor("State · stopped");
  await app.press("label:Start MCP Provider");
  await app.waitFor("State · ready");
  const startCalls = calls.filter((call) => call.method === "mcp_config.provider_start");
  expect(startCalls).toHaveLength(2);
  expect(keyOf(startCalls[1])).toBe(keyOf(startCalls[0]));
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
