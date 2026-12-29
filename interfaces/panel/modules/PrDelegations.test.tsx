import { parseDelegationReply } from "./prDelegationFields";
import fixtures from "../../../shared/protocol/tests/fixtures/pr_delegation.json";
import { expect, open, test } from "nsh/test";

const endpoint = "https://aleph.test";
const subject = "0123456789abcdef0123456789abcdef";
const connected = { state: "connected", endpoint, subject, pairing: false };
const list = fixtures[1];
const START = 1_000_000;
// Keep the sample grants live at the QA clock without modifying shared wire fixtures.
function activeRow(index: number) {
  const row = fixtures[index].view!;
  const details = row.details!;
  const terms = details.terms;
  return { ...row, as_of: START, details: { ...details, terms: { ...terms, draft: { ...terms.draft, deadline: START + 720000 } } } };
}
const waiting = activeRow(4);
const paused = activeRow(9);
const complete = fixtures[10].view!;
const deadline = Date.parse("2099-06-02T01:30:00Z");
const draft = { ...fixtures[2].draft!, deadline };
const preset = "checks · A · inbox";
const tab = "label:PR delegations tab";
const openRow = "label:Open PR delegation d";
type Call = { action: string; operation_id?: string; draft?: unknown };

async function panel(options: { row?: typeof waiting | typeof complete; zh?: boolean; answer?: (call: Call) => unknown } = {}) {
  const calls: Call[] = [];
  const sessions: unknown[] = [];
  const state: { row?: object; presets?: typeof list.presets; other?: object; asOf: number; published: boolean } = {
    row: options.row, presets: list.presets, asOf: START, published: true,
  };
  function manage(call: Call) {
    calls.push(call);
    const result = options.answer?.(call);
    if (result !== undefined) return result;
    switch (call.action) {
      case "list": return { ...list, as_of: state.asOf, views: [state.row, state.other].filter(Boolean), presets: state.presets };
      case "get": case "lookup": return { ...fixtures[4], view: { ...state.row, as_of: state.asOf } };
      case "preview_resume": case "preview_create": {
        const preview = fixtures[call.action === "preview_resume" ? 8 : 3];
        return { ...preview, operation_id: call.operation_id, expires_at: state.asOf + 300000,
          terms: { ...preview.terms, draft: call.draft ?? paused.details.terms.draft } };
      }
      case "pause": state.row = paused; break;
      case "revoke": state.row = fixtures[5].view!; break;
      case "confirm_create": case "confirm_resume": state.row = waiting; break;
      default: throw new Error(call.action);
    }
    return { ...fixtures[4], view: state.row };
  }
  const app = await open("../App.tsx", { platform: "macos", width: 1080, height: 840,
    locale: options.zh ? "zh-CN" : "en-US",
    storage: { [`aleph.panel.layout.v1:${endpoint}:${subject}`]: JSON.stringify({ version: 1, order: [], hidden: [], active: { plugin_id: "aleph", tab_id: "overview" } }) },
    host: { handlers: {
      "aleph.connection": () => connected,
      "aleph.rpc": async ({ method, params }: { method: string; params: Call }) => {
        switch (method) {
          case "panel.capabilities.snapshot": return { result: { revision: 4, declarations: [], pr_delegation_available: state.published,
            project_context: { project_id: null, generation: 0 } } };
          case "health": return { result: { status: "healthy" } };
          case "general_config.get": return { result: { language: options.zh ? "zh-CN" : null } };
          case "sessions.list": sessions.push(params); return { result: { sessions: [{ key: "S", label: "Build" }, { key: "Z", label: "Build" }] } };
          case "pr.delegation.manage": {
            const result = await manage(params);
            return result === "timeout" ? { error: { code: -32090, message: "request timed out" } } : { result };
          }
          default: return { error: { code: -32601, message: "unavailable" } };
        }
      },
    } },
  });
  const enter = async () => {
    const jobs = options.zh ? "label:计划任务" : "label:Open scheduled jobs";
    await app.waitFor(jobs);
    await app.press(jobs);
    await app.press(options.zh ? "label:PR 委托页签" : tab);
  };
  await enter();
  const events = (topic = "pr.delegation.changed") => app.host.send("aleph.event", { topic, data: {} });
  return { app, state, calls, sessions, events, enter, count: (action: string) => calls.filter(call => call.action === action).length };
}

