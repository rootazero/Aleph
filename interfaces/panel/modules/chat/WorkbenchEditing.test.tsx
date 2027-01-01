import { expect, open, test } from "nsh/test";
import { cellInput } from "./SheetEditor";
import { offlineTable } from "./WorkbenchPreview";
import { createDraft, officeMemory, type Block, type Grid, type Mutation, type Op, type SheetMemory } from "./workbenchDraft";
import type { PanelSdk } from "../../shell/sdk";

const key = { session: "s", kind: "sheet" as const, id: "a" };
const op = (text: string) => ({ op: "set_cell" as const, row_id: "r", column_id: "c", text });

test("composition commits once", () => {
  const committedValues: string[] = [];
  const input = cellInput("", value => committedValues.push(value));
  input.composition(true);
  input.change("zhong");
  input.change("中国");
  const writesDuringComposition = committedValues.length;
  expect(writesDuringComposition).toBe(0);
  input.composition(false);
  input.change("中国");
  input.blur();
  expect(committedValues).toEqual(["中国"]);
});

test("cancel blur reconnect", async () => {
  let writesAfterCancel = 0;
  const input = cellInput("", () => ++writesAfterCancel);
  input.composition(true);
  input.change("zhong");
  input.blur();
  input.composition(false);
  input.change("zhong");
  expect(writesAfterCancel).toBe(0);
  const calls: string[] = [];
  let revision = "9007199254740993";
  let request_id = "";
  const sdk = fake(async (method, params) => {
    calls.push(method);
    if (method === "workbench.apply") {
      expect(params.edit.base_revision).toBe(revision);
      request_id = params.edit.request_id;
      revision = "9007199254740994";
      throw new Error("lost response");
    }
    if (method === "workbench.receipt") return { key, request_id, revision };
    return presentation(revision);
  });
  const memory: SheetMemory = { staged: [] };
  sdk.sheetMemory = () => memory;
  const draft = createDraft(sdk, key);
  await draft.recover();
  draft.stage([op("中国")]);
  await draft.flush();
  const reconnected = createDraft(sdk, key);
  await reconnected.recover();
  expect(draft.writable()).toBe(false);
  expect(calls).toEqual(["workbench.get", "workbench.apply", "workbench.receipt", "workbench.get"]);
  expect(reconnected.document()?.revision).toBe(revision);
});

test("render never saves", async () => {
  const calls: string[] = [];
  const draft = createDraft(fake(async method => { calls.push(method); return presentation("1", false); }), key);
  await draft.recover();
  draft.stage([op("forbidden")]);
  await draft.flush();
  expect(calls).toEqual(["workbench.get"]);
  expect(offlineTable("<table><tr><td>&lt;script&gt;</td></tr></table>")).toContain("&lt;script&gt;");
  expect(offlineTable("<h1>Title</h1><p>Text</p><ul><li>A</li></ul><table><tr><td><strong><em>10</em></strong></td></tr></table>")).toContain("<em>10</em>");
  for (const html of ["<p onclick='x'>x</p>", "<h1>Title</p>", "<p><script>1</script></p>", "<script>1</script>", "<table onclick='x'></table>", "<img src='https://example.org'>"]) {
    expect(offlineTable(html)).toBe("");
  }
});

function presentation(revision: string, can_edit = true) {
  return { session_instance: "one", document: { key, revision, body: { kind: "sheet", rows: ["r"], columns: ["c"], cells: {} } }, can_edit };
}
function fake(invokeOnConnection: (method: string, params: any) => Promise<unknown>): PanelSdk {
  return { invokeOnConnection, active: () => true, workspaceGeneration: () => 1,
    workspaceViews: () => [{ id: "sheet", status: "enabled", permissions: ["workbench.create", "workbench.apply"] }],
    connection: () => ({ subject: "a", endpoint: "ipc", state: "connected", workspace_v1: true }) } as unknown as PanelSdk;
}

test("sheet selection retains only committed input for its current owner", async () => {
  const memory: SheetMemory = { staged: [] };
  const sdk = fake(async () => presentation("1"));
  sdk.sheetMemory = () => memory;
  const first = createDraft(sdk, key);
  await first.recover(); first.select("r", "c");
  const input = cellInput("", first.setSelectionNote);
  input.change("Review");
  input.composition(true); input.change("Reviewzhong");
  const second = createDraft(sdk, key);
  await second.recover();
  expect(second.selectionNote()).toBe("Review");
  input.composition(false);
  first.select("other", "c");
  first.setAnchor(["r", "c"]);
  const third = createDraft(sdk, key);
  await third.recover();
  expect(third.selected()).toEqual(["r", "c"]);
  expect(third.anchor()).toBe(undefined);
  expect(third.selectionNote()).toBe("Review");
  third.setSelectionNote("");
  const last = createDraft(sdk, key);
  await last.recover();
  expect(last.selectionNote()).toBe("");
});

test("sheet selection never restores an unconfirmed single cell on a new revision", async () => {
  const memory: SheetMemory = { staged: [] };
  let revision = "1";
  const sdk = fake(async () => presentation(revision));
  sdk.sheetMemory = () => memory;
  const first = createDraft(sdk, key);
  await first.recover(); first.select("r", "c");
  first.setSelectionNote("Review");
  revision = "2";
  await first.recover();
  expect(first.selectionRevision()).toBe("1");
  first.setSelectionNote("Edited before confirmation");
  const reopened = createDraft(sdk, key);
  await reopened.recover();
  expect(reopened.selected()).toBe(undefined);
  expect(reopened.selectionNote()).toBe("");
});

test("sheet selection clears on loss of apply and cannot be revived by a later grant", async () => {
  const memory: SheetMemory = { staged: [] };
  const sdk = fake(async () => presentation("1"));
  sdk.sheetMemory = () => memory;
  const editableViews = sdk.workspaceViews;
  const first = createDraft(sdk, key);
  await first.recover(); first.select("r", "c");
  first.setAnchor(first.selected()); first.setSelectionNote("Review");
  sdk.workspaceViews = () => editableViews().map(view => ({ ...view, permissions: [] }));
  const readOnly = createDraft(sdk, key);
  await readOnly.recover();
  expect(readOnly.selected()).toBe(undefined);
  expect(readOnly.selectionNote()).toBe("");
  sdk.workspaceViews = editableViews;
  const restored = createDraft(sdk, key);
  await restored.recover();
  expect(restored.anchor()).toBe(undefined);
  expect(restored.selectionNote()).toBe("");
});

test("sheet selection keeps a confirmed single cell and drops a discarded range", async () => {
  let revision = "1";
  const sdk = fake(async (method, params) => {
    if (method === "workbench.get") return presentation(revision);
    if (revision === "2") throw { code: -32602 };
    revision = "2";
    return { key, revision, request_id: params.edit.request_id };
  });
  const draft = createDraft(sdk, key);
  await draft.recover(); draft.select("r", "c");
  draft.setSelectionNote("Review");
  draft.stage([op("first")]); await draft.flush();
  expect(draft.selectionRevision()).toBe("2");
  expect(draft.selected()).toEqual(["r", "c"]);
  expect(draft.selectionNote()).toBe("Review");
  draft.setAnchor(draft.selected());
  draft.setSelectionNote("Check");
  draft.stage([op("next")]); await draft.flush();
  expect(draft.status()).toBe("rejected");
  draft.resolve(false);
  expect(draft.anchor()).toBe(undefined);
  expect(draft.selectionNote()).toBe("");
});

for (const latest of ["2", "3"]) test(`sheet selection range saved at v2 with readback v${latest}`, async () => {
  let revision = "1";
  const sdk = fake(async (method, params) => {
    if (method === "workbench.get") return presentation(revision);
    revision = latest;
    return { key, revision: "2", request_id: params.edit.request_id };
  });
  const memory: SheetMemory = { staged: [] };
  sdk.sheetMemory = () => memory;
  const draft = createDraft(sdk, key);
  await draft.recover(); draft.select("r", "c");
  draft.setAnchor(draft.selected());
  draft.setSelectionNote("Review");
  draft.stage([op("first")]); await draft.flush();
  expect(draft.document()?.revision).toBe(latest);
  expect(draft.anchor()).toBe(undefined);
  expect(draft.selectionNote()).toBe("");
  expect(draft.selectionRevision()).toBe(latest === "2" ? "2" : undefined);
  const reopened = createDraft(sdk, key);
  await reopened.recover();
  expect(reopened.anchor()).toBe(undefined);
  expect(reopened.selectionNote()).toBe("");
});

test("same sheet reopen ignores a replacement memory and preserves its pending recovery", async () => {
  const original: SheetMemory = { staged: [] };
  let memory = original, reads = 0;
  const sdk = fake(async () => {
    if (++reads === 2) memory = { instance: "one", staged: [op("other draft")], base: "1" };
    return presentation(String(reads));
  });
  sdk.sheetMemory = () => memory;
  const draft = createDraft(sdk, key, "project");
  await draft.recover(false);
  expect(draft.ownsMemory("other project")).toBe(false);
  await draft.reopen(() => draft.ownsMemory("project"));
  expect(reads).toBe(2);
  expect(draft.document()?.revision).toBe("1");
  expect(draft.ownsMemory("project")).toBe(false);
  expect(memory.staged).toEqual([op("other draft")]);
  expect(memory.owner).toBe(undefined);
});

test("conflict keeps local input until explicit reapply, external edits expire undo", async () => {
  let revision = 1;
  let text = "initial";
  const ids: string[] = [];
  const sdk = fake(async (method, params) => {
    if (method === "workbench.apply") {
      ids.push(params.edit.request_id);
      if (params.edit.base_revision !== String(revision)) throw { code: -32031 };
      text = params.edit.ops[0].text;
      return { key, request_id: params.edit.request_id, revision: String(++revision) };
    }
    const value = presentation(String(revision));
    value.document.body.cells = { r: { c: text } };
    return value;
  });
  const draft = createDraft(sdk, key);
  await draft.recover();
  draft.stage([op("mine")]);
  revision++; text = "theirs";
  await draft.flush();
  expect(draft.status()).toBe("conflict");
  expect(draft.text("r", "c")).toBe("mine");
  expect((draft.document()?.body as Grid).cells.r.c).toBe("theirs");
  expect(ids.length).toBe(1);
  draft.resolve(true);
  await draft.flush();
  expect(text).toBe("mine");
  await draft.undo();
  expect(text).toBe("theirs");
  await draft.redo();
  expect(text).toBe("mine");
  expect(new Set(ids).size).toBe(4);
  expect(revision).toBe(5);
  revision++; text = "external";
  await draft.recover();
  expect(draft.canUndo()).toBe(false);
  expect(draft.canRedo()).toBe(false);
});

test("busy apply and receipt preserve pending input until authorization is denied", async () => {
  const calls: string[] = [];
  let code = -32099;
  const sdk = fake(async method => {
    calls.push(method);
    if (method === "workbench.get") return presentation("1");
    throw { code };
  });
  const draft = createDraft(sdk, key);
  await draft.recover();
  draft.stage([op("keep")]);
  await draft.flush();
  await draft.recover();
  expect(calls).toEqual(["workbench.get", "workbench.apply", "workbench.receipt"]);
  expect(draft.status()).toBe("unknown");
  expect(draft.local()).toEqual([]);
  expect(draft.document()).toBe(null);
  code = -32009;
  await draft.recover();
  expect(draft.status()).toBe("denied");
  expect(draft.local()).toEqual([]);
  expect(draft.document()).toBe(null);
  expect(draft.writable()).toBe(false);
});

test("account change invalidates pending editor and revoked read clears content", async () => {
  let granted = true;
  const sdk = fake(async () => { if (!granted) throw { code: -32009 }; return presentation("1"); });
  const draft = createDraft(sdk, key);
  await draft.recover();
  granted = false;
  await draft.recover();
  expect(draft.document()).toBe(null);
  expect(draft.writable()).toBe(false);
  granted = true;
  await draft.recover();
  const old = sdk.connection();
  sdk.connection = () => ({ ...old, subject: "other" });
  draft.stage([op("old account")]);
  expect(draft.local()).toEqual([]);
  expect(draft.writable()).toBe(false);
});

