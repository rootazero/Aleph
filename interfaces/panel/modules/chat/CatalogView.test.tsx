import { trendRange, trendValues } from "./GridTrend";
import { expect, open, test } from "nsh/test";
import { catalogDraft, visibleRows, type Surface } from "./CatalogView";

const surface: Surface = {
  kind: "surface", surface_kind: "form", catalog_version: 1, complete: true,
  layout: [{ id: "name" }, { id: "go" }], inputs: { name: "Ada" }, references: [],
  components: [{ type: "input", id: "name", label: "Name" },
    { type: "button", id: "go", label: "Go", action: { type: "send_to_chat", fields: ["name"] } }],
};
const preview = { button_id: "go", revision: "1", recipient: "s", subject: "me", action: "send_to_chat" as const, fields: { name: "Ada" } };

test("restore never dispatches", async () => {
  const draft = catalogDraft(surface);
  let sendCountAfterReplay = 0;
  draft.review(preview);
  draft.restore(surface);
  draft.restore(surface);
  await draft.confirm(async () => preview, async () => { sendCountAfterReplay++; });
  expect(sendCountAfterReplay).toBe(0);
});

test("editing invalidates review", () => {
  const draft = catalogDraft(surface);
  draft.review(preview);
  expect(draft.canConfirm()).toBe(true);
  draft.input("name", "Grace");
  const canConfirmAfterEdit = draft.canConfirm();
  expect(canConfirmAfterEdit).toBe(false);
});

test("revoked chart drops values", () => {
  const ref = { id: "r", key: { session: "s", kind: "sheet" as const, id: "a" }, revision: "1", available: true };
  const source = { key: ref.key, revision: "1", rows: [["private"]] };
  expect(visibleRows(ref, source)).toEqual([["private"]]);
  const visibleSourceValues = visibleRows({ ...ref, available: false }, source);
  expect(visibleSourceValues).toEqual([]);
});
const declaration = {
  descriptor: { key: { plugin_id: "aleph", tab_id: "catalog" }, icon: "catalog", label: "catalog", order: 8, entry: "./workspace/catalog",
    api_major: 1, trust: "verified", permissions: ["workbench.apply", "workbench.review"], status: "enabled", status_detail: null, slot: "workspace", view_id: "catalog",
    renderer: "native", document_kind: "surface", accepts: ["surface"], capability: "catalog", availability: "session", context: ["session", "project", "subject"] },
  origin: "builtin", plugin_version: "1.0.0", asset_integrity: null, public_base: "./workspace/", source_revision: 1,
};

async function survey(width = 1320, manualClock = false, trade = false, sheet = false, grant?: boolean) {
  const reads: { presentation?: string }[] = [];
  const queries: Record<string, string>[] = [];
  let gate: Promise<void> | undefined, queryOnly = false;
  const view = declaration;
  const sheetView = { ...view, descriptor: { ...view.descriptor, key: { plugin_id: "aleph", tab_id: "sheet" }, icon: "sheet", label: "sheet",
    entry: "./workspace/sheet", permissions: ["workbench.create", "workbench.apply"], view_id: "sheet", document_kind: "sheet", accepts: ["sheet"], capability: "sheet", context: ["session", "project"] } };
  const documentView = JSON.parse(JSON.stringify(sheetView).replaceAll("sheet", "document"));
  const report = { revision: "1", text: "文".repeat(128) + "原稿", writable: true, denied: false, reads: 0, cell: "", afterSave: undefined as (() => void) | undefined };
  const tradeView = { ...view, descriptor: { ...view.descriptor, key: { plugin_id: "aleph", tab_id: "trade" }, icon: "trade", label: "trade",
    entry: "./workspace/trade", permissions: ["workbench.trade"], view_id: "trade", document_kind: "simulation", accepts: ["simulation"], capability: "trade", context: ["session", "project"] } };
  const key = { session: "s", kind: "surface", id: "survey" };
  const state = { revision: "1", instance: "one", unsupported: true, editable: false, error: 0, cellsError: 0, grouped: false, wrongColumn: false, values: ["11", "999"] };
  const requests: string[] = [];
  const receipts: string[] = [];
  const ref = { id: "r", key: { kind: trade || width === 1320 ? "simulation" as const : "sheet" as const, session: "s", id: "data" }, revision: "1", available: true };
  const other = { ...ref, id: "other", key: { ...ref.key, id: "other-data" } };
  let rows = width === 1320 ? [["AAA", "1700000000", "8"], ["BBB", "1700000000", "6"],
    ["AAA", "1700000060", "10"], ["AAA", "1700000120", "10"], ["BBB", "1700000120", "7"]] : [["42"]];
  let body: Surface = { ...surface, complete: false, inputs: { name: "" } };
  const change = (kind = "surface", id = "survey", revision: string | undefined = kind === "surface" ? state.revision : undefined) => app.host.send("aleph.event", {
    topic: "workbench.changed", data: { session_key: "s", kind, id, revision },
  });
  const sent: string[] = [];
  const attempts: Record<string, unknown>[] = [];
  const edits: { id: string; value: string }[][] = [];
  const endpoint = "https://aleph.test";
  const subject = "0123456789abcdef0123456789abcdef";
  const connection = () => ({ state: "connected", endpoint: endpoint, subject: subject, pairing: false, workspace_v1: true,
    ...(grant !== undefined && { live_events: true, workspace_selection_v3: true,
      workspace_selection_v3_time: grant, workspace_selection_v3_paragraph: !grant }) });
  const app = await open("../../App.tsx", { platform: "macos", width, height: 800, clock: manualClock ? {} : null,
    storage: { [`aleph.panel.layout.v1:${endpoint}:${subject}`]: JSON.stringify({ version: 1, order: [], hidden: [], active: { plugin_id: "aleph", tab_id: "overview" } }) },
    host: { handlers: {
      "aleph.connection": connection,
      "aleph.rpc": async ({ method, params }: { method: string; params: any }) => {
        const ok = (result: unknown) => ({ result });
        switch (method) {
          case "panel.capabilities.snapshot": return ok({ revision: 1, declarations: trade ? [view, tradeView] : sheet ? [view, sheetView, documentView] : [view], project_context: { project_id: null, generation: 0 } });
          case "agents.list": return ok({ agents: [{ id: "main", name: "Main Agent" }], default_id: "main" });
          case "sessions.directory": return ok({ state: "default", revision: 0 });
          case "sessions.list": return ok({ sessions: [{ key: "s", label: "Catalog room", message_count: 1 }, { key: "other", label: "Other room", message_count: 1 }], count: 2 });
          case "chat.models.list": return ok({ items: ["First", "Second"].map(model => ({
            provider: "fixture", provider_label: "Fixture", model, model_label: model,
          })) });
          case "chat.history": return ok({ ...(grant !== undefined && { session_instance: "one" }), session_key: params.session_key, messages: [{ role: "assistant", content: params.session_key === "s" ? "Catalog ready" : "Other ready", timestamp: "t0" }], total: 1, active_run: null });
          case "workbench.list": return ok({ session_instance: state.instance, keys: [key] });
          case "workbench.get": {
            const document = { key, revision: state.revision, body: state.unsupported
              ? { kind: "unsupported_surface", catalog_version: 9, original_document: "{}" } : body };
            reads.push(params);
            if (params.query) queries.push(params.query);
            if (params.key.kind === "simulation" && trade) {
              const response = ok({ session_instance: state.instance, can_edit: false, document: { key: ref.key, revision: ref.revision,
                body: { kind: "simulation", cursor: rows.length, bars: rows.map(([symbol, timestamp]) => ({ symbol, timestamp })) } } });
              if (gate) await gate;
              return state.error ? { error: { code: state.error, message: "read failed" } } : response;
            }
            if (params.key.kind === "document" && sheet) {
              report.reads++;
              const response = ok({ session_instance: state.instance, can_edit: report.writable,
                document: { key: params.key, revision: report.revision, body: { kind: "document",
                  blocks: [{ kind: "paragraph", id: "block", text: report.text }] } } });
              if (gate) await gate;
              if (report.denied) return { error: { code: -32008, message: "Denied" } };
              return response;
            }
            if (params.key.kind === "sheet" && sheet) {
              const axes = state.grouped ? { kind: "grouped_sheet", row_groups: [Array.from({ length: 4096 }, (_, i) => String(i)), ["last"]] }
                : { kind: "sheet", rows: Array.from({ length: 51 }, (_, i) => "行-" + (51 - i)) };
              const response = ok({ session_instance: state.instance, can_edit: state.editable, document: { key: ref.key, revision: ref.revision,
                body: { ...axes, columns: [..."abcdefghi"].map(c => " " + c), cells: { "行-1": { " i": "wrong" }, "行-51": { " a": report.cell } } } } });
              if (gate && !queryOnly) await gate;
              return state.error ? { error: { code: state.error, message: "read failed" } } : response;
            }
            if (params.query?.kind === "cells" && state.cellsError) return { error: { code: state.cellsError, message: "workbench size limit exceeded" } };
            const cells = params.query?.kind === "cells" && { ...params.query, column: state.wrongColumn ? " i!" : params.query.column, reference: ref.id, source_key: ref.key, values: state.values };
            const risk = params.query && { component: params.query.component, reference: ref.id, source_key: ref.key,
              source_revision: ref.revision, count: 2, downside: params.query.quantity === "3" ? "6" : params.query.quantity === "2" ? "4" : "999" };
            const sources = ref.available ? [{ ...ref, rows }] : [];
            if (body.references.includes(other)) sources.push({ ...other, rows });
            const response = ok(params.presentation ? { session_instance: state.instance, document, can_edit: state.editable, risk, cells, sources } : document);
            if (gate) await gate;
            return state.error ? { error: { code: state.error, message: "read failed" } } : response;
          }
          case "workbench.receipt":
            receipts.push(params.request_id);
            return ok({ key, request_id: params.request_id, revision: "2" });
          case "workbench.trade":
            requests.push(method);
            return { error: { code: -32601, message: "Unexpected trade" } };
          case "workbench.apply":
            requests.push(params.edit.request_id);
            if (params.edit.key.kind === "document") {
              edits.push(params.edit.ops);
              report.text = params.edit.ops[0].block.text;
              report.revision = String(Number(report.revision) + 1);
              ref.available = false;
              const revision = report.revision;
              report.afterSave?.();
              return ok({ key: params.edit.key, request_id: params.edit.request_id, revision });
            }
            if (params.edit.key.kind === "sheet") {
              edits.push(params.edit.ops);
              report.cell = params.edit.ops[0].text;
              const revision = ref.revision = String(Number(ref.revision) + 1);
              report.afterSave?.();
              return ok({ key: params.edit.key, request_id: params.edit.request_id, revision });
            }
            state.revision = String(Number(state.revision) + 1);
            edits.push(params.edit.ops);
            for (const op of params.edit.ops) {
              if (op.op === "refresh_reference") {
                ref.revision = op.revision;
                ref.available = true;
                rows = [[report.text.slice(0, 128)]];
              } else body = { ...body, inputs: { ...body.inputs, [op.id]: op.value } };
            }
            if (width === 540 && requests.length === 1) return { error: { code: -32090, message: "response lost" } };
            return ok({ key, request_id: params.edit.request_id, revision: state.revision });
          case "workbench.review": {
            const fields = params.button_id === "choice" ? (body.inputs.pick ? { pick: body.inputs.pick } : {})
              : params.button_id === "save" ? body.inputs : { name: body.inputs.name };
            return ok({ key, message: "表单数据\n" + JSON.stringify(fields), session_instance: state.instance, generation: "1",
              preview: { ...preview, revision: state.revision, fields, ...(params.button_id !== "go"
                ? { action: "save_inputs", recipient: key.id, button_id: params.button_id } : {}) } });
          }
          case "chat.send":
            attempts.push(params);
            sent.push(params.message.catalog_recovery ?? params.message);
            if (width === 540 && sent.length === 2) return { error: { code: -32602, message: "missing receipt" } };
            if (width === 540 && sent.length === 1) return { error: { code: -32090, message: "lost chat response" } };
            return ok({ session_key: "s", run_id: "run" });
          default: return { error: { code: -32601, message: "Unavailable" } };
        }
      },
    } } });
  async function enterChat() {
    await app.setLocaleSettings({ languages: ["en-US"] });
    await app.waitUntil(() => app.shows("Dashboard menu") || app.shows("label:Open sessions") || app.shows("label:Open chat Catalog room") || app.shows("Catalog ready"));
    if (!app.shows("Catalog ready")) {
      if (app.shows("Dashboard menu")) await app.press("Dashboard menu");
      if (!app.shows("label:Open chat Catalog room")) await app.press("label:Open sessions");
      await app.press("label:Open chat Catalog room");
      await app.waitFor("Catalog ready");
    }
  }
  async function directory() {
    await enterChat();
    await app.press("label:Choose chat model");
    await app.press("label:Choose Fixture First");
    if (width <= 540) await app.waitUntil(() => app.accessibility("label:Choose chat model")?.description === "Fixture · First");
    else await app.waitFor("Fixture · First");
    await app.type("label:Message", "untouched draft");
    await app.press("label:Open workspace");
    await app.press("label:Workspace views >> Forms");
    await app.waitFor("survey");
  }
  await directory();
  return { app, state, report, reads, queries, change, connection, enterChat, ref, other, sent, attempts, requests, receipts, edits,
    get body() { return body; }, set body(value: Surface) { body = value; }, set rows(value: string[][]) { rows = value; },
    allowNewReads() { gate = undefined; },
    hold(onlyQueries = false) { queryOnly = onlyQueries; let release!: () => void; gate = new Promise<void>(resolve => { release = resolve; }); return release; } };
}