type App = Awaited<ReturnType<typeof panel>>["app"];
async function fill(app: App, due = "2099-06-02 01:30") {
  await app.press("New PR delegation");
  await app.press("label:Delegation session Build · S");
  await app.press(`label:Preset ${preset}`);
  for (const [field, value] of [["Repository", "example/app"], ["PR number", "412"], ["Failed step", "unit-test"],
    ["Deadline (UTC)", due], ["Read limit", "3"]]) await app.type(`label:${field}`, value);
}

test("pr_delegation translates the open editor, validation and selected controls in place", async () => {
  const { app, count } = await panel();
  await fill(app, "invalid");
  await app.press("Preview delegation");
  const validation = "Choose a session and preset, complete all fields and check the UTC deadline and positive numbers.";
  await app.waitFor(validation);
  await app.setLocaleSettings({ languages: ["zh-CN"] });
  await app.waitFor("请选择会话和预置组合，补齐所有字段，检查 UTC 截止时间及正整数。");
  expect(app.accessibility("label:PR 委托页签")?.selected).toBe(true);
  expect(app.accessibility("label:委托会话 Build · S")?.checked).toBe("true");
  expect(app.accessibility(`label:预置 ${preset}`)?.checked).toBe("true");
  expect(app.value("label:仓库")).toBe("example/app");
  expect(app.value("label:截止时间 (UTC)")).toBe("invalid");
  await app.setLocaleSettings({ languages: ["en-US"] });
  await app.waitFor(validation);
  expect(app.value("label:Repository")).toBe("example/app");
  expect(count("preview_create")).toBe(0);
});

test("pr_delegation preview_before_confirm", async () => {
  const { app, calls, count, sessions } = await panel();
  await fill(app);
  expect(sessions).toContainEqual({ owned_only: true });
  await app.press("Preview delegation");
  await app.waitFor("Confirm creation");
  expect(calls.slice(0, 3)).toEqual(Array(3).fill({ version: 1, action: "list", include_presets: true }));
  const preview = calls[3];
  expect(preview.operation_id).toMatch(/^[0-9a-f-]{36}$/);
  expect(preview).toEqual({ version: 1, action: "preview_create", operation_id: preview.operation_id, draft });
  const confirmCalls = count("confirm_create");
  expect(confirmCalls).toBe(0);
  for (const text of ["Last planned read", "240 s", "may be missed", "personal:alice", "2099-06-02 01:30", "fixture-source"]) expect(app.texts().join("\n")).toContain(text);
  expect(app.shows("fixture-only")).toBe(false);
  await app.press("Cancel preview");
  expect(count("confirm_create")).toBe(0);
  await app.press("Preview delegation");
  await app.press("Confirm creation");
  const confirm = calls.find(c => c.action === "confirm_create")!;
  expect(confirm.operation_id).not.toBe(preview.operation_id);
  expect(confirm).toEqual({ version: 1, action: "confirm_create", operation_id: calls.filter(c => c.action === "preview_create")[1].operation_id, handle: "fixture-only" });
  await app.waitFor("Pause delegation");
  expect(count("get")).toBe(1);
});