const declaration = {
  descriptor: { key: { plugin_id: "aleph", tab_id: "sheet" }, icon: "sheet", label: "sheet", order: 8, entry: "./workspace/sheet",
    api_major: 1, trust: "verified", permissions: ["workbench.create", "workbench.apply"], status: "enabled", status_detail: null, slot: "workspace", view_id: "sheet",
    renderer: "native", document_kind: "sheet", accepts: ["sheet"], capability: "sheet", availability: "session", context: ["session", "project"] },
  origin: "builtin", plugin_version: "1.0.0", asset_integrity: null, public_base: "./workspace/", source_revision: 1,
};
for (const { width, resume, replace } of [
  { width: 1300, resume: undefined, replace: false },
  ...[true, false].map(replace => ({ width: 540, resume: undefined, replace })),
  ...["mounted replacement", "manual early", "manual late", "manual error", "manual stale", "manual higher", "manual unversioned", "manual first failure", "restore early", "restore late",
    "submit", "type", "paste", "remote edit"].map(resume => ({ width: 1300, resume, replace: false })),
]) test(!resume ? `native sheet from chat at ${width}${replace ? " after replacement" : ""}`
  : resume === "mounted replacement" ? "native sheet retires the focused cell when its instance changes"
  : /^(manual|restore) /.test(resume) ? `native sheet coalesces same-key notifications during ${resume}`
  : `native sheet submits restored B1 then A1 via ${resume}`, async () => {
  const endpoint = "https://aleph.test";
  const subject = "0123456789abcdef0123456789abcdef";
  let revision = 1;
  let doc: ReturnType<typeof presentation>["document"] | undefined;
  const sends: { session_key: string; message: unknown }[] = [];
  const writes: string[] = [];
  const bases: string[] = [];
  let instance = "one";
  let supplement: "error" | "stale" | undefined;
  const racing = resume?.startsWith("manual") || resume?.startsWith("restore");
  let denied = false;
  let checking: Promise<void> | undefined;
  let reads = 0;
  const batches: unknown[][] = [];
  let attempted = 0;
  const app = await open("../../App.tsx", { platform: "macos", width, height: 800,
    storage: { [`aleph.panel.layout.v1:${endpoint}:${subject}`]: JSON.stringify({ version: 1, order: [], hidden: [], active: { plugin_id: "aleph", tab_id: "overview" } }) },
    host: { handlers: {
      "aleph.connection": () => ({ state: "connected", endpoint, subject, pairing: false, workspace_v1: true }),
      "aleph.rpc": ({ method, params }: { method: string; params: any }) => {
        const ok = (result: unknown) => ({ result });
        switch (method) {
          case "panel.capabilities.snapshot": return ok({ revision: 1, declarations: [declaration], project_context: { project_id: null, generation: 0 } });
          case "agents.list": return ok({ agents: [{ id: "main", name: "Main Agent" }], default_id: "main" });
          case "sessions.directory": return ok({ state: "default", revision: 0 });
          case "sessions.list": return ok({ sessions: [{ key: "s", label: "Sheet room", message_count: 1 }], count: 1 });
          case "chat.history": return ok({ session_key: "s", messages: [{ role: "assistant", content: "Sheet ready", timestamp: "t0" }], total: 1, active_run: racing ? "run" : null });
          case "chat.send": sends.push(params); return ok({ session_key: "s", run_id: "follow-up" });
          case "workbench.list": return ok({ session_instance: instance, keys: doc ? [doc.key] : [] });
          case "workbench.create":
            if (params.session_instance !== instance) return { error: { code: -32602, message: "Missing instance" } };
            doc = { ...params.document, revision: "1" }; return ok({ key: doc?.key, revision: "1", request_id: params.request_id });
          case "workbench.receipt": return ok(null);
          case "workbench.get": {
            reads++;
            if (supplement === "error") {
              const failed = { error: { code: -32000, message: "Read failed" } };
              return checking ? checking.then(() => failed) : failed;
            }
            if (supplement === "stale") {
              const stale = ok({ session_instance: instance, document: { ...doc, revision: "1" }, can_edit: true });
              return checking ? checking.then(() => stale) : stale;
            }
            const response = denied ? { error: { code: -32008, message: "Denied" } } : ok({ session_instance: instance, document: doc, can_edit: true, preview_html: params.presentation === "preview" ? "<table><tr><td>中国</td></tr></table>" : undefined });
            return checking ? checking.then(() => response) : response;
          }
          case "workbench.apply": {
            if (params.session_instance !== instance) return { error: { code: -32602, message: "Missing instance" } };
            if (++attempted === 1 && !resume) return { error: { code: width === 1300 ? -32602 : -32000, message: "Failed" } };
            const edit = params.edit;
            if (edit.ops[0].op !== "set_cell") {
              batches.push(edit.ops);
              const body: Grid = JSON.parse(JSON.stringify(doc!.body));
              for (const action of edit.ops as Op[]) {
                if ("id" in action) {
                  const row = action.op.endsWith("row");
                  const axis = row ? body.rows : body.columns;
                  if ("index" in action) axis.splice(action.index, 0, action.id);
                  else {
                    axis.splice(axis.indexOf(action.id), 1);
                    for (const map of [body.cells, body.styles, body.sources]) if (map) {
                      if (row) delete map[action.id];
                      else for (const line of Object.values(map)) delete line[action.id];
                    }
                  }
                } else if (action.op === "set_style") {
                  ((body.styles ??= {})[action.row_id] ??= {})[action.column_id] = action.style;
                } else if (action.op === "paste") {
                  action.values.forEach((line, i) => line.forEach((v, j) => {
                    const r = body.rows[body.rows.indexOf(action.row_id) + i];
                    const c = body.columns[body.columns.indexOf(action.column_id) + j];
                    if (typeof v === "string") { if (body.sources?.[r]) delete body.sources[r][c]; }
                    else ((body.sources ??= {})[r] ??= {})[c] = v;
                    (body.cells[r] ??= {})[c] = typeof v === "string" ? v : "number" in v ? v.number : v.formula === "=3+5" ? "8" : "10";
                  }));
                }
              }
              doc = { ...doc!, revision: String(++revision), body };
              return ok({ key: doc.key, request_id: edit.request_id, revision: doc.revision });
            }
            const { column_id, text } = edit.ops[0];
            bases.push(edit.base_revision);
            writes.push(text);
            const cells = { "1": { ...(doc!.body as Grid).cells["1"], [column_id]: text } };
            doc = { ...doc!, revision: String(++revision), body: { ...doc!.body, cells } };
            return ok({ key: doc.key, request_id: edit.request_id, revision: doc.revision });
          }
        }
        return { error: { code: -32601, message: "Unavailable" } };
      },
    } } });
  await app.waitUntil(() => app.shows("Dashboard menu") || app.shows("label:Open sessions"));
  if (app.shows("Dashboard menu")) await app.press("Dashboard menu");
  await app.press("label:Open sessions");
  await app.press("label:Open chat Sheet room");
  await app.waitFor("Sheet ready");
  await openChatView(app, "Sheets");
  await app.press("New sheet");
  await app.waitFor("label:A 1");
  const connected = { state: "connected", endpoint, subject, pairing: false, workspace_v1: true };
  const changed = (version: string | null = doc!.revision) => app.host.send("aleph.event", { topic: "workbench.changed", data: {
    session_key: "s", kind: "sheet", id: doc!.key.id, revision: version ?? undefined, run_id: "run",
  } });
  function advance() {
    doc = { ...doc!, revision: String(++revision), body: { ...doc!.body, cells: { "1": { A: "fresh" } } } };
  }
  if (resume === "mounted replacement") {
    await app.press("Pin");
    await app.type("label:A 1", "private");
    instance = "recreated";
    advance();
    await changed();
    await app.waitUntil(() => !app.shows("label:A 1") || app.shows("Saved v2"));
    expect(app.shows("label:A 1")).toBe(false);
    expect(app.shows("Unpin")).toBe(false);
    expect(attempted).toBe(0);
    await openChatView(app, "Sheets");
    await app.press(doc!.key.id);
    await app.waitFor("label:A 1");
    expect(app.shows("Unpin")).toBe(false);
    await app.type("label:B 1", "new");
    expect(app.value("label:A 1")).toBe("fresh");
    expect(attempted).toBe(0);
    return;
  }
  async function reconnect() {
    const before = reads;
    let release!: () => void;
    checking = new Promise<void>(resolve => { release = resolve; });
    if (resume?.startsWith("manual")) {
      await app.press("All sheets");
      if (resume === "manual first failure") supplement = "error";
      await app.press(doc!.key.id);
    } else {
      await app.host.send("aleph.connection", { ...connected, state: "disconnected", subject: null });
      await app.host.send("aleph.connection", connected);
    }
    await app.waitUntil(() => app.shows("Dashboard menu") || app.shows("label:Open sessions") || app.shows("Sheet ready"));
    if (!app.shows("Sheet ready")) {
      if (app.shows("Dashboard menu")) await app.press("Dashboard menu");
      if (!app.shows("label:Open chat Sheet room")) await app.press("label:Open sessions");
      await app.press("label:Open chat Sheet room");
      await app.waitFor("Sheet ready");
    }
    await app.waitUntil(() => reads > before);
    expect(app.shows("label:A 1")).toBe(false);
    if (racing) {
      advance();
      let releaseOther!: () => void;
      checking = resume?.endsWith("early") ? undefined : new Promise<void>(resolve => { releaseOther = resolve; });
      await changed();
      const concurrent = reads - before;
      const initialFailure = resume === "manual first failure";
      if (initialFailure || resume === "manual higher" || resume === "manual unversioned") {
        if (resume !== "manual higher") {
          await changed("3");
          await changed(null);
        }
        supplement = "stale";
        release();
        if (!initialFailure) {
          await app.waitUntil(() => reads - before === 2);
          if (resume === "manual higher") await changed("3");
        }
        checking = undefined;
        releaseOther();
        await app.waitFor("Cannot open this resource");
        const failedReads = initialFailure ? 1 : 2;
        expect(reads - before).toBe(failedReads);
        supplement = "error";
        await app.press("Retry");
        await app.waitUntil(() => reads - before === failedReads + 1);
        supplement = undefined;
        await app.press("Retry");
        await app.waitUntil(() => reads - before === failedReads + 2);
        expect(app.shows("label:A 1")).toBe(false);
        expect(app.shows("Cannot open this resource")).toBe(true);
        advance();
        await app.press("Retry");
        await app.waitFor("Saved v3");
        expect(reads - before).toBe(failedReads + 3);
        expect(attempted).toBe(0);
        return;
      }
      if (resume === "manual error") supplement = "error";
      if (resume === "manual stale") supplement = "stale";
      checking = undefined;
      release();
      releaseOther?.();
      expect(concurrent).toBe(1);
      const retry = !!supplement;
      if (retry) {
        await app.waitUntil(() => app.shows("Cannot open this resource") || app.shows("label:A 1"));
        expect(app.shows("label:A 1")).toBe(false);
        expect(reads - before).toBe(2);
        if (supplement === "stale") {
          await app.press("Retry");
          await app.waitUntil(() => reads - before === 3);
          expect(app.shows("label:A 1")).toBe(false);
        }
        supplement = undefined;
        await app.press("Retry");
      }
      await app.waitFor("Saved v2");
      await app.waitFor("label:A 1");
      expect(reads - before).toBe(resume === "manual stale" ? 4 : retry ? 3 : 2);
      expect(app.value("label:A 1")).toBe("fresh");
      expect(attempted).toBe(0);
      expect(app.shows("Cannot open this resource")).toBe(false);
      return;
    }
    checking = undefined;
    release();
    if (denied || instance === "recreated") {
      await app.waitFor("Cannot open this resource");
      expect(app.shows("label:A 1")).toBe(false);
      await openChatView(app, "Sheets");
      denied = false;
      await app.press(doc!.key.id);
    }
    await app.waitFor("label:A 1");
  }
  if (racing) { await reconnect(); return; }
  if (width === 1300) {
    await app.press("Pin");
    await app.type("label:A 1", "unsaved");
    await reconnect();
    expect(app.shows("Unpin")).toBe(true);
    await app.press("Follow");
    expect(app.shows("Pin")).toBe(true);
    await app.type("label:B 1", "second");
    await reconnect();
    expect(app.value("label:B 1")).toBe("second");
    expect(app.value("label:A 1")).toBe("unsaved");
    if (resume) {
      expect(app.shows("Unsaved v1")).toBe(true);
      await app.compose("label:B 1", "");
      await app.keyboard.press("Enter");
      await app.waitFor("Unsaved v2");
      expect(bases).toEqual(["1"]);
      if (resume === "remote edit") {
        doc = { ...doc!, revision: String(++revision) };
        await app.host.send("aleph.event", { topic: "workbench.changed", data: { session_key: "s", kind: "sheet", id: doc.key.id, revision: doc.revision } });
        await app.waitFor("Conflict · remote version v3");
        expect(app.shows("Copy draft")).toBe(true);
        expect(bases).toEqual(["1"]);
        return;
      }
      if (resume === "paste") await app.paste("label:A 1", { text: "pasted" });
      else {
        if (resume === "type") await app.type("label:A 1", "continued");
        else await app.compose("label:A 1", "");
        await app.keyboard.press("Enter");
      }
      expect(bases).toEqual(["1", "2"]);
      await app.waitFor("Saved v3");
      const final = resume === "paste" ? "pasted" : resume === "type" ? "continued" : "unsaved";
      expect(writes).toEqual(["second", final]);
      expect(app.value("label:A 1")).toBe(final);
      expect(app.value("label:B 1")).toBe("second");
      return;
    }
    await app.compose("label:B 1", "");
    await app.keyboard.press("Escape");
    await reconnect();
    expect(app.value("label:B 1")).toBe("");
    expect(app.shows("Unsaved v1")).toBe(true);
    expect(app.value("label:A 1")).toBe("unsaved");
    expect(attempted).toBe(0);
    await app.compose("label:A 1", "");
    await app.keyboard.press("Escape");
    expect(app.value("label:A 1")).toBe("");
    expect(app.shows("Saved v1")).toBe(true);
  }
  await app.compose("label:A 1", "zhong");
  expect(writes.length).toBe(0);
  await app.compose("label:A 1", "");
  expect(writes.length).toBe(0);
  await app.paste("label:A 1", { text: "old" });
  await app.waitFor("Discard");
  await app.press("id:workspace-close");
  if (replace) instance = "recreated";
  await app.press("label:Open workspace");
  if (replace) {
    await app.waitFor("label:A 1");
    expect(app.shows("Copy draft")).toBe(false);
    expect(app.value("label:A 1")).toBe("");
  } else {
    await app.waitFor("Copy draft");
    expect(app.value("label:A 1")).toBe("old");
    await app.press("Discard");
  }
  expect(attempted).toBe(1);
  await app.waitFor("Saved v1");
  expect(app.value("label:A 1")).toBe("");
  await app.paste("label:A 1", { text: "中国" });
  await app.waitFor("Saved v2");
  expect(writes).toEqual(["中国"]);
  if (width === 1300) {
    await app.press("Undo");
    await app.waitFor("Saved v3");
    expect(app.value("label:A 1")).toBe("");
    await app.press("Redo");
    await app.waitFor("Saved v4");
    expect(app.value("label:A 1")).toBe("中国");
    await app.type("label:B 1", "=3+5");
    await app.keyboard.press("Escape");
    await app.compose("label:A 1", "");
    expect(batches.length).toBe(0);
    expect(app.value("label:B 1")).toBe("");
    await app.paste("label:A 1", { text: "2\t=SUM(A1:A2)*2\r\n3\t\r\n" });
    await app.waitFor("Saved v5");
    expect(batches).toEqual([[{ op: "paste", row_id: "1", column_id: "A", values: [[{ number: "2" }, { formula: "=SUM(A1:A2)*2" }], [{ number: "3" }, ""]] }]]);
    expect(app.value("label:B 1")).toBe("10");
    await app.press("Undo");
    await app.waitFor("Saved v6");
    expect(batches[1]).toEqual([{ op: "paste", row_id: "1", column_id: "A", values: [["中国", ""], ["", ""]] }]);
    await app.compose("label:A 1", "");
    await app.press("Extend selection");
    await app.compose("label:B 2", "");
    await app.waitFor("A1:B2");
    await app.press("Bold");
    await app.waitFor("Saved v7");
    expect(batches[2].length).toBe(4);
    await app.compose("label:A 1", "");
    await app.keyboard.press("ArrowRight");
    await app.waitFor("B 1");
    await app.press("Insert row");
    await app.waitFor("Saved v8");
    expect(batches[3][0]).toMatchObject({ op: "insert_row", index: 0 });
    await app.press("Insert column");
    await app.waitFor("Saved v9");
    expect(batches[4][0]).toMatchObject({ op: "insert_column", index: 1 });
    await app.press("Delete row");
    await app.waitFor("Saved v10");
    expect(batches[5]).toEqual([{ op: "delete_row", id: "1" }]);
    expect(app.shows("label:Selection note")).toBe(false);
    await app.compose("label:C 1", "");
    await app.press("Delete column");
    await app.waitFor("Saved v11");
    expect(batches[6]).toEqual([{ op: "delete_column", id: "B" }]);
    expect(app.shows("label:Selection note")).toBe(false);
    for (let rev = 12; rev <= 15; rev++) {
      await app.press("Undo"); await app.waitFor(`Saved v${rev}`);
    }
    expect(doc!.body.rows[0]).toBe("1");
    expect(doc!.body.columns[1]).toBe("B");
    expect((doc!.body as Grid).styles?.["1"]?.B.bold).toBe(true);
    expect(app.value("label:A 1")).toBe("中国");
    await app.type("label:C 1", "=3+5");
    await app.keyboard.press("Enter");
    await app.waitFor("Saved v16");
    expect(batches[11]).toEqual([{ op: "paste", row_id: "1", column_id: "C", values: [[{ formula: "=3+5" }]] }]);
    await app.compose("label:A 1", "");
  }
  const beforePreview = String(revision);
  await app.press("HTML preview");
  await app.waitFor(`HTML · v${beforePreview}`);
  await app.press("Back to sheet");
  await app.press("id:workspace-close");
  await app.press("label:Open workspace");
  await app.waitFor("label:A 1");
  expect(app.value("label:A 1")).toBe("中国");
  await app.type("label:Selection note", "Review");
  if (width === 540) {
    doc = { ...doc!, revision: String(++revision) };
    await app.host.send("aleph.event", { topic: "workbench.changed", data: { session_key: "s", kind: "sheet", id: doc.key.id, revision: doc.revision } });
    await app.waitFor("Saved v3");
    await app.press("Return selection to chat");
    await app.waitFor("Sheet changed. Refresh selection.");
    await app.compose("label:A 1", "");
  }
  await app.press("Return selection to chat");
  await app.waitFor("label:Message");
  expect(app.value("label:Message")).toBe("Review");
  await app.waitFor(`Sheet · ${doc!.key.id.length > 20 ? doc!.key.id.slice(-8) : doc!.key.id} · A 1 · v${revision}`);
  expect(sends).toHaveLength(0);
  if (width === 540) {
    await app.type("label:Message", " more");
    await app.press("Send");
    await app.waitUntil(() => sends.length === 1);
    expect(sends[0].session_key).toBe("s");
    expect(sends[0].message).toEqual({ type: "workspace_feedback", text: "Review more", selection: { version: 1, items: [{
      key: doc!.key, revision: String(revision), session_instance: instance, component: "grid",
      range: { type: "cells", rows: ["1"], columns: ["A"] },
    }] } });
  }
  expect(writes).toEqual(width === 1300 ? ["中国", "", "中国"] : ["中国"]);
  if (width === 1300) {
    await app.press("label:Open workspace");
    await app.waitFor("label:A 1");
    await app.type("label:A 1", "unsubmitted");
    const before = attempted;
    doc = { ...doc!, revision: String(++revision), body: { ...doc!.body, rows: ["new"], cells: {} } };
    await reconnect();
    expect(app.shows("Copy draft")).toBe(true);
    expect(app.enabled("Reapply")).toBe(false);
    instance = "recreated";
    await reconnect();
    expect(app.shows("Copy draft")).toBe(false);
    expect(app.value("label:A 1")).toBe("");
    expect(attempted).toBe(before);
    await app.press("Pin");
    await app.type("label:A 1", "private");
    denied = true;
    await reconnect();
    expect(app.shows("Unpin")).toBe(false);
    expect(app.value("label:A 1")).toBe("");
    expect(attempted).toBe(before);
  }
});