test("catalog refresh batch", async () => {
  const fixture = await survey(1320, true);
  const { app, reads, change, state } = fixture;
  state.unsupported = false;
  fixture.body = { ...surface, layout: [{ id: "survey" }], components: [{ id: "survey", type: "text", text: "Initial" }] };
  await app.press("survey");
  await app.waitFor("survey · v1");
  expect(app.shows("role:header[survey · v1]")).toBe(true);
  expect(app.count("text:survey · v1")).toBe(1);
  const before = reads.length;
  fixture.body = { ...fixture.body, components: [{ id: "survey", type: "text", text: "Updated" }] };
  state.revision = "2";
  app.clock!.pause();
  await Promise.all(Array.from({length: 100}, () => change()));
  expect(reads.length).toBe(before);
  await app.clock!.runFor(17);
  await app.waitFor("survey");
  expect(reads.length - before).toBe(1);
  expect(app.shows("survey")).toBe(true);
  await app.waitFor("survey · v2");
  expect(app.shows("Updated")).toBe(true);
  await Promise.all(Array.from({length: 100}, () => change("sheet", "other")));
  await app.clock!.runFor(17);
  expect(reads.length - before).toBe(1);
  state.revision = "3";
  await Promise.all([change(), ...Array.from({length: 99}, () => change("sheet", "other"))]);
  await app.clock!.runFor(17);
  await app.waitFor("survey · v3");
  expect(reads.length - before).toBe(2);
  expect(before).toBe(1);
  expect(reads.every(r => r.presentation === "editor")).toBe(true);
  state.revision = "4";
  await change();
  await app.press("Close");
  await change();
  await app.clock!.runFor(17);
  expect(reads.length - before).toBe(2);
});

test("catalog pending dependency", async () => {
  const fixture = await survey();
  const { app, reads, change, state, ref } = fixture;
  state.unsupported = false;
  fixture.body = { ...surface, references: [ref] };
  const release = fixture.hold();
  await app.press("survey");
  await app.waitUntil(() => reads.length > 0);
  await change("sheet", "other");
  release();
  await app.waitFor("survey · v1");
  expect(reads.length).toBe(1);
  const finish = fixture.hold();
  state.revision = "2";
  await change();
  await app.waitUntil(() => reads.length === 2);
  expect(app.shows("survey · v1")).toBe(true);
  state.revision = "3";
  await change(ref.key.kind, ref.key.id);
  await change();
  expect(reads.length).toBe(2);
  finish();
  await app.waitFor("survey · v3");
  expect(reads.length).toBe(3);
});

test("catalog pending dependency rechecks newly discovered sources and hides invalidated rows", async () => {
  const fixture = await survey();
  const { app, reads, state, change, ref } = fixture;
  state.unsupported = false;
  fixture.body = { ...surface, references: [{ ...ref }], layout: [{ id: "grid" }],
    components: [{ id: "grid", type: "table", reference: ref.id }] };
  const release = fixture.hold();
  await app.press("survey");
  await app.waitUntil(() => reads.length === 1);
  ref.revision = "2";
  fixture.rows = [["fresh"]];
  fixture.body = { ...fixture.body, references: [{ ...ref }] };
  await change(ref.key.kind, ref.key.id, "2");
  release();
  await app.waitFor("fresh");
  expect(reads.length).toBe(2);
  state.error = -32090;
  await change(ref.key.kind, ref.key.id, "3");
  await app.waitFor("Could not load. Check permissions or reconnect.");
  expect(app.shows("fresh")).toBe(false);
  expect(app.shows("survey · v1")).toBe(true);
  state.error = 0;
  ref.revision = "3";
  fixture.rows = [["recovered"]];
  fixture.body = { ...fixture.body, references: [{ ...ref }] };
  await app.press("Reload");
  await app.waitFor("recovered");
});

test("catalog mixed source notifications recover automatically and after manual reload", async () => {
  const fixture = await survey();
  const { app, reads, state, change, ref } = fixture;
  state.unsupported = false;
  fixture.body = { ...surface, references: [{ ...ref }], layout: [{ id: "grid" }],
    components: [{ id: "grid", type: "table", reference: ref.id }] };
  fixture.rows = [["original"]];
  await app.press("survey");
  await app.waitFor("original");
  for (const revision of ["3", "4"]) {
    const before = reads.length;
    const release = fixture.hold();
    ref.revision = revision;
    fixture.body = { ...fixture.body, references: [{ ...ref }] };
    fixture.rows = [["outdated"]];
    await change();
    await app.waitUntil(() => reads.length === before + 1);
    await change(ref.key.kind, ref.key.id, revision);
    await change(ref.key.kind, ref.key.id);
    expect(app.shows(revision === "3" ? "original" : "fresh 3")).toBe(false);
    fixture.rows = [["fresh " + revision]];
    if (revision === "4") state.error = -32090;
    release();
    if (state.error) {
      await app.waitFor("Could not load. Check permissions or reconnect.");
      state.error = 0;
      await app.press("Reload");
    }
    await app.waitFor("fresh " + revision);
    expect(app.shows("outdated")).toBe(false);
  }
});

test("catalog stalled source remains hidden until a manual retry covers its revision", async () => {
  const fixture = await survey();
  const { app, reads, state, change, ref } = fixture;
  state.unsupported = false;
  fixture.body = { ...surface, references: [{ ...ref }], layout: [{ id: "grid" }],
    components: [{ id: "grid", type: "table", reference: ref.id }] };
  fixture.rows = [["old source"]];
  await app.press("survey");
  await app.waitFor("old source");
  await change(ref.key.kind, ref.key.id, "3");
  await app.waitFor("Could not load. Check permissions or reconnect.");
  expect(app.shows("old source")).toBe(false);
  expect(reads.length).toBe(3);
  ref.revision = "3";
  fixture.body = { ...fixture.body, references: [{ ...ref }] };
  fixture.rows = [["new source"]];
  await app.press("Reload");
  await app.waitFor("new source");
  expect(reads.length).toBe(4);
});

test("catalog separate frames reach each new revision", async () => {
  const { app, reads, state, change } = await survey();
  await app.press("survey");
  await app.waitFor("survey · v1");
  for (const revision of ["2", "3", "4"]) {
    state.revision = revision;
    await change();
    await app.waitFor("survey · v" + revision);
    expect(reads.length).toBe(Number(revision));
  }
});

for (const dependency of ["existing", "added", "removed", "replaced"]) test(`catalog initial recheck resolves ${dependency} source targets`, async () => {
  const fixture = await survey();
  const { app, state, reads, change, ref } = fixture;
  state.unsupported = false;
  function table(revision: string) {
    ref.revision = revision;
    fixture.rows = [["row " + revision]];
    fixture.body = { ...surface, references: [{ ...ref }], layout: [{ id: "grid" }],
      components: [{ id: "grid", type: "table", reference: ref.id }] };
  }
  if (dependency === "added") fixture.body = surface;
  else table("2");
  const first = fixture.hold();
  await app.press("survey");
  await app.waitUntil(() => reads.length === 1);
  await change();
  await change(ref.key.kind, ref.key.id, "4");
  if (dependency === "replaced") state.instance = "two";
  if (dependency === "removed") fixture.body = surface;
  else table("3");
  const second = fixture.hold();
  first();
  await app.waitUntil(() => reads.length === 2);
  expect(app.shows("row 2")).toBe(false);
  table("4");
  const third = fixture.hold();
  second();
  if (dependency === "removed" || dependency === "replaced") {
    await app.waitFor(dependency === "removed" ? "label:Name" : "row 3");
    expect(reads.length).toBe(2);
    third();
    return;
  }
  await app.waitUntil(() => reads.length === 3);
  expect(app.shows("row 3")).toBe(false);
  third();
  await app.waitFor("row 4");
  expect(reads.length).toBe(3);
});