test("pr_delegation resume_shows_binding_change", async () => {
  const { app, calls, count } = await panel({ row: waiting });
  await app.press(openRow);
  await app.press("Pause delegation");
  await app.press("Preview resume");
  await app.waitFor("Previous agent · first · v4");
  expect(app.shows("New agent · second · v1")).toBe(true);
  expect(count("confirm_resume")).toBe(0);
  await app.press("Confirm resume");
  const preview = calls.find(c => c.action === "preview_resume")!;
  expect(preview).toEqual({ version: 1, action: "preview_resume", operation_id: preview.operation_id, delegation_id: "d", control_version: 2 });
  expect(calls.find(c => c.action === "confirm_resume")).toEqual({ ...preview, action: "confirm_resume", handle: "fixture-only" });
  await app.press("Revoke delegation");
  await app.waitFor("Revoked · Delivery unknown · No automatic resend");
  expect(app.shows("Resend")).toBe(false);
});

test("pr_delegation lost_reply_looks_up_operation", async () => {
  let found = false;
  const { app, calls, count, enter } = await panel({ answer: call => {
    if (call.action === "confirm_create" || (call.action === "lookup" && !found)) return "timeout";
    if (found && call.action === "lookup") return fixtures[4];
    if (found && call.action === "list") return { ...list, views: [waiting] };
    if (found && call.action === "get") return fixtures[4];
  } });
  await fill(app);
  await app.press("Preview delegation");
  await app.press("Confirm creation");
  await app.waitFor("Check operation");
  expect(app.enabled("New PR delegation")).toBe(false);
  await app.press("label:Heartbeat tab");
  await app.press(tab);
  await app.waitFor("Check operation");
  await app.host.send("aleph.connection", { state: "disconnected", endpoint, subject: null, pairing: false });
  await app.waitFor("PR delegations may be stale · 1970-01-01 00:16:40.000 UTC");
  found = true;
  await app.host.send("aleph.connection", connected);
  await enter();
  await app.waitFor("Pause delegation");
  const createCalls = count("confirm_create");
  expect(createCalls).toBe(1);
  const operation_id = calls.find(c => c.action === "confirm_create")!.operation_id;
  expect(calls.filter(c => c.action === "lookup")).toEqual(Array(3).fill({ version: 1, action: "lookup", operation_id }));
});

test("pr_delegation presets refresh without a delegation event", async () => {
  const { app, state, count } = await panel({ row: waiting });
  state.presets = [];
  await app.press("New PR delegation");
  await app.waitFor("No presets. Check the source and refresh.");
  expect(app.shows(preset)).toBe(false);
  await app.press("Cancel creation");
  state.presets = list.presets;
  await fill(app);
  state.presets = [{ source: "else", account: "A", destination: "inbox" }];
  await app.press("Preview delegation");
  await app.waitFor("Choose a current preset. The source changed.");
  expect(count("preview_create")).toBe(0);
  await app.press("Cancel creation");
  state.presets = undefined;
  await app.press("Refresh delegations");
  await app.press(openRow);
  expect(app.enabled("Revoke delegation")).toBe(true);
});

test("pr_delegation detail reloads on changes and hides revoked evidence", async () => {
  const { app, state, events, count } = await panel({ row: complete });
  await app.press(openRow);
  for (const text of ["Delivery unknown", "abc456", "run-8", "unit-test", "Gap", "send-1", "Settled", "No automatic resend"]) expect(app.texts().join("\n")).toContain(text);
  state.row = { ...waiting, details: null, available_actions: ["revoke"] };
  await events();
  await app.waitFor("Details unavailable");
  expect(app.texts().join("\n")).not.toContain("abc456");
  expect(app.enabled("Revoke delegation")).toBe(true);
  expect(app.enabled("Pause delegation")).toBe(false);
  state.row = undefined;
  await events("connection.warning");
  await app.waitFor("No PR delegations.");
  expect(count("get")).toBe(2);
  expect(app.shows("Revoke delegation")).toBe(false);
});

