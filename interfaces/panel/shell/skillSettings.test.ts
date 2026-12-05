import { expect, test } from "nsh/test";
import { RpcError, type PanelSdk } from "./sdk";
import { createSkillSettings, type SkillStatus } from "./skillSettings";

const skill: SkillStatus = {
  id: "fixture-skill", name: "Fixture skill", description: "Fixture", source_label: "Aleph",
  scope: "system", disabled: false, eligible: true, api_key_set: false,
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

function modelFixture(answers: Record<string, (params: Record<string, unknown>) => unknown>) {
  let active = true;
  let scope = {};
  const calls: { method: string; params: Record<string, unknown> }[] = [];
  const events = new Map<string, Set<(event: { topic: string; data: unknown }) => void>>();
  const invalidators = new Set<() => void>();
  const invoke = async (method: string, params: Record<string, unknown> = {}) => {
    calls.push({ method, params });
    const answer = answers[method];
    if (!answer) throw new RpcError(-32601, "method unavailable");
    return await answer(params);
  };
  const sdk = {
    key: "aleph:settings", generation: 1,
    active: () => active,
    invoke,
    invokeOnConnection: invoke,
    connectionScope: () => scope,
    onInvalidate(listener: () => void) { invalidators.add(listener); return () => invalidators.delete(listener); },
    on(topic: string, listener: (event: { topic: string; data: unknown }) => void) {
      const listeners = events.get(topic) ?? new Set();
      listeners.add(listener);
      events.set(topic, listeners);
      return () => listeners.delete(listener);
    },
  } as unknown as PanelSdk;
  const model = createSkillSettings(sdk);
  return {
    model, calls,
    emit(topic: string, data: unknown = {}) {
      for (const listener of events.get(topic) ?? []) listener({ topic, data });
    },
    replaceConnection() { scope = {}; this.emit("connection.stale"); },
    dispose() { active = false; model.dispose(); },
  };
}

const settle = async () => {
  await new Promise((resolve) => setTimeout(resolve, 0));
};

test("skill legacy writes require authoritative target values and never echo credentials", async () => {
  const secret = "fixture-secret-never-echo";
  let statusReads = 0;
  let credentialWrites = 0;
  const fixture = modelFixture({
    "skills.status": () => {
      statusReads += 1;
      return { skills: [{ ...skill }], catalog: "ready" };
    },
    "skills.update": (params) => {
      if (params.api_key !== undefined) {
        credentialWrites += 1;
        return { skill: { ...skill, api_key_set: credentialWrites > 1 } };
      }
      return {};
    },
  });
  await settle();

  await fixture.model.setEnabled(skill, false);
  expect(fixture.model.skills()[0].disabled).toBe(false);
  expect(fixture.model.issue()).toContain("did not confirm");

  await fixture.model.setScope(skill.id, "disabled");
  expect(fixture.model.skills()[0].scope).toBe("system");
  expect(fixture.model.skills()[0].disabled).toBe(false);
  expect(fixture.model.issue()).toContain("did not confirm");

  await fixture.model.saveApiKey(skill.id, secret);
  expect(fixture.model.skills()[0].api_key_set).toBe(false);
  expect(fixture.model.issue()).toContain("did not confirm");
  expect(fixture.model.issue()).not.toContain(secret);
  expect(JSON.stringify(fixture.model.skills())).not.toContain(secret);
  await fixture.model.saveApiKey(skill.id, secret);
  expect(fixture.model.skills()[0].api_key_set).toBe(true);
  expect(fixture.model.issue()).toBe("");
  expect(fixture.model.issue()).not.toContain(secret);
  const writesBeforeBlank = fixture.calls.length;
  await fixture.model.saveApiKey(skill.id, "   ");
  expect(fixture.calls).toHaveLength(writesBeforeBlank);
  expect(fixture.model.issue()).toBe("API key cannot be empty.");
  expect(statusReads).toBe(4);
  fixture.dispose();
});

test("skill readback covers a queued external event without clearing a mismatch", async () => {
  const write = deferred<unknown>();
  let statusReads = 0;
  const fixture = modelFixture({
    "skills.status": () => {
      statusReads += 1;
      return { skills: [{ ...skill }], catalog: "ready" };
    },
    "skills.update": () => write.promise,
  });
  await settle();
  const updating = fixture.model.setScope(skill.id, "tool");
  fixture.emit("tools.changed", { scope: "skills" });
  fixture.emit("tools.changed", { scope: "skills" });
  write.resolve({});
  await updating;
  expect(statusReads).toBe(2);
  expect(fixture.model.issue()).toContain("did not confirm");
  expect(fixture.model.busy()).toBe(false);
  fixture.dispose();
});

test("skill stale connections and disposal fence late catalog and activation responses", async () => {
  const firstStatus = deferred<unknown>();
  let statusReads = 0;
  const fixture = modelFixture({
    "skills.status": () => {
      statusReads += 1;
      if (statusReads === 1) return firstStatus.promise;
      return { skills: [{ ...skill, name: "Current connection", scope: "tool" }], catalog: "ready" };
    },
    "capabilities.settings.list": () => ({ items: [] }),
  });
  expect(statusReads).toBe(1);
  fixture.replaceConnection();
  firstStatus.resolve({ skills: [{ ...skill, name: "Stale connection", scope: "standalone" }], catalog: "ready" });
  await settle();
  expect(statusReads).toBe(2);
  expect(fixture.model.skills().map((row) => row.name)).toEqual(["Current connection"]);
  expect(fixture.model.skills()[0].scope).toBe("tool");
  expect(fixture.calls.filter((call) => call.method === "capabilities.settings.list")).toHaveLength(1);
  fixture.dispose();

  const pending = deferred<unknown>();
  const unmounted = modelFixture({ "skills.status": () => pending.promise });
  unmounted.dispose();
  pending.resolve({ skills: [{ ...skill, name: "Late unmounted" }], catalog: "ready" });
  await settle();
  expect(unmounted.model.skills()).toEqual([]);
  expect(unmounted.calls).toHaveLength(1);
});