test("catalog initial recheck stops on repeated same-revision invalidations and retries safely", async () => {
  const fixture = await survey();
  const { app, state, reads, change, ref } = fixture;
  state.unsupported = false;
  fixture.body = { ...surface, references: [{ ...ref }], layout: [{ id: "grid" }],
    components: [{ id: "grid", type: "table", reference: ref.id }] };
  fixture.rows = [["private"]];
  const first = fixture.hold();
  await app.press("survey");
  await app.waitUntil(() => reads.length === 1);
  await change(ref.key.kind, ref.key.id, "4");
  await change();
  const second = fixture.hold();
  first();
  await app.waitUntil(() => reads.length === 2);
  await change();
  const third = fixture.hold();
  second();
  await app.waitUntil(() => reads.length > 2 || app.shows("Could not load. Check permissions or reconnect."));
  expect(reads.length).toBe(2);
  expect(app.shows("private")).toBe(false);
  await change(ref.key.kind, ref.key.id, "5");
  ref.revision = "4";
  fixture.body = { ...fixture.body, references: [{ ...ref }] };
  await app.press("Reload");
  await app.waitUntil(() => reads.length === 3);
  ref.revision = "5";
  fixture.body = { ...fixture.body, references: [{ ...ref }] };
  fixture.rows = [["confirmed"]];
  third();
  await app.waitFor("confirmed");
  expect(reads.length).toBe(4);
});

test("catalog initial recheck cannot schedule a source read after closing", async () => {
  const fixture = await survey();
  const { app, state, reads, change, ref } = fixture;
  state.unsupported = false;
  fixture.body = { ...surface, references: [ref] };
  const first = fixture.hold();
  await app.press("survey");
  await app.waitUntil(() => reads.length === 1);
  await change();
  await change(ref.key.kind, ref.key.id, "4");
  const second = fixture.hold();
  first();
  await app.waitUntil(() => reads.length === 2);
  await app.press("Close");
  second();
  await change();
  expect(reads.length).toBe(2);
  expect(app.shows("label:Name")).toBe(false);
});

test("catalog verifies a same-revision replacement during the initial read", async () => {
  const fixture = await survey();
  const { app, state, reads, change } = fixture;
  state.unsupported = false;
  fixture.body = surface;
  const release = fixture.hold();
  await app.press("survey");
  await app.waitUntil(() => reads.length === 1);
  state.instance = "two";
  fixture.body = { ...surface, inputs: { name: "replacement" } };
  await change();
  release();
  await app.waitFor("label:Name");
  await app.waitUntil(() => app.value("label:Name") === "replacement");
});

test("catalog replaces an instance without restoring its draft and clears access denials", async () => {
  const fixture = await survey();
  const { app, state, change } = fixture;
  state.unsupported = false;
  state.editable = true;
  fixture.body = surface;
  await app.press("survey");
  await app.waitFor("label:Name");
  state.revision = "2";
  await change();
  await app.waitFor("survey · v2");
  expect(fixture.reads.length).toBe(2);
  await app.type("label:Name", "private");
  state.instance = "two";
  fixture.body = { ...surface, inputs: { name: "replacement" } };
  await change();
  await app.waitUntil(() => app.value("label:Name") === "replacement");
  expect(fixture.reads.length).toBe(4);
  state.error = -32008;
  state.revision = "2";
  await change();
  await app.waitFor("Could not load. Check permissions or reconnect.");
  expect(app.shows("label:Name")).toBe(false);
});

test("catalog stalled refresh keeps the last authorized form and retries on request", async () => {
  const fixture = await survey();
  const { app, reads, state, change } = fixture;
  state.unsupported = false;
  fixture.body = surface;
  await app.press("survey");
  await app.waitFor("label:Name");
  await change("surface", "survey", "2");
  await app.waitFor("Could not load. Check permissions or reconnect.");
  expect(reads.length).toBe(3);
  expect(app.shows("label:Name")).toBe(true);
  state.revision = "2";
  await app.press("Reload");
  await app.waitFor("survey · v2");
  expect(reads.length).toBe(4);
});

test("catalog reconnect restores local fields only after a fresh read", async () => {
  const fixture = await survey();
  const { app, state, connection, enterChat, reads, edits, sent } = fixture;
  state.unsupported = false;
  state.editable = true;
  fixture.body = surface;
  await app.press("survey");
  await app.waitFor("label:Name");
  await app.type("label:Name", "local");
  const value = app.value("label:Name");
  const before = reads.length;
  const release = fixture.hold();
  await app.host.send("aleph.connection", { ...connection(), state: "disconnected", subject: null });
  await app.host.send("aleph.connection", connection());
  await enterChat();
  await app.waitUntil(() => reads.length > before);
  expect(app.shows("label:Name")).toBe(false);
  release();
  await app.waitFor("label:Name");
  expect(app.value("label:Name")).toBe(value);
  expect(edits).toEqual([]);
  expect(sent).toEqual([]);
});

test("catalog lost event recovers", async () => {
  const { app, reads, state, connection, enterChat } = await survey();
  await app.press("survey");
  await app.waitFor("survey · v1");
  const before = reads.length;
  await app.host.send("aleph.connection", { ...connection(), state: "disconnected", subject: null });
  state.revision = "2";
  await app.host.send("aleph.connection", connection());
  await enterChat();
  await app.waitFor("survey · v2");
  expect(reads.length - before).toBe(1);
});

for (const width of [1320, 540]) test(`open, save, review and confirm from chat at ${width}`, async () => {
    const fixture = await survey(width);
    const { app, state, change, ref, sent, attempts, requests, receipts, edits } = fixture;
    await app.setLocaleSettings({ languages: ["zh-CN"] });
    await app.press("survey");
    await app.waitFor("复制原稿");
    expect(app.shows("核对 · Go")).toBe(false);
    state.unsupported = false;
    await change();
    await app.waitFor("只读");
    await app.waitFor("表单 · 生成中，暂不可操作");
    expect(app.shows("确认发送")).toBe(false);
    state.editable = true;
    fixture.body = { ...fixture.body, complete: true, surface_kind: "dashboard", references: [ref], layout: [...surface.layout, { id: "chart" }],
      components: [...surface.components, { type: "chart", id: "chart", reference: "r" }] };
    await change();
    await app.waitFor("label:数值图");
    if (width === 1320) {
      expect(app.shows("BBB")).toBe(true);
      await app.drag("label:数值图", { x: -160 });
      expect(app.shows("1700000000 · 8")).toBe(true);
      await app.press("BBB");
      expect(app.shows("1700000120 · 7")).toBe(true);
      await app.drag("label:数值图", { x: -160 });
      expect(app.shows("1700000000 · 6")).toBe(true);
      ref.revision = "2";
      fixture.rows = [["BBB", "9007199254740992", "12"], ["BBB", "9007199254740993", "13"]];
      await change("simulation", "data");
      await app.waitFor("9007199254740993 · 13");
      await app.drag("label:数值图", { x: -160 });
      expect(app.shows("9007199254740992 · 12")).toBe(true);
    }
    await app.press("核对 · Go");
    await app.waitFor("确认发送");
    ref.available = false;
    await change(ref.key.kind, "data");
    await app.waitFor("来源权限或版本已变化，数据已隐藏");
    expect(app.shows("确认发送")).toBe(false);
    expect(app.shows("label:数值图")).toBe(false);
    await app.type("label:Name", "/approve");
    await app.press("保存输入和布局");
    if (width === 540) {
      await app.waitFor("按原请求重试保存");
      await app.press("重新读取");
    }
    await app.waitFor("survey · v2");
    expect(requests.length).toBe(1);
    expect(receipts).toEqual(width === 540 ? requests : []);
    fixture.body = { ...surface, inputs: fixture.body.inputs, layout: [...surface.layout, { id: "pick" }, { id: "choice" }, { id: "save" }], components: [...surface.components,
      { type: "design_selection", id: "pick", options: ["A", "B"] },
      { type: "button", label: "Choice", id: "choice", action: { type: "save_inputs", fields: ["pick"] } },
      { type: "button", label: "Save", id: "save", action: { type: "save_inputs", fields: ["name", "pick"] } }] };
    await app.press("返回目录");
    await app.waitFor("survey");
    await app.press("survey");
    await app.waitFor("label:Name");
    expect(app.value("label:Name")).toBe("/approve");
    await app.press("核对 · Choice");
    await app.waitFor("确认保存");
    await app.press("确认保存");
    await app.waitFor("没有已选择的字段，无需保存");
    expect(requests.length).toBe(1);
    await app.press("核对 · Save");
    await app.waitFor("确认保存");
    expect(requests.length).toBe(1);
    await app.press("确认保存");
    await app.waitFor("survey · v3");
    expect(requests.length).toBe(2);
    expect(edits[1].map(op => op.id)).toEqual(["name"]);
    await app.press("B");
    await app.press("保存输入和布局");
    await app.waitFor("survey · v4");
    await app.press("核对 · Save");
    await app.waitFor("确认保存");
    await app.press("确认保存");
    await app.waitFor("survey · v5");
    expect(edits[3].map(op => [op.id, op.value])).toEqual([["name", "/approve"], ["pick", "B"]]);
    await app.press("核对 · Go");
    await app.waitFor("确认发送");
    expect(sent).toEqual([]);
    await app.press("确认发送");
    await app.waitUntil(() => sent.length > 0);
    expect(attempts[0].model_override).toEqual({ kind: "qualified", provider: "fixture", model: "First" });
    if (width === 540) {
      await app.waitFor("已核对记录，允许新提交");
      await app.setLocaleSettings({ languages: ["en-US"] });
      await app.press("id:workspace-close");
      await app.press("label:Back to sessions");
      await app.press("label:Open chat Other room");
      await app.waitFor("Other ready");
      expect(app.shows("查询原请求结果")).toBe(false);
      await app.press("label:Back to sessions");
      await app.press("label:Open chat Catalog room");
      await app.waitFor("Catalog ready");
      expect(app.accessibility("label:Choose chat model")?.disabled).toBe(true);
      expect(app.accessibility("label:Choose chat model")?.description).toBe("Use Agent model");
      await app.press("label:Open workspace");
      if (app.shows("label:Workspace views")) {
        await app.press("label:Workspace views >> Forms");
        await app.press("survey");
      }
      await app.setLocaleSettings({ languages: ["zh-CN"] });
      await app.waitFor("查询原请求结果");
      await app.press("查询原请求结果");
      await app.waitUntil(() => attempts.length === 2);
      expect(attempts[1]).toEqual({ ...attempts[0], message: { catalog_recovery: attempts[0].message } });
      await app.waitFor("已核对记录，允许新提交");
      await app.waitFor("未查到原请求结果，请核对会话记录后再决定是否新提交");
      await app.press("已核对记录，允许新提交");
      expect(app.shows("未查到原请求结果，请核对会话记录后再决定是否新提交")).toBe(false);
      await app.setLocaleSettings({ languages: ["en-US"] });
      await app.press("id:workspace-close");
      await app.press("label:Choose chat model");
      await app.press("label:Choose Fixture Second");
      await app.waitUntil(() => app.accessibility("label:Choose chat model")?.description === "Fixture · Second");
      await app.press("label:Open workspace");
      if (app.shows("label:Workspace views")) {
        await app.press("label:Workspace views >> Forms");
        await app.press("survey");
      }
      await app.setLocaleSettings({ languages: ["zh-CN"] });
      await app.waitFor("核对 · Go");
      await app.press("核对 · Go");
      await app.waitFor("确认发送");
      await app.press("确认发送");
      await app.waitUntil(() => attempts.length === 3);
      expect(attempts[2].model_override).toEqual({ kind: "qualified", provider: "fixture", model: "Second" });
      expect(attempts[2].idempotency_key === attempts[0].idempotency_key).toBe(false);
    }
    await app.setLocaleSettings({ languages: ["en-US"] });
    if (app.shows("label:Message")) expect(app.value("label:Message")).toBe("untouched draft");
    expect(sent).toEqual(Array(width === 540 ? 3 : 1).fill('表单数据\n{"name":"/approve"}'));
    expect(!!attempts[0].catalog_submission).toBe(true);
});