test("pr_delegation shared Rust samples and invalid replies", () => {
  for (const reply of fixtures) expect(parseDelegationReply(reply)).toEqual(reply);
  expect(fixtures[7].views?.length).toBe(1);
  for (const reply of fixtures) {
    for (const row of reply.views ?? [reply.view]) {
      if (!row?.details || row.phase === "waiting") continue;
      expect(row.details.next_read).toBe(null);
      expect(row.details.terms.last_planned_read).toBe(null);
    }
  }
  expect(waiting.details.next_read).toBe(0);
  expect(waiting.details.terms.last_planned_read).toBe(480000);
  expect(fixtures[8].terms?.last_planned_read).toBe(480000);
  for (const invalid of [null, { ...list, version: 2 }, { ...list, views: [{}] }, { ...list, presets: [{ account: "A" }] },
    { ...fixtures[3], handle: "" }, { ...fixtures[3], previous_agent: undefined }, { ...fixtures[4], view: { ...waiting, control_version: 2 ** 53 } },
    { ...fixtures[4], view: { ...waiting, available_actions: ["retry"] } }, { ...list, extra: "ignored" },
    { ...fixtures[9], view: { ...paused, details: { ...paused.details, observation: { ...paused.details!.observation, check: { status: "failed" } } } } },
  ]) expect(() => parseDelegationReply(invalid)).toThrow();
});

test("pr_delegation imported chat draft must match an owned session and preset", async () => {
  const { app, calls, count } = await panel();
  await app.press("New PR delegation");
  await app.press("Use chat draft");
  await app.type("label:Chat draft JSON", JSON.stringify({ ...fixtures[2], draft: { ...draft, session: "stranger" } }));
  await app.press("Load draft");
  await app.waitFor("Check the draft, owned session and current preset.");
  await app.press("Cancel creation");
  await app.press("New PR delegation");
  await app.press("Use chat draft");
  await app.type("label:Chat draft JSON", JSON.stringify({ ...fixtures[2], draft }));
  await app.press("Load draft");
  expect(app.accessibility("label:Delegation session Build · S")?.checked).toBe("true");
  expect(count("preview_create")).toBe(0);
  await app.press("label:Delegation session Build · Z");
  await app.press("Preview delegation");
  expect(calls.find(call => call.action === "preview_create")?.draft).toEqual({ ...draft, session: "Z" });
});

test("pr_delegation compact Chinese tab retains selection and keyboard focus", async () => {
  const { app } = await panel({ row: paused, zh: true });
  await app.setViewport(390, 844);
  const row = "label:打开 PR 委托 d";
  await app.waitFor(row);
  expect(app.accessibility("label:PR 委托页签")?.selected).toBe(true);
  await app.press(row);
  await app.waitFor("返回任务列表");
  expect(app.texts().join("\n")).toContain("已暂停");
  await app.press("返回任务列表");
  expect(app.accessibility(row)?.selected).toBe(true);
  await app.keyboard.press("enter");
  await app.waitFor("预览恢复");
  await app.setViewport(1080, 844);
  expect(app.accessibility(row)?.selected).toBe(true);
  expect(app.enabled("预览恢复")).toBe(true);
  expect(app.enabled("暂停委托")).toBe(false);
});

test("pr_delegation handles conflict, invalid version and permission loss without stale controls", async () => {
  let deny = false;
  let invalid = false;
  const { app, state, events, count } = await panel({ row: waiting, answer: call => {
    if (call.action === "pause") return { ...fixtures[6], reason: "conflict" };
    if (call.action === "get" && deny) return fixtures[6];
    if (call.action === "list" && invalid) return { ...list, version: 2 };
  } });
  await app.press(openRow);
  state.row = paused;
  await app.press("Pause delegation");
  await app.waitFor("Control version changed. Check the refreshed details.");
  expect(app.enabled("Preview resume")).toBe(true);
  expect(count("pause")).toBe(1);
  expect(count("get")).toBe(2);
  deny = true;
  await events("connection.stale");
  await app.waitFor("Access denied or record unavailable");
  expect(app.texts().join("\n")).not.toContain("example/app");
  expect(app.shows("Revoke delegation")).toBe(false);
  invalid = true;
  await app.press("Refresh delegations");
  await app.waitFor("Could not verify PR delegations. Refresh to check again.");
  expect(app.enabled("New PR delegation")).toBe(false);
});

