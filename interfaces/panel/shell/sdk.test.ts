import { createTranslator, resolveMessage } from "../i18n";
// The SDK's generation and dispose rules, against a stand-in shell.
import { projectPanelView } from "./view";
import { expect, test } from "nsh/test";
import { connectionChanged, createPanelRpc, type PanelRpcEnvelope, readConnection } from "./panelRpc";
import { createGatewayPluginSettings } from "./gatewayPluginSettings";
import { HOST_UNAVAILABLE, RpcError, type CommandSpec, type ConnectionState, createChatSends, createSdk, type PanelEvent, type ShellAccess } from "./sdk";
import { createReembedJob } from "./reembedJob";
import { capabilityReceiptMessage, capabilityRevisionConflict, capabilitySettings, setCapabilitySetting, type CapabilitySetting } from "./capabilitySettings";

const BINDING = "real-socket-1";
const CONNECTED: ConnectionState = { state: "connected", endpoint: "https://aleph.test", subject: null, pairing: false, voice_binding: BINDING };

test("Plugin Settings catalog discards older queries and invalidated connections", async () => {
  const host = standIn();
  const settings = createGatewayPluginSettings(createSdk("settings", 1, host.shell));
  const older = settings.search("older");
  const newer = settings.search("newer");
  expect(settings.search("newer")).toBe(newer);
  expect(host.calls.map((call) => call.envelope.params)).toEqual([{ query: "older" }, { query: "newer" }]);
  const current = { plugins: [], problems: [{ marketplace: "current", reason: "Fixture" }] };
  host.answer(current, 1);
  expect(await newer).toBe(true);
  host.answer({ plugins: [], problems: [] });
  expect(await older).toBe(false);
  expect(settings.catalog.data()).toEqual(current);
  const invalidated = settings.search("invalidated");
  host.reconnect();
  host.answer({ plugins: [], problems: [] });
  expect(await invalidated).toBe(false);
  expect(settings.catalog.data()).toEqual(current);
  expect(await settings.write({ kind: "install", source: "fixture" })).toEqual({ kind: "ignored" });
  expect(host.calls.length).toBe(3);
});

test("Chat refresh skips superseded reads but retains a shared plan reader and later invalidations", async () => {
  const host = standIn();
  const sdk = createSdk("aleph:chat", 1, host.shell);
  const calls: string[] = [];
  host.shell.rpc = async method => { calls.push(method); return calls.length; };
  const params = { session_key: "s", limit: 1 };
  let needed = true;
  const options = sdk.refreshSession("chat.history", params, () => needed);
  const plan = sdk.refreshSession("chat.history", params);
  const thinking = sdk.refreshSession("thinking.get", { session_key: "s" }, () => needed);
  needed = false;
  expect(await thinking.result).toBe(null);
  expect(await options.result).toBe(1);
  expect(await plan.result).toBe(1);
  expect(options.queued).toBe(false);
  expect(calls.join(",")).toBe("chat.history");
  const next = sdk.refreshSession("chat.history", params, () => false);
  const joined = sdk.refreshSession("chat.history", params, () => true);
  expect(await next.result).toBe(2);
  expect(await joined.result).toBe(2);
  expect(calls.join(",")).toBe("chat.history,chat.history");
});

const queueFull = new RpcError(-32090, "the ordinary RPC queue is full");

test("Chat admission retries only refused reads within the same connection", async () => {
  for (const method of ["chat.history", "clarification.pending", "sessions.list", "chat.send", "chat.abort"]) {
    const host = standIn();
    let calls = 0;
    host.shell.rpc = async () => {
      if (++calls === 1) throw queueFull;
      return "restored";
    };
    const result = await createSdk("aleph:chat", 1, host.shell).invoke(method).catch(error => error);
    expect(result).toBe(["chat.send", "chat.abort"].includes(method) ? queueFull : "restored");
  }
  for (const end of ["generation", "dispose", "persistent", "unavailable"]) {
    const host = standIn();
    const sdk = createSdk("aleph:chat", 1, host.shell);
    let calls = 0;
    host.shell.rpc = async () => {
      ++calls;
      if (end === "generation") host.reconnect();
      if (end === "dispose") sdk.dispose();
      throw end === "unavailable" ? new RpcError(HOST_UNAVAILABLE, "connection lost") : queueFull;
    };
    const result = await sdk.invoke("chat.history").catch(error => error);
    expect(result instanceof Error).toBe(true);
    expect(calls).toBe(end === "persistent" ? 3 : 1);
  }
});

for (const [key, method, params] of [
  ["aleph:chat", "exec.approvals.pending", {}],
  ["aleph:chat", "artifacts.summary", { session_key: "s" }],
  ["aleph:chat", "sessions.directory", { session_key: "s", action: "inspect" }],
  ["shell:identity", "users.me", {}],
] as const) {
  test(`Panel admission restores ${method} after two refusals`, async () => {
    const { shell } = standIn();
    const requests: PanelRpcEnvelope[] = [];
    shell.rpc = createPanelRpc(async (_, envelope) => {
      requests.push(envelope);
      return requests.length < 3 ? { error: queueFull } : { result: "restored" };
    });
    const sdk = createSdk(key, 1, shell);
    expect(await sdk.invoke(method, params)).toBe("restored");
    expect(requests).toEqual(Array(3).fill({ method, params }));
  });
}

test("Panel admission never retries directory writes, voice or reads outside their scope", async () => {
  const { shell } = standIn();
  let calls = 0;
  shell.rpc = async () => { calls++; throw queueFull; };
  const chat = createSdk("aleph:chat", 1, shell);
  const identity = createSdk("shell:identity", 1, shell);
  const requests = [
    ...["switch", "reset", "create", "check_create", "unknown"].map(action => chat.invoke("sessions.directory", { action })),
    chat.invoke("sessions.directory"),
    chat.invoke("exec.approval.resolve"),
    chat.invokeVoice("voice.turn.capture", { capture_id: "clip" }),
    chat.invoke("users.me"),
    identity.invoke("chat.history"),
    identity.invoke("exec.approvals.pending"),
    identity.invoke("artifacts.summary"),
    identity.invoke("sessions.directory", { action: "inspect" }),
    createSdk("settings", 1, shell).invoke("users.me"),
  ];
  await Promise.all(requests.map(request => expect(request).rejects.toThrow(queueFull)));
  expect(calls).toBe(requests.length);
});

test("Panel admission keeps directory retries on the original inspect request", async () => {
  const { shell } = standIn();
  const actions: unknown[] = [];
  shell.rpc = async (_, params) => {
    actions.push(params.action);
    if (actions.length === 1) throw queueFull;
  };
  const params = { session_key: "s", action: "inspect" };
  const read = createSdk("aleph:chat", 1, shell).invoke("sessions.directory", params);
  await Promise.resolve();
  params.action = "reset";
  await read;
  expect(actions).toEqual(["inspect", "inspect"]);
});