test("a changed recipient, source event or actor cancels even an in-flight confirmation", async () => {
  const draft = catalogDraft(surface);
  let sent = 0;
  for (const change of [{ subject: "other" }, { recipient: "other" }, { revision: "2" }, { fields: { name: "other" } }, {}]) {
    draft.review(preview);
    try {
      await draft.confirm(async () => {
        if (!Object.keys(change).length) draft.invalidate();
        return { ...preview, ...change };
      }, async () => { sent++; });
    } catch { /* Expected invalidation. */ }
    expect(draft.canConfirm()).toBe(false);
  }
  expect(sent).toBe(0);
});

test("duplicate confirmation only dispatches once", async () => {
  const draft = catalogDraft(surface);
  let sent = 0;
  draft.review(preview);
  const confirm = () => draft.confirm(async () => preview, async () => { sent++; });
  await Promise.all([confirm(), confirm()]);
  expect(sent).toBe(1);
});

test("composition reorder preserves state across repeated projections and clears revoked drafts", async () => {
  const fixture = await survey();
  const { app, state, change, sent } = fixture;
  state.unsupported = false;
  state.editable = true;
  fixture.body = { ...surface, catalog_version: 2 };
  await app.press("survey");
  await app.waitFor("label:Name");
  await app.type("label:Name", "private");
  const value = app.value("label:Name");
  await app.compose("label:Name", "zhong");
  for (const reversed of [true, false]) {
    fixture.body = { ...fixture.body, layout: reversed ? [...surface.layout].reverse() : surface.layout };
    await change();
    await app.waitUntil(() => {
      const name = app.layout("label:Name"), button = app.layout("Review · Go");
      return !!name && !!button && (reversed ? name.y > button.y : name.y < button.y);
    });
    expect(app.value("label:Name")).toBe(value);
  }
  // NSH ends marked text without committing a candidate. Check the focused input before targeting it again.
  await app.keyboard.press("Backspace");
  expect(app.value("label:Name")).toBe(value!.slice(0, -1));
  await app.compose("label:Name", "");
  expect(fixture.edits).toEqual([]);
  state.editable = false;
  state.revision = "2";
  await change();
  await app.waitFor("survey · v2");
  expect(app.value("label:Name")).toBe("Ada");
  expect(sent).toEqual([]);
});

test("composition masks unknown and revoked embeds and replaces same-id controls", async () => {
  const fixture = await survey(540);
  const { app, state, ref, change, sent } = fixture;
  state.unsupported = false;
  state.editable = true;
  fixture.body = { ...surface, catalog_version: 2, layout: [{ id: "name" }], references: [ref],
    components: [{ id: "name", type: "embed", role: "grid", reference: ref.id }] };
  fixture.rows = [["private row"]];
  await app.press("survey");
  await app.waitFor("private row");
  state.revision = "2";
  fixture.body = { ...fixture.body, components: [{ id: "name", type: "embed", role: "future", reference: ref.id }] } as unknown as Surface;
  await change();
  await app.waitFor("survey · v2");
  expect(app.shows("private row")).toBe(false);
  state.revision = "3";
  fixture.body = surface;
  await change();
  await app.waitFor("label:Name");
  await app.type("label:Name", "secret");
  state.revision = "4";
  fixture.body = { ...surface, inputs: {}, layout: [{ id: "name" }], components: [{ id: "name", type: "text", text: "Replaced" }] };
  await change();
  await app.waitFor("Replaced");
  expect(app.shows("label:Name")).toBe(false);
  expect(sent).toEqual([]);
});

test("composition retains only local input on a newer layout-only revision", async () => {
  const fixture = await survey();
  const { app, state, change, sent, edits } = fixture;
  state.unsupported = false;
  state.editable = true;
  fixture.body = { ...surface, catalog_version: 2 };
  await app.press("survey");
  await app.waitFor("label:Name");
  await app.type("label:Name", "draft");
  const value = app.value("label:Name");
  state.revision = "2";
  fixture.body = { ...fixture.body, layout: [...surface.layout].reverse() };
  await change();
  await app.waitFor("survey · v2");
  expect(app.value("label:Name")).toBe(value);
  await app.keyboard.press("Backspace");
  expect(app.value("label:Name")).toBe(value!.slice(0, -1));
  state.revision = "3";
  fixture.body = { ...fixture.body, layout: surface.layout, inputs: { name: "remote" } };
  await change();
  await app.waitFor("survey · v3");
  expect(app.value("label:Name")).toBe("remote");
  expect(edits).toEqual([]);
  expect(sent).toEqual([]);
});

test("catalogDraft never restores a private input into a replacement control", () => {
  const draft = catalogDraft(surface);
  draft.restore({ ...surface, inputs: {}, components: [{ id: "name", type: "design_selection", options: ["private"] }] },
    [{ op: "set_input", id: "name", value: "private" }]);
  expect(draft.inputs()).toEqual({});
  expect(draft.dirty()).toBe(false);
});

test("composition drops revoked grid moves and preserves independent edits", async () => {
  const fixture = await survey(540);
  const { app, state, ref, change, edits } = fixture;
  await app.setLocaleSettings({ languages: ["zh-CN"] });
  state.unsupported = false;
  state.editable = true;
  fixture.body = { ...surface, catalog_version: 2, references: [ref], layout: [{ id: "grid" }, ...surface.layout],
    components: [{ id: "grid", type: "embed", role: "grid", reference: ref.id }, ...surface.components] };
  await app.press("survey");
  await app.waitFor("42");
  await app.press("下移 >> nth=0");
  await app.waitFor("保存输入和布局");
  await app.type("label:Name", "draft");
  const value = app.value("label:Name");
  ref.available = false;
  await change("sheet", "data");
  await app.waitFor("来源权限或版本已变化，数据已隐藏");
  expect(app.count("下移")).toBe(2);
  expect(app.count("上移")).toBe(2);
  await app.press("保存输入和布局");
  await app.waitFor("按原请求重试保存");
  expect(edits).toEqual([[{ op: "set_input", id: "name", value }]]);
});

test("composition chart falls back when the selected symbol disappears", async () => {
  const fixture = await survey();
  const { app, state, ref, change } = fixture;
  state.unsupported = false;
  fixture.body = { ...surface, references: [ref], layout: [{ id: "chart" }],
    components: [{ id: "chart", type: "chart", reference: ref.id }] };
  await app.press("survey");
  await app.waitFor("BBB");
  expect(app.shows("label:数值图") || app.shows("label:Value chart")).toBe(true);
  await app.press("BBB");
  await app.waitFor("1700000120 · 7");
  fixture.rows = [["CCC", "1700000180", "11"], ["DDD", "1700000240", "13"]];
  await change();
  await app.waitFor("1700000180 · 11");
  expect(app.shows("1700000240 · 13")).toBe(false);
});

test("composition blocks a revoked grid retry until its receipt resolves", async () => {
  const fixture = await survey(540);
  const { app, state, ref, change, requests, receipts } = fixture;
  await app.setLocaleSettings({ languages: ["zh-CN"] });
  state.unsupported = false;
  state.editable = true;
  fixture.body = { ...surface, catalog_version: 2, references: [ref], layout: [{ id: "grid" }, { id: "name" }],
    components: [{ id: "grid", type: "embed", role: "grid", reference: ref.id }, surface.components[0]] };
  await app.press("survey");
  await app.waitFor("42");
  await app.press("下移");
  await app.press("保存输入和布局");
  await app.waitFor("按原请求重试保存");
  expect(app.enabled("按原请求重试保存")).toBe(true);
  const release = fixture.hold();
  ref.available = false;
  await change("sheet", "data");
  await app.waitFor("来源权限或版本已变化，数据已隐藏");
  expect(app.enabled("按原请求重试保存")).toBe(false);
  release();
  await app.waitFor("survey · v2");
  expect(requests.length).toBe(1);
  expect(receipts).toEqual(requests);
});

async function market(sources: "shared" | "separate" | "extra" | "other session" = "shared", grant?: boolean, width = 1320) {
  const fixture = await survey(width, false, true, false, grant);
  const { app, ref, state } = fixture;
  state.unsupported = false;
  state.editable = sources !== "separate";
  if (grant) {
    ref.key.id = "e4cd5f11-b336-4575-8951-fe4557fd71de";
    ref.revision = "9007199254740993";
  }
  if (sources === "other session") ref.key.session = "other";
  await app.setLocaleSettings({ languages: ["zh-CN"] });
  fixture.rows = [["AAA", "9007199254740992", "10"], ["BBB", "9007199254740992", "1"], ["AAA", "9007199254740993", "9"], ["AAA", "9007199254740994", "8"]];
  fixture.body = { ...surface, catalog_version: 2, surface_kind: "dashboard", inputs: {}, references: sources === "shared" ? [ref] : [ref, fixture.other],
    layout: [{ id: "prices" }, { id: "risk" }], components: [
      { type: "embed", id: "prices", reference: "r", role: "price_chart" },
      { type: "embed", id: "risk", reference: sources === "separate" ? fixture.other.id : "r", role: "risk_table" },
    ] };
  await app.press("survey");
  await app.waitFor("survey · v1");
  return fixture;
}