test("pr_delegation expired, changed and abandoned previews cannot be confirmed", async () => {
  let expired = true;
  const { app, count, events, enter, state } = await panel({ row: paused, answer: call => {
    if (call.action === "preview_resume" && expired) return { ...fixtures[8], operation_id: call.operation_id,
      terms: { ...fixtures[8].terms, draft: paused.details.terms.draft }, expires_at: START };
  } });
  await app.press(openRow);
  await app.press("Preview resume");
  await app.waitFor("Preview expired. Preview again.");
  expired = false;
  await app.press("Preview resume");
  await app.waitFor("Confirm resume");
  state.row = { ...paused, control_version: paused.control_version + 1 };
  await events();
  await app.waitFor("Data changed. Preview again.");
  expect(app.shows("Confirm resume")).toBe(false);
  await app.press("Preview resume");
  await app.host.send("aleph.connection", { ...connected, state: "disconnected", subject: null });
  await app.host.send("aleph.connection", connected);
  await enter();
  expect(app.shows("Confirm resume")).toBe(false);
  expect(count("confirm_resume")).toBe(0);
});

test("pr_delegation events during control refresh the selected detail after the receipt", async () => {
  let start!: () => void;
  let finish!: (result: unknown) => void;
  const started = new Promise<void>(resolve => { start = resolve; });
  const held = new Promise(resolve => { finish = resolve; });
  const { app, state, events, count } = await panel({ row: waiting, answer: call => {
    if (call.action === "pause") { start(); return held; }
  } });
  await app.press(openRow);
  const pausing = app.press("Pause delegation");
  await started;
  state.row = complete;
  try {
    await events();
    await events("connection.stale");
    expect(app.enabled("Revoke delegation")).toBe(false);
    expect(count("get")).toBe(1);
  } finally {
    finish(fixtures[9]);
    await pausing;
  }
  await app.waitFor("Completed · Delivery unknown · No automatic resend");
  await app.waitUntil(() => count("get") >= 3);
  expect(count("get")).toBe(3);
  expect(count("pause")).toBe(1);
});

for (const next of ["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", null]) {
  test(`pr_delegation pending operation never follows a ${next ? "different" : "missing"} subject`, async () => {
    const { app, count } = await panel({ row: waiting, answer: call => {
      if (call.action === "revoke" || call.action === "lookup") return "timeout";
    } });
    await app.press(openRow);
    await app.press("Revoke delegation");
    await app.waitFor("Check operation");
    if (!next) await app.host.send("aleph.connection", { ...connected, state: "disconnected", subject: null });
    await app.host.send("aleph.connection", { ...connected, subject: next });
    await app.waitFor("label:More");
    await app.press("label:More");
    await app.press("label:More: Dashboard");
    await app.press("label:Open scheduled jobs");
    await app.press(tab);
    await app.waitFor(openRow);
    expect(count("lookup")).toBe(1);
    expect(app.shows("Check operation")).toBe(false);
  });
}

test("pr_delegation invisible receipt still allows owner revoke and later lookup", async () => {
  let visible = false;
  const { app, state, count, calls } = await panel({ answer: call => {
    if (call.action === "confirm_create") return "timeout";
    if (call.action === "lookup") return visible ? fixtures[4] : fixtures[6];
  } });
  await fill(app);
  await app.press("Preview delegation");
  state.row = waiting;
  await app.press("Confirm creation");
  await app.waitFor("Check operation");
  await app.press(openRow);
  expect(app.enabled("Pause delegation")).toBe(true);
  await app.press("Revoke delegation");
  expect(app.enabled("New PR delegation")).toBe(false);
  visible = true;
  await app.press("Check operation");
  await app.waitFor("Revoked · Delivery unknown · No automatic resend");
  expect(app.shows("Check operation")).toBe(false);
  expect(app.enabled("Pause delegation")).toBe(false);
  expect(count("confirm_create")).toBe(1);
  expect(count("revoke")).toBe(1);
  const original = calls.find(call => call.action === "confirm_create")!.operation_id;
  expect(calls.filter(call => call.action === "lookup").map(c => c.operation_id)).toEqual([original, original]);
});