test("unconfirmed request is checked before identical retry, different session stays isolated", async () => {
  const calls: string[] = [];
  const payloads: unknown[] = [];
  const memory: SheetMemory = { staged: [] };
  const sdk = fake(async (method, params) => {
    calls.push(method);
    if (method === "workbench.apply") {
      payloads.push(params.edit);
      if (payloads.length === 1) throw new Error("Disconnected");
      return { key, revision: "2", request_id: params.edit.request_id };
    }
    if (method === "workbench.receipt") return null;
    return presentation(payloads.length === 2 ? "2" : "1");
  });
  sdk.sheetMemory = session => session === key.session ? memory : null;
  const first = createDraft(sdk, key);
  await first.recover();
  first.stage([op("kept")]);
  await first.flush();
  await first.recover(false);
  expect(calls).toEqual(["workbench.get", "workbench.apply", "workbench.receipt", "workbench.get"]);
  expect(first.status()).toBe("unknown");
  expect(first.local()).toEqual([op("kept")]);
  calls.length = 0;
  expect(createDraft(sdk, { ...key, session: "new" }).local()).toEqual([]);
  await createDraft(sdk, key).recover();
  expect(calls).toEqual(["workbench.receipt", "workbench.get", "workbench.apply", "workbench.get"]);
  expect(payloads[1]).toEqual(payloads[0]);
});

test("read-only projection suppresses writes even if document allows edits", async () => {
  const calls: string[] = [];
  const sdk = fake(async method => { calls.push(method); return presentation("3"); });
  const view = sdk.workspaceViews()[0];
  sdk.workspaceViews = () => [{ ...view, permissions: [] }];
  const draft = createDraft(sdk, key);
  await draft.recover();
  draft.stage([op("denied")]);
  await draft.flush();
  expect(draft.editable()).toBe(false);
  expect(calls).toEqual(["workbench.get"]);
});

test("recreated session clears unconfirmed text without replay", async () => {
  const memory: SheetMemory = { staged: [] };
  let instance = "old";
  const writes: string[] = [];
  const sdk = fake(async (method, params) => {
    if (method === "workbench.receipt") return null;
    if (method === "workbench.apply") {
      writes.push(params.session_instance);
      throw new Error("Disconnected");
    }
    return { ...presentation("1"), session_instance: instance };
  });
  sdk.sheetMemory = () => memory;
  const first = createDraft(sdk, key);
  await first.recover();
  first.stage([op("old text")]);
  await first.flush();
  instance = "new";
  const replacement = createDraft(sdk, key);
  await replacement.recover();
  await replacement.recover();
  replacement.resolve(true);
  expect(writes).toEqual(["old"]);
  expect(replacement.status()).toBe("saved");
  expect(memory.pending).toBe(undefined);
  expect(replacement.local()).toEqual([]);
});

test("notification read drains input confirmed while get is delayed", async () => {
  let release!: () => void;
  const wait = new Promise<void>(resolve => { release = resolve; });
  let reads = 0;
  const writes: string[] = [];
  const sdk = fake(async (method, params) => {
    if (method === "workbench.apply") {
      writes.push(params.edit.ops[0].text);
      return { key, revision: "2", request_id: params.edit.request_id };
    }
    if (++reads === 2) await wait;
    return presentation(writes.length ? "2" : "1");
  });
  const draft = createDraft(sdk, key);
  await draft.recover();
  const reading = draft.recover(false);
  draft.stage([op("confirmed")]);
  const pending = draft.flush();
  const status = draft.status();
  release();
  await reading;
  expect(writes).toEqual(["confirmed"]);
  expect(status).toBe("saving");
  expect((await pending)?.revision).toBe("2");
  expect(draft.status()).toBe("saved");
});

for (const code of [-32602, 0]) test(`discard failed draft after ${code}`, async () => {
  let writes = 0;
  const memory: SheetMemory = { staged: [] };
  const sdk = fake(async method => {
    if (method === "workbench.apply") { writes++; throw { code }; }
    if (method === "workbench.receipt") return null;
    return presentation("1");
  });
  sdk.sheetMemory = () => memory;
  let draft = createDraft(sdk, key);
  await draft.recover();
  draft.stage([op("invalid")]);
  await draft.flush();
  if (code) {
    draft = createDraft(sdk, key);
    await draft.recover();
    await draft.recover(false);
    expect(draft.status()).toBe("rejected");
  }
  expect(draft.local()).toEqual([op("invalid")]);
  draft.resolve(false);
  await draft.recover();
  expect(draft.local()).toEqual([]);
  expect(writes).toBe(1);
});

for (const delayed of [false, true]) test(`rejected input uses a fresh request ${delayed ? "during notification read" : "on correction"}`, async () => {
  let release!: () => void;
  const wait = new Promise<void>(resolve => { release = resolve; });
  let reads = 0;
  const writes: { request_id: string; ops: { text: string }[] }[] = [];
  const sdk = fake(async (method, params) => {
    if (method === "workbench.apply") {
      writes.push(params.edit);
      if (writes.length === 1) throw { code: -32602 };
      return { key, request_id: params.edit.request_id, revision: "2" };
    }
    if (++reads === 2 && delayed) await wait;
    return presentation(writes.length === 2 ? "2" : "1");
  });
  const draft = createDraft(sdk, key);
  await draft.recover();
  draft.stage([op("too long")]);
  await draft.flush();
  expect(draft.status()).toBe("rejected");
  expect(draft.writable()).toBe(true);
  const reading = delayed ? draft.recover(false) : undefined;
  if (delayed) expect(reads).toBe(2);
  draft.stage([op("ok")]);
  const saving = draft.flush();
  release();
  await reading;
  await saving;
  expect(writes.map(edit => edit.ops[0].text)).toEqual(["too long", "ok"]);
  expect(new Set(writes.map(edit => edit.request_id)).size).toBe(2);
  expect(draft.status()).toBe("saved");
});