test("risk selection keeps drawings and exact times", async () => {
  const { app, queries, requests } = await market();
  expect(app.shows("label:模拟行情图")).toBe(true);
  await app.press("历史");
  await app.press("放大");
  await app.press("画线");
  await app.drag("label:模拟行情图", { x: -80, y: 20 });
  await app.press("选择可见区间");
  await app.type("label:模拟数量", "3");
  await app.waitFor("模拟损失 6 · 2 根行情");
  expect(queries[0]).toEqual({ kind: "risk", component: "risk", source_revision: "1", symbol: "AAA", start: "9007199254740992", end: "9007199254740993", quantity: "3" });
  await app.keyboard.press("Backspace");
  await app.type("label:模拟数量", "2");
  await app.waitFor("模拟损失 4 · 2 根行情");
  expect(queries[1].quantity).toBe("2");
  await app.press("起点后移一根");
  await app.waitUntil(() => queries.length === 3);
  expect(queries[2].start).toBe("9007199254740993");
  await app.press("选择可见区间");
  await app.waitUntil(() => queries.length === 4);
  await app.press("框选时间");
  await app.drag("label:模拟行情图", { x: 120 });
  await app.waitUntil(() => queries.length === 5);
  expect(queries[4].start).toBe("9007199254740993");
  expect(app.enabled("清线")).toBe(true);
  expect(app.shows("历史视口 · 框选时间")).toBe(true);
  await app.press("BBB");
  expect(app.shows("模拟损失 4 · 2 根行情")).toBe(false);
  expect(requests.length).toBe(0);
});

test("late risk responses cannot override quantity or source revocation", async () => {
  const { app, queries, requests, hold, ref, change } = await market();
  await app.press("选择可见区间");
  const release = hold();
  await app.type("label:模拟数量", "3");
  await app.waitUntil(() => queries.length === 1);
  const second = hold();
  await app.keyboard.press("Backspace");
  await app.type("label:模拟数量", "2");
  second();
  await app.waitFor("模拟损失 4 · 2 根行情");
  expect(queries[1].quantity).toBe("2");
  release();
  await app.wait(100);
  expect(app.shows("模拟损失 6 · 2 根行情")).toBe(false);
  const revoked = hold();
  await app.keyboard.press("Backspace");
  await app.type("label:模拟数量", "3");
  await app.waitUntil(() => queries.length === 3);
  ref.available = false;
  await change("simulation", "data", "2");
  await app.waitUntil(() => !app.shows("label:模拟行情图"));
  revoked();
  await app.wait(100);
  expect(app.shows("模拟损失 6 · 2 根行情")).toBe(false);
  expect(app.shows("模拟损失 4 · 2 根行情")).toBe(false);
  expect(requests.length).toBe(0);
});


test("risk rejects another instance without publishing its document", async () => {
  const { app, state, queries, requests } = await market();
  await app.press("选择可见区间");
  await app.type("label:模拟数量", "-1");
  await app.waitFor("请输入正数，最多 8 位小数");
  expect(queries.length).toBe(0);
  state.instance = "other";
  state.revision = "2";
  await app.keyboard.press("Backspace");
  await app.keyboard.press("Backspace");
  await app.type("label:模拟数量", "3");
  await app.waitFor("未能读取模拟风险，请检查权限、版本和选区后重试");
  expect(app.shows("survey · v1")).toBe(true);
  expect(app.shows("模拟损失 6 · 2 根行情")).toBe(false);
  expect(requests.length).toBe(0);
});


test("read-only risk ignores a different simulation with identical bars", async () => {
  const { app, queries, requests } = await market("separate");
  await app.press("选择可见区间");
  await app.type("label:模拟数量", "3");
  expect(app.shows("请在同一来源的模拟行情图上选择时间区间")).toBe(true);
  expect(queries.length).toBe(0);
  expect(requests.length).toBe(0);
});

for (const mode of ["pending", "displayed", "replacement", "duplicate"]) test(`surface risk authorization ${mode}`, async () => {
  const { app, state, queries, reads, hold, change, requests } = await market();
  const loss = "模拟损失 6 · 2 根行情";
  await app.press("选择可见区间");
  const finishRisk = hold();
  await app.type("label:模拟数量", "3");
  await app.waitUntil(() => queries.length === 1);
  if (mode !== "pending") { finishRisk(); await app.waitFor(loss); }
  const finishRead = hold(), count = reads.length;
  if (mode === "replacement") state.instance = "two";
  if (mode === "pending" || mode === "displayed") state.revision = "2";
  await change();
  await app.waitUntil(() => reads.length > count);
  finishRisk();
  await app.wait(100);
  expect(app.shows(loss)).toBe(false);
  expect(app.shows("label:模拟数量")).toBe(false);
  await app.press("起点后移一根");
  expect(queries.length).toBe(1);
  if (mode === "displayed") state.error = -32090;
  finishRead();
  if (mode === "displayed") {
    await app.waitFor("无法读取，请检查权限或重新连接");
    expect(app.shows(loss)).toBe(false);
    expect(app.shows("label:模拟数量")).toBe(false);
    state.error = 0;
    state.revision = "1";
    await change();
    await app.waitUntil(() => reads.length > count + 1);
    await app.wait(100);
    expect(app.shows("label:模拟数量")).toBe(false);
    state.revision = "2";
    await app.press("重新读取");
  }
  if (mode === "duplicate") {
    await app.waitFor(loss);
    expect(queries.length).toBe(2);
  } else {
    await app.waitFor(`survey · v${state.revision}`);
    await app.waitFor("label:模拟数量");
    expect(app.shows(loss)).toBe(false);
    await app.press("选择可见区间");
    await app.type("label:模拟数量", "2");
    await app.waitFor("模拟损失 4 · 2 根行情");
  }
  expect(requests.length).toBe(0);
});

for (const mode of ["retry", "replacement", "direct", "newer"]) test(`surface query cleanup ${mode}`, async () => {
  const { app, state, queries, reads, change, hold } = await market();
  await app.press("选择可见区间");
  await app.type("label:模拟数量", "3");
  await app.waitFor("模拟损失 6 · 2 根行情");
  const finish = hold(), count = reads.length;
  if (mode === "direct") state.instance = "two";
  await change("surface", "survey", "2");
  await app.waitUntil(() => reads.length > count);
  expect(app.shows("label:模拟数量")).toBe(false);
  expect(queries.length).toBe(1);
  if (mode !== "direct") state.error = -32009;
  finish();
  if (mode !== "direct") {
    await app.waitFor("无法读取，请检查权限或重新连接");
    expect(queries.length).toBe(1);
    expect(app.shows("label:模拟数量")).toBe(false);
    if (mode === "replacement") state.instance = "two";
    if (mode === "newer") {
      await change("surface", "survey", "3");
      await change("surface", "survey", "2");
      state.revision = "2";
    }
    state.error = 0;
    const before = reads.length;
    await app.press("重新读取");
    await app.waitUntil(() => reads.length > before);
    if (mode !== "replacement") {
      await app.wait(100);
      expect(app.shows("label:模拟数量")).toBe(false);
      expect(queries.length).toBe(1);
      state.revision = mode === "newer" ? "3" : "2";
      await app.press("重新读取");
    }
  }
  await app.waitFor("label:模拟数量");
  await app.waitFor(`survey · v${state.revision}`);
  expect(queries.length).toBe(1);
  await app.press("选择可见区间");
  await app.type("label:模拟数量", "2");
  await app.waitFor("模拟损失 4 · 2 根行情");
  expect(queries.map(query => query.quantity)).toEqual(["3", "2"]);
});

for (const mode of ["close", "disconnect"]) test(`surface query teardown ${mode}`, async () => {
  const { app, queries, reads, change, hold, connection } = await market();
  await app.press("选择可见区间");
  await app.type("label:模拟数量", "3");
  await app.waitFor("模拟损失 6 · 2 根行情");
  const finish = hold(), count = reads.length;
  await change();
  await app.waitUntil(() => reads.length > count);
  if (mode === "close") await app.press("id:workspace-close");
  else await app.host.send("aleph.connection", { ...connection(), state: "disconnected", subject: null });
  finish();
  await app.wait(100);
  expect(app.shows("label:模拟数量")).toBe(false);
  expect(app.shows("模拟损失 6 · 2 根行情")).toBe(false);
  expect(queries.length).toBe(1);
});

test("surface risk authorization survives an unrelated source refresh", async () => {
  const { app, queries, reads, hold, change, other } = await market("extra");
  await app.press("选择可见区间");
  const finishRisk = hold();
  await app.type("label:模拟数量", "3");
  await app.waitUntil(() => queries.length === 1);
  const finishRead = hold(), count = reads.length;
  other.revision = "2";
  await change("simulation", "other-data", "2");
  await app.waitUntil(() => reads.length > count);
  finishRead();
  finishRisk();
  await app.waitFor("模拟损失 6 · 2 根行情");
  expect(queries.length).toBe(1);
});

test("risk reauthorization requires a fresh selection after source revocation", async () => {
  const { app, ref, queries, hold, change, reads } = await market();
  await app.press("选择可见区间");
  const finishRisk = hold();
  await app.type("label:模拟数量", "3");
  await app.waitUntil(() => queries.length === 1);
  const count = reads.length, finishRead = hold();
  await change("simulation", "data");
  await app.waitUntil(() => reads.length > count);
  expect(app.shows("label:模拟数量")).toBe(false);
  finishRead();
  await app.waitFor("label:模拟数量");
  finishRisk();
  await app.wait(100);
  expect(app.shows("模拟损失 6 · 2 根行情")).toBe(false);
  expect(queries.length).toBe(1);
  await app.press("选择可见区间");
  await app.type("label:模拟数量", "2");
  await app.waitFor("模拟损失 4 · 2 根行情");
  expect(queries[1].source_revision).toBe(ref.revision);
});