test("Panel admission stops account retries on disposal or reconnection during backoff", async () => {
  for (const end of ["dispose", "reconnect"]) {
    const host = standIn();
    const sdk = createSdk("shell:identity", 1, host.shell);
    let calls = 0;
    host.shell.rpc = async () => { calls++; throw queueFull; };
    const read = sdk.invoke("users.me");
    await Promise.resolve();
    if (end === "dispose") sdk.dispose();
    else host.reconnect();
    await expect(read).rejects.toThrow("disposed");
    expect(calls).toBe(1);
  }
});

test("Panel admission propagates persistent refusals and unrelated failures", async () => {
  for (const failure of [
    queueFull,
    new RpcError(-32601, queueFull.message),
    new RpcError(HOST_UNAVAILABLE, "ordinary RPC exceeds its wire budget"),
    new RpcError(HOST_UNAVAILABLE, queueFull.message + "."),
    { code: HOST_UNAVAILABLE, message: queueFull.message },
  ]) {
    const { shell } = standIn();
    let calls = 0;
    shell.rpc = async () => { calls++; throw failure; };
    const result = await createSdk("shell:identity", 1, shell).invoke("users.me").catch(error => error);
    expect(result).toBe(failure);
    expect(calls).toBe(failure === queueFull ? 3 : 1);
  }
});

