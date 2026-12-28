import { expect, open, test } from "nsh/test";

const primary = { provider: "Main", model: "chat" };
const backup = { provider: "Spare", model: "org/m" };
const other = { provider: "Main", model: "small" };

for (const width of [1180, 390]) {
  test(`model_policy_roundtrip ${width}`, async () => {
    let saved = {
      version: "v1", mode: "auto", selection: { ordered: [backup, other] } as "automatic" | { ordered: typeof backup[] },
      excluded: [], automatic_grants: [], delegation_grants: [], notes: [],
    };
    let fail = true;
    let rebind: unknown;
    const view = () => ({ ...saved, primary, choices: [primary, backup, other], candidates: [other],
      invalid: rebind ? [] : [{ scope: "manual", target: backup, reason: "mount_changed" }], legacy: [] });
    const app = await open("../App.tsx", { platform: "macos", width, height: 820, host: { handlers: {
      "aleph.connection": () => ({ state: "connected", endpoint: "https://aleph.test", subject: "0".repeat(64), pairing: false, workspace_v1: false }),
      "aleph.rpc": ({ method, params }: { method: string; params: typeof saved }) => {
        if (method === "providers.model_policy.get") return { result: view() };
        if (method === "providers.model_policy.update") {
          if (fail) { fail = false; return { error: { code: -32603, message: "Disk busy" } }; }
          const { rebind: requested, ...policy } = params as typeof saved & { rebind?: unknown };
          rebind = requested;
          saved = { ...policy, version: "v2" };
          return { result: view() };
        }
        if (method === "providers.list") return { result: { providers: [] } };
        if (method === "agents.list") return { result: { agents: [{ id: "main", name: "Main" }], default_id: "main" } };
        if (method === "sessions.list") return { result: { sessions: [], count: 0 } };
        return { result: {} };
      },
    } } });
    await app.keyboard.press("mod+,");
    await app.press("label:Settings page: Model providers");
    await app.press("Model policy");
    await app.waitFor("Endpoint or identity changed");
    await app.press("Rebind grant");
    await app.press("label:Move down Spare / org/m");
    await app.press("Default only");
    await app.press("Save policy");
    await app.waitFor("Disk busy");
    await app.keyboard.press("enter");
    await app.waitFor("Policy saved.");
    expect(saved.mode).toBe("default");
    expect(rebind).toEqual([{ scope: "manual", target: backup }]);
    expect(saved.selection).toEqual({ ordered: [other, backup] });
    await app.press("Auto failover");
    await app.press("Save policy");
    expect(saved.mode).toBe("auto");
    expect(saved.selection).toEqual({ ordered: [other, backup] });
    await app.press("label:Remove Main / small");
    await app.press("label:Remove Spare / org/m");
    await app.press("Save policy");
    expect(saved.selection).toEqual({ ordered: [] });
    await app.press("Allow delegation");
    await app.type("label:User note", "Translation");
    await app.press("Restore automatic order");
    await app.press("Save policy");
    expect(saved.selection).toBe("automatic");
    expect(saved.delegation_grants).toEqual([primary]);
    expect(saved.automatic_grants).toEqual([]);
    expect(saved.notes).toEqual([{ target: primary, note: "Translation" }]);
  });
}

test("model_policy_legacy_rebind names the whole provider ladder before saving", async () => {
  const legacy = { provider: "Spare", models: ["org/first", "org/second"], reason: "mount_changed" };
  const view = { version: "v1", mode: "auto", selection: null, primary, choices: [primary], candidates: [],
    legacy: ["Spare"], legacy_invalid: [legacy], invalid: [], excluded: [], automatic_grants: [], delegation_grants: [], notes: [] };
  let saved: Record<string, unknown> = {};
  const app = await open("../App.tsx", { platform: "macos", width: 390, height: 820, host: { handlers: {
    "aleph.connection": () => ({ state: "connected", endpoint: "https://aleph.test", subject: "0".repeat(64), pairing: false, workspace_v1: false }),
    "aleph.rpc": ({ method, params }: { method: string; params: Record<string, unknown> }) => {
      if (method === "providers.model_policy.get") return { result: view };
      if (method === "providers.model_policy.update") {
        saved = params;
        return { result: { ...view, legacy_invalid: [], invalid: [
          { scope: "manual", target: { provider: "Spare", model: "org/first" }, reason: "cooling" },
          { scope: "manual", target: { provider: "Spare", model: "org/second" }, reason: "deprecated" },
        ] } };
      }
      if (method === "providers.list") return { result: { providers: [] } };
      if (method === "agents.list") return { result: { agents: [{ id: "main", name: "Main" }], default_id: "main" } };
      if (method === "sessions.list") return { result: { sessions: [], count: 0 } };
      return { result: {} };
    },
  } } });
  await app.keyboard.press("mod+,");
  await app.press("label:Settings page: Model providers");
  await app.press("Model policy");
  await app.waitFor("Provider fallback · Spare");
  await app.waitFor("org/first → org/second");
  expect(app.shows("Rebind grant")).toBe(false);
  await app.press("Rebind all fallback models");
  await app.press("Save policy");
  await app.waitFor("Policy saved.");
  expect(saved.legacy_rebind).toEqual(["Spare"]);
  expect(saved.selection).toBe(null);
  expect(saved.rebind ?? []).toEqual([]);
  await app.waitFor("Manual fallback · Spare / org/first");
  await app.waitFor("Cooling down");
  await app.waitFor("Manual fallback · Spare / org/second");
  await app.waitFor("Model retired");
  expect(app.shows("Rebind grant")).toBe(false);
  expect(app.shows("Rebind all fallback models")).toBe(false);
});