async function gridSurvey(role: "trend" | "chart", width = 540) {
  const fixture = await survey(width, false, false, true);
  const { app, ref, state, other } = fixture;
  state.unsupported = false;
  ref.revision = "9007199254740993";
  if (width === 540) await app.setLocaleSettings({ languages: ["zh-CN"] });
  fixture.rows = Array.from({ length: 50 }, (_, i) => [String(i+1),"","","","","","",String(8100+i)]);
  fixture.body = { ...surface, catalog_version: 2, surface_kind: "dashboard", inputs: {}, references: [ref, other],
    layout: [{ id: "subset" }, { id: "plot" }, { id: "otherPlot" }], components: [
      { type: "embed", id: "subset", reference: "r", role: "grid" },
      role === "trend" ? { type: "embed", id: "plot", reference: "r", role: "trend" } : { type: "chart", id: "plot", reference: "r" },
      { type: "embed", id: "otherPlot", reference: other.id, role: "trend" },
    ] };
  await app.press("survey");
  return fixture;
}
for (const role of ["trend", "chart"] as const) test("controller grid preview " + role, async () => {
  const { app, queries, sent, edits, reads } = await gridSurvey(role);
  await app.waitFor("预览最多 50 行、8 列，每格 128 字");
  expect(queries.length + sent.length + edits.length).toBe(0);
  expect(reads.length).toBe(1);
  expect(app.shows("末列数值")).toBe(role === "chart");
  expect(app.shows("50 · 8149")).toBe(role === "chart");
  expect(app.shows("更新趋势")).toBe(role === "trend");
});
test("controller grid range uses authorized axes and cells only", async () => {
  const { app, queries, sent, edits, reads, change, ref } = await gridSurvey("trend", 390);
  await app.waitFor("Update trend");
  await app.type("label:Trend range", "i50:i51");
  await app.keyboard.press("Enter");
  await app.waitFor("I51 · 999");
  await app.press("History");
  expect(app.shows("I50 · 11")).toBe(true);
  expect(reads.length).toBe(3);
  expect(queries).toEqual([{ kind: "cells", component: "plot", source_revision: ref.revision, rows: ["行-2", "行-1"], column: " i" }]);
  expect(sent.length + edits.length).toBe(0);
  ref.available = false;
  await change("sheet", "data");
  await app.waitUntil(() => !app.shows("I50 · 11") && !app.shows("Update trend"));
});
test("controller grid invalid ranges, limits and denied queries recover separately", async () => {
  const { app, state, queries, reads } = await gridSurvey("trend");
  await app.waitFor("更新趋势");
  await app.press("更新趋势");
  await app.waitFor("选区为空，请重新输入范围。");
  expect(reads.length).toBe(1);
  await app.type("label:趋势选区", "I51");
  state.cellsError = -32602;
  await app.press("更新趋势");
  await app.waitFor("选区过大，请缩小范围后重试。");
  state.cellsError = 0;
  for (const [value, message] of [[" ", "存在空单元格，请选择有值的范围。"], ["bad", "请选择精度范围内的数值单元格。"], ["999", "I51 · 999"]]) {
    state.values = [value];
    await app.press("更新趋势");
    await app.waitFor(message);
  }
  state.cellsError = -32009;
  await app.press("更新趋势");
  await app.waitFor("无法读取，请检查权限或重新连接");
  expect(app.shows("选区过大，请缩小范围后重试。")).toBe(false);
  expect(app.shows("I51 · 999")).toBe(false);
  expect(app.shows("更新趋势")).toBe(false);
  expect(queries.length).toBe(5);
});
test("controller grid replaces successful selections and resets history", async () => {
  const { app, queries, state, reads } = await gridSurvey("trend", 390);
  await app.waitFor("Update trend");
  await app.type("label:Trend range", "I50:I51");
  await app.press("Update trend");
  await app.waitFor("I51 · 999");
  await app.press("History");
  await app.waitFor("I50 · 11");
  for (const [range, value] of [["H50", "73"], ["I51", "42"]]) {
    await app.type("label:Trend range", " ");
    await app.keyboard.press("mod+a");
    await app.type("label:Trend range", range);
    expect(app.value("label:Trend range")).toBe(range);
    state.values = [value];
    await app.press("Update trend");
    await app.waitFor(`${range} · ${value}`);
    expect(app.shows("I50 · 11") || app.shows("I51 · 999")).toBe(false);
    if (range === "I51") expect(app.shows("H50 · 73")).toBe(false);
  }
  expect(queries.map(q => [q.rows, q.column])).toEqual([[["行-2", "行-1"], " i"], [["行-2"], " h"], [["行-1"], " i"]]);
  expect(reads.length).toBe(7);
});
for (const stage of ["axes", "cells"]) test(`controller grid late denial after editing ${stage}`, async () => {
  const { app, state, reads, queries, hold } = await gridSurvey("trend", 390);
  await app.waitFor("Update trend");
  await app.type("label:Trend range", "I51");
  const release = hold(stage === "cells");
  await app.press("Update trend");
  await app.waitUntil(() => reads.length === (stage === "cells" ? 3 : 2));
  await app.type("label:Trend range", "0");
  state.error = -32009;
  release();
  await app.wait(150);
  expect(app.shows("Update trend")).toBe(false);
  expect(queries.length).toBe(stage === "cells" ? 1 : 0);
});
for (const mode of ["success", "temporary", "denied", "reauthorized"]) test(`controller grid late cells after replacement ${mode}`, async () => {
  const { app, state, queries, hold, change, allowNewReads } = await gridSurvey("trend", 390);
  await app.waitFor("Update trend");
  await app.type("label:Trend range", "I51");
  state.values = ["999"];
  const release = hold(true);
  await app.press("Update trend");
  await app.waitUntil(() => queries.length === 1);
  allowNewReads();
  if (mode === "reauthorized") {
    const refresh = hold();
    await change();
    await app.waitUntil(() => !app.shows("Update trend"));
    refresh();
    await app.waitFor("Update trend");
  } else {
    await app.type("label:Trend range", " ");
    await app.keyboard.press("mod+a");
  }
  await app.type("label:Trend range", "H50");
  state.values = ["73"];
  await app.press("Update trend");
  await app.waitFor("H50 · 73");
  state.error = mode === "success" ? 0 : mode === "temporary" ? -32090 : -32009;
  release();
  await app.wait(150);
  expect(app.shows("I51 · 999")).toBe(false);
  expect(app.shows("H50 · 73")).toBe(mode !== "denied");
  expect(app.shows("Update trend")).toBe(mode !== "denied");
  expect(queries.length).toBe(2);
});
test("controller grid numeric precision and underflow", () => {
  const range = trendRange("I51");
  if (typeof range === "string") throw Error(range);
  for (const v of ["9007199254740991", "-09007199254740991", "+000000000000000001", "0e-400", "1e-20", "5e-324", "9007199254740991.0", "9.007199254740991e15"])
    expect(trendValues(range, [v])).toEqual({ bars: [{ symbol: "I", timestamp: "I51", close: v }] });
  for (const v of ["9007199254740992", "-09007199254740992", "1e-400", "-.001e-400", "1e400", "NaN", "Infinity", "9007199254740991.1", "-9.0071992547409911e15"])
    expect(trendValues(range, [v])).toEqual({ issue: "trend_number" });
});
test("controller grid invalidation drops late results and requires a new selection", async () => {
  const { app, state, queries, hold, change } = await gridSurvey("trend");
  await app.waitFor("更新趋势");
  await app.type("label:趋势选区", "I51");
  state.values = ["999"];
  const release = hold(true);
  await app.press("更新趋势");
  await app.waitUntil(() => queries.length === 1);
  const refresh = hold();
  await change();
  await app.waitUntil(() => !app.shows("更新趋势"));
  refresh();
  await app.waitFor("更新趋势");
  release();
  await app.wait(100);
  expect(app.shows("I51 · 999")).toBe(false);
  expect(queries.length).toBe(1);
});
test("controller grid rejects invalid ranges before querying and preserves coordinates", () => {
  for (const text of ["ß1", "ſ1", "A0", "I51:H51", "B12:B3", "rows", "A1:B2", "A1:A9007199254740993"]) expect(trendRange(text)).toBe("trend_invalid");
  expect(trendRange("A1:A4097")).toBe("trend_limit");
  const range = trendRange(" aa4:aa6 ");
  expect(range).toEqual({ label: "AA", column: 26, first: 4, last: 6 });
  if (typeof range !== "string") expect(trendValues(range, ["1", "9007199254740993", "3"])).toEqual({ issue: "trend_number" });
});
test("controller grid grouped axes and wrong response column", async () => {
  const { app, state, queries } = await gridSurvey("trend");
  state.grouped = true;
  await app.waitFor("更新趋势");
  await app.type("label:趋势选区", "I4096:I4097");
  await app.press("更新趋势");
  await app.waitFor("I4097 · 999");
  expect(queries[0].rows).toEqual(["4095", "last"]);
  state.wrongColumn = true;
  await app.press("更新趋势");
  await app.waitFor("无法读取，请检查权限或重新连接");
  expect(app.shows("I4097 · 999")).toBe(false);
});
test("controller grid revocation during axis read prevents cells request", async () => {
  const { app, queries, reads, hold, change, ref } = await gridSurvey("trend");
  await app.waitFor("更新趋势");
  await app.type("label:趋势选区", "I51");
  const release = hold();
  await app.press("更新趋势");
  await app.waitUntil(() => reads.length === 2);
  ref.available = false;
  await change("sheet", "data");
  await app.waitUntil(() => !app.shows("更新趋势"));
  release();
  await app.wait(100);
  expect(queries.length).toBe(0);
});

async function reportSurvey(input = false) {
  const fixture = await survey(1300, false, false, true);
  const { app, ref, state, report } = fixture;
  state.unsupported = false;
  state.editable = true;
  Object.assign(ref.key, { kind: "document", id: "weekly" });
  fixture.rows = [[report.text.slice(0, 128)]];
  fixture.body = { ...surface, catalog_version: 2, references: [ref], layout: [{ id: "summary" }],
    components: [{ type: "embed", id: "summary", reference: ref.id, role: "paragraph" }] };
  if (input) {
    fixture.body.layout.push({ id: "name" });
    fixture.body.components.push({ type: "input", id: "name", label: "Name" });
  }
  await app.press("survey");
  await app.waitFor("Open source");
  return fixture;
}