test("pr_delegation explicitly stop tracking does not cancel or retry a missing request", async () => {
  const { app, count } = await panel({ answer: call => {
    if (call.action === "confirm_create") return "timeout";
    if (call.action === "lookup") return fixtures[6];
  } });
  await fill(app);
  await app.press("Preview delegation");
  await app.press("Confirm creation");
  await app.press("Stop tracking operation");
  expect(app.texts().join("\n")).toContain("may still execute");
  expect(app.enabled("New PR delegation")).toBe(false);
  await app.press("I checked the list. Stop tracking");
  await app.press("New PR delegation");
  expect(app.shows("Confirm creation")).toBe(false);
  expect(count("confirm_create")).toBe(1);
  expect(count("preview_create")).toBe(1);
  expect(count("revoke")).toBe(0);
});

test("pr_delegation switching tabs discards late replies and one-time handles", async () => {
  let start!: () => void;
  let finish!: (result: unknown) => void;
  const started = new Promise<void>(resolve => { start = resolve; });
  const held = new Promise(resolve => { finish = resolve; });
  const { app, state, count } = await panel({ row: paused, answer: call => {
    if (call.action === "preview_resume") {
      start();
      return held.then(() => ({ ...fixtures[8], operation_id: call.operation_id, expires_at: START + 300000 }));
    }
  } });
  await app.press(openRow);
  const preview = app.press("Preview resume");
  await started;
  try {
    await app.press("label:Heartbeat tab");
    state.row = complete;
    await app.press(tab);
  } finally {
    finish(null);
    await preview;
  }
  await app.waitFor("Completed · Delivery unknown · No automatic resend");
  expect(app.shows("Confirm resume")).toBe(false);
  expect(count("confirm_resume")).toBe(0);
});

test("pr_delegation mismatched preview content never enables confirmation", async () => {
  const { app, count } = await panel({ answer: call => {
    if (call.action === "preview_create") return { ...fixtures[3], operation_id: call.operation_id, expires_at: START + 60000,
      terms: { ...fixtures[3].terms, draft: { ...draft, destination: "another-inbox" } } };
  } });
  await fill(app);
  await app.press("Preview delegation");
  expect(app.shows("Confirm creation")).toBe(false);
  expect(count("confirm_create")).toBe(0);
});

test("pr_delegation unrelated changes retain the original create preview", async () => {
  const { app, state, calls, count, events } = await panel();
  await fill(app);
  await app.press("Preview delegation");
  await app.waitFor("Confirm creation");
  const before = count("list");
  state.other = { ...waiting, delegation_id: "other" };
  state.presets = [{ source: "other", account: "B", destination: "team" }, ...list.presets!];
  await events();
  expect(count("list")).toBe(before + 1);
  expect(app.enabled("Confirm creation")).toBe(true);
  await app.press("Confirm creation");
  expect(count("preview_create")).toBe(1);
  expect(calls.find(c => c.action === "confirm_create")).toEqual({ version: 1, action: "confirm_create",
    operation_id: calls.find(c => c.action === "preview_create")!.operation_id, handle: "fixture-only" });
});