test("missing instance hides old text and cannot replay", async () => {
  const memory: SheetMemory = { staged: [op("retained")], base: "1", instance: "before" };
  const calls: string[] = [];
  const sdk = fake(async method => {
    calls.push(method);
    return { ...presentation("1"), session_instance: undefined };
  });
  sdk.sheetMemory = () => memory;
  const draft = createDraft(sdk, key);
  await draft.recover();
  expect(draft.document()).toBe(null);
  expect(draft.status()).toBe("unknown");
  expect(draft.local()).toEqual([]);
  expect(memory.staged).toEqual([op("retained")]);
  expect(draft.writable()).toBe(false);
  expect(calls).toEqual(["workbench.get"]);
});

test("delete column undo restores typed input, styles and affected formula in one edit", async () => {
  let revision = 1;
  const writes: unknown[][] = [];
  const sdk = fake(async (method, params) => {
    if (method === "workbench.apply") {
      writes.push(params.edit.ops);
      return { key, request_id: params.edit.request_id, revision: String(++revision) };
    }
    const result = presentation(String(revision));
    result.document.body = revision === 2
      ? { kind: "sheet", rows: ["r"], columns: ["b"], cells: { r: { b: "#REF!" } } }
      : { ...result.document.body, columns: ["a", "b"], cells: { r: { a: "2", b: "4" } },
        ...{ sources: { r: { a: { number: "2" }, b: { formula: "=A1*2" } } }, styles: { r: { a: { bold: true, italic: false } } } } };
    return result;
  });
  const draft = createDraft(sdk, key);
  await draft.recover(); draft.select("r", "a");
  draft.stage([{ op: "delete_column", id: "a" }]); await draft.flush();
  expect(draft.selected()).toBe(undefined);
  await draft.undo();
  expect(writes[1]).toEqual([{ op: "insert_column", id: "a", index: 0 },
    { op: "paste", row_id: "r", column_id: "a", values: [[{ number: "2" }, { formula: "=A1*2" }]] },
    { op: "set_style", row_id: "r", column_id: "a", style: { bold: true, italic: false } }]);
  await draft.redo();
  expect(writes[2]).toEqual(writes[0]);
});

test("invalid formula correction replaces the rejected paste", async () => {
  const writes: unknown[][] = [];
  const sdk = fake(async (method, params) => {
    if (method === "workbench.apply") {
      writes.push(params.edit.ops);
      if (writes.length === 1) throw { code: -32602 };
      return { key, request_id: params.edit.request_id, revision: "2" };
    }
    return presentation(writes.length < 2 ? "1" : "2");
  });
  const draft = createDraft(sdk, key);
  await draft.recover();
  const paste = (formula: string) => ({ op: "paste" as const, row_id: "r", column_id: "c", values: [[{ formula }]] });
  draft.stage([paste("=unknown()")]); await draft.flush();
  draft.stage([paste("=2+2")]); await draft.flush();
  expect(writes[1]).toEqual([paste("=2+2")]);
});

for (const column_id of ["c", "d"]) test(`pending matrix paste preserves old text typed again at ${column_id}`, async () => {
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  const writes: unknown[][] = [];
  const draft = createDraft(fake(async (method, params) => {
    if (method === "workbench.apply") {
      writes.push(params.edit.ops);
      if (writes.length === 1) await gate;
      return { key, request_id: params.edit.request_id, revision: String(writes.length + 1) };
    }
    const page = presentation(String(writes.length + 1));
    page.document.body.columns.push("d");
    page.document.body.cells = { r: { c: "old", d: "old" } };
    return page;
  }), key);
  await draft.recover();
  draft.stage([{ op: "paste", row_id: "r", column_id: "c", values: [[{ number: "2" }, { number: "3" }]] }]);
  const pending = draft.flush();
  draft.stage([{ ...op("old"), column_id }]);
  release(); await pending;
  expect(writes[1]).toEqual([{ ...op("old"), column_id }]);
});

for (const matrix of [true, false]) test(`repair rejected formula and preserve other edits, matrix=${matrix}`, async () => {
  const writes: unknown[][] = [];
  const draft = createDraft(fake(async (method, params) => {
    if (method === "workbench.apply") {
      writes.push(params.edit.ops);
      if (JSON.stringify(params.edit.ops).includes("=bad()")) throw { code: -32602 };
      return { key, request_id: params.edit.request_id, revision: "2" };
    }
    const page = presentation(writes.length && !JSON.stringify(writes.at(-1)).includes("=bad()") ? "2" : "1");
    page.document.body.columns.push("d", "e");
    return page;
  }), key);
  await draft.recover();
  const bad = { formula: "=bad()" };
  draft.stage([{ op: "paste", row_id: "r", column_id: "c", values: [matrix ? ["keep", bad] : [bad]] }]);
  await draft.flush(); expect(draft.status()).toBe("rejected");
  draft.stage([{ ...op("other"), column_id: "e" }]); await draft.flush();
  draft.stage([{ op: "paste", row_id: "r", column_id: matrix ? "d" : "c", values: [[{ formula: "=2+2" }]] }]);
  await draft.flush();
  expect(draft.status()).toBe("saved");
  expect(JSON.stringify(writes.at(-1))).toContain("other");
  if (matrix) expect(JSON.stringify(writes.at(-1))).toContain("keep");
  expect(JSON.stringify(writes.at(-1))).toContain("=2+2");
});

test("sheet structural edits for Core replay", async () => {
  for (const axis of ["row", "column", "dense"]) {
    const dense = axis === "dense", row = axis === "row";
    const rows = Array.from({ length: dense ? 64 : 2 }, (_, i) => `r${i}`);
    const columns = Array.from({ length: dense ? 256 : 2 }, (_, i) => `c${i}`);
    const writes: Op[][] = [];
    const draft = createDraft(fake(async (method, params) => {
      if (method === "workbench.apply") {
        writes.push(params.edit.ops);
        return { key, request_id: params.edit.request_id, revision: String(writes.length + 1) };
      }
      const changed = writes.length % 2 === 1;
      const page = presentation(String(writes.length + 1));
      const body: Grid = { kind: "sheet", rows: [...rows], columns: [...columns], cells: {}, sources: {}, styles: {} };
      if (changed) {
        if (dense) body.rows.splice(1, 1);
        else (row ? body.rows : body.columns).splice(1, 0, "x");
      }
      if (dense) {
        for (const r of body.rows) {
          body.cells[r] = Object.fromEntries(columns.map(c => [c, "1"]));
          body.sources![r] = Object.fromEntries(columns.map(c => [c, { formula: "=1" }]));
        }
        if (!changed) body.styles = { r1: { c0: { bold: true, italic: true } } };
      } else {
        const end = row ? changed ? "A3" : "A2" : changed ? "C1" : "B1";
        body.sources = { r0: { c0: { number: "2" } }, r1: { c1: { formula: `=SUM(A1:${end})*2` } } };
        body.sources[row ? "r1" : "r0"][row ? "c0" : "c1"] = { number: "3" };
        body.cells = { r0: { c0: "2" }, r1: { c1: "10" } };
        body.cells[row ? "r1" : "r0"][row ? "c0" : "c1"] = "3";
      }
      return { ...page, document: { ...page.document, body } };
    }), key);
    await draft.recover();
    draft.stage([dense ? { op: "delete_row", id: "r1" } : { op: row ? "insert_row" : "insert_column", index: 1, id: "x" }]);
    await draft.flush(); await draft.undo(); await draft.redo(); await draft.undo();
    expect(writes.length).toBe(4);
    expect(writes[1].length < 10).toBe(true);
    expect(JSON.stringify(writes[1])).toContain(dense ? "set_style" : "=SUM(A1:");
    console.log("SHEET_REPLAY", JSON.stringify({ axis, writes }));
  }
});

for (const endpoint of ["desktop-ipc", "https://aleph.test"]) test(`preflight undo bytes on ${endpoint}`, async () => {
  let calls = 0;
  const sdk = fake(async (method, params) => {
    if (method === "workbench.apply") {
      calls++;
      return { key, request_id: params.edit.request_id, revision: String(calls + 1) };
    }
    const page = presentation(String(calls + 1));
    page.document.body.cells = { r: { c: "字".repeat(360000) } };
    return page;
  });
  const state = sdk.connection();
  sdk.connection = () => ({ ...state, endpoint });
  const draft = createDraft(sdk, key);
  await draft.recover();
  draft.stage([{ op: "delete_row", id: "r" }]); await draft.flush();
  expect(calls).toBe(0);
  expect(draft.blocked()).toBe("size");
  draft.resolve(false);
  sdk.connection = () => ({ ...state, endpoint, max_message_bytes: 600000 });
  draft.stage([{ op: "paste", row_id: "r", column_id: "c", values: [["界".repeat(210000)]] }]); await draft.flush();
  expect(calls).toBe(0);
  expect(draft.blocked()).toBe("size");
  expect(draft.status()).toBe("rejected");
});

test("unknown paste is never repaired or replayed before a receipt check", async () => {
  const sent: unknown[] = [];
  const draft = createDraft(fake(async (method, params) => {
    if (method === "workbench.apply") { sent.push(params.edit); throw new Error("lost"); }
    if (method === "workbench.receipt") return null;
    return presentation("1");
  }), key);
  await draft.recover();
  const paste: Op = { op: "paste", row_id: "r", column_id: "c", values: [[{ number: "2" }]] };
  draft.stage([paste]); await draft.flush();
  draft.stage([op("new")]); await draft.flush(); await draft.recover(false);
  expect(draft.local()).toEqual([paste]); expect(sent.length).toBe(1);
  expect(draft.status()).toBe("unknown");
  await draft.recover(); expect(sent[1]).toEqual(sent[0]);
});

test("legacy axes allow literal text but no irreversible structure edits", async () => {
  const row = "字".repeat(43);
  const writes: Op[][] = [];
  const draft = createDraft(fake(async (method, params) => {
    if (method === "workbench.apply") {
      writes.push(params.edit.ops);
      return { key, request_id: params.edit.request_id, revision: "2" };
    }
    const page = presentation(writes.length ? "2" : "1");
    page.document.body.rows = [row];
    page.document.body.cells = { [row]: { c: writes.length ? "=2+2" : "old" } };
    return page;
  }), key);
  await draft.recover();
  draft.stage([{ op: "delete_row", id: row }]); await draft.flush();
  expect(draft.blocked()).toBe("legacy"); expect(writes.length).toBe(0);
  draft.stage([{ ...op("=2+2"), row_id: row }]); await draft.flush();
  expect(writes).toEqual([[{ ...op("=2+2"), row_id: row }]]);
  expect(draft.text(row, "c")).toBe("=2+2");
});

test("sheet structural edits for Core replay preserve queued edits after local rejection", async () => {
  const memory: SheetMemory = { staged: [] };
  const writes: Op[][] = [];
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  const sdk = fake(async (method, params) => {
    if (method === "workbench.apply") {
      writes.push(params.edit.ops);
      expect(params.edit.base_revision).toBe(String(writes.length));
      if (writes.length === 1) await gate;
      return { key, request_id: params.edit.request_id, revision: String(writes.length + 1) };
    }
    expect(method).toBe("workbench.get");
    const page = presentation(String(writes.length + 1));
    page.document.body.columns = ["a", "b", "c"];
    page.document.body.cells = writes.length ? { r: writes.length === 2 ? { a: "first", b: "keep", c: "fixed" } : { a: "first" } } : {};
    return page;
  });
  sdk.sheetMemory = () => memory;
  let draft = createDraft(sdk, key);
  await draft.recover();
  draft.stage([{ ...op("first"), column_id: "a" }]);
  const first = draft.flush();
  const valid = { ...op("keep"), column_id: "b" };
  const large: Op = { op: "paste", row_id: "r", column_id: "c", values: [["字".repeat(360000)]] };
  draft.stage([valid]); draft.stage([large]); release(); await first;
  expect(draft.status()).toBe("rejected"); expect(memory.base).toBe("2");
  expect(draft.local().length).toBe(2); expect(draft.text("r", "b")).toBe("keep");
  draft = createDraft(sdk, key); await draft.recover(); await draft.recover(false); await draft.flush();
  expect(draft.blocked()).toBe("size"); expect(writes.length).toBe(1);
  draft.stage([op("fixed")]); await draft.flush();
  expect(writes[1]).toEqual([valid, op("fixed")]); expect(draft.status()).toBe("saved");
  draft = createDraft(sdk, key); await draft.recover();
  expect(draft.text("r", "b")).toBe("keep"); expect(draft.text("r", "c")).toBe("fixed");
  console.log("SHEET_REPLAY", JSON.stringify({ axis: "queued", writes }));
});