test("report source edits the full paragraph and returns to the pinned composition", async () => {
  const { app, report, edits, sent, requests } = await reportSurvey();
  expect(app.shows("Preview up to 50 paragraphs, with 128 characters per paragraph")).toBe(true);
  await app.press("Open source");
  await app.waitFor("label:Paragraph");
  expect(app.value("label:Paragraph")).toBe(report.text);
  const updated = report.text + "更新";
  await app.type("label:Paragraph", "更新");
  await app.press("Save report");
  await app.waitFor("Saved v2");
  expect(edits).toEqual([[{ op: "put_block", block: { kind: "paragraph", id: "block", text: updated } }]]);
  await app.press("Back to composition");
  await app.waitFor("Use this version");
  expect(app.shows("Open source")).toBe(false);
  expect(requests.length).toBe(1);
  expect(sent).toEqual([]);
  expect(app.value("label:Message")).toBe("untouched draft");
  await app.type("label:New source version", "2");
  await app.press("Use this version");
  await app.waitFor("weekly · v2");
  expect(edits[1]).toEqual([{ op: "refresh_reference", id: "r", revision: "2" }]);
  expect(app.shows("Open source")).toBe(true);
});

test("report source ignores late reads after source invalidation", async () => {
  const { app, report, ref, hold, change, requests } = await reportSurvey();
  const release = hold();
  try {
    await app.press("Open source");
    await app.waitUntil(() => report.reads === 1);
    ref.available = false;
    await change("document", "weekly", "2");
    await app.waitUntil(() => !app.shows("Open source"));
  } finally { release(); }
  await app.waitFor("Use this version");
  expect(app.shows("label:Paragraph")).toBe(false);
  expect(requests).toEqual([]);
});

for (const mode of ["revision", "instance", "denied", "readonly"] as const) test("report source checks " + mode, async () => {
  const { app, report, state, requests } = await reportSurvey();
  if (mode === "revision") report.revision = "2";
  if (mode === "instance") state.instance = "two";
  if (mode === "denied") report.denied = true;
  if (mode === "readonly") report.writable = false;
  await app.press("Open source");
  await app.waitFor({ revision: "The source version changed. Refresh the reference to use a newer version.",
    instance: "This session was replaced. Reopen the composition.", denied: "Access denied", readonly: "Read only" }[mode]);
  if (mode === "readonly") expect(app.enabled("New table")).toBe(false);
  else expect(app.shows("label:Paragraph")).toBe(false);
  if (mode === "revision" || mode === "denied") {
    expect(app.shows("Open source")).toBe(false);
    expect(app.shows("Use this version")).toBe(true);
  }
  expect(requests).toEqual([]);
});

async function reportGrid() {
  const fixture = await survey(1300, false, false, true);
  const { app, ref, state } = fixture;
  state.unsupported = false;
  state.editable = true;
  const body: Surface = { ...surface, catalog_version: 2, references: [ref], layout: [{ id: "table" }],
    components: [{ type: "embed", id: "table", reference: ref.id, role: "grid" }] };
  fixture.body = body;
  await app.press("survey");
  await app.press("Open source");
  await app.waitFor("label:A 1");
  return fixture;
}

test("report source opens a grid through the sheet editor without sending a selection", async () => {
  const { app, sent, requests } = await reportGrid();
  await app.press("Back to composition");
  await app.waitFor("Open source");
  expect(sent).toEqual([]);
  expect(requests).toEqual([]);
});


test("report source preserves marked text and dirty composition inputs", async () => {
  const { app, report, requests } = await reportSurvey(true);
  await app.compose("label:Name", "zhong");
  expect(app.enabled("Open source")).toBe(false);
  await app.compose("label:Name", "");
  await app.type("label:Name", "draft");
  expect(app.enabled("Open source")).toBe(false);
  expect(app.value("label:Name")).toBe("Adadraft");
  expect(report.reads).toBe(0);
  expect(requests).toEqual([]);
});

test("report source requires an enabled document view", async () => {
  const fixture = await survey(1300);
  const { app, ref, state, report } = fixture;
  state.unsupported = false;
  state.editable = true;
  Object.assign(ref.key, { kind: "document", id: "weekly" });
  fixture.body = { ...surface, catalog_version: 2, references: [ref], layout: [{ id: "summary" }],
    components: [{ type: "embed", id: "summary", reference: ref.id, role: "paragraph" }] };
  await app.press("survey");
  await app.waitFor("Source view unavailable");
  expect(app.shows("Open source")).toBe(false);
  expect(report.reads).toBe(0);
});

test("report source mounted revision requires confirmation", async () => {
  const { app, report, change } = await reportSurvey();
  await app.press("Open source");
  await app.waitFor("label:Paragraph");
  const initial = report.text;
  report.text = "remote";
  report.revision = "2";
  await change("document", "weekly", "2");
  await app.waitUntil(() => report.reads === 2);
  await app.wait(150);
  expect(app.value("label:Paragraph")).toBe(initial);
  await app.waitFor("Conflict · remote version v2");
  await app.press("Use this version");
  await app.waitFor("Saved v2");
  expect(app.value("label:Paragraph")).toBe("remote");
});

for (const grid of [false, true]) for (const waiting of [false, true]) test(`report source mounted composition grid=${grid} waiting=${waiting}`, async () => {
  const { app, reads, hold } = grid ? await reportGrid() : await reportSurvey();
  const field = grid ? "label:A 1" : "label:Paragraph";
  if (!grid) await app.press("Open source");
  await app.waitFor(field);
  if (grid) expect(app.enabled(field)).toBe(true);
  await app.compose(field, "");
  const count = reads.length;
  const release = hold();
  try {
    if (waiting) {
      await app.press("Back to composition");
      await app.waitUntil(() => reads.length > count);
    }
    await app.compose(field, "zhong");
    if (!waiting) expect(app.enabled("Back to composition")).toBe(false);
  } finally { release(); }
  await app.wait(150);
  expect(app.shows(field)).toBe(true);
  await app.compose(field, "");
  await app.press("Back to composition");
  await app.waitFor("Open source");
});

for (const complete of [false, true]) test(`report source mounted return after run complete=${complete}`, async () => {
  const { app, sent } = await reportSurvey();
  await app.press("Open source");
  await app.waitFor("label:Paragraph");
  await app.press("label:Send");
  await app.waitUntil(() => sent.length === 1);
  await app.wait(150);
  if (complete) {
    await app.host.send("aleph.event", { topic: "stream.run_complete", data: { run_id: "run", session_key: "s", summary: { final_response: "Finished report" } } });
    await app.waitFor("Unconfirmed turn");
  }
  await app.press("Back to composition");
  await app.waitFor("Open source");
});

for (const dirty of [false, true]) test(`report source mounted late denial preserves input and hides preview dirty=${dirty}`, async () => {
  const { app, report, hold } = await reportSurvey(true);
  const release = hold();
  try {
    await app.press("Open source");
    await app.waitUntil(() => report.reads === 1);
    if (dirty) await app.type("label:Name", "draft");
    else await app.compose("label:Name", "");
    report.denied = true;
  } finally { release(); }
  await app.wait(150);
  expect(app.value("label:Name")).toBe(dirty ? "Adadraft" : "Ada");
  expect(app.shows("Open source")).toBe(false);
  expect(app.shows(report.text.slice(0, 128))).toBe(false);
});

test("report source mounted dirty paragraph stays until saved", async () => {
  const { app, report, change } = await reportSurvey();
  await app.press("Open source");
  await app.waitFor("label:Paragraph");
  const updated = report.text + "draft";
  await app.type("label:Paragraph", "draft");
  expect(app.enabled("Back to composition")).toBe(false);
  expect(app.value("label:Paragraph")).toBe(updated);
  await app.press("Save report");
  await app.waitFor("Saved v2");
  await change("document", "weekly", "1");
  await change("document", "weekly", "2");
  await change("document", "other", "3");
  await app.wait(150);
  expect(app.value("label:Paragraph")).toBe(updated);
  expect(app.enabled("Back to composition")).toBe(true);
  expect(app.shows("Saved v2")).toBe(true);
});

test("report source mounted conflict retains paragraph until explicit reapply", async () => {
  const { app, report, change, edits } = await reportSurvey();
  await app.press("Open source");
  await app.waitFor("label:Paragraph");
  const updated = report.text + "draft";
  await app.type("label:Paragraph", "draft");
  report.revision = "2";
  report.text = "remote";
  await change("document", "weekly", "2");
  await app.waitFor("Conflict · remote version v2");
  expect(app.value("label:Paragraph")).toBe(updated);
  expect(app.enabled("Back to composition")).toBe(false);
  expect(edits).toEqual([]);
  await app.press("Reapply");
  await app.waitFor("Saved v3");
  expect(report.text).toBe(updated);
});

for (const run of [false, true]) test(`report source mounted new authorization ignores prior denial run=${run}`, async () => {
  const { app, report, change, hold, allowNewReads, reads, sent } = await reportSurvey(true);
  const release = hold();
  try {
    await app.press("Open source");
    await app.waitUntil(() => report.reads === 1);
    const count = reads.length;
    allowNewReads();
    await change();
    await app.waitUntil(() => reads.length > count);
    await app.waitFor("Open source");
    if (run) {
      await app.press("label:Send");
      await app.waitUntil(() => sent.length === 1);
      await app.wait(150);
    }
    report.denied = true;
  } finally { release(); }
  await app.wait(150);
  expect(app.shows("Open source")).toBe(true);
  expect(app.shows("label:Paragraph")).toBe(false);
});

test("report source mounted return rejects a replacement session", async () => {
  const { app, state } = await reportSurvey();
  await app.press("Open source");
  await app.waitFor("label:Paragraph");
  state.instance = "two";
  await app.press("Back to composition");
  await app.wait(150);
  expect(app.shows("Open source")).toBe(false);
  expect(app.shows("label:Paragraph")).toBe(false);
});

test("report source mounted return keeps new draft typed during read", async () => {
  const { app, report, reads, hold } = await reportSurvey();
  await app.press("Open source");
  await app.waitFor("label:Paragraph");
  await app.compose("label:Paragraph", "");
  const count = reads.length;
  const release = hold();
  try {
    await app.press("Back to composition");
    await app.waitUntil(() => reads.length > count);
    await app.type("label:Paragraph", "draft");
  } finally { release(); }
  await app.wait(150);
  expect(app.value("label:Paragraph")).toBe(report.text + "draft");
  expect(app.enabled("Back to composition")).toBe(false);
});

test("report source mounted grid retains unsaved cell and requires version confirmation", async () => {
  const { app, ref, change } = await reportGrid();
  await app.type("label:A 1", "draft");
  expect(app.enabled("Back to composition")).toBe(false);
  expect(app.value("label:A 1")).toBe("draft");
  await app.keyboard.press("Escape");
  ref.revision = "2";
  await change("sheet", "data", "2");
  await app.waitFor("Conflict · remote version v2");
  await app.press("Use this version");
  await app.waitFor("Saved v2");
});