test("pr_delegation unrelated changes retain resume until the target loses permission", async () => {
  const { app, state, count, events } = await panel({ row: paused });
  await app.press(openRow);
  await app.press("Preview resume");
  await app.waitFor("Confirm resume");
  const before = count("get");
  state.other = { ...complete, delegation_id: "other" };
  state.asOf += 100;
  await events();
  expect(count("get")).toBe(before + 1);
  expect(app.enabled("Confirm resume")).toBe(true);
  expect(count("preview_resume")).toBe(1);
  state.row = { ...paused, available_actions: ["revoke"] };
  await events();
  expect(app.shows("Confirm resume")).toBe(false);
  expect(app.enabled("Preview resume")).toBe(false);
  expect(app.enabled("Revoke delegation")).toBe(true);
  expect(count("confirm_resume")).toBe(0);
});

test("pr_delegation removed preset and failed refresh invalidate creation previews", async () => {
  let unavailable = false;
  const { app, state, count, events } = await panel({ answer: call => {
    if (unavailable && call.action === "list") return "timeout";
  } });
  await fill(app);
  await app.press("Preview delegation");
  await app.waitFor("Confirm creation");
  state.presets = [{ ...list.presets![0], destination: "other" }];
  await events();
  expect(app.shows("Confirm creation")).toBe(false);
  await app.press("label:Preset checks · A · other");
  await app.press("Preview delegation");
  await app.waitFor("Confirm creation");
  unavailable = true;
  await events("connection.warning");
  expect(app.shows("Confirm creation")).toBe(false);
  expect(app.enabled("New PR delegation")).toBe(false);
  expect(count("confirm_create")).toBe(0);
});

test("pr_delegation advancing Core time invalidates a review without a local clock change", async () => {
  const { app, state, events, count } = await panel({ row: paused });
  await app.press(openRow);
  await app.press("Preview resume");
  await app.waitFor("Confirm resume");
  state.asOf += 300000;
  await events();
  expect(app.shows("Preview expired. Preview again.")).toBe(true);
  expect(app.shows("Confirm resume")).toBe(false);
  expect(count("confirm_resume")).toBe(0);
});

test("pr_delegation preview displays the selected owned session label", async () => {
  const { app } = await panel();
  await fill(app, "1970-01-01 00:28:40");
  await app.press("Preview delegation");
  expect(app.shows("Session · Build · S")).toBe(true);
  expect(app.shows("Preview expires · 1970-01-01 00:21:40.000 UTC")).toBe(true);
  await app.press("Confirm creation");
  await app.waitFor("Pause delegation");
});

test("pr_delegation capability withdrawal suppresses stale offline notices", async () => {
  const { app, state, events } = await panel();
  await app.waitFor("No PR delegations.");
  state.published = false;
  await events("capabilities.changed");
  await app.waitUntil(() => !app.shows(tab));
  await app.host.send("aleph.connection", { ...connected, state: "disconnected", subject: null });
  expect(app.texts().join("\n")).not.toContain("PR delegations may be stale");
});

test("pr_delegation Core may reject a confirmation before the local elapsed limit", async () => {
  const { app, state, count } = await panel({ answer: call => {
    if (call.action === "confirm_create") return { ...fixtures[6], reason: "invalid_confirmation" };
  } });
  state.asOf = deadline - 400000;
  await fill(app);
  await app.press("Preview delegation");
  await app.press("Confirm creation");
  await app.waitFor("Confirmation invalid. Preview again.");
  expect(app.shows("Confirm creation")).toBe(false);
  expect(count("confirm_create")).toBe(1);
  expect(count("lookup")).toBe(0);
});

test("pr_delegation losing evidence access clears the resume preview even if resume is still allowed", async () => {
  const { app, state, events, count } = await panel({ row: paused });
  await app.press(openRow);
  await app.press("Preview resume");
  await app.waitFor("Confirm resume");
  state.row = { ...paused, details: null };
  await events();
  await app.waitFor("Details unavailable");
  expect(app.shows("Confirm resume")).toBe(false);
  expect(app.enabled("Preview resume")).toBe(true);
  expect(count("confirm_resume")).toBe(0);
});