for (const row of [true, false]) test(`sheet structural edits for Core replay append ${row ? "row" : "column"}`, async () => {
  const writes: Op[][] = [];
  const rows = Array.from({ length: 63 }, (_, i) => String(i).padStart(100, "r"));
  const columns = Array.from({ length: row ? 256 : 255 }, (_, i) => `c${i}`);
  const body: Grid = { kind: "sheet", rows, columns, cells: {}, sources: {} };
  for (const r of rows) {
    const filled = columns.filter((_, i) => i % 2 === 0);
    body.cells[r] = Object.fromEntries(filled.map(c => [c, "1"]));
    body.sources![r] = Object.fromEntries(filled.map(c => [c, { formula: "=1" }]));
  }
  body.sources![rows[0]].c2 = { formula: "=a1" };
  body.sources![rows[0]].c4 = { formula: "=sUm ( a01 : a1 )" };
  const sdk = fake(async (method, params) => {
    if (method === "workbench.apply") {
      writes.push(params.edit.ops);
      return { key, request_id: params.edit.request_id, revision: String(writes.length + 1) };
    }
    const grid = { ...body, rows: [...rows], columns: [...columns] };
    if (writes.length === 1) (row ? grid.rows : grid.columns).push("x");
    return { session_instance: "one", can_edit: true, document: { key, revision: String(writes.length + 1), body: grid } };
  });
  const state = sdk.connection();
  sdk.connection = () => ({ ...state, endpoint: "https://aleph.test", max_message_bytes: 1048576 });
  const draft = createDraft(sdk, key); await draft.recover();
  draft.stage([{ op: row ? "insert_row" : "insert_column", index: row ? rows.length : columns.length, id: "x" }]);
  await draft.flush(); expect(writes.length).toBe(1); await draft.undo();
  expect(writes[1]).toEqual([{ op: row ? "delete_row" : "delete_column", id: "x" }]);
  const reopened = createDraft(sdk, key); await reopened.recover();
  expect((reopened.document()?.body as Grid).rows.length).toBe(63);
  expect((reopened.document()?.body as Grid).columns.length).toBe(columns.length);
  console.log("SHEET_REPLAY", JSON.stringify({ axis: row ? "append_row" : "append_column", writes }));
});

test("discarding a blocked structure edit preserves confirmed undo history", async () => {
  const writes: Op[][] = [];
  const sdk = fake(async (method, params) => {
    if (method === "workbench.apply") {
      writes.push(params.edit.ops);
      return { key, request_id: params.edit.request_id, revision: String(writes.length + 1) };
    }
    const page = presentation(String(writes.length + 1));
    page.document.body.columns.push("d");
    page.document.body.cells = { r: { d: "界".repeat(360000), c: writes.length === 1 ? "keep" : "" } };
    return page;
  });
  const draft = createDraft(sdk, key); await draft.recover();
  draft.stage([op("keep")]); await draft.flush();
  draft.stage([{ op: "delete_row", id: "r" }]); await draft.flush();
  expect(draft.status()).toBe("rejected"); expect(writes.length).toBe(1);
  expect(draft.writable()).toBe(false);
  draft.resolve(false); expect(draft.canUndo()).toBe(true); expect(draft.blocked()).toBe(undefined);
  await draft.undo(); expect(writes[1]).toEqual([op("")]);
});

const reportKey = { ...key, kind: "document" as const };
function reportSdk(apply: (ops: any[]) => Promise<void>, initial?: Block[]) {
  let version = 1;
  const blocks = initial ?? [ { kind: "paragraph", id: "p", text: "before" }, ...["g", "h"].map(id => ({ kind: "grid", id, grid: { rows: ["r"], columns: ["c"], cells: {} } })) ];
  const sdk = fake(async (method, params) => {
    if (method === "workbench.apply") {
      await apply(params.edit.ops);
      return { key: reportKey, request_id: params.edit.request_id, revision: String(++version) };
    }
    return { session_instance: "one", can_edit: true, document: { key: reportKey, revision: String(version), body: { kind: "document", blocks: JSON.parse(JSON.stringify(blocks)) } } };
  });
  const view = sdk.workspaceViews()[0];
  sdk.workspaceViews = () => [{ ...view, id: "document" }];
  return sdk;
}
const paragraph = (text: string) => ({ op: "put_block" as const, block: { kind: "paragraph" as const, id: "p", text } });
test("report saves prose and two grids in one revision and undoes together", async () => {
  const batches: any[][] = [];
  const draft = createDraft(reportSdk(async ops => { batches.push(ops); }), reportKey);
  await draft.recover();
  draft.stage([paragraph("after")]);
  draft.grid("g").stage([op("first")]);
  draft.grid("h").stage([op("second")]);
  draft.grid("g").select("r", "c");
  expect(draft.grid("h").selected()).toBe(undefined);
  expect(draft.grid("g").text("r", "c")).toBe("first");
  expect(draft.grid("h").text("r", "c")).toBe("second");
  await draft.flush();
  expect(batches).toEqual([[paragraph("after"), { op:"edit_grid",block_id:"g",edits:[op("first")] }, { op:"edit_grid",block_id:"h",edits:[op("second")] }]]);
  await draft.undo();
  expect(batches[1]).toEqual([{ op:"edit_grid",block_id:"h",edits:[op("")] }, { op:"edit_grid",block_id:"g",edits:[op("")] }, paragraph("before")]);
  expect(draft.document()?.revision).toBe("3");
});


async function openChatView(app: Awaited<ReturnType<typeof open>>, view: string) {
  if (app.shows("label:Open workspace")) await app.press("label:Open workspace");
  if (!app.shows("label:Workspace views")) await app.press("id:workspace-title");
  await app.press(`label:Workspace views >> ${view}`);
}

async function openReport(delay?: Promise<void>, rejectTable = false, files = false, loseImport = false,
  feedback?: { granted: boolean; width?: number; mixed?: boolean; secondReport?: boolean; readOnly?: boolean }) {
  const grant = feedback?.granted, width = feedback?.width ?? 1300;
  let unavailableExport = false;
  const source = { instance: "one", duplicate: false, value: "999" };
  const endpoint = "https://aleph.test", subject = "0123456789abcdef0123456789abcdef";
  const exports: any[] = [];
  let sheetRevision = 0;
  const reportDeclaration = JSON.parse(JSON.stringify(declaration).replaceAll("sheet", "document"));
  reportDeclaration.descriptor.permissions.push("workbench.export", "workbench.import");
  const fileDeclaration = JSON.parse(JSON.stringify(declaration).replaceAll("sheet", "files"));
  Object.assign(fileDeclaration.descriptor, { document_kind: "file", accepts: ["file"], permissions: [] });
  const imports: any[] = [], checks: any[] = [];
  const writes: any[] = [], sends: any[] = [];
  let reads = 0;
  let doc: any, copy: any;
  const app = await open("../../App.tsx", { platform: "macos", width, height: 800,
    storage: { [`aleph.panel.layout.v1:${endpoint}:${subject}`]: JSON.stringify({ version: 1, order: [], hidden: [], active: { plugin_id: "aleph", tab_id: "overview" } }) },
    host: { handlers: {
      "aleph.connection": () => ({ state: "connected", endpoint, subject, pairing: false, workspace_v1: true,
        ...(grant !== undefined && { live_events: true, workspace_selection_v3: true,
          workspace_selection_v3_paragraph: grant, workspace_selection_v3_time: !grant }) }),
      "aleph.rpc": async ({ method, params }: { method: string; params: any }) => {
        const ok = (result: unknown) => ({ result });
        switch (method) {
          case "panel.capabilities.snapshot": return ok({ revision: 1, declarations: files ? [reportDeclaration, declaration, fileDeclaration] : [reportDeclaration, declaration], project_context: { project_id: null, generation: 0 } });
          case "agents.list": return ok({ agents: [{ id: "main", name: "Main Agent" }], default_id: "main" });
          case "sessions.directory": return ok({ state: "default", revision: 0 });
          case "sessions.list": return ok({ sessions: [{ key: "s", label: "Sheet room", message_count: 1 }], count: 1 });
          case "chat.send": sends.push(params); return ok({ session_key: "s", run_id: "feedback" });
          case "chat.history": return ok({ ...(grant !== undefined && { session_instance: "one" }), session_key: "s", messages: [{ role: "assistant", content: "Sheet ready", timestamp: "t0" }], total: 1, active_run: null });
          case "artifacts.summary": return ok({ session_key: "s", items: [
            { id: "source", filename: "report.md", size: 16 }, { id: "published", filename: "report.html", size: 50 }
          ] });
          case "workbench.list": return ok({ session_instance: "one", keys: doc ? [key, doc.key, ...(copy ? [copy.key] : [])] : [key], exports: doc ? Array.from({ length: source.duplicate ? 2 : 1 }, () => ({ artifact_id: "published", key: doc.key, revision: "1" })) : [] });
          case "workbench.receipt":
            checks.push(params);
            return ok(imports.find(r => r.request_id === params.request_id && r.key.id === params.key.id) ? { ...params, revision: "1" } : null);
          case "workbench.import":
            imports.push(params);
            doc = { key: params.key, revision: "1", body: { kind: "document", blocks: [{ id: "p", kind: "paragraph", text: "Original" }] } };
            if (feedback?.mixed) doc.body.blocks.push({ id: "t", kind: "title", text: "private title" },
              { id: "l", kind: "list", items: ["private item"] }, { id: "blank", kind: "paragraph", text: " " },
              { id: "e4cd5f11-b336-4575-8951-fe4557fd71de", kind: "paragraph", text: "Second nonempty" });
            if (feedback?.secondReport) copy = { ...doc, key: { ...doc.key, id: "weekly-copy" } };
            if (loseImport && imports.length === 1) return { error: { code: -32000, message: "Lost response" } };
            return ok({ key: doc.key, revision: doc.revision, request_id: params.request_id });
          case "workbench.export":
            exports.push(params);
            if (exports.length === 1) return { error: { code: -32000, message: "Lost response" } };
            if (unavailableExport && params.request_id === exports[0].request_id) return { error: { code: -32009, message: "Not found" } };
            return ok({ ...params, artifact_id: "published" });
          case "workbench.create":
            doc = { ...params.document, revision: "1" };
            if (delay) doc.body.blocks.push({ kind: "grid", id: "existing", grid: { rows: ["1"], columns: ["A"], cells: {} } });
            return ok({ key: doc.key, revision: doc.revision, request_id: params.request_id });
          case "workbench.get": {
            if (params.key.kind !== "sheet") {
              reads++;
              return ok({ session_instance: source.instance, document: params.key.id === copy?.key.id ? copy : doc, can_edit: !feedback?.readOnly });
            }
            const sheet = presentation(String(++sheetRevision));
            sheet.document.body.cells = { r: { c: source.value } };
            return ok(sheet);
          }
          case "workbench.apply": {
            writes.push(params.edit);
            if (writes.length === 1) await delay;
            if (writes.length === 1 && rejectTable) return { error: { code: -32602, message: "Rejected" } };
            for (const op of params.edit.ops) {
              if (op.op === "put_block") {
                const i = doc.body.blocks.findIndex((b: any) => b.id === op.block.id);
                if (i < 0) doc.body.blocks.push(op.block); else doc.body.blocks[i] = op.block;
              } else if (op.op === "copy_grid") {
                doc.body.blocks.push({ kind: "grid", id: op.block_id, grid: { rows: ["r"], columns: ["c"], cells: { r: { c: source.value } } } });
              } else if (op.op === "edit_grid") doc.body.blocks[2].grid.cells = { "1": { A: op.edits[0].text } };
            }
            doc.revision = String(Number(doc.revision) + 1);
            return ok({ key: doc.key, revision: doc.revision, request_id: params.edit.request_id });
          }
          default: return { error: { code: -32601, message: "Fixture unavailable" } };
        }
      },
    } },
  });
  await app.waitUntil(() => app.shows("Dashboard menu") || app.shows("label:Open sessions"));
  if (app.shows("Dashboard menu")) await app.press("Dashboard menu");
  await app.press("label:Open sessions");
  await app.press("label:Open chat Sheet room");
  await app.waitFor("Sheet ready");
  if (grant) await app.type("label:Message", "Keep draft");
  if (files) {
    await openChatView(app, "Files");
    await app.waitFor("Import to edit");
    await app.press("Import to edit");
  } else {
    await openChatView(app, "Documents");
    await app.press("New report");
  }
  if (loseImport) await app.waitFor("Import failed. Check the file and retry.");
  else await app.waitFor("label:Paragraph");
  return { app, writes, exports, imports, checks, source, sends, reads: () => reads, key: doc?.key, advance: ({ evictExport = false } = {}) => {
    unavailableExport = evictExport;
    doc.revision = "2";
  } };
}

