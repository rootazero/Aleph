import { expect, open, test } from "nsh/test";
import { createTranslator } from "../../i18n";
import { recoveryReads, recoveryControls, recoveryStatus, type RecoveryView } from "./Recovery";
import { recoverySettings } from "../AgentSettings";

const assert = { equal: (actual: unknown, expected: unknown) => expect(actual).toBe(expected) };
const revision = (session: string, visibility = "0", queue = "0") => ({
  visibility, session, task: "0", child: "0", queue, process: "0", members: [],
});
const key = "agent:main:main:s1";
function interrupted(): RecoveryView {
  return {
    incarnation: "54d28a90-62c1-40a4-81f2-7a32276a5e15", revision: revision("42"), actions: ["inspect", "continue"],
    history_complete: true, authority_complete: true, protocol_ready: true, reason: null,
    run: { run_id: "parent", model_provider: "provider-a", model: "interrupted-model", session_mode: "work", think_level: "high", exec_tier: "ask", memory_mode: "off" },
    children: [{ request_id: "child", parent_run_id: "parent", phase: "waiting", model_provider: "provider-b", model: "child-model", timeout_secs: 90 },
      { request_id: "pending", phase: "queued", binding_pending: true, model_provider: "requested", model: "unconfirmed" }],
    tasks: [{ task_id: "27", status: "blocked", dependencies: ["26"], run: { run_id: "member-1", model_provider: "first", model: "one", exec_tier: "plan", memory_mode: "off" } },
      { task_id: "26", status: "completed", dependencies: [], run: { run_id: "member-2", model_provider: "second", model: "two", think_level: "max" } }],
    lag: [{ source: "child", covered: 25, pending: 2, oldest_at_ms: 1700000000000, error_code: "mirror_lag" }],
  };
}

test("recovery keeps exact positions across visibility resets and rejects incomplete versions", () => {
  const owner = { subject: "alice", connection: {}, workspace: 1, key, selection: 1 };
  const reads = recoveryReads(() => owner);
  const before = { ...interrupted(), revision: revision("9007199254740992", "0", "1") };
  const after = { ...interrupted(), revision: revision("9007199254740993", "1") };
  expect(reads.accept(reads.begin(), before)).toBe("accepted");
  expect(reads.accept(reads.begin(), after)).toBe("accepted");
  expect(reads.accept(reads.begin(), before)).toBe("stale");
  expect(reads.view()?.revision).toEqual(after.revision);
  for (const invalid of [42, { ...after.revision, queue: undefined }]) {
    expect(reads.accept(reads.begin(), { ...after, revision: invalid } as unknown as RecoveryView)).toBe("history-only");
    expect(reads.view()).toBe(null);
  }
});

test("recovery member positions cannot regress when only a member advances", () => {
  const owner = { subject: "alice", connection: {}, workspace: 1, key, selection: 1 };
  const reads = recoveryReads(() => owner);
  const other = { task_id: "26", visibility: "0", head: "1" };
  function member(visibility: string, head: string, reverse = false) {
    const members = [{ task_id: "27", visibility, head }, other];
    return { ...interrupted(), revision: { ...revision("42"), members: reverse ? members.reverse() : members } };
  }
  const latest = member("2", "6");
  expect(reads.accept(reads.begin(), latest)).toBe("accepted");
  expect(reads.accept(reads.begin(), member("2", "5", true))).toBe("stale");
  expect(reads.view()?.revision).toEqual(latest.revision);
  const reset = member("3", "1", true);
  expect(reads.accept(reads.begin(), reset)).toBe("accepted");
  expect(reads.accept(reads.begin(), latest)).toBe("stale");
  expect(reads.view()?.revision).toEqual(reset.revision);
  expect(reads.accept(reads.begin(), member("3", "9007199254740993"))).toBe("accepted");
  expect(reads.accept(reads.begin(), member("3", "9007199254740992"))).toBe("stale");
});

test("reassignment resets only the replaced member after a task commit", () => {
  const owner = { subject: "alice", connection: {}, workspace: 1, key, selection: 1 };
  const reads = recoveryReads(() => owner);
  function snapshot(task: string, run: string, head: string, other = "4"): RecoveryView {
    const view = interrupted();
    view.tasks[0].run!.run_id = run;
    view.revision = { ...view.revision, task, members: [
      { task_id: "26", head: other, visibility: "0" },
      { task_id: "27", head, visibility: "0" },
    ] };
    return view;
  }
  const before = snapshot("9007199254740992", "original", "6");
  const next = snapshot("9007199254740993", "replacement", "1");
  expect(reads.accept(reads.begin(), before)).toBe("accepted");
  expect(reads.accept(reads.begin(), snapshot(before.revision.task, "replacement", "1"))).toBe("stale");
  expect(reads.accept(reads.begin(), snapshot(next.revision.task, "original", "1"))).toBe("stale");
  expect(reads.accept(reads.begin(), snapshot(next.revision.task, "replacement", "1", "3"))).toBe("stale");
  expect(reads.accept(reads.begin(), next)).toBe("accepted");
  expect(reads.accept(reads.begin(), before)).toBe("stale");
  expect(reads.view()).toEqual(next);
});