for (const grid of [false, true]) test(`report source overlap confirmed write before newer read grid=${grid}`, async () => {
  const { app, report, ref, edits, change } = grid ? await reportGrid() : await reportSurvey();
  const field = grid ? "label:A 1" : "label:Paragraph";
  if (!grid) {
    await app.press("Open source");
    await app.waitFor(field);
  }
  report.afterSave = () => {
    (grid ? ref : report).revision = "3";
    if (grid) report.cell = "external";
    else report.text = "external";
  };
  const expected = app.value(field) + "mine";
  await app.type(field, "mine");
  if (grid) await app.keyboard.press("Enter");
  else await app.press("Save report");
  await app.waitFor("Conflict · remote version v3");
  expect(app.value(field)).toBe(expected);
  (grid ? ref : report).revision = "4";
  if (grid) report.cell = "latest";
  else report.text = "latest";
  await change(grid ? "sheet" : "document", grid ? "data" : "weekly", "4");
  await app.waitFor("Conflict · remote version v4");
  expect(app.value(field)).toBe(expected);
  expect(app.shows("Reapply")).toBe(false);
  await app.press("Use this version");
  await app.waitFor("Saved v4");
  expect(app.value(field)).toBe("latest");
  expect(edits.length).toBe(1);
});

for (const complete of [false, true]) test(`report source overlap denial after run complete=${complete}`, async () => {
  const { app, report, sent, hold } = await reportSurvey(true);
  const release = hold();
  try {
    await app.press("Open source");
    await app.waitUntil(() => report.reads === 1);
    await app.type("label:Name", "draft");
    await app.press("label:Send");
    await app.waitUntil(() => sent.length === 1);
    await app.wait(150);
    if (complete) {
      await app.host.send("aleph.event", { topic: "stream.run_complete", data: { run_id: "run", session_key: "s", summary: { final_response: "Finished report" } } });
      await app.waitFor("Unconfirmed turn");
    }
    report.denied = true;
  } finally { release(); }
  await app.waitUntil(() => !app.shows(report.text.slice(0, 128)));
  expect(app.value("label:Name")).toBe("Adadraft");
  expect(app.shows("Open source")).toBe(false);
});

test("report source overlap reapply sends only input typed during confirmation", async () => {
  const { app, report, hold, edits } = await reportSurvey();
  await app.press("Open source");
  await app.waitFor("label:Paragraph");
  const expected = report.text + "mine later";
  await app.type("label:Paragraph", "mine");
  const release = hold();
  report.afterSave = () => {
    report.revision = "3";
    report.text = "external";
    report.afterSave = undefined;
  };
  try {
    await app.press("Save report");
    await app.waitUntil(() => report.reads === 2);
    await app.type("label:Paragraph", " later");
  } finally { release(); }
  await app.waitFor("Conflict · remote version v3");
  expect(app.value("label:Paragraph")).toBe(expected);
  await app.press("Reapply");
  await app.waitFor("Saved v4");
  expect(edits.length).toBe(2);
  expect(edits[1].length).toBe(1);
  expect(report.text).toBe(expected);
});

test("report source overlap revoking edit access clears the confirmed preview", async () => {
  const { app, report, change, edits } = await reportSurvey();
  await app.press("Open source");
  await app.waitFor("label:Paragraph");
  const initial = report.text;
  await app.type("label:Paragraph", "mine");
  report.afterSave = () => {
    report.revision = "3";
    report.text = "external";
  };
  await app.press("Save report");
  await app.waitFor("Conflict · remote version v3");
  expect(app.value("label:Paragraph")).toBe(initial + "mine");
  report.writable = false;
  report.revision = "4";
  await change("document", "weekly", "4");
  await app.waitFor("Conflict · remote version v4");
  expect(app.value("label:Paragraph")).toBe(initial);
  expect(edits.length).toBe(1);
});

for (const scenario of ["diff", "diagnostic", "verification", "other", "missing", "exit", "truncated"] as const) {
  test("workspace evidence " + scenario, async () => {
    const f = await survey(scenario === "diff" ? 720 : 1320);
    const { app, ref, state, edits, reads } = f;
    await app.setLocaleSettings({ languages: ["zh-CN"] });
    state.unsupported = false;
    state.editable = true;
    const owner = { session: "s", run: "r1", message: scenario === "other" ? "s:20" : "s:21", call: "c1" };
    const change = { path: "src/login.rs", kind: "modified", added: 1, removed: 1,
      versions: { before: "a".repeat(64), after: "b".repeat(64) },
      hunks: [{ old_start: 42, new_start: 42, lines: [{ tag: "del", text: "let old = 41;" }, { tag: "add", text: "let new = 42;" }] }] };
    const code_check = { diagnostics: [{ file: "src/login.rs", line: 42, col: 11, severity: "error", message: "E0308 mismatched types" }],
      truncated: false, execution: scenario === "missing" ? undefined : { kind: "test",
        process: scenario === "exit" ? { status: "exited", exit_code: 0 } : { status: "not_run" },
        output_truncated: scenario === "truncated", drain_incomplete: false } };
    if (scenario === "diff") change.hunks[0].lines.push({ tag: "ctx", text: "line after edit" });
    const role = scenario === "diff" || scenario === "other" ? "diff" : scenario === "diagnostic" ? "diagnostic" : "verification";
    const binding = { id: ref.id, key: { kind: "evidence" as const, session: "s", id: "s:21" }, revision: "25", available: true };
    Object.assign(ref, binding, { owner }, role === "diff" ? { changes: [change] } : { code_check });
    f.body = { ...surface, catalog_version: 2, surface_kind: "dashboard", inputs: {}, references: [binding],
      layout: [{ id: "view" }], components: [{ id: "view", type: "embed", reference: ref.id, role }] };
    if (scenario === "diff") {
      f.body.layout.push({ id: "note" });
      f.body.components.push({ type: "input", id: "note", label: "Note" });
      f.body.inputs.note = "";
    }
    await app.press("survey");
    await app.waitFor("survey · v1");
    expect(app.shows("测试通过")).toBe(false);
    expect(edits.length).toBe(0);
    expect(reads.length).toBe(1);
    expect(app.shows("E0308 mismatched types")).toBe(scenario === "diagnostic");
    expect(app.shows("src/login.rs · +1 -1")).toBe(scenario === "diff");
    expect(app.shows("let new = 42;")).toBe(scenario === "diff");
    if (scenario === "verification") expect(app.shows("未执行")).toBe(true);
    if (scenario === "exit") expect(app.shows("进程退出码 0")).toBe(true);
    if (scenario === "truncated") expect(app.shows("输出已截断或未完整取得")).toBe(true);
    if (scenario === "missing" || scenario === "other") expect(app.shows("未取得证据，请查看原会话记录。")).toBe(true);
    if (scenario === "diff") {
      expect(app.shows("line after edit")).toBe(false);
      await app.press("显示完整差异");
      await app.waitFor("line after edit");
      await app.type("label:Note", "draft");
      const release = f.hold();
      await f.change("surface", "survey", state.revision);
      await app.waitUntil(() => reads.length === 2);
      expect(app.shows("收起差异")).toBe(false);
      expect(app.shows("let new = 42;")).toBe(false);
      release();
      await app.waitFor("let new = 42;");
      expect(app.shows("line after edit")).toBe(true);
      expect(app.value("label:Note")).toBe("draft");
      expect(edits.length).toBe(0);
    }
  });
}

const marketSummary = "模拟行情 · AAA · 9007199254740992–9007199254740994 · v9007199254740993";

test("workspace feedback removes market selection by readable source and exact endpoints", async () => {
  const { app, attempts, reads, requests, queries } = await market("separate", true);
  await app.press("选择可见区间");
  await app.press("将选区带回对话");
  await app.waitFor(marketSummary);
  await app.press(`label:移除 ${marketSummary}`);
  expect([app.shows(marketSummary), app.value("label:消息"), attempts.length, reads.length, requests.length, queries.length])
    .toEqual([false, "untouched draft", 0, 2, 0, 0]);
});

for (const granted of [true, false]) test(`workspace feedback market grant ${granted}`, async () => {
  const { app, queries, requests, attempts, reads, ref } = await market("separate", granted);
  const label = "将选区带回对话";
  expect(app.shows(label)).toBe(false);
  await app.press("选择可见区间");
  if (granted) await app.waitFor(label);
  expect([app.shows(label), requests.length, queries.length, reads.length]).toEqual([granted, 0, 0, 1]);
  if (!granted) return;
  await app.press(label);
  await app.waitFor(marketSummary);
  expect([app.value("label:消息"), attempts.length, reads.length]).toEqual(["untouched draft", 0, 2]);
  await app.press("发送");
  await app.waitUntil(() => attempts.length === 1);
  expect(attempts[0].message).toEqual({ type: "workspace_feedback", text: "untouched draft", selection: { version: 3, items: [
    { key: ref.key, session_instance: "one", revision: ref.revision, component: "chart",
      range: { type: "time", symbol: "AAA", start: "9007199254740992", end: "9007199254740994" } },
  ] } });
  expect(reads).toHaveLength(3);
});

test("workspace feedback discards a stale selection on narrow chart", async () => {
  const { app, hold, attempts, reads } = await market("shared", true, 540);
  await app.press("选择可见区间");
  const release = hold();
  await app.press("将选区带回对话");
  await app.waitUntil(() => reads.length === 2);
  await app.press("BBB");
  release();
  await app.wait(100);
  expect([app.shows("将选区带回对话"), app.shows("选择可见区间"), attempts.length]).toEqual([false, true, 0]);
});

test("workspace feedback ignores an older successful read after a denied market check", async () => {
  const { app, state, hold, allowNewReads, attempts, reads } = await market("shared", true);
  await app.press("选择可见区间");
  const release = hold();
  await app.press("将选区带回对话");
  await app.waitUntil(() => reads.length === 2);
  allowNewReads();
  state.error = -32008;
  await app.press("将选区带回对话");
  await app.waitUntil(() => reads.length === 3);
  state.error = 0;
  release();
  await app.wait(100);
  expect([app.shows("选择可见区间"), attempts.length, reads.length]).toEqual([true, 0, 3]);
});

test("workspace feedback excludes a chart reference to another session", async () => {
  const { app, reads } = await market("other session", true);
  await app.press("选择可见区间");
  expect([app.shows("将选区带回对话"), reads.length]).toEqual([false, 1]);
});