test("conversation files import a reference and reopen the exported source", async () => {
  const { app, imports } = await openReport(undefined, false, true);
  expect(imports.length).toBe(1);
  expect(imports[0]).toEqual({ key: { session: "s", kind: "document", id: imports[0].key.id },
    request_id: imports[0].request_id, session_instance: "one", artifact_id: "source", format: "markdown" });
  await openChatView(app, "Files");
  await app.waitFor("Open source · v1");
  await app.press("Open source · v1");
  await app.waitFor("label:Paragraph");
  expect(imports.length).toBe(1);
});

for (const mode of ["changed", "recreated", "duplicate"]) test(`workspace exported source keeps original identity · ${mode}`, async () => {
  const { app, source, advance } = await openReport(undefined, false, true);
  source.duplicate = mode === "duplicate";
  advance();
  await openChatView(app, "Files");
  await app.waitFor("report.html");
  if (source.duplicate) {
    expect(app.shows("Open source · v1")).toBe(false);
    return;
  }
  await app.waitFor("Open source · v1");
  if (mode === "recreated") source.instance = "other";
  await app.press("Open source · v1");
  await app.waitFor(mode === "changed" ? "Referenced v1 · Current v2" : "Cannot open this resource");
  expect(app.shows("label:Paragraph")).toBe(mode === "changed");
});

test("office recovery separates principals, instances, resources and formats", () => {
  const sdk = fake(async () => null);
  const slots = new Map<string, SheetMemory>();
  sdk.sheetMemory = (session, id) => {
    const token = JSON.stringify([session, id]);
    if (!slots.has(token)) slots.set(token, { staged: [] });
    return slots.get(token)!;
  };
  const saved = officeMemory(sdk, "s", "one", "export", key, "html")!;
  saved.exporting = { request_id: "lost", revision: "1" };
  expect(officeMemory(sdk, "s", "one", "export", key, "html")?.exporting?.request_id).toBe("lost");
  expect(officeMemory(sdk, "s", "two", "export", key, "html")?.exporting).toBe(undefined);
  expect(officeMemory(sdk, "s", "one", "export", { ...key, id: "b" }, "html")?.exporting).toBe(undefined);
  expect(officeMemory(sdk, "s", "one", "export", { ...key, kind: "document" }, "html")?.exporting).toBe(undefined);
  expect(officeMemory(sdk, "s", "one", "export", key, "csv")?.exporting).toBe(undefined);
  const before = sdk.connection();
  sdk.connection = () => ({ ...before, subject: "other" });
  expect(officeMemory(sdk, "s", "one", "export", key, "html")?.exporting).toBe(undefined);
});

test("office recovery checks import after leaving Files without a second original", async () => {
  const { app, imports, checks } = await openReport(undefined, false, true, true);
  await openChatView(app, "Sheets");
  await app.waitFor("New sheet");
  await openChatView(app, "Files");
  await app.waitFor("Import to edit");
  expect(imports.length).toBe(1);
  expect(checks.length).toBe(0);
  await app.press("Import to edit");
  await app.waitFor("label:Paragraph");
  expect(checks).toEqual([{ key: imports[0].key, request_id: imports[0].request_id }]);
  expect(imports.length).toBe(1);
});

test("office recovery checks export after remount and a new revision", async () => {
  const { app, exports, advance } = await openReport();
  await app.press("Export HTML");
  await app.waitFor("Export failed. Retry to check the same request.");
  advance();
  await app.press("All documents");
  await app.waitFor(exports[0].key.id);
  await app.press(exports[0].key.id);
  await app.waitFor("Saved v2");
  expect(exports.length).toBe(1);
  await app.press("Export HTML");
  await app.waitFor("Exported v1 to Files");
  expect(exports).toEqual([exports[0], exports[0]]);
  expect(new Set(exports.map(request => request.request_id)).size).toBe(1);
});

test("office recovery ends an unavailable v1 export only on request before exporting v2", async () => {
  const { app, exports, advance } = await openReport();
  await app.press("Export HTML");
  await app.waitFor("Export failed. Retry to check the same request.");
  advance({ evictExport: true });
  await app.press("All documents");
  await app.waitFor(exports[0].key.id);
  await app.press(exports[0].key.id);
  await app.waitFor("Saved v2");
  expect(exports.length).toBe(1);
  await app.press("Export HTML");
  await app.waitFor("End HTML recovery for v1");
  expect(exports).toEqual([exports[0], exports[0]]);
  await app.press("Export HTML");
  await app.waitFor("End HTML recovery for v1");
  expect(exports).toEqual([exports[0], exports[0], exports[0]]);
  await app.press("End HTML recovery for v1");
  await app.waitFor("Recovery ended. Export again to save the current version.");
  expect(exports.length).toBe(3);
  await app.press("Export HTML");
  await app.waitFor("Exported v2 to Files");
  expect(exports.length).toBe(4);
  expect(exports[3].request_id === exports[0].request_id).toBe(false);
  expect(exports[3]).toEqual({ ...exports[0], request_id: exports[3].request_id, revision: "2" });
});

test("report export retries the saved revision with one request ID", async () => {
  const { app, exports } = await openReport();
  await app.press("Export HTML");
  await app.waitFor("Export failed. Retry to check the same request.");
  await app.press("Export HTML");
  await app.waitFor("Exported v1 to Files");
  expect(exports.length).toBe(2);
  expect(exports[0]).toEqual(exports[1]);
  expect(exports[0].format).toBe("html");
  expect(exports[0].revision).toBe("1");
  expect(exports[0].session_instance).toBe("one");
  expect(exports[0].key.kind).toBe("document");
});

test("focused report cell continues typing after delayed v1 to v2 to v3 receipts", async () => {
  let release!: () => void;
  const { app, writes } = await openReport(new Promise<void>(resolve => { release = resolve; }));
  await app.type("label:Paragraph", "Progress");
  const saving = app.press("Save report");
  try {
    await app.waitUntil(() => writes.length === 1);
    await app.type("label:A 1", "a");
  } finally { release(); await saving; }
  await app.waitFor("Saved v3");
  await app.type("label:A 1", "ab");
  await app.press("Save report");
  await app.waitUntil(() => writes.length === 3 || app.shows("Copy draft"));
  expect(writes.map(w => w.base_revision)).toEqual(["1", "2", "3"]);
  await app.waitFor("Saved v4");
});

test("native report from chat edits paragraph and embedded table in one save", async () => {
  const { app, writes } = await openReport();
  await app.press("New table");
  await app.waitFor("label:A 1");
  await app.type("label:Paragraph", "Progress");
  await app.type("label:A 1", "Done");
  expect(writes.length).toBe(1);
  await app.press("Save report");
  await app.waitFor("Saved v3");
  expect(writes[1].ops.map((op: any) => op.op)).toEqual(["put_block", "edit_grid"]);
  expect(app.value("label:Paragraph")).toBe("Progress");
  expect(app.value("label:A 1")).toBe("Done");
});

test("report keeps delayed prose and grid edits across size rejection and remount", async () => {
  const memory: SheetMemory = { staged: [] };
  const batches: any[][] = [];
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  const sdk = reportSdk(async ops => { batches.push(ops); if (batches.length === 1) await gate; });
  sdk.sheetMemory = () => memory;
  let draft = createDraft(sdk, reportKey);
  await draft.recover();
  draft.stage([paragraph("first")]);
  const pending = draft.flush();
  draft.grid("g").stage([op("keep")]);
  draft.stage([paragraph("second")]);
  draft.grid("h").stage([op("字".repeat(360000))]);
  release(); await pending;
  expect(draft.status()).toBe("rejected");
  expect(memory.base).toBe("2");
  draft = createDraft(sdk, reportKey); await draft.recover();
  expect(draft.blocked()).toBe("size");
  expect(draft.grid("g").text("r", "c")).toBe("keep");
  expect(draft.local().length).toBe(3);
  draft.grid("h").stage([op("fixed")]); await draft.flush();
  expect(batches[1]).toEqual([{ op: "edit_grid", block_id: "g", edits: [op("keep")] }, paragraph("second"), { op: "edit_grid", block_id: "h", edits: [op("fixed")] }]);
  expect(draft.status()).toBe("saved");
});

test("redo restores the confirmed copy without another source read", async () => {
  const writes: Mutation[][] = [];
  const blocks: Block[] = [];
  let sourceValue = "3";
  const sdk = reportSdk(async ops => {
    writes.push(ops);
    for (const action of ops as Mutation[]) {
      if (action.op === "copy_grid") {
        expect(blocks.length).toBe(0);
        blocks.push({ kind: "grid", id: action.block_id, grid: { rows: ["new-r"], columns: ["new-a", "new-b"],
          cells: { "new-r": { "new-a": sourceValue, "new-b": String(Number(sourceValue) * 2) } },
          sources: { "new-r": { "new-a": { number: sourceValue }, "new-b": { formula: "=A1*2" } } },
          styles: { "new-r": { "new-b": { bold: true, italic: false } } } } });
      } else if (action.op === "remove_block") {
        expect(blocks[0].id).toBe(action.block_id); blocks.pop();
      } else if (action.op === "put_block") blocks.push(action.block);
    }
  }, blocks);
  const draft = createDraft(sdk, reportKey);
  await draft.recover();
  const copy = { op: "copy_grid" as const, source: key, revision: "7", block_id: "new-copy" };
  draft.stage([copy]); await draft.flush();
  const confirmed = JSON.parse(JSON.stringify(blocks[0]));
  sourceValue = "9";
  await draft.undo(); expect(blocks).toEqual([]);
  await draft.redo();
  expect(blocks).toEqual([confirmed]);
  expect(writes).toEqual([[copy], [{ op: "remove_block", block_id: "new-copy" }], [{ op: "put_block", block: confirmed }]]);
});

test("embedded grid sends only the final typed formula in a mixed batch", async () => {
  const batches: any[][] = [];
  const draft = createDraft(reportSdk(async ops => { batches.push(ops); }), reportKey);
  await draft.recover();
  draft.stage([paragraph("keep")]);
  const formula = (text: string) => ({ op: "paste" as const, row_id: "r", column_id: "c", values: [[{ formula: text }]] });
  for (const value of ["=", "=2", "=2+", "=2+2"]) draft.grid("g").stage([formula(value)]);
  await draft.flush();
  expect(batches[0]).toEqual([paragraph("keep"), { op: "edit_grid", block_id: "g", edits: [formula("=2+2")] }]);
});

for (const axis of ["column", "row"] as const) test(`report structural edits for Core replay ${axis}`, async () => {
  const rows = axis === "row";
  const ids = ["a", "b", "c"];
  const grid: Omit<Grid, "kind"> = { rows: rows ? ids : ["a"], columns: rows ? ["a"] : ids,
    cells: rows ? { a: {a:"a"}, b: {a:"b"}, c: {a:"c"} } : { a: {a:"a",b:"b",c:"c"} } };
  const initial: Block[] = [{kind:"paragraph", id:"p", text:"before"}, {kind:"grid", id:"g", grid},
    {kind:"grid", id:"h", grid:{rows:["r"], columns:["c"], cells:{}}}];
  const blocks = JSON.parse(JSON.stringify(initial));
  const writes: Mutation[][] = [];
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  const draft = createDraft(reportSdk(async ops => {
    writes.push(ops);
    if (writes.length === 1) {
      await gate;
      const after = blocks[1].grid;
      after[rows ? "rows" : "columns"].splice(1, 1);
      if (rows) delete after.cells.b; else delete after.cells.a.b;
    }
  }, blocks), reportKey);
  await draft.recover();
  const table = draft.grid("g");
  const deletion: Op = {op: rows ? "delete_row" : "delete_column", id:"b"};
  const paste: Op = {op:"paste", row_id:"a", column_id:"a", values:rows ? [["x"],["y"]] : [["x","y"]]};
  table.stage([deletion]); table.stage([paste]);
  expect(table.text("a","a")).toBe("a");
  expect(table.writable()).toBe(false);
  draft.stage([paragraph("after")]);
  const saving = draft.flush();
  table.stage([paste]); draft.grid("h").stage([op("keep")]);
  release(); await saving;
  expect(writes[1]).toEqual([{op:"edit_grid",block_id:"h",edits:[op("keep")]}]);
  expect(table.writable()).toBe(true);
  table.stage([paste]); table.stage([{...deletion,id:"c"}]);
  expect(table.text(rows ? "c" : "a", rows ? "a" : "c")).toBe("y");
  await draft.flush();
  expect(writes[2]).toEqual([{op:"edit_grid",block_id:"g",edits:[paste]}]);
  await draft.undo(); await draft.undo(); await draft.undo();
  expect(writes.length).toBe(6);
  console.log("REPORT_REPLAY", JSON.stringify({axis, initial, writes}));
});