test("ignore_late_recovery_after_switch", async () => {
  let scope = { subject: "alice", connection: {}, workspace: 1, key, selection: 1 };
  let resumeCalls = 0;
  const reads = recoveryControls({
    active: () => true, connectionScope: () => scope.connection, workspaceGeneration: () => scope.workspace,
    connection: () => ({ state: "connected", endpoint: "desktop-ipc", subject: scope.subject, pairing: false }),
    invoke: async method => { if (method === "agent.resume") resumeCalls++; return {}; },
  }, () => ({ key, selection: scope.selection }), async () => {
    const ticket = reads.begin();
    await Promise.resolve();
    reads.accept(ticket, interrupted());
  }, async () => {}, () => false, createTranslator(() => "en"));
  const pending = [reads.begin()];
  for (const change of [{ subject: "bob" }, { workspace: 2 }, { connection: {} }, { connection: {} }, { selection: 2 }]) {
    scope = { ...scope, ...change };
    pending.push(reads.begin());
  }
  const latest = pending.pop()!;
  const view = interrupted();
  reads.accept(latest, view);
  const late = { ...view, revision: revision("55"), reason: "previous owner", tasks: [] };
  for (const ticket of pending) reads.accept(ticket, late);
  reads.accept(reads.begin(), { ...late, revision: revision("41") });
  const previousOwnerTextVisible = reads.view()?.reason === late.reason;
  const blockedStep = Number(reads.view()?.tasks.find(task => task.status === "blocked" && task.dependencies.includes("26"))?.task_id);
  assert.equal(previousOwnerTextVisible, false);
  const checking = reads.act({ kind: "continue" }, view);
  scope = { ...scope, subject: "new owner" };
  await checking;
  assert.equal(resumeCalls, 0);
  assert.equal(blockedStep, 27);
  reads.accept(reads.begin(), view);
  const next = { ...view, incarnation: "new", revision: revision("1") };
  reads.accept(reads.begin(), next);
  reads.accept(reads.begin(), late);
  expect(reads.view()?.incarnation).toBe("new");
  for (const invalid of [42, { ...late.revision, queue: undefined }]) {
    const cached = { ...late, revision: invalid } as unknown as RecoveryView;
    expect(reads.accept(reads.begin(), cached)).toBe("stale");
    expect(reads.view()).toEqual(next);
  }
  scope = { ...scope, subject: "charlie" };
  expect(reads.view()).toBe(null);
});

test("recovery rechecks spend and uses the existing stop action without dispatching", async () => {
  const connection = {};
  const view = interrupted();
  const calls: string[] = [];
  let stops = 0;
  const reads = recoveryControls({
    active: () => true, connectionScope: () => connection, workspaceGeneration: () => 1,
    connection: () => ({ state: "connected", endpoint: "desktop-ipc", subject: "alice", pairing: false }),
    invoke: async method => { calls.push(method); return {}; },
  }, () => ({ key, selection: 1 }), async () => {
    reads.accept(reads.begin(), { ...view, reason: "budget_exhausted", actions: ["inspect"] });
  }, async () => { stops++; }, () => false, createTranslator(() => "en"));
  reads.accept(reads.begin(), view);
  expect(recoveryStatus(view, false, false)).toBe("Replica behind");
  await reads.act({ kind: "continue" }, view);
  expect(reads.view()?.reason).toBe("budget_exhausted");
  expect(recoveryStatus(reads.view()!, false, false)).toBe("Needs verification");
  await reads.act({ kind: "stop" }, reads.view()!);
  expect(stops).toBe(0);
  const live = { ...view, actions: ["inspect", "stop"] };
  reads.accept(reads.begin(), live);
  expect(recoveryStatus(live, false, false)).toBe("Generating");
  await reads.act({ kind: "stop" }, live);
  expect(stops).toBe(1);
  expect(calls).toHaveLength(0);
  expect(recoveryStatus({ ...view, lag: [] }, false, false)).toBe("Saved");
});