function standIn() {
  let generation = 1;
  let connection = CONNECTED;
  const calls: { topic: string; envelope: PanelRpcEnvelope }[] = [];
  const listeners = new Set<(state: ConnectionState) => void>();
  const events = new Set<(event: PanelEvent) => void>();
  const pending: { resolve(value: unknown): void; reject(error: Error): void }[] = [];
  let abortBinding: string | undefined;
  const commands = new Map<string, CommandSpec>();
  const shell: ShellAccess = {
    rpc: createPanelRpc((topic, envelope) => {
      calls.push({ topic, envelope });
      const { method, voice_binding } = envelope;
      if (voice_binding === undefined || (method !== "chat.abort" && method !== "chat.send")) {
        return new Promise((resolve, reject) => pending.push({ resolve, reject }));
      }
      if (method === "chat.abort" && abortBinding === voice_binding) {
        return Promise.resolve({ error: { code: -32090, message: "Physical abort slot is occupied" } });
      }
      if (method === "chat.abort") abortBinding = voice_binding;
      const clearAbortSlot = () => {
        if (method === "chat.abort" && abortBinding === voice_binding) abortBinding = undefined;
      };
      return new Promise((resolve, reject) => pending.push({
        resolve(value) { clearAbortSlot(); resolve(value); },
        reject(error) { clearAbortSlot(); reject(error); },
      }));
    }),
    generation: () => generation,
    connection: () => connection,
    navigate: () => true,
    navigateSection: () => {},
    intent: () => null,
    rememberChat: () => true,
    teamCommands: new Map(),
    chatComposer: () => null,
    researchDrafts: () => null,
    rememberChatComposer: () => {},
    restoreFeedbackDraft: () => {},
    acquireChatSend: () => null,
    observationPosition: () => null,
    rememberObservation: () => {},
    ...createChatSends(() => generation, () => connection.state === "connected", () => {}),
    onConnection(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    onEvent(listener) {
      events.add(listener);
      return () => events.delete(listener);
    },
    registerCommand(spec) {
      commands.set(spec.id, spec);
      return () => commands.delete(spec.id);
    },
  };
  return {
    shell,
    calls,
    commands,
    listeners,
    events,
    push: (event: PanelEvent) => {
      for (const listener of [...events]) listener(event);
    },
    answer: (value: unknown, index = 0) => pending.splice(index, 1)[0]?.resolve({ result: value }),
    rejectByHost: () => pending.shift()?.resolve({ error: { code: -32090, message: "Binding no longer live" } }),
    changeBinding(value: unknown, notify = true) {
      connection = readConnection({ ...connection, voice_binding: value })!;
      if (notify) for (const listener of [...listeners]) listener(connection);
    },
    fail: (message = "request failed") => pending.shift()?.reject(new Error(message)),
    reconnect: () => {
      generation += 1;
      for (const listener of [...listeners]) listener(connection);
    },
    disconnect: () => {
      generation += 1;
      connection = { ...CONNECTED, state: "disconnected" };
      for (const listener of [...listeners]) listener(connection);
    },
  };
}

test("re-embedding retains an early terminal event for the matching start receipt across route disposal", async () => {
  const fake = standIn();
  const sdk = createSdk("aleph:settings", 1, fake.shell);
  const reembed = createReembedJob();
  const start = reembed.start(sdk, "fixture-provider");
  expect(reembed.pending()).toBe("start");
  sdk.dispose();
  reembed.receive({ topic: "memory.reembed.completed", data: { task_id: "job-fast", facts_updated: 4 } });
  reembed.receive({ topic: "memory.reembed.completed", data: { task_id: "job-other", facts_updated: 99 } });
  reembed.receive({ topic: "memory.reembed.progress", data: { task_id: "job-fast", phase: "notes", completed: 3 } });
  fake.answer({ status: "started", task_id: "job-fast" });
  await start;
  expect(reembed.job()).toEqual({ kind: "finished", id: "job-fast", outcome: { task_id: "job-fast", facts_updated: 4 } });
  expect(reembed.pending()).toBe(null);
});

test("capability settings preserve distinct source rows and use the observed revision for a write", async () => {
  const fake = standIn();
  const sdk = createSdk("aleph:settings", 1, fake.shell);
  const item: CapabilitySetting = {
    id: "mcp:fixture", kind: "mcp", category: "MCP", label: "Fixture", origin: "local",
    aliases: ["/mcp:fixture"], configured_enabled: true, effective_enabled: true,
    runtime_state: "cold", editable: true, revision: "first",
  };
  const plugin = { ...item, id: "plugin:fixture", kind: "plugin", category: "plugins", aliases: [] };
  const listing = capabilitySettings(sdk);
  fake.answer({ items: [item, plugin] });
  expect(await listing).toEqual([item, plugin]);

  const writing = setCapabilitySetting(sdk, item, false);
  const envelope = fake.calls[1].envelope;
  const { idempotency_key, ...params } = envelope.params;
  expect({ method: envelope.method, params }).toEqual({
    method: "capabilities.settings.set", params: { id: item.id, enabled: false, revision: "first" },
  });
  expect(typeof idempotency_key).toBe("string");
  const saved = { ...item, configured_enabled: false, revision: "second" };
  fake.answer({ item: saved, outcome: "restart_required" });
  const receipt = await writing;
  expect(receipt.item).toEqual(saved);
  expect(resolveMessage(createTranslator(() => "en"), capabilityReceiptMessage(receipt))).toContain("Restart");
  expect(capabilityRevisionConflict(new Error("revision_conflict"))).toBe(false);
});

test("capability settings reject incomplete, invalid, and mismatched receipts", async () => {
  const fake = standIn();
  const sdk = createSdk("aleph:settings", 1, fake.shell);
  const item: CapabilitySetting = {
    id: "skill:fixture", kind: "skill", category: "skills", label: "Fixture", origin: "local",
    aliases: [], configured_enabled: true, effective_enabled: true,
    runtime_state: "enabled", editable: true, revision: "first",
  };
  const saved = { ...item, configured_enabled: false, revision: "second" };
  const malformed = [
    null,
    { item: null, outcome: "applied" },
    { item: saved, outcome: "invalid" },
    { item: { ...saved, configured_enabled: undefined }, outcome: "applied" },
    { item: { ...saved, revision: undefined }, outcome: "applied" },
    { item: { ...saved, configured_enabled: true }, outcome: "applied" },
  ];
  for (const receipt of malformed) {
    const writing = setCapabilitySetting(sdk, item, false);
    fake.answer(receipt);
    await expect(writing).rejects.toThrow("Gateway returned an unreadable capability receipt.");
  }
});

test("invokeOnConnection completes after module disposal but stays fenced to its generation", async () => {
  const fake = standIn();
  const sdk = createSdk("aleph:overview", 1, fake.shell);
  const call = sdk.invokeOnConnection("mcp_config.provider_start", { idempotency_key: "stable-key" });
  sdk.dispose();
  expect(fake.calls[0].envelope).toEqual({
    method: "mcp_config.provider_start",
    params: { idempotency_key: "stable-key" },
  });
  fake.answer({ state: "ready" });
  await expect(call).resolves.toEqual({ state: "ready" });

  const next = createSdk("aleph:overview", 1, fake.shell);
  const stale = next.invokeOnConnection("mcp_config.provider_stop", { idempotency_key: "old-key" });
  fake.reconnect();
  fake.answer({ state: "stopped" });
  await expect(stale).rejects.toThrow("connection changed");
});

test("Design preview closer stays with its Chat session and original Gateway generation", async () => {
  const fake = standIn();
  const chat = createSdk("aleph:chat", 1, fake.shell);
  const close = chat.designPreviewCloser("session");
  chat.dispose();
  const closing = close("late");
  expect(fake.calls[0].envelope).toEqual({
    method: "browser.design_preview",
    params: { session_key: "session", operation: { action: "close", viewer_id: "late" } },
  });
  fake.answer({ closed: true });
  await closing;
  await chat.designPreviewCloser("session")("issued-after-dispose");
  fake.reconnect();
  await close("stale");
  expect(fake.calls).toHaveLength(1);
});

test("connectionScope survives module remounts and changes across Gateway generations", () => {
  const fake = standIn();
  const first = createSdk("aleph:overview", 1, fake.shell);
  const scope = first.connectionScope();
  first.dispose();
  const remounted = createSdk("aleph:overview", 1, fake.shell);
  expect(remounted.connectionScope()).toBe(scope);
  remounted.dispose();
  fake.reconnect();
  const nextGeneration = createSdk("aleph:overview", 2, fake.shell);
  expect(nextGeneration.connectionScope()).not.toBe(scope);
  const otherShell = standIn();
  const otherConnection = createSdk("aleph:overview", 1, otherShell.shell);
  expect(otherConnection.connectionScope()).not.toBe(scope);
});

test("invoke after dispose rejects", async () => {
  const { shell } = standIn();
  const sdk = createSdk("aleph:overview", 1, shell);
  sdk.dispose();
  await expect(sdk.invoke("health")).rejects.toThrow("disposed");
});

test("a late result after dispose is dropped", async () => {
  const fake = standIn();
  const sdk = createSdk("aleph:sessions", 1, fake.shell);
  const call = sdk.invoke("sessions.list");
  sdk.dispose();
  fake.answer({ sessions: [] });
  await expect(call).rejects.toThrow("disposed");
});

test("a result from an older generation is dropped", async () => {
  const fake = standIn();
  const sdk = createSdk("aleph:sessions", 1, fake.shell);
  const call = sdk.invoke("sessions.list");
  fake.reconnect();
  fake.answer({ sessions: [] });
  await expect(call).rejects.toThrow("disposed");
});

test("a rejection from an older generation is dropped", async () => {
  const fake = standIn();
  const sdk = createSdk("aleph:memory-nebula", 1, fake.shell);
  const call = sdk.invoke("graph.node_detail");
  fake.reconnect();
  fake.fail();
  await expect(call).rejects.toThrow("disposed");
});

test("dispose releases every subscription", () => {
  const fake = standIn();
  const sdk = createSdk("aleph:overview", 1, fake.shell);
  const heard: ConnectionState[] = [];
  sdk.subscribe((state) => heard.push(state));
  sdk.subscribe((state) => heard.push(state));
  expect(fake.listeners.size).toBe(2);
  sdk.dispose();
  expect(fake.listeners.size).toBe(0);
  expect(() => sdk.subscribe(() => {})).toThrow("disposed");
});

test("live events reach a module by topic prefix", () => {
  const fake = standIn();
  const sdk = createSdk("aleph:chat", 1, fake.shell);
  const heard: string[] = [];
  sdk.on("stream.", (event) => heard.push(event.topic));
  fake.push({ topic: "stream.response_chunk", data: {} });
  fake.push({ topic: "connection.warning", data: {} });
  expect(heard).toEqual(["stream.response_chunk"]);
});

test("live events from an older generation or after dispose are dropped", () => {
  const fake = standIn();
  const sdk = createSdk("aleph:chat", 1, fake.shell);
  const heard: string[] = [];
  const release = sdk.on("", (event) => heard.push(event.topic));
  fake.reconnect();
  fake.push({ topic: "stream.run_complete", data: {} });
  expect(heard).toEqual([]);
  release();
  expect(fake.events.size).toBe(0);
  sdk.on("", () => {});
  sdk.dispose();
  expect(fake.events.size).toBe(0);
  expect(() => sdk.on("", () => {})).toThrow("disposed");
});

test("module command ids carry the tab key", () => {
  const fake = standIn();
  const sdk = createSdk("aleph:chat", 1, fake.shell);
  sdk.commands.register({ id: "stop", label: "Stop reply", run: () => {} });
  expect([...fake.commands.keys()]).toEqual(["aleph:chat/stop"]);
});

test("module commands unregister on dispose", () => {
  const fake = standIn();
  const sdk = createSdk("aleph:chat", 1, fake.shell);
  sdk.commands.register({ id: "stop", label: "Stop reply", run: () => {} });
  sdk.dispose();
  expect(fake.commands.size).toBe(0);
  expect(() => sdk.commands.register({ id: "stop", label: "Stop reply", run: () => {} })).toThrow("disposed");
});

test("module commands from an older generation do not run", () => {
  const fake = standIn();
  const sdk = createSdk("aleph:chat", 1, fake.shell);
  let runs = 0;
  sdk.commands.register({ id: "stop", label: "Stop reply", run: () => (runs += 1) });
  fake.commands.get("aleph:chat/stop")?.run();
  fake.reconnect();
  fake.commands.get("aleph:chat/stop")?.run();
  expect(runs).toBe(1);
});

test("typed and voice sends reserve only their own session", async () => {
  const fake = standIn();
  const typed = createSdk("aleph:chat", 1, fake.shell);
  const voice = createSdk("aleph:voice", 1, fake.shell);
  const sending = typed.sendChat({ session_key: "A" }).catch((error: Error) => error.message);
  const owned = voice.sendOwnedChat({ session_key: "B" });
  const received = owned.receipt.catch((error: Error) => error.message);
  expect(owned.dispatched()).toBe(true);
  expect(fake.calls.length).toBe(2);
  fake.answer({ run_id: "wrong", session_key: "B" });
  expect(await sending).toBe("Invalid chat.send acknowledgement");
  fake.answer({ run_id: "ok", session_key: "B" });
  expect(await received).toEqual({ run_id: "ok", session_key: "B" });
  expect(typed.chatSendUnknown("A")).toBe(true);
  expect(typed.chatSendUnknown("B")).toBe(false);
});

test("typed and voice sends share the pending acknowledgement slot across tab disposal", async () => {
  const fake = standIn();
  const chat = createSdk("aleph:chat", 1, fake.shell);
  const voice = createSdk("aleph:voice", 1, fake.shell);
  const typed = chat.sendChat({ message: "typed" }).catch((error: Error) => error.message);
  chat.dispose();
  const denied = voice.sendOwnedChat({ message: "voice while typed is pending" });
  expect(await denied.receipt.catch((error: Error) => error.message)).toBe("A send is already pending");
  expect(denied.dispatched()).toBe(false);
  expect(fake.calls.length).toBe(1);
  fake.fail("no acknowledgement");
  expect(await typed).toBe("disposed");

  const owned = voice.sendOwnedChat({ message: "voice" });
  voice.dispose();
  const reopened = createSdk("aleph:chat", 1, fake.shell);
  expect(reopened.chatSendUnknown(null)).toBe(true);
  reopened.dismissChatSendUnknown(null);
  expect(await reopened.sendChat({ message: "late typed" }).catch((error: Error) => error.message))
    .toBe("A send is already pending");
  expect(fake.calls.length).toBe(2);
  fake.answer({ run_id: "owned", session_key: "session" });
  expect(await owned.receipt.catch((error: Error) => error.message)).toBe("disposed");
  expect(fake.calls[2].envelope.params).toEqual({ run_id: "owned", run_only: true });
  fake.answer({ run_id: "owned", aborted: true, dropped: 0 });
  expect(reopened.chatSendUnknown(null)).toBe(false);
  const next = reopened.sendChat({ message: "final typed" });
  fake.answer({ run_id: "typed", session_key: "session" });
  expect(await next).toEqual({ run_id: "typed", session_key: "session" });
});

test("a voice send refused before dispatch leaves no pending or unknown chat", async () => {
  const fake = standIn();
  const chat = createSdk("aleph:chat", 1, fake.shell);
  const voice = createSdk("aleph:voice", 1, fake.shell);
  const send = voice.sendOwnedChat({ session_key: "B" }, () => false);
  await expect(send.receipt).rejects.toThrow();
  expect(send.dispatched()).toBe(false);
  expect(fake.calls.length).toBe(0);
  expect(chat.chatSendPending("B")).toBe(false);
  expect(chat.chatSendUnknown("B")).toBe(false);
});

test("sendOwnedChat aborts only its valid receipt after same-generation disposal", async () => {
  const fake = standIn();
  const sdk = createSdk("aleph:voice", 1, fake.shell);
  const send = sdk.sendOwnedChat({ message: "voice" });
  send.abort();
  sdk.dispose();
  const run = { run_id: "owned", session_key: "agent:main:main@1" };
  fake.answer({ ...run, extra: "no" });
  await expect(send.receipt).rejects.toThrow("disposed");
  send.abort();
  expect(fake.calls).toEqual([
    { topic: "aleph.rpc", envelope: { method: "chat.send", params: { message: "voice", run_only: true }, voice_binding: BINDING } },
    { topic: "aleph.rpc", envelope: { method: "chat.abort", params: { run_id: run.run_id, run_only: true }, voice_binding: BINDING } },
  ]);
});

test("sendOwnedChat cannot abort malformed receipts or cross generations", async () => {
  for (const loseConnection of [false, true]) {
    const fake = standIn();
    const sdk = createSdk("aleph:voice", 1, fake.shell);
    const send = sdk.sendOwnedChat({ message: "voice" });
    send.abort();
    if (loseConnection) fake.disconnect();
    fake.answer({ run_id: "owned", ...(loseConnection ? { session_key: "agent:main:main@1" } : {}) });
    await expect(send.receipt).rejects.toThrow(loseConnection ? "disposed" : "Invalid chat.send receipt");
    expect(fake.calls.map(({ envelope }) => envelope.method)).toEqual(["chat.send"]);
    sdk.dispose();
  }
});

test("sendOwnedChat shares one waiting slot across tab remounts and drops a disposed waiter", async () => {
  const fake = standIn();
  const first = createSdk("aleph:voice", 1, fake.shell);
  const run = { run_id: "A", session_key: "shared-session" };
  const a = first.sendOwnedChat({ message: "A" });
  fake.answer(run);
  await a.receipt;
  first.dispose();

  const second = createSdk("aleph:voice", 1, fake.shell);
  const b = second.sendOwnedChat({ message: "B" });
  expect(b.dispatched()).toBe(false);
  const third = createSdk("aleph:voice", 1, fake.shell);
  expect(() => third.sendOwnedChat({ message: "overflow" })).toThrow("already has a waiting send");
  second.dispose();
  await expect(b.receipt).rejects.toThrow("cancelled before dispatch");
  const c = third.sendOwnedChat({ message: "C" });
  expect(c.dispatched()).toBe(false);
  fake.answer({ run_id: "A", aborted: true, dropped: 0 });
  await Promise.resolve();
  await Promise.resolve();
  expect(c.dispatched()).toBe(true);
  expect(fake.calls.map(({ envelope }) => envelope.params)).toEqual([
    { message: "A", run_only: true }, { run_id: "A", run_only: true }, { message: "C", run_only: true },
  ]);
  fake.answer({ ...run, run_id: "C" });
  await c.receipt;
  c.release();
  third.dispose();
  expect(fake.listeners.size + fake.events.size).toBe(0);
});

test("sendOwnedChat keeps ambiguous send and abort results fenced through the live binding", async () => {
  for (const failure of ["send", "abort", "wrong ack", "negative ack"]) {
    const fake = standIn();
    const first = createSdk("aleph:voice", 1, fake.shell);
    const a = first.sendOwnedChat({ message: "A" });
    if (failure === "send") {
      fake.fail();
      await expect(a.receipt).rejects.toThrow("request failed");
      first.dispose();
    } else {
      fake.answer({ run_id: "A", session_key: "shared-session" });
      await a.receipt;
      first.dispose();
      if (failure === "abort") fake.fail();
      else fake.answer({ run_id: failure === "wrong ack" ? "B" : "A", aborted: failure !== "negative ack", dropped: 0 });
    }
    const second = createSdk("aleph:voice", 1, fake.shell);
    const b = second.sendOwnedChat({ message: "B" });
    for (let i = 0; i < 8; i++) await Promise.resolve();
    expect(b.dispatched()).toBe(false);
    expect(fake.calls.filter(({ envelope }) => envelope.method === "chat.send").length).toBe(1);

    fake.changeBinding("replacement");
    await expect(b.receipt).rejects.toThrow("disposed");
    const replacement = createSdk("aleph:voice", 1, fake.shell);
    const c = replacement.sendOwnedChat({ message: "C" });
    expect(c.dispatched()).toBe(true);
    expect(fake.calls.filter(({ envelope }) => envelope.method === "chat.send")
      .map(({ envelope }) => envelope.params.message)).toEqual(["A", "C"]);
    fake.answer({ run_id: "C", session_key: "shared-session" });
    await c.receipt;
    c.release();
    second.dispose();
    replacement.dispose();
  }
});

async function abandonedAtAbortSlot() {
  const fake = standIn();
  const sdk = createSdk("aleph:voice", 1, fake.shell);
  const a = sdk.sendOwnedChat({ message: "A" });
  a.abort();
  const b = sdk.sendOwnedChat({ message: "B" });
  const run = { run_id: "A", session_key: "shared-session" };
  fake.push({ topic: "stream.run_complete", data: { ...run, session_key: "wrong-session" } });
  fake.answer(run);
  await a.receipt;
  const methods = () => fake.calls.map(({ envelope }) => envelope.method);
  expect(methods()).toEqual(["chat.send", "chat.abort"]);
  const terminal = () => fake.push({ topic: "stream.run_error", data: run });
  async function finishB() {
    expect(methods()).toEqual(["chat.send", "chat.abort", "chat.send"]);
    fake.answer({ ...run, run_id: "B" });
    expect((await b.receipt).run_id).toBe("B");
    b.abort();
    expect(methods()).toEqual(["chat.send", "chat.abort", "chat.send", "chat.abort"]);
    expect(fake.calls.at(-1)?.envelope.params).toEqual({ run_id: "B", run_only: true });
    fake.answer({ run_id: "B", aborted: true, dropped: 0 });
    await flushRpc();
    b.release();
    sdk.dispose();
  }
  return { fake, a, b, sdk, run, methods, terminal, finishB };
}

async function flushRpc() {
  for (let i = 0; i < 4; i++) await Promise.resolve();
}

test("sendOwnedChat keeps B off the occupied physical abort slot even after A's terminal", async () => {
  const f = await abandonedAtAbortSlot();
  f.terminal();
  expect(f.methods()).toEqual(["chat.send", "chat.abort"]);
  f.a.release();
  expect(f.methods()).toEqual(["chat.send", "chat.abort"]);
  f.fake.answer({ run_id: "A", aborted: true, dropped: 0 });
  await flushRpc();
  await f.finishB();
});

for (const terminalFirst of [true, false]) {
  test(`sendOwnedChat requires both a matching terminal and false abort ACK (${terminalFirst ? "terminal first" : "ACK first"})`, async () => {
    const f = await abandonedAtAbortSlot();
    const answer = () => f.fake.answer({ run_id: "A", aborted: false, dropped: 0 });
    if (terminalFirst) f.terminal();
    else answer();
    await flushRpc();
    f.fake.push({ topic: "stream.run_complete", data: { ...f.run, run_id: "wrong-run" } });
    f.fake.push({ topic: "stream.run_complete", data: { ...f.run, session_key: "wrong-session" } });
    expect(f.methods()).toEqual(["chat.send", "chat.abort"]);
    if (terminalFirst) answer();
    else f.terminal();
    await flushRpc();
    await f.finishB();
  });
}

for (const [failure, ack] of [
  ["wrong run id", { run_id: "B", aborted: true, dropped: 0 }],
  ["nonzero dropped", { run_id: "A", aborted: true, dropped: 1 }],
  ["missing dropped", { run_id: "A", aborted: true }],
  ["nonboolean aborted", { run_id: "A", aborted: "true", dropped: 0 }],
  ["rejection", undefined],
  ["timeout", undefined],
] as const) {
  test(`sendOwnedChat stays fenced on abort ${failure}, even with A's terminal`, async () => {
    const f = await abandonedAtAbortSlot();
    if (ack) f.fake.answer(ack);
    else if (failure === "timeout") f.fake.fail("Host request timed out");
    else f.fake.rejectByHost();
    await flushRpc();
    expect(f.methods()).toEqual(["chat.send", "chat.abort"]);
    f.terminal();
    await flushRpc();
    expect(f.methods()).toEqual(["chat.send", "chat.abort"]);
    f.fake.changeBinding("replacement");
    await expect(f.b.receipt).rejects.toThrow("disposed");
    f.sdk.dispose();
  });
}

test("sendOwnedChat can correlate a detached early terminal after the late receipt", async () => {
  const fake = standIn();
  const sdk = createSdk("aleph:voice", 1, fake.shell);
  const a = sdk.sendOwnedChat({ message: "A" });
  a.abort();
  const b = sdk.sendOwnedChat({ message: "B" });
  const run = { run_id: "A", session_key: "shared-session" };
  fake.push({ topic: "stream.run_complete", data: { run_id: "A" } });
  expect(b.dispatched()).toBe(false);
  fake.answer(run);
  await a.receipt;
  expect(b.dispatched()).toBe(true);
  expect(fake.calls.map(({ envelope }) => envelope.method)).toEqual(["chat.send", "chat.send"]);
  fake.answer({ ...run, run_id: "B" });
  await b.receipt;
  b.release();
  sdk.dispose();
});

test("onInvalidate delivers generation loss once without lifting subscribe isolation", () => {
  const fake = standIn();
  const sdk = createSdk("aleph:voice", 1, fake.shell);
  const heard: string[] = [];
  sdk.subscribe(() => heard.push("unexpected"));
  sdk.onInvalidate(() => heard.push("invalidated"));
  fake.reconnect();
  fake.reconnect();
  sdk.dispose();
  expect(heard).toEqual(["invalidated"]);
  expect(fake.listeners.size).toBe(0);
});

test("physical connection identity changes with the host binding, even for the same account and endpoint", () => {
  const replacement = readConnection({ ...CONNECTED, voice_binding: "new socket" })!;
  expect(connectionChanged(CONNECTED, replacement)).toBe(true);
  expect(connectionChanged(CONNECTED, readConnection({ ...CONNECTED, pairing: true })!)).toBe(false);
  expect(readConnection({ ...CONNECTED, state: "disconnected" })?.voice_binding).toBe(undefined);
});

test("invokeVoice uses only the pinned host envelope and ordinary invoke stays unbound", async () => {
  const fake = standIn();
  const sdk = createSdk("aleph:voice", 1, fake.shell);
  const audio = sdk.invokeVoice("voice.turn.capture", { capture_id: "clip" });
  fake.answer({ capture_id: "clip" });
  await audio;
  const chat = sdk.invoke("chat.send", { message: "typed chat" });
  fake.answer({});
  await chat;
  expect(fake.calls).toEqual([
    { topic: "aleph.rpc", envelope: { method: "voice.turn.capture", params: { capture_id: "clip" }, voice_binding: BINDING } },
    { topic: "aleph.rpc", envelope: { method: "chat.send", params: { message: "typed chat" } } },
  ]);
});

test("missing or malformed host binding cannot dispatch or be acquired by an existing SDK", async () => {
  for (const binding of [undefined, null, "", "   ", 42]) {
    const fake = standIn();
    fake.changeBinding(binding);
    const sdk = createSdk("aleph:voice", 1, fake.shell);
    expect(sdk.voiceActive()).toBe(false);
    await expect(sdk.invokeVoice("voice.turn.cancel", { turn_id: "turn" })).rejects.toThrow("Voice connection unavailable");
    expect(() => sdk.sendOwnedChat({ message: "voice" })).toThrow("Voice connection unavailable");
    fake.changeBinding(BINDING);
    expect(sdk.voiceActive()).toBe(false);
    expect(fake.calls).toEqual([]);
  }
});

test("binding mismatch invalidates voice and drops a delayed command and detached send receipt", async () => {
  const fake = standIn();
  const sdk = createSdk("aleph:voice", 1, fake.shell);
  const heard: string[] = [];
  sdk.onInvalidate(() => heard.push("binding changed"));
  const voice = sdk.invokeVoice("voice.turn.synthesize", { turn_id: "turn", text: "final" });
  const send = sdk.sendOwnedChat({ message: "voice" });
  send.abort();
  fake.changeBinding("replacement-same-endpoint-and-subject");
  sdk.dispose();
  const voiceRejected = expect(voice).rejects.toThrow("Voice connection unavailable");
  const receiptRejected = expect(send.receipt).rejects.toThrow("disposed");
  fake.answer({ audio_base64: "d2F2", mime_type: "audio/wav" });
  fake.answer({ run_id: "owned", session_key: "agent:main:main@1" });
  await voiceRejected;
  await receiptRejected;
  expect(heard).toEqual(["binding changed"]);
  expect(fake.calls.map(({ envelope }) => [envelope.method, envelope.voice_binding])).toEqual([
    ["voice.turn.synthesize", BINDING], ["chat.send", BINDING],
  ]);
});

test("a changed binding suppresses abort even if a shell notification was missed", async () => {
  const fake = standIn();
  const sdk = createSdk("aleph:voice", 1, fake.shell);
  const send = sdk.sendOwnedChat({ message: "voice" });
  fake.answer({ run_id: "owned", session_key: "agent:main:main@1" });
  await send.receipt;
  fake.changeBinding("replacement", false);
  sdk.dispose();
  send.abort();
  expect(fake.calls.map(({ envelope }) => envelope.method)).toEqual(["chat.send"]);
});

test("a host rejection while Shell still sees the old socket never retries or grants abort", async () => {
  const fake = standIn();
  const sdk = createSdk("aleph:voice", 1, fake.shell);
  const send = sdk.sendOwnedChat({ message: "voice" });
  // The host has a replacement socket; its notification has not reached TSX.
  fake.rejectByHost();
  await expect(send.receipt).rejects.toThrow("Binding no longer live");
  sdk.dispose();
  send.abort();
  expect(fake.calls).toEqual([
    { topic: "aleph.rpc", envelope: { method: "chat.send", params: { message: "voice", run_only: true }, voice_binding: BINDING } },
  ]);
});
test("selection v2 follows the current live workspace connection", () => {
  const raw = { ...CONNECTED, live_events: true, workspace_v1: true, workspace_selection_v2: true };
  const current = readConnection(raw)!;
  expect(current.workspace_selection_v2).toBe(true);
  const revoked = readConnection({ ...raw, workspace_selection_v2: false })!;
  expect(revoked.workspace_selection_v2).toBe(false);
  expect(connectionChanged(current, revoked)).toBe(true);
  for (const patch of [{ state: "disconnected" }, { live_events: false }, { workspace_v1: false },
    { workspace_selection_v2: "true" }, { workspace_selection_v2: undefined }]) {
    expect(readConnection({ ...raw, ...patch })?.workspace_selection_v2).toBe(undefined);
  }
});

test("workspace room binding follows the authorized claim without changing global selection", () => {
  const fake = standIn();
  const selection = { project_id: "global-a", generation: 47 };
  const snapshot = { revision: 3, declarations: [], project_context: selection };
  const connection = { ...CONNECTED, workspace_v1: false };
  const global = projectPanelView(snapshot, null, connection, 47);
  let visible = global.workspace;
  fake.shell.workspaceViews = () => visible;
  const ordinary = createSdk("aleph:chat", 1, fake.shell);
  let request = 1;
  function enter(id: string) {
    const generation = request;
    return createSdk("aleph:chat", 1, fake.shell, {
      room_project_id: id, session_key: `session-${id}`, roomGeneration: generation,
      current: () => request === generation,
    });
  }
  const a = enter("a");
  expect(a.workspaceViews()[0].room?.projectId).toBe("a");
  request++;
  const b = enter("b");
  expect(a.workspaceViews()).toEqual([]);
  expect(b.workspaceViews().map(row => row.id)).toEqual(global.workspace.map(row => row.id));
  expect(b.workspaceViews()[0].room).toEqual({ projectId: "b", sessionKey: "session-b", roomGeneration: 2, connectionGeneration: 1 });
  expect(global.projectGeneration).toBe(47);
  expect(snapshot.project_context).toEqual({ project_id: "global-a", generation: 47 });
  visible = projectPanelView(null, null, connection, 47).workspace;
  expect(b.workspaceViews()).toEqual([]);
  visible = global.workspace;
  b.dispose();
  expect(b.workspaceViews()).toEqual([]);
  expect(ordinary.workspaceViews()[0].room).toBe(undefined);
  const reopened = enter("b");
  fake.disconnect();
  fake.reconnect();
  expect(reopened.workspaceViews()).toEqual([]);
});


test("trade release cannot retry against the next Gateway generation", async () => {
  const fake = standIn();
  const chat = createSdk("aleph:chat", 1, fake.shell);
  const close = chat.tradeViewerCloser("session");
  chat.dispose();
  const closing = close("sample", "one", "viewer");
  fake.fail();
  await new Promise(resolve => setTimeout(resolve, 10));
  fake.reconnect();
  await closing;
  await close("sample", "one", "viewer");
  expect(fake.calls).toHaveLength(1);
  expect(fake.calls[0].envelope).toEqual({ method: "workbench.trade", params: {
    key: { session: "session", kind: "simulation", id: "sample" }, session_instance: "one",
    command: { type: "detach", view_id: "viewer" },
  } });
});

test("catalog recovery settles only its original chat attempt after reconnect", () => {
  let generation = 1;
  const sends = createChatSends(() => generation, () => true, () => {});
  sends.beginChatSend(sends.composerId("A"), "first")!(true);
  generation++;
  sends.reconnect(true);
  const id = sends.composerId("A");
  sends.dismissChatSendUnknown(id, "other");
  expect(sends.chatSendUnknown(id)).toBe(true);
  expect(sends.chatSendUnknown(id, "first")).toBe(true);
  expect(sends.chatSendUnknown(id, "other")).toBe(false);
  sends.beginChatSend(id, "first")!(false, true);
  expect(sends.chatSendUnknown(id, "first")).toBe(true);
  expect(sends.beginChatSend(id, "other")).toBe(null);
  const recover = sends.beginChatSend(id, "first")!;
  generation++;
  sends.reconnect(true);
  recover(false);
  const current = sends.composerId("A");
  expect(sends.chatSendUnknown(current, "first")).toBe(true);
  sends.beginChatSend(current, "first")!(false);
  expect(sends.chatSendUnknown(current)).toBe(false);
  sends.beginChatSend(current, "second")!(true);
  sends.dismissChatSendUnknown(current, "first");
  expect(sends.chatSendUnknown(current)).toBe(true);
  sends.dismissChatSendUnknown(current, "second");
  expect(sends.chatSendUnknown(current)).toBe(false);
});

const change = { session_key: "s", agent_id: "work", expected_revision: 2, request_id: "request" };

test("chat.switch_agent preserves the wire request, blocks competing sends and rejects late replies", async () => {
  const host = standIn();
  const sdk = createSdk("aleph:chat", 1, host.shell);
  const switching = sdk.switchChatAgent(change);
  expect(host.calls[0].envelope).toMatchObject({ method: "chat.switch_agent", params: change });
  expect(sdk.chatSendPending("s")).toBe(true);
  host.answer({ agent_id: "work", revision: Number.MAX_SAFE_INTEGER, blocked: null });
  expect(await switching).toMatchObject({ agent_id: "work", revision: Number.MAX_SAFE_INTEGER });
  expect(sdk.chatSendPending("s")).toBe(false);
  const pending = sdk.switchChatAgent(change).catch(error => error);
  host.reconnect();
  host.answer({ agent_id: "work", revision: 3 });
  expect(await pending instanceof Error).toBe(true);
});

test("chat.switch_agent rejects malformed bindings, wrong targets and unsafe revisions", async () => {
  for (const value of [null, {}, { agent_id: "else", revision: 4 }, { agent_id: "work", revision: 2 },
    { agent_id: "work", revision: 3, blocked: "bad" }, { agent_id: "work", revision: 3, blocked: 1 },
    ...[-1, 3.5, "4", 2 ** 53].map(revision => ({ agent_id: "work", revision }))]) {
    const host = standIn();
    const sdk = createSdk("aleph:chat", 1, host.shell);
    const pending = sdk.switchChatAgent(change).catch(error => error);
    host.answer(value);
    expect(await pending instanceof Error).toBe(true);
    expect(host.calls.length).toBe(1);
  }
});

test("chat.send checks optional bindings on voice and typed receipts", async () => {
  for (const voice of [false, true]) for (const revision of [0, -1]) {
    const host = standIn();
    const sdk = createSdk("aleph:chat", 1, host.shell);
    const params = { independent_chat: true, agent_id: "work" };
    const pending = (voice ? sdk.sendOwnedChat(params).receipt : sdk.sendChat(params)).catch(error => error);
    const agent_binding = { agent_id: "work", revision, blocked: "running" };
    host.answer({ session_key: "s", run_id: "r", agent_binding });
    if (revision === 0) expect(await pending).toMatchObject({ agent_binding });
    else expect(await pending instanceof Error).toBe(true);
  }
});

for (const voice of [false, true]) test(`chat.send validates the local ${voice ? "voice" : "text"} target without adding wire fields`, async () => {
  const expected = { agent_id: "work", revision: 7 };
  for (const agent_binding of [undefined, expected, { agent_id: "main", revision: 7 }, { agent_id: "work", revision: 8 }]) {
    const host = standIn();
    const sdk = createSdk("aleph:chat", 1, host.shell);
    const params = { session_key: "s", expected_revision: 7 };
    const result = (voice ? sdk.sendOwnedChat(params, undefined, expected).receipt : sdk.sendChat(params, undefined, expected))
      .catch(error => error);
    expect(host.calls[0].envelope.params).toEqual(voice ? { ...params, run_only: true } : params);
    expect(sdk.chatSendPending("s")).toBe(true);
    host.answer({ session_key: "s", run_id: "r", agent_binding });
    const mismatch = agent_binding !== undefined && agent_binding !== expected;
    expect(await result instanceof Error).toBe(mismatch);
    expect(sdk.chatSendPending("s")).toBe(false);
    expect(sdk.chatSendUnknown("s")).toBe(mismatch);
  }
});

test("i18n_capability_receipt_switch follows the runtime state even without member details", () => {
  const item: CapabilitySetting = {
    id: "group:local", kind: "group", category: "groups", label: "local", origin: "Aleph",
    aliases: [], configured_enabled: true, effective_enabled: false,
    runtime_state: "pending", editable: true, revision: "first",
  };
  const receipt = capabilityReceiptMessage({ item, outcome: "applied", message: "Saved; member transitions are in progress" });
  let locale: "en" | "zh-Hans" = "en";
  const t = createTranslator(() => locale);
  expect(resolveMessage(t, receipt)).toBe("Saved; member transitions are in progress");
  locale = "zh-Hans";
  expect(resolveMessage(t, receipt)).toBe("已保存。成员正在切换。");
  locale = "en";
  expect(resolveMessage(t, receipt)).toBe("Saved; member transitions are in progress");
  const member = { id: "terminal", native_enabled: true, effective_enabled: false, provider: "native", outcome: "pending" };
  expect(capabilityReceiptMessage({ item: { ...item, runtime_state: "enabled", members: [member] },
    outcome: "applied", message: "External <detail>" })).toBe("External <detail>");
  expect(capabilityReceiptMessage({ item, outcome: "apply_failed", message: "Remote refusal" })).toBe("Remote refusal");
});

test("transportInterrupted requires a disconnected host with a subject and endpoint", () => {
  const loss = { ...CONNECTED, state: "disconnected", subject: "device", transportInterrupted: true };
  const accepted = readConnection(loss)!;
  expect(accepted.transportInterrupted).toBe(true);
  expect(connectionChanged(accepted, readConnection({ ...loss, transportInterrupted: false })!)).toBe(true);
  for (const patch of [{ subject: " " }, { endpoint: "" }, { state: "connected" }, { transportInterrupted: 1 }]) {
    expect(readConnection({ ...loss, ...patch })?.transportInterrupted).toBe(undefined);
  }
});


test("sheet feedback interrupted before dispatch has no unknown receipt", () => {
  let generation = 1;
  const sends = createChatSends(() => generation, () => true, () => {});
  const id = sends.composerId("s");
  const request = { params: { idempotency_key: "first" }, owner: "same", textOwner: "chat", binding: null, text: "note", files: [] };
  const finish = sends.beginChatSend(id, "first", request)!;
  expect(sends.chatSendPending(id)).toBe(true);
  generation++;
  sends.reconnect(true);
  finish(true);
  expect(sends.chatSendUnknown(sends.composerId("s"))).toBe(false);
  const next = sends.composerId("s");
  sends.beginChatSend(next, "first", request);
  sends.dispatchFeedback(next);
  generation++;
  sends.reconnect(true);
  expect(sends.chatSendUnknown(sends.composerId("s"))).toBe(true);
  expect(sends.feedbackRequest(sends.composerId("s"))).toBe(undefined);
});

test("sheet feedback lookup follows one attempt and never crosses a connection generation", () => {
  let generation = 1;
  const sends = createChatSends(() => generation, () => true, () => {});
  const id = sends.composerId("s");
  const request = { params: { idempotency_key: "first" }, owner: "same", textOwner: "chat", binding: null, text: "review", files: [] };
  const finish = sends.beginChatSend(id, "first", request)!;
  expect(sends.beginChatSend(id, "first")).toBe(null);
  finish(true);
  expect(sends.feedbackRequest(id)).toBe(request);
  expect(sends.feedbackRequest(sends.composerId("other"))).toBe(undefined);
  const missing = sends.beginChatSend(id, "first")!;
  sends.dismissChatSendUnknown(id);
  expect(sends.beginChatSend(id, "first")).toBe(null);
  missing(false, true);
  expect(sends.feedbackRequest(id)).toBe(request);
  const found = sends.beginChatSend(id, "first")!;
  found(false);
  found(true);
  expect(sends.feedbackRequest(id)).toBe(undefined);
  expect(sends.chatSendUnknown(id)).toBe(false);
  sends.beginChatSend(id, "first", request)!(true);
  generation++;
  sends.reconnect(true);
  expect(sends.feedbackRequest(sends.composerId("s"))).toBe(undefined);
});

test("design review follows the current live workspace connection", () => {
  const raw = { ...CONNECTED, live_events: true, workspace_v1: true, workspace_design_review_v1: true };
  const current = readConnection(raw)!;
  expect(current.workspace_design_review_v1).toBe(true);
  const revoked = readConnection({ ...raw, workspace_design_review_v1: false })!;
  expect(revoked.workspace_design_review_v1).toBe(false);
  expect(connectionChanged(current, revoked)).toBe(true);
  for (const patch of [{ state: "disconnected" }, { live_events: false }, { workspace_v1: false },
    { workspace_design_review_v1: "true" }, { workspace_design_review_v1: undefined }]) {
    expect(readConnection({ ...raw, ...patch })?.workspace_design_review_v1).toBe(undefined);
  }
});

test("selection v4 tracks only an explicit current workspace grant", () => {
  const raw = { ...CONNECTED, live_events: true, workspace_v1: true, workspace_selection_v4: true };
  const granted = readConnection(raw)!;
  expect(granted.workspace_selection_v4).toBe(true);
  const revoked = readConnection({ ...raw, workspace_selection_v4: false })!;
  expect(revoked.workspace_selection_v4).toBe(false);
  expect(connectionChanged(granted, revoked)).toBe(true);
  for (const patch of [{ state: "disconnected" }, { state: "connecting" }, { live_events: false },
    { workspace_v1: false }, { workspace_selection_v4: "true" }, { workspace_selection_v4: undefined }]) {
    const current = readConnection({ ...raw, ...patch })!;
    expect(current.workspace_selection_v4).toBe(undefined);
    expect(connectionChanged(granted, current)).toBe(true);
  }
});

test("workspace app summaries change independently of selection grants", () => {
  const raw = { ...CONNECTED, live_events: true, workspace_v1: true, workspace_selection_v4: true };
  const granted = readConnection({ ...raw, workspace_apps_v1: true })!;
  expect(granted.workspace_apps_v1).toBe(true);
  for (const workspace_apps_v1 of [false, "true", undefined]) {
    const revoked = readConnection({ ...raw, workspace_apps_v1 })!;
    expect(revoked.workspace_apps_v1).toBe(undefined);
    expect(revoked.workspace_selection_v4).toBe(true);
    expect(connectionChanged(granted, revoked)).toBe(true);
  }
});

test("selection v3 tracks each current source independently", () => {
  const raw = { ...CONNECTED, live_events: true, workspace_v1: true, workspace_selection_v3: true,
    workspace_selection_v3_paragraph: true, workspace_selection_v3_time: true };
  const both = readConnection(raw)!;
  expect(both.workspace_selection_v3).toBe(true);
  for (const key of ["workspace_selection_v3_paragraph", "workspace_selection_v3_time"] as const) {
    const single = readConnection({ ...raw, [key]: false })!;
    expect(single.workspace_selection_v3).toBe(true);
    expect(single[key]).toBe(false);
    expect(connectionChanged(both, single)).toBe(true);
  }
  for (const patch of [{ state: "disconnected" }, { live_events: false }, { workspace_v1: false },
    { workspace_selection_v3: "true" }, { workspace_selection_v3: false }, { workspace_selection_v3_time: "true" },
    { workspace_selection_v3_paragraph: false, workspace_selection_v3_time: false }]) {
    const current = readConnection({ ...raw, ...patch })!;
    expect(current.workspace_selection_v3).toBe(undefined);
    expect(current.workspace_selection_v3_paragraph).toBe(undefined);
    expect(current.workspace_selection_v3_time).toBe(undefined);
  }
});