const copyAttempt = {op:"copy_grid" as const,source:key,revision:"1",block_id:"copy"};
test("stale report copy can be removed without losing queued edits or original base", async () => {
  const memory: SheetMemory = {staged:[]};
  const writes: Mutation[][] = [];
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  const sdk = reportSdk(async ops => { writes.push(ops); if (writes.length === 1) { await gate; throw {code:-32602}; } });
  sdk.sheetMemory = () => memory;
  let draft = createDraft(sdk, reportKey); await draft.recover();
  draft.stage([paragraph("keep")]); draft.grid("g").stage([op("first")]); draft.stage([copyAttempt]);
  const saving = draft.flush(); draft.grid("h").stage([op("later")]); release(); await saving;
  draft = createDraft(sdk, reportKey); await draft.recover();
  expect(draft.status()).toBe("rejected");
  draft.removeRejected(2);
  expect(memory.base).toBe("1"); expect(writes.length).toBe(1);
  expect(draft.grid("g").text("r","c")).toBe("first"); expect(draft.grid("h").text("r","c")).toBe("later");
  draft.stage([{...copyAttempt,revision:"2"}]); await draft.flush();
  expect(writes[1]).toEqual([paragraph("keep"),writes[0][1],{op:"edit_grid",block_id:"h",edits:[op("later")]},{...copyAttempt,revision:"2"}]);
});

test("oversized report with structural edits keeps other blocks editable", async () => {
  const writes: Mutation[][] = [];
  const draft = createDraft(reportSdk(async ops => { writes.push(ops); }), reportKey); await draft.recover();
  draft.stage([paragraph("大".repeat(360000))]);
  draft.grid("g").stage([{op:"delete_column", id:"c"}]); draft.grid("h").stage([op("keep")]);
  await draft.flush(); expect(draft.blocked()).toBe("size"); expect(draft.writable()).toBe(true);
  draft.stage([paragraph("fixed")]); await draft.flush();
  expect(writes[0].length).toBe(3); expect(writes[0][2]).toEqual(paragraph("fixed"));
});

test("unknown report copy stays intact on remount until explicit retry", async () => {
  const memory: SheetMemory = {staged:[]}; let attempts = 0;
  const sdk = reportSdk(async () => { ++attempts; throw {code:-32000}; });
  const invoke = sdk.invokeOnConnection;
  sdk.invokeOnConnection = (method, params) => method === "workbench.receipt" ? Promise.resolve(null) : invoke(method, params);
  sdk.sheetMemory = () => memory;
  let draft = createDraft(sdk, reportKey); await draft.recover();
  draft.stage([paragraph("keep"),copyAttempt]); await draft.flush();
  draft = createDraft(sdk, reportKey); await draft.recover();
  expect(attempts).toBe(1); draft.removeRejected(1);
  expect(draft.local()).toEqual([paragraph("keep"),copyAttempt]);
});

test("report keeps a pending cell on its original base across a remote update", async () => {
  const memory: SheetMemory = { staged: [] };
  let remote = false;
  let writes = 0;
  const sdk = reportSdk(async () => { writes++; });
  const invoke = sdk.invokeOnConnection;
  sdk.invokeOnConnection = async (method, params) => {
    const result = await invoke(method, params);
    if (remote && method === "workbench.get") (result as { document: { revision: string } }).document.revision = "2";
    return result;
  };
  sdk.sheetMemory = () => memory;
  const draft = createDraft(sdk, reportKey);
  await draft.recover();
  draft.grid("g").stage([op("local")]);
  remote = true;
  await draft.recover(false); await draft.flush();
  expect(draft.status()).toBe("conflict"); expect(memory.base).toBe("1"); expect(writes).toBe(0);
  expect(draft.grid("g").text("r", "c")).toBe("local");
});

test("report clears rejected copy and all input when access is revoked", async () => {
  const memory: SheetMemory = { staged: [] };
  const sdk = reportSdk(async () => { throw {code: -32602}; });
  sdk.sheetMemory = () => memory;
  const draft = createDraft(sdk, reportKey);
  await draft.recover();
  draft.stage([paragraph("private"), copyAttempt]); await draft.flush();
  expect(draft.canRemoveRejected()).toBe(true);
  sdk.invokeOnConnection = async () => { throw {code: -32009}; };
  await draft.recover(false); draft.removeRejected(1);
  expect(draft.status()).toBe("denied"); expect(draft.document()).toBe(null);
  expect(draft.local()).toEqual([]); expect(memory.base).toBe(undefined);
});


test("native report removes a rejected table and saves the remaining paragraph", async () => {
  const { app, writes } = await openReport(undefined, true);
  await app.type("label:Paragraph", "Progress");
  await app.press("New table");
  await app.waitFor("Remove table");
  await app.press("Remove table");
  expect(app.value("label:Paragraph")).toBe("Progress");
  await app.press("Save report");
  await app.waitFor("Saved v2");
  expect(writes[1].ops).toEqual([writes[0].ops[0]]);
  expect(writes[1].base_revision).toBe("1");
});

test("native report keeps the selected sheet when an earlier copy is rejected", async () => {
  let reject!: () => void;
  const { app, writes } = await openReport(new Promise<void>(resolve => { reject = resolve; }), true);
  const select = async (revision: string) => {
    await app.press("From sheet");
    await app.waitFor("a");
    await app.press("a");
    await app.waitFor(`Insert independent copy · a v${revision}`);
  };
  await select("1");
  const saving = app.press("Insert independent copy · a v1");
  try {
    await app.waitUntil(() => writes.length === 1);
    await select("2");
  } finally { reject(); await saving; }
  await app.waitFor("Cancel copy");
  const insert = "Insert independent copy · a v2";
  for (const label of [insert, "From sheet", "a", "New table", "List"]) {
    expect(app.enabled(label)).toBe(false);
  }
  expect(app.shows("Correct or remove the rejected edit before adding a block. To replace a copy, choose Cancel copy.")).toBe(true);
  await app.type("label:Paragraph", "K");
  await app.type("label:A 1", "x");
  await app.press("Cancel copy");
  expect(app.enabled(insert)).toBe(true);
  await select("3");
  const replacement = "Insert independent copy · a v3";
  expect(writes.length).toBe(1);
  await app.press(replacement);
  await app.waitFor("Saved v2");
  expect(app.shows(replacement)).toBe(false);
  expect(writes.length).toBe(2);
  expect(writes[1].ops.map((op: Mutation) => op.op === "copy_grid" ? op.revision : op.op)).toEqual(["put_block", "edit_grid", "3"]);
});
for (const scenario of ["completed", "lookup failed", "refresh failed", "switched", "active"] as const) {
  test(`catalog receipt lookup preserves chat state when ${scenario}`, async () => {
    const endpoint = "https://aleph.test";
    const subject = "0123456789abcdef0123456789abcdef";
    const catalog = { ...declaration, descriptor: { ...declaration.descriptor,
      key: { plugin_id: "aleph", tab_id: "catalog" }, icon: "catalog", label: "catalog", entry: "./workspace/catalog",
      permissions: ["workbench.apply", "workbench.review"], view_id: "catalog", document_kind: "surface",
      accepts: ["surface"], capability: "catalog", context: ["session", "project", "subject"],
    } };
    const form = { session: "s", kind: "surface", id: "survey" };
    const fields = { name: "Ada" };
    const message = '表单数据\n{"name":"Ada"}';
    const body = { kind: "surface", surface_kind: "form", catalog_version: 1, complete: true, references: [],
      layout: [{ id: "name" }, { id: "go" }], inputs: fields,
      components: [{ type: "input", id: "name", label: "Name" },
        { type: "button", id: "go", label: "Go", action: { type: "send_to_chat", fields: ["name"] } }],
    };
    const sends: Record<string, unknown>[] = [];
    let refreshes = 0;
    let aborted: string | undefined;
    let lookupStarted!: () => void;
    const started = new Promise<void>(resolve => { lookupStarted = resolve; });
    let release!: () => void;
    const held = new Promise<void>(resolve => { release = resolve; });
    const app = await open("../../App.tsx", { platform: "macos", width: 1320, height: 900,
      storage: { [`aleph.panel.layout.v1:${endpoint}:${subject}`]: JSON.stringify({ version: 1, order: [], hidden: [], active: { plugin_id: "aleph", tab_id: "overview" } }) },
      host: { handlers: {
        "aleph.connection": () => ({ state: "connected", endpoint, subject, pairing: false, workspace_v1: true }),
        "aleph.rpc": async ({ method, params }: { method: string; params: any }) => {
          const ok = (result: unknown) => ({ result });
          switch (method) {
            case "panel.capabilities.snapshot": return ok({ revision: 1, declarations: [catalog], project_context: { project_id: null, generation: 0 } });
            case "agents.list": return ok({ agents: [{ id: "main", name: "Main Agent" }], default_id: "main" });
            case "sessions.directory": return ok({ state: "default", revision: 0 });
            case "sessions.list": return ok({ sessions: [{ key: "s", label: "Survey room", message_count: 1 }, { key: "other", label: "Other room", message_count: 1 }], count: 2 });
            case "chat.history": {
              const other = params.session_key === "other";
              if (!other && sends.length === 2) {
                refreshes++;
                if (scenario === "refresh failed") return { error: { code: -32603, message: "History unavailable" } };
              }
              const messages = other || !sends.length ? [{ role: "assistant", content: other ? "Other ready" : "Survey ready", timestamp: "t0" }]
                : [{ role: "user", content: message, run_id: "done", timestamp: "t1" },
                  { role: "assistant", content: "Survey completed", run_id: "done", timestamp: "t2" }];
              return ok({ session_key: params.session_key, messages, total: messages.length,
                session: { agent_binding: { agent_id: "main", revision: 4 } },
                active_run: !other && scenario === "active" && sends.length > 0 ? "newer" : null });
            }
            case "workbench.list": return ok({ session_instance: "one", keys: [form] });
            case "workbench.get": {
              const document = { key: form, revision: "1", body };
              return ok(params.presentation ? { session_instance: "one", can_edit: true, sources: [], document } : document);
            }
            case "workbench.review": return ok({ key: form, message, generation: "1", session_instance: "one",
              preview: { button_id: "go", revision: "1", recipient: "s", subject, action: "send_to_chat", fields } });
            case "chat.abort":
              aborted = params.run_id;
              return ok({ aborted: true, run_id: aborted });
            case "chat.send":
              sends.push(params);
              if (sends.length === 1) return { error: { code: -32090, message: "Lost acknowledgement" } };
              if (scenario === "lookup failed") return { error: { code: -32602, message: "Receipt unavailable" } };
              if (scenario === "switched" && sends.length === 2) {
                lookupStarted();
                await held;
              }
              return ok({ session_key: params.session_key, run_id: sends.length === 2 ? "done" : "next", streaming: true });
            default: return { error: { code: -32601, message: "Unavailable" } };
          }
        },
      } },
    });
    await app.waitUntil(() => app.shows("Dashboard menu") || app.shows("label:Open chat Survey room") || app.shows("label:Open sessions"));
    if (app.shows("Dashboard menu")) await app.press("Dashboard menu");
    if (!app.shows("label:Open chat Survey room")) await app.press("label:Open sessions");
    await app.press("label:Open chat Survey room");
    await app.waitFor("Survey ready");
    await app.type("label:Message", "next ordinary message");
    app.onPick(() => [{ name: "draft.txt", type: "text/plain", data: new Uint8Array([65]) }]);
    await app.press("label:Attach files");
    await app.waitFor("draft.txt");
    await openChatView(app, "Forms");
    await app.waitFor("survey");
    await app.press("survey");
    await app.waitFor("Review · Go");
    await app.press("Review · Go");
    await app.waitFor("Confirm send");
    await app.press("Confirm send");
    await app.waitFor("Survey completed");
    await app.waitFor("Check original request");
    expect(app.count(message)).toBe(1);
    expect(app.shows("label:Stop")).toBe(scenario === "active");
    const lookup = app.press("Check original request");
    try {
      // A driver wait can block on the same RPC that this test must release.
      if (scenario === "switched") await started;
      else await app.waitUntil(() => sends.length === 2);
      expect(sends[0].expected_revision).toBe(4);
      expect(sends[0].binding).toBe(undefined);
      expect(sends[1]).toEqual({ ...sends[0], message: { catalog_recovery: message } });
      if (scenario === "switched") {
        await app.press("label:Open chat Other room");
        await app.waitFor("Other ready");
        await app.type("label:Message", "other draft");
      }
    } finally { release(); }
    await lookup;
    if (scenario === "lookup failed") {
      await app.waitFor("Original result unavailable. Check the conversation before submitting again.");
      expect(app.shows("Check original request")).toBe(true);
    } else if (scenario === "switched") {
      expect(app.value("label:Message")).toBe("other draft");
      expect(app.count(message)).toBe(0);
      expect(app.shows("label:Stop")).toBe(false);
      await app.press("label:Open chat Survey room");
      await app.waitFor("Survey completed");
    } else {
      await app.waitFor("Sent to this conversation");
    }
    expect(app.count(message)).toBe(1);
    expect(app.shows("label:Stop")).toBe(scenario === "active");
    expect(app.value("label:Message")).toBe("next ordinary message");
    expect(app.shows("draft.txt")).toBe(true);
    expect(sends.length).toBe(2);
    expect(refreshes > 0).toBe(scenario !== "lookup failed");
    if (scenario === "active") {
      await app.press("label:Stop");
      await app.waitUntil(() => aborted !== undefined);
      expect(aborted).toBe("newer");
    }
    if (scenario === "refresh failed") {
      expect(app.shows("Check original request")).toBe(false);
      expect(app.shows("History unavailable")).toBe(true);
    }
    if (scenario === "completed") {
      await app.press("label:Send");
      await app.waitUntil(() => sends.length === 3);
      expect(sends[2].message).toBe("next ordinary message");
      expect(sends[2].catalog_submission).toBe(undefined);
      expect((sends[2].attachments as { name: string }[])[0].name).toBe("draft.txt");
    }
  });
}