for (const refusedAt of ["refresh", "rpc"]) test(`selection resubmission is localized at ${refusedAt}`, async () => {
  const connection = {};
  const view = interrupted();
  const reason = "workspace_feedback_requires_resubmission";
  const calls: string[] = [];
  const reads = recoveryControls({
    active: () => true, connectionScope: () => connection, workspaceGeneration: () => 1,
    connection: () => ({ state: "connected", endpoint: "desktop-ipc", subject: "alice", pairing: false }),
    invoke: async method => {
      calls.push(method);
      return { status: "not_resumed", session_key: key, refused: [{ reason }] };
    },
  }, () => ({ key, selection: 1 }), async () => {
    reads.accept(reads.begin(), refusedAt === "refresh" || calls.length ? { ...view, reason, actions: ["inspect"] } : { ...view });
  }, async () => {}, () => false, createTranslator(() => "zh-Hans"));
  reads.accept(reads.begin(), view);
  await reads.act({ kind: "continue" }, view);
  expect(reads.message()).toBe("请重新选择工作区内容并发送消息。");
  expect(calls).toEqual(refusedAt === "refresh" ? [] : ["agent.resume"]);
});

test("rescue evidence and confirmation never cross a reconnect or new incarnation", async () => {
  let connection = {};
  const view = { ...interrupted(), actions: ["inspect", "rescue"] };
  const calls: string[] = [];
  let navigated = false;
  const reads = recoveryControls({
    active: () => true, connectionScope: () => connection, workspaceGeneration: () => 1,
    connection: () => ({ state: "connected", endpoint: "desktop-ipc", subject: "alice", pairing: false }),
    invoke: async (method, params) => {
      calls.push(method);
      expect(params?.analyze).toBe(true);
      expect(params?.workspace).toBe(false);
      return { digest: "original", evidence: { facts: [], sources: [], conflicts: [], missing: [], next_steps: [], inferences: ["Old advice"] } };
    },
  }, () => ({ key, selection: 1 }), async () => {}, async () => {}, () => { navigated = true; return true; }, createTranslator(() => "en"));
  reads.accept(reads.begin(), view);
  const pending = reads.act({ kind: "rescue", workspace: false, analyze: true }, view);
  connection = {};
  reads.accept(reads.begin(), view);
  await pending;
  expect(reads.evidence()).toBe(null);
  await reads.act({ kind: "create" }, view);
  await reads.act({ kind: "rescue", workspace: false, analyze: true }, view);
  expect(reads.evidence()?.inferences[0]).toBe("Old advice");
  const replacement = { ...view, incarnation: "new" };
  reads.accept(reads.begin(), replacement);
  await reads.act({ kind: "create" }, replacement);
  expect(reads.evidence()).toBe(null);
  expect(calls).toEqual(["agent.rescue", "agent.rescue"]);
  expect(navigated).toBe(false);
});

test("confirmed rescue creation remains visible if navigation fails", async () => {
  const view = { ...interrupted(), actions: ["inspect", "rescue"] };
  const connection = {};
  const calls: string[] = [];
  const reads = recoveryControls({
    active: () => true, connectionScope: () => connection, workspaceGeneration: () => 1,
    connection: () => ({ state: "connected", endpoint: "desktop-ipc", subject: "alice", pairing: false }),
    invoke: async method => {
      calls.push(method);
      if (method === "agent.rescue") return { digest: "proof", evidence: { facts: [], sources: [], inferences: [], conflicts: [], missing: [], next_steps: [] } };
      return { session_key: "new-key", source: { session_key: key, incarnation: view.incarnation, revision: revision("42"), digest: "proof" } };
    },
  }, () => ({ key, selection: 1 }), async () => {}, async () => {}, () => false, createTranslator(() => "en"));
  reads.accept(reads.begin(), view);
  await reads.act({ kind: "rescue", workspace: false, analyze: false }, view);
  await reads.act({ kind: "create" }, view);
  expect(reads.message()).toBe("Conversation created. Open new-key from Sessions.");
  await reads.act({ kind: "create" }, view);
  expect(calls).toEqual(["agent.rescue", "agent.rescue.create"]);
});

for (const { width, selection } of [{ width: 390, selection: false }, { width: 1300, selection: false }, { width: 980, selection: true }]) test(`resume controls require a fresh authorized selection at ${width}`, async () => {
  const calls: { method: string; params: Record<string, unknown> }[] = [];
  const view = interrupted();
  if (selection) {
    view.actions = ["inspect"];
    view.reason = "workspace_feedback_requires_resubmission";
  }
  const app = await open("../../App.tsx", { platform: "macos", width, height: 850, host: { handlers: {
    "aleph.connection": () => ({ state: "connected", endpoint: "desktop-ipc", subject: "owner", pairing: false, workspace_v1: false }),
    "aleph.rpc": ({ method, params }: { method: string; params: Record<string, unknown> }) => {
      calls.push({ method, params });
      switch (method) {
        case "health": return { result: { status: "healthy" } };
        case "general_config.get": return { result: { language: null } };
        case "sessions.directory": return { result: { state: "default", revision: 0 } };
        case "teams.list": return { result: { teams: [] } };
        case "panel.capabilities.snapshot": return { result: { revision: 1, declarations: [], project_context: { project_id: null, generation: 0 } } };
        case "agents.list": return { result: { agents: [{ id: "main", name: "Main Agent" }], default_id: "main" } };
        case "sessions.list": return { result: { sessions: [{ key, topic: "Calibration", recovery: view }], count: 1 } };
        case "chat.history": return { result: { session_key: params.session_key, active_run: null, messages: [], session: { agent_id: "main", recovery: params.session_key === key ? view : null } } };
        case "agent.resume": view.revision = revision("43"); view.actions = ["inspect", "rescue"]; return { result: { status: "effect_confirmed", session_key: key } };
        case "agent.rescue": return { result: { digest: "verified", evidence: { facts: ["Observed"], sources: ["receipt"], conflicts: [], inferences: ["Untrusted advice"], missing: ["build"], next_steps: ["Check results"] } } };
        case "agent.rescue.create": return { result: { session_key: "new", source: { session_key: key, incarnation: view.incarnation, revision: view.revision, digest: "verified" } } };
        default: return { error: { code: -32601, message: "Unavailable" } };
      }
    },
  } } });
  await app.waitFor("label:Message");
  await app.type("label:Message", "/resume");
  await app.submit("label:Message");
  await app.waitFor("label:Open chat Calibration");
  await app.press("label:Open chat Calibration");
  await app.waitFor("label:Inspect recovery");
  await app.press("label:Inspect recovery");
  await app.waitFor("Confirmed · provider-b / child-model");
  await app.waitFor("Confirmed · first / one");
  await app.waitFor("Confirmed · second / two");
  expect(app.shows("Confirmed · requested / unconfirmed")).toBe(false);
  const actions = () => calls.filter(call => ["agent.resume", "agent.rescue", "agent.rescue.create", "chat.send"].includes(call.method));
  expect(actions()).toHaveLength(0);
  if (selection) {
    expect(app.shows("Needs verification · Select the workspace content again and resend your message.")).toBe(true);
    expect(app.shows("label:Continue interrupted run")).toBe(false);
    return;
  }
  await app.press("label:Continue interrupted run");
  await app.waitFor("Receipt confirmed. The run is still open.");
  expect(actions()).toEqual([{ method: "agent.resume", params: { session_key: key, incarnation: view.incarnation, revision: revision("42") } }]);
  await app.press("label:Read rescue evidence");
  await app.waitFor("Untrusted advice");
  expect(actions()[1]).toEqual({ method: "agent.rescue", params: { session_key: key, incarnation: view.incarnation, revision: revision("43"), workspace: false, analyze: false } });
  expect(actions()).toHaveLength(2);
  await app.press("label:Confirm evidence and create conversation");
  await app.waitUntil(() => calls.some(call => call.method === "chat.history" && call.params.session_key === "new"));
  expect(actions()[2]).toEqual({ method: "agent.rescue.create", params: { session_key: key, incarnation: view.incarnation, revision: revision("43"), workspace: false, confirm_digest: "verified" } });
  expect(actions()).toHaveLength(3);
});


test("recovery settings patch only changed kinds and verify durable readback", async () => {
  const changes: Record<string, unknown>[] = [];
  let saved = { chat: "A", child: "C" };
  const state = recoverySettings({ active: () => true, invoke: async (method, params) => {
    if (method === "config.get") return { by_kind: saved, enabled: false };
    if (method !== "config.patch") throw new Error();
    changes.push(params!);
    saved = { chat: "B", child: "C" };
    return { success: true };
  } });
  await state.load();
  expect(state.mode("chat")).toBe("A");
  expect(state.mode("task")).toBe("B");
  expect(state.mode("child")).toBe("C");
  state.change("chat", "B");
  await state.save();
  expect(changes[0].path).toBe("resume");
  expect(changes[0].patch).toEqual({ by_kind: { chat: "B" } });
  expect(state.status()).toBe("saved");
  state.change("workflow", "C");
  await state.save();
  expect(state.status()).toBe("failed");
});