for (const [text, allowed] of [["x".repeat(65536), true], ["字".repeat(21846), false]] as const) test(`preflight UTF-8 bytes for ${text.length} characters`, async () => {
  let calls = 0;
  const sdk = fake(async (method, params) => {
    if (method === "workbench.apply") return { key, request_id: params.edit.request_id, revision: String(++calls + 1) };
    return presentation(String(calls + 1));
  });
  const draft = createDraft(sdk, key);
  await draft.recover();
  draft.stage([op(text)]);
  await draft.flush();
  expect(calls).toBe(allowed ? 1 : 0);
});

test("metadata outage hides the draft until reauthorized and a real denial clears it", async () => {
  let code = 0;
  const memory: SheetMemory = { staged: [] };
  const sdk = fake(async method => {
    if (code) throw { code };
    return method === "workbench.receipt" ? null : presentation("1");
  });
  sdk.sheetMemory = () => memory;
  const draft = createDraft(sdk, key);
  await draft.recover();
  draft.stage([op("private")]);
  code = -32099;
  await draft.flush();
  const original = memory.pending;
  expect(draft.document()).toBe(null);
  expect(draft.local()).toEqual([]);
  expect(draft.writable()).toBe(false);
  code = 0;
  await draft.recover(false);
  expect(draft.local()).toEqual([op("private")]);
  expect(memory.pending).toBe(original);
  code = -32009;
  await draft.recover(false);
  expect(memory.pending).toBe(undefined);
  expect(draft.status()).toBe("denied");
});

test("transport preflight refuses a container of 4097 operations without writing", async () => {
  const sdk = fake(async method => {
    expect(method).toBe("workbench.get");
    return presentation("1");
  });
  const draft = createDraft(sdk, key);
  await draft.recover();
  draft.stage(Array.from({ length: 4097 }, (): Op => ({ op: "set_style", row_id: "r", column_id: "c", style: { italic: true, bold: false } })));
  await draft.flush();
  expect(draft.blocked()).toBe("size");
  expect(draft.local()).toHaveLength(4097);
});

for (const change of ["row removed", "revoked", "recreated"] as const) test(`unfinished cell after ${change}`, async () => {
  const memory: SheetMemory = { staged: [] };
  let changed = false;
  const sdk = fake(async method => {
    expect(method).toBe("workbench.get");
    const page = presentation(changed && change === "row removed" ? "2" : "1", !changed || change !== "revoked");
    if (changed && change === "row removed") page.document.body.rows = ["new"];
    if (changed && change === "recreated") page.session_instance = "two";
    return page;
  });
  sdk.sheetMemory = () => memory;
  const original = createDraft(sdk, key);
  await original.recover();
  original.rememberInput({ row: "r", column: "c", base: "1", text: "private", op: op("private") });
  const other = { ...op("second"), row_id: "new" };
  original.rememberInput({ row: "new", column: "c", base: "1", text: "second", op: other });
  expect(original.status()).toBe("unsaved");
  changed = true;
  const next = createDraft(sdk, key);
  await next.recover(false);
  expect(next.input("r", "c")).toBe(undefined);
  expect(next.canReapply()).toBe(false);
  if (change === "row removed") {
    expect(next.status()).toBe("conflict");
    expect(next.local()).toEqual([op("private"), other]);
    next.resolve(false);
  }
  expect(memory.inputs).toBe(undefined);
});

for (const count of [4097, 4098]) test(`legacy sheet reassembles ${count} rows before display and text edits`, async () => {
  const rows = Array.from({ length: count }, (_, i) => `r${i}`);
  const last = rows[count - 1];
  const writes: Mutation[][] = [];
  const sdk = fake(async (method, params) => {
    if (method === "workbench.apply") {
      writes.push(params.edit.ops);
      return { key, request_id: params.edit.request_id, revision: "2" };
    }
    return { ...presentation("1"), document: { key, revision: writes.length ? "2" : "1", body: {
      kind: "grouped_sheet", row_groups: [rows.slice(0, 4096), rows.slice(4096)], columns: ["c"],
      cells: { [last]: { c: writes.length ? "edited" : "last" } },
    } } };
  });
  const draft = createDraft(sdk, key);
  await draft.recover();
  expect((draft.document()?.body as Grid)?.rows).toEqual(rows);
  expect(draft.text(last, "c")).toBe("last");
  const edit = { ...op("edited"), row_id: last };
  draft.stage([edit]); await draft.flush();
  expect(writes).toEqual([[edit]]);
  expect(draft.text(last, "c")).toBe("edited");
});

test("workspace opens a Chinese document without permanent categories", async () => {
  const { app } = await openReport();
  await app.setLocaleSettings({ languages: ["zh-CN"] });
  await app.waitFor("label:关闭工作区");
  expect(app.shows("模拟交易")).toBe(false);
  expect(app.shows("表单与仪表盘")).toBe(false);
  expect(app.shows("label:关闭工作区")).toBe(true);
  expect(app.count("id:workspace-title")).toBe(1);
});


test("report snapshot stays independent when the linked sheet advances", async () => {
  const { app, source, writes } = await openReport();
  await app.press("From sheet");
  await app.press("a");
  await app.press("Insert independent copy · a v1");
  await app.waitFor("Saved v2");
  expect(writes[0].ops[0].op).toBe("copy_grid");
  expect(writes[0].ops[0].source).toEqual(key);
  expect(writes[0].ops[0].revision).toBe("1");
  expect(app.value("label:A 1")).toBe("999");
  source.value = "1001";
  await app.press("From sheet");
  await app.press("a");
  await app.waitFor("Insert independent copy · a v2");
  expect(app.value("label:A 1")).toBe("999");
  await openChatView(app, "Sheets");
  await app.press("a");
  await app.waitFor("label:A 1");
  expect(app.value("label:A 1")).toBe("1001");
  expect(writes.length).toBe(1);
});

for (const granted of [true, false]) test(`workspace feedback paragraph grant ${granted}`, async () => {
  const { app, writes, sends, reads, key } = await openReport(undefined, false, true, false, { granted, mixed: true });
  const label = "label:Return paragraph 3 to chat";
  if (granted) await app.waitFor(label);
  expect([app.shows("label:Return paragraph 1 to chat"), app.shows("label:Return paragraph 2 to chat"), app.shows(label), writes.length, reads()])
    .toEqual([granted, false, granted, 0, 1]);
  if (!granted) return;
  await app.press(label);
  await app.waitFor("Paragraph 3 · v1");
  expect([app.value("label:Message"), sends.length, reads()]).toEqual(["Keep draft", 0, 2]);
  await app.press("Send");
  await app.waitUntil(() => sends.length === 1);
  expect(sends[0].message).toEqual({ type: "workspace_feedback", text: "Keep draft", selection: { version: 3, items: [
    { key, session_instance: "one", revision: "1", component: "paragraph", range: { type: "paragraph", block: "e4cd5f11-b336-4575-8951-fe4557fd71de" } },
  ] } });
  expect([reads(), writes.length]).toEqual([3, 0]);
});

test("workspace feedback keeps distinct paragraph names without numbering", async () => {
  const { app } = await openReport(undefined, false, true, false, { granted: true, mixed: true, secondReport: true });
  await app.press("label:Return paragraph 1 to chat");
  await app.waitFor("label:Remove Paragraph 1 · v1");
  await openChatView(app, "Documents");
  await app.press("weekly-copy");
  await app.waitFor("label:Return paragraph 3 to chat");
  await app.press("label:Return paragraph 3 to chat");
  await app.waitFor("label:Remove Paragraph 3 · v1");
  expect(app.shows("label:Remove Paragraph 1 · v1")).toBe(true);
});

for (const remove of [1, 2]) test(`workspace feedback duplicate paragraph removes reference ${remove}`, async () => {
  const { app, sends, reads, key } = await openReport(undefined, false, true, false,
    { granted: true, mixed: true, secondReport: true, width: remove === 1 ? 540 : 1300 });
  const attach = "label:Return paragraph 3 to chat";
  await app.press(attach);
  await app.waitFor("label:Remove Paragraph 3 · v1");
  await openChatView(app, "Documents");
  await app.press("weekly-copy");
  await app.waitFor(attach);
  const beforeAttach = reads();
  await app.press(attach);
  for (const index of [1, 2]) {
    await app.waitFor(`Reference ${index} · Paragraph 3 · v1`);
    expect(app.shows(`label:Remove Reference ${index} · Paragraph 3 · v1`)).toBe(true);
  }
  const beforeRemoval = reads();
  expect(beforeRemoval - beforeAttach).toBe(1);
  await app.press(`label:Remove Reference ${remove} · Paragraph 3 · v1`);
  await app.waitFor("label:Remove Paragraph 3 · v1");
  expect([app.count("Paragraph 3 · v1"), reads()]).toEqual([1, beforeRemoval]);
  await app.press("Send");
  await app.waitUntil(() => sends.length === 1);
  expect(sends[0].message).toEqual({ type: "workspace_feedback", text: "Keep draft", selection: { version: 3, items: [
    { key: remove === 1 ? { ...key, id: "weekly-copy" } : key, session_instance: "one", revision: "1",
      component: "paragraph", range: { type: "paragraph", block: "e4cd5f11-b336-4575-8951-fe4557fd71de" } },
  ] } });
});

test("workspace feedback hides paragraph while composing on narrow editor", async () => {
  const { app, writes } = await openReport(undefined, false, true, false, { granted: true, width: 540 });
  await app.waitFor("Return paragraph to chat");
  await app.compose("label:Paragraph", "草");
  expect([app.shows("Return paragraph to chat"), writes.length]).toEqual([false, 0]);
});

test("workspace feedback hides a dirty paragraph while the save is pending", async () => {
  let release!: () => void;
  const saving = new Promise<void>(resolve => { release = resolve; });
  const { app, writes, reads } = await openReport(saving, false, true, false, { granted: true, width: 540 });
  await app.waitFor("Return paragraph to chat");
  await app.type("label:Paragraph", " edit");
  expect(app.shows("Return paragraph to chat")).toBe(false);
  const save = app.press("Save report");
  try {
    await app.waitUntil(() => writes.length === 1);
    expect([app.shows("Return paragraph to chat"), reads()]).toEqual([false, 1]);
  } finally { release(); await save; }
  await app.waitFor("Return paragraph to chat");
});

test("workspace feedback removes a read-only paragraph without changing the draft", async () => {
  const { app, writes, sends, reads } = await openReport(undefined, false, true, false, { granted: true, readOnly: true, mixed: true, width: 540 });
  await app.press("label:Return paragraph 3 to chat");
  await app.waitFor("Paragraph 3 · v1");
  await app.press("label:Remove Paragraph 3 · v1");
  expect([app.shows("Paragraph 3 · v1"), app.value("label:Message"), reads(), writes.length, sends.length])
    .toEqual([false, "Keep draft", 2, 0, 0]);
});
