import { expect, open, test, type App, type OpenOptions } from "nsh/test";
import { designSelectionFixture } from "./designSelectionFixture";
import { canvasArrow, canvasExportBounds, canvasLabel } from "./canvasPaint";
import { previewFrame } from "./designReviewDrawing";
import { canvasLayerOrder } from "./canvasDrawing";
import { canvasSvg } from "./canvasExport";
import { presentationClip } from "./canvasGeometry";

test("Canvas preserves curved arrows, endpoint styles and labels in selection exports", () => {
  const arrow = { id: "arrow", type: "arrow", x: 0, y: 0, w: 100, h: 1,
    start: { x: 0, y: 0 }, end: { x: 100, y: 0 }, bend: 35,
    head_start: "dot" as const, head_end: "bar" as const, label: "Plan <review>" };
  const geometry = canvasArrow(arrow)!;
  expect(geometry.path.includes(" C ")).toBe(true);
  expect(geometry.heads.map(({ fill }) => fill)).toEqual([true, false]);
  expect(canvasLabel(arrow)?.x).toBe(50);
  const bounds = canvasExportBounds(arrow);
  expect(bounds.y + bounds.h > 35).toBe(true);
  const svg = canvasSvg(bounds, [arrow], (_shape, outline) => outline, () => undefined);
  expect(svg.includes("Plan &lt;review&gt;")).toBe(true);
  expect(svg.includes('text-anchor="middle"')).toBe(true);
  expect(svg.includes(`d="${geometry.heads[0].path}" fill="#465164"`)).toBe(true);
  expect(svg.includes(`d="${geometry.heads[1].path}" fill="none"`)).toBe(true);
});

test("Canvas presentation clips partially overlapping HTML and omits other slides", () => {
  const slide = { x: 0, y: 0, w: 100, h: 100 };
  expect(presentationClip(null, { x: 130, y: 10, w: 50, h: 50 }, 2)).toBe(undefined);
  expect(presentationClip(slide, { x: 130, y: 10, w: 50, h: 50 }, 2)).toBe(null);
  expect(presentationClip(slide, { x: 80, y: -10, w: 50, h: 50 }, 2)).toBe("inset(20px 60px 0px 0px)");
});

const CONNECTION = { state: "connected", endpoint: "https://aleph.test", subject: "canvas-owner", pairing: false, workspace_v1: false };
type Params = Record<string, unknown>;
function fixture({ deny = false } = {}) {
  let revision = 0;
  const batches: Params[] = [];
  const exports: Params[] = [];
  const frames = [
    { id: "frame-1", type: "frame", title: "First slide", x: 0, y: 0, w: 300, h: 200, z: "a1" },
    { id: "frame-2", type: "frame", title: "Second slide", x: 400, y: 0, w: 300, h: 200, z: "a2" },
  ];
  const canvas = () => ({ id: "cv-fixture", title: "Canvas fixture", revision, shapes: frames, created_at_ms: 1, updated_at_ms: 1,
    decks: [{ id: "deck-1", title: "Fixture deck", frame_ids: ["frame-1", "frame-2"] }] });
  const methods: Record<string, (params: Params) => unknown> = {
    health: () => ({ status: "healthy" }),
    "general_config.get": () => ({ language: null }),
    "panel.capabilities.snapshot": () => ({ revision: 1, declarations: [], project_context: { project_id: null, generation: 0 } }),
    "agents.list": () => ({ agents: [{ id: "main", name: "Main Agent" }], default_id: "main" }),
    "sessions.list": () => ({ sessions: [], count: 0 }),
    "canvas.list": () => ({ canvases: [{ ...canvas(), shape_count: frames.length }] }),
    "canvas.get": () => ({ canvas: canvas(), selection: [] }),
    "canvas.apply": params => { batches.push(params); return { revision: ++revision }; },
  };
  const openPanel = (options: Partial<OpenOptions> = {}) => open("../../App.tsx", {
    platform: "macos", width: 1200, height: 900, ...options,
    host: { handlers: {
      "aleph.connection": () => CONNECTION,
      "aleph.saveCanvasExport": (data: Params) => { exports.push(data); return { ok: true }; },
      "aleph.rpc": async ({ method, params }: { method: string; params: Params }) => {
        if (deny && method === "canvas.apply") { batches.push(params); return { error: { code: -32000, message: "Permission denied" } }; }
        return methods[method] ? { result: await methods[method](params) }
          : { error: { code: -32601, message: "Fixture method unavailable" } };
      },
    } },
  });
  return { openPanel, batches, exports };
}

async function openCanvasWorkspace(app: App) {
  await openChatView(app, "Canvas");
}

async function openCanvas(host: ReturnType<typeof fixture>) {
  const app = await host.openPanel();
  await openCanvasWorkspace(app);
  await app.press("label:Open canvas Canvas fixture");
  await app.waitFor("label:Canvas drawing");
  return app;
}

test("canvas without a session instance requires a fresh manual open after reconnect", async () => {
  const host = fixture();
  const app = await openCanvas(host);
  await app.press("Pin");
  await app.host.send("aleph.connection", { ...CONNECTION, state: "disconnected", subject: null });
  await app.waitUntil(() => !app.shows("label:Canvas drawing"));
  await app.host.send("aleph.connection", CONNECTION);
  await app.waitFor("label:Open workspace");
  expect(app.shows("label:Canvas drawing")).toBe(false);
  await openCanvasWorkspace(app);
  await app.press("label:Open canvas Canvas fixture");
  await app.waitFor("label:Canvas drawing");
  expect(app.shows("Unpin")).toBe(false);
  expect(host.batches).toEqual([]);
});

test("CanvasEditor draws ink through revisioned edits and undo", async () => {
  const host = fixture();
  const app = await openCanvas(host);
  await app.press("Draw ink");
  await app.drag("label:Canvas drawing", { x: 80, y: 40 });
  expect(host.batches.length).toBe(1);
  expect(host.batches[0]).toMatchObject({ canvas_id: "cv-fixture", base_revision: 0,
    ops: [{ op: "upsert_shape", shape: { type: "ink" } }] });
  const [op] = host.batches[0].ops as { shape: { id: string; w: number; points: number[][] } }[];
  expect(op.shape.points.length).toBeGreaterThan(1);
  expect(op.shape.w).toBeGreaterThan(0);
  await app.press("Undo");
  expect(host.batches[1]).toMatchObject({ base_revision: 1, ops: [{ op: "delete_shape", id: op.shape.id }] });
});

test("CanvasEditor edits deck order through revisioned operations and undo", async () => {
  const host = fixture();
  const app = await openCanvas(host);
  await app.press("label:Edit deck Fixture deck");
  await app.press("label:Move slide Second slide earlier");
  expect(host.batches[0]).toMatchObject({ canvas_id: "cv-fixture", base_revision: 0,
    ops: [{ op: "upsert_deck", deck: { id: "deck-1", title: "Fixture deck", frame_ids: ["frame-2", "frame-1"] } }] });
  await app.press("Undo");
  expect(host.batches[1]).toMatchObject({ base_revision: 1,
    ops: [{ op: "upsert_deck", deck: { frame_ids: ["frame-1", "frame-2"] } }] });
  await app.press("label:Remove slide Second slide");
  expect(host.batches[2]).toMatchObject({ base_revision: 2,
    ops: [{ op: "upsert_deck", deck: { frame_ids: ["frame-1"] } }] });
});

test("CanvasEditor presents the ordered frames and returns to editing without mutations", async () => {
  const host = fixture();
  const app = await openCanvas(host);
  await app.press("label:Present deck Fixture deck");
  await app.waitFor("text:Slide 1 of 2 · First slide");
  expect(app.shows("Add rectangle")).toBe(false);
  await app.press("Next slide");
  await app.waitFor("text:Slide 2 of 2 · Second slide");
  expect(app.enabled("Next slide")).toBe(false);
  await app.press("id:workspace-close");
  await app.press("label:Open workspace");
  await app.waitFor("text:Slide 2 of 2 · Second slide");
  await app.press("Previous slide");
  await app.waitFor("text:Slide 1 of 2 · First slide");
  await app.press("Exit presentation");
  await app.waitFor("Add rectangle");
  expect(host.batches).toEqual([]);
});

test("CanvasEditor stops editing after a refused deck mutation and offers reload", async () => {
  const host = fixture({ deny: true });
  const app = await openCanvas(host);
  await app.press("label:Edit deck Fixture deck");
  await app.press("Delete deck");
  await app.waitFor("The change could not be confirmed. Reload this canvas before editing again.");
  expect(app.enabled("New deck")).toBe(false);
  expect(app.enabled("Reload canvas")).toBe(true);
  await app.press("Reload canvas");
  await app.waitFor("label:Edit deck Fixture deck");
  expect(host.batches.length).toBe(1);
});

test("CanvasEditor saves the selected shape's sketch style and exports that shape", async () => {
  const host = fixture();
  const app = await openCanvas(host);
  await app.press("Add rectangle");
  await app.press("Sketch outline");
  expect(host.batches[1]).toMatchObject({ base_revision: 1,
    ops: [{ op: "upsert_shape", shape: { style: { stroke: "sketch" } } }] });
  await app.press("Export selection as SVG");
  await app.waitFor("Canvas selection exported.");
  expect(host.exports[0].format).toBe("svg");
  const svg = String(host.exports[0].content);
  expect(svg.includes('<svg xmlns="http://www.w3.org/2000/svg"')).toBe(true);
  expect(svg.includes('M 0 0 H 150 V 90 H 0 Z')).toBe(false);
  expect(svg.includes("First slide")).toBe(false);
});

test("compact Chat opens Canvas from the workspace picker", async () => {
  const host = fixture();
  const app = await host.openPanel({ platform: "web", width: 390, height: 844 });
  await app.host.send("aleph.route.changed", { module: "aleph:chat" });
  await openCanvasWorkspace(app);
  await app.waitFor("label:Open canvas Canvas fixture");
  await app.press("label:Back to Chat");
  await app.waitFor("label:Open workspace");
});

async function designFixture(mode: "edit" | "lost" | "feedback" | "conflict" | "create" | "link" | "readOnly" | "pending" = "edit", add: "Add text" | "Add image frame" = "Add text", switchViews = false, invalidFrame = false,
  review?: { width: number; granted: boolean; chatDraft?: string; choices?: { id: string; title: string; revision: number }[]; call(method: string, params: Params): unknown }) {
  const feedback = mode === "feedback";
  const sends: Params[] = [];
  let instance = "one";
  let settle!: (saved: boolean | "lost") => void;
  const pending = new Promise<boolean | "lost">(resolve => { settle = resolve; });
  let linked = mode !== "create" && mode !== "link";
  const links: Params[] = [];
  const previews: Params[] = [];
  const { capture, encoded } = designSelectionFixture();
  const view = feedback ? "design" : "design_draft";
  const kind = feedback ? "prototype" : view;
  const access = { session: "s", kind, delay: false, started: false, other: false, denial: 0 };
  const writes: Params[] = [];
  const reads: number[] = [];
  const exports: Params[] = [];
  const canvas = { id: "cv-fixture", title: "Banner", revision: 0, shapes: [] as Params[], created_at_ms: 1, updated_at_ms: 1 };
  const declaration = { descriptor: { key: { plugin_id: "aleph", tab_id: view }, icon: view, label: view, order: 9, entry: `./workspace/${view}`,
    api_major: 1, trust: "verified", permissions: feedback || mode === "readOnly" ? [] : ["workbench.create"], status: "enabled", status_detail: null, slot: "workspace", view_id: view,
    renderer: feedback ? "pixel_stream" : "native", document_kind: kind, accepts: [kind], capability: view,
    availability: feedback ? "desktop_ipc" : "session", context: ["session", "project"] },
    origin: "builtin", plugin_version: "1.0.0", asset_integrity: null, public_base: "./workspace/", source_revision: 1 };
  const ordinary = { ...declaration, descriptor: { ...declaration.descriptor, key: { plugin_id: "aleph", tab_id: "canvas" },
    icon: "canvas", label: "canvas", order: 1, entry: "./workspace/canvas", permissions: [], view_id: "canvas",
    document_kind: "canvas", accepts: ["canvas"], capability: "canvas", context: ["session"] } };
  const page = { ...ordinary, descriptor: { ...ordinary.descriptor, key: { plugin_id: "aleph", tab_id: "browser" },
    icon: "browser", label: "browser", order: 3, entry: "./workspace/browser", view_id: "browser", renderer: "pixel_stream",
    document_kind: "webpage", accepts: ["webpage"], capability: "browser", availability: "desktop_ipc" } };
  const approval = { ...ordinary, descriptor: { ...ordinary.descriptor, key: { plugin_id: "aleph", tab_id: "approvals" },
    icon: "approvals", label: "approvals", order: 7, entry: "./workspace/approvals", view_id: "approvals",
    document_kind: "approval", accepts: ["approval"], capability: "approvals", context: ["session", "subject"] } };
  const tab = { id: "web", generation: 1, engine: "native", url: "https://fixture.test" };
  const app = await open("../../App.tsx", { platform: "macos", width: 1320, height: 960, ...(review && { width: review.width, height: 844 }),
    storage: { [`aleph.panel.layout.v1:${CONNECTION.endpoint}:${CONNECTION.subject}`]: JSON.stringify({ version: 1, order: [], hidden: [], active: { plugin_id: "aleph", tab_id: "overview" } }) },
    host: { handlers: {
      "aleph.connection": () => ({ ...CONNECTION, workspace_v1: true, native_browser_workspace: feedback || switchViews,
        live_events: true, ...(review && { workspace_design_review_v1: review.granted }) }),
      "aleph.saveCanvasExport": (data: Params) => { exports.push(data); return { ok: true }; },
      "aleph.rpc": ({ method, params }: { method: string; params: Params }) => {
        const ok = (result: unknown) => ({ result });
        if (review && (params?.presentation === "design_review" || method === "canvas.asset.read_chunk")) return review.call(method, params);
        switch (method) {
          case "panel.capabilities.snapshot": return ok({ revision: 1, declarations: switchViews ? [ordinary, page, approval, declaration] : mode === "pending" ? [ordinary, declaration] : [declaration], project_context: { project_id: null, generation: 0 } });
          case "agents.list": return ok({ agents: [{ id: "main", name: "Main Agent" }], default_id: "main" });
          case "sessions.directory": return ok({ state: "default", revision: 0 });
          case "sessions.list": return ok({ sessions: [{ key: "s", label: "Studio", message_count: 1 }], count: 1 });
          case "chat.history": return ok({ session_key: "s", messages: [{ role: "assistant", content: "Studio ready", timestamp: "t0" }], total: 1, active_run: null });
          case "browser.workspace": return ok(params.action === "list" ? { type: "tabs", tabs: [tab] } : { type: "tab", tab });
          case "exec.approvals.pending": return ok({ pending: [{ record: { id: "pending", session_key: "s", command: "Fixture action",
            reason: "Fixture reason", allowed_decisions: ["deny"] }, remaining_ms: 60000 },
            { record: { id: "other", session_key: "elsewhere", command: "Foreign request", allowed_decisions: ["deny"] }, remaining_ms: 60000 }] });
          case "exec.approval.resolve": writes.push(params); break;
          case "browser.design_preview": {
            previews.push(params);
            const operation = params.operation as { action: string };
            if (operation.action === "list") return ok({ resources: [{ resource_id: "prototype", redaction: "safe", revision: 1 }] });
            if (operation.action === "open") return ok({ viewer_id: "preview" });
            if (operation.action === "frame") return ok({ frame: invalidFrame ? "invalid" : encoded });
            if (operation.action === "capture") return ok(capture);
            if (operation.action === "close") return ok({ closed: true });
            writes.push(params);
            break;
          }
          case "chat.send": sends.push(params); return ok({ run_id: "run", session_key: "s" });
          case "workbench.list": {
            const ids = access.other ? [canvas.id, "second"] : [canvas.id];
            if (review?.choices) ids.push(...review.choices.map(row => row.id));
            return ok({ session_instance: instance, keys: linked ? ids.map(id => ({ session: access.session, kind: access.kind, id })) : [] });
          }
          case "canvas.list": {
            const row = { ...canvas, shape_count: canvas.shapes.length };
            if (review?.choices) return ok({ canvases: [row, ...review.choices, { ...row, id: "foreign", title: "Unlinked" }] });
            return ok({ canvases: access.other ? [row, { ...row, id: "second", title: "Other", revision: 1 }] : [row] });
          }
          case "canvas.get": {
            reads.push(canvas.revision);
            if (access.denial) {
              access.started = true;
              return { error: { code: access.denial, message: "Lost access" } };
            }
            const response = ok({ canvas: { ...canvas, id: params.canvas_id }, selection: [] });
            if (!access.delay) return response;
            access.started = true;
            return pending.then(() => response);
          }
          case "canvas.apply": {
            writes.push(params);
            if (mode === "pending" && writes.length === 2) return pending.then(saved => {
              if (!saved) return { error: { code: -32000, message: "Not saved" } };
              canvas.shapes = [(params.ops as { shape: Params }[])[0].shape];
              canvas.revision++;
              return saved === "lost" ? { error: { code: -32000, message: "Lost reply" } } : ok({ revision: canvas.revision });
            });
            canvas.shapes = [(params.ops as {shape: Params}[])[0].shape];
            canvas.revision++;
            if (mode === "conflict" && writes.length === 2) {
              canvas.shapes = [{ ...canvas.shapes[0], text: "Collaborator" }];
              return { error: { code: -32031, message: "Revision conflict" } };
            }
            return mode === "lost" ? { error: { code: -32000, message: "Lost reply" } } : ok({ revision: canvas.revision });
          }
          case "canvas.create":
            writes.push(params);
            return ok({ canvas });
          case "workbench.create":
            links.push(params);
            linked = true;
            return ok({ keys: [], session_instance: "one" });
          case "workbench.apply": writes.push(params); break;
        }
        return { error: { code: -32601, message: "Unavailable" } };
      },
    } } });
  await app.waitUntil(() => app.shows("Dashboard menu") || app.shows("label:Open sessions"));
  if (app.shows("Dashboard menu")) await app.press("Dashboard menu");
  await app.press("label:Open sessions");
  await app.press("label:Open chat Studio");
  await app.waitFor("Studio ready");
  if (review?.chatDraft) await app.type("label:Message", review.chatDraft);
  await openChatView(app, feedback ? "Design preview" : "Design drafts");
  if (mode === "pending" || mode === "edit" || mode === "lost" || mode === "conflict") {
    await app.press("label:Open canvas Banner");
    await app.waitFor("label:Canvas drawing");
    await app.press(add);
    await app.waitUntil(() => writes.length === 1);
  }
  return { app, access, sends, writes, reads, canvas, exports, links, previews, settle, unlink: () => { linked = false; }, recreate: () => { instance = "two"; } };
}

for (const change of ["updated", "unchanged", "recreated", "pending"] as const) {
  test(`design restores image prompt after switching views · ${change}`, async () => {
    const { app, writes, canvas, recreate, settle } = await designFixture("pending", "Add image frame");
    await app.type("label:Image prompt", "Local sunset");
    const saving = change === "pending" ? app.press("Generate image") : null;
    try {
      if (saving) await app.waitUntil(() => writes.length === 2);
      await openChatView(app, "Canvas");
      await app.waitUntil(() => !app.shows("label:Image prompt"));
      if (change === "recreated") recreate();
      if (change !== "unchanged") {
        canvas.revision++;
        canvas.shapes = [{ ...canvas.shapes[0], prompt: "Collaborator sunrise" }];
      }
    } finally { settle(false); await saving; }
    await openChatView(app, "cv-fixture · Design drafts");
    if (change === "recreated") {
      await app.waitFor("Cannot open this resource");
      expect(app.shows("label:Canvas drawing")).toBe(false);
      await openChatView(app, "Design drafts");
      await app.press("label:Open canvas Banner");
    }
    await app.waitFor("label:Canvas drawing");
    if (change === "recreated") {
      expect(app.shows("label:Image prompt")).toBe(false);
      expect(app.shows("label:Selection note")).toBe(false);
    } else expect(app.value("label:Image prompt")).toBe("Local sunset");
    expect(app.shows("The canvas changed. Review your draft before applying it.")).toBe(change === "updated");
    expect(app.shows("Save unconfirmed. Check the latest version before editing.")).toBe(change === "pending");
    expect(writes.length).toBe(saving ? 2 : 1);
    expect(canvas.shapes[0].prompt).toBe(change === "unchanged" ? "" : "Collaborator sunrise");
  });
}

for (const leave of ["close", "directory", "switch"] as const) for (const saved of [true, false]) {
  test(`design in-flight text survives ${leave} and reconciles ${saved ? "success" : "failure"}`, async () => {
    const { app, writes, reads, settle } = await designFixture("pending");
    await app.press("Edit shape text");
    await app.type("label:Shape text", " pending");
    const saving = app.press("Save shape text");
    try {
      await app.waitUntil(() => writes.length === 2);
      if (leave === "close") await app.press("id:workspace-close");
      if (leave === "directory") await app.press("Back to canvases");
      if (leave === "switch") await openChatView(app, "Canvas");
      await app.waitUntil(() => !app.shows("Edit shape text"));
    } finally { settle(saved); await saving; }
    const count = reads.length;
    if (leave === "close") await app.press("label:Open workspace");
    if (leave === "directory") await app.press("label:Open canvas Banner");
    if (leave === "switch") await openChatView(app, "cv-fixture · Design drafts");
    await app.waitFor("label:Canvas drawing");
    expect(reads.length).toBeGreaterThan(count);
    if (saved) {
      await app.waitFor("Text pending");
      expect(app.shows("Copy draft")).toBe(false);
      expect(app.enabled("Add text")).toBe(true);
    } else {
      expect(app.shows("Copy draft")).toBe(true);
      expect(app.texts().some(line => line.startsWith("Your draft: Text pending"))).toBe(true);
      expect(app.enabled("Add text")).toBe(false);
    }
    expect(writes.length).toBe(2);
  });
}

for (const replaced of [true, false]) test(`design pending draft checks session instance and competing content · ${replaced}`, async () => {
  const { app, writes, canvas, settle, recreate } = await designFixture("pending");
  await app.press("Edit shape text");
  await app.type("label:Shape text", " personal");
  const saving = app.press("Save shape text");
  try {
    await app.waitUntil(() => writes.length === 2);
    await app.press("Back to canvases");
    await app.waitFor("label:Open canvas Banner");
    if (replaced) recreate();
    canvas.revision++;
    canvas.shapes = [{ ...canvas.shapes[0], text: "Collaborator" }];
  } finally { settle(false); await saving; }
  await app.press("label:Open canvas Banner");
  await app.waitFor("label:Canvas drawing");
  expect(app.shows("Copy draft")).toBe(!replaced);
  expect(app.texts().some(line => line.includes("personal"))).toBe(!replaced);
  expect(app.enabled("Add text")).toBe(replaced);
  expect(writes.length).toBe(2);
});

test("design keeps stable identity", async () => {
  const { app, writes, canvas } = await designFixture();
  const before = canvas.shapes[0];
  await app.press("Blue");
  await app.waitUntil(() => writes.length === 2);
  const after = canvas.shapes[0];
  expect(after.id).toBe(before.id);
  expect(after.style).toMatchObject({color: "blue"});
  canvas.revision++;
  canvas.shapes = [{ ...after, text: "Agent" }];
  await app.host.send("aleph.event", { topic: "canvas.updated", data: { canvas_id: canvas.id, revision: canvas.revision, ops: [{op: "upsert_shape", shape: canvas.shapes[0]}] } });
  await app.waitFor("Agent");
  if (app.enabled("Undo")) await app.press("Undo");
  const writesFromStaleUndo = writes.length - 2;
  expect(writesFromStaleUndo).toBe(0);
});

test("design undo rechecks the revision even when the update event was missed", async () => {
  const { app, writes, canvas } = await designFixture();
  canvas.shapes = [{ ...canvas.shapes[0], text: "Agent" }];
  canvas.revision++;
  await app.press("Undo");
  await app.waitFor("Agent");
  expect(writes.length).toBe(1);
  await app.press("Redo");
  expect(writes.length).toBe(1);
});

for (const mode of ["link", "create"] as const) test(`design ${mode} associates the existing id with the current instance`, async () => {
  const { app, writes, links } = await designFixture(mode);
  await app.waitFor("No canvases");
  expect(links).toEqual([]);
  if (mode === "create") {
    await app.press("New design draft");
    await app.type("label:Canvas title", "Banner");
    await app.press("Save canvas title");
  } else {
    await app.press("Link existing canvas");
    await app.press("label:Open canvas Banner");
  }
  await app.waitFor("label:Canvas drawing");
  expect(links).toEqual([{ session: "s", session_instance: "one", canvas_id: "cv-fixture", presentation: "design_draft" }]);
  expect(writes.length).toBe(mode === "create" ? 1 : 0);
  await app.press("Back to canvases");
  await app.press("label:Open canvas Banner");
  await app.waitFor("label:Canvas drawing");
  expect(links.length).toBe(1);
});

test("design read only view never offers mutation", async () => {
  const { app, writes } = await designFixture("readOnly");
  expect(app.enabled("New design draft")).toBe(false);
  expect(app.shows("Link existing canvas")).toBe(false);
  await app.press("label:Open canvas Banner");
  await app.waitFor("label:Canvas drawing");
  expect(app.enabled("Add text")).toBe(false);
  expect(writes).toEqual([]);
});

test("design unknown acknowledgement rereads", async () => {
  const { app, writes, reads } = await designFixture("lost");
  await app.waitUntil(() => reads.includes(1));
  const applyCountAfterLostReply = writes.length;
  expect(applyCountAfterLostReply).toBe(1);
});

test("design conflict keeps the draft alongside the latest revision", async () => {
  const { app, writes } = await designFixture("conflict");
  await app.press("Blue");
  await app.waitFor("Collaborator");
  await app.waitFor("Discard draft and reload");
  expect(app.shows("Copy draft")).toBe(true);
  expect(app.enabled("Undo")).toBe(false);
  await app.press("Discard draft and reload");
  expect(writes.length).toBe(2);
});

test("design keyboard, drag, size and export use the selected object", async () => {
  const { app, writes, canvas, exports } = await designFixture();
  const before = canvas.shapes[0];
  await app.drag("label:Canvas drawing", { x: 18, y: 14 });
  expect(writes.length).toBe(2);
  const dragged = canvas.shapes[0];
  await app.keyboard.press("ArrowRight");
  expect(Number(canvas.shapes[0].x) - Number(dragged.x)).toBe(1);
  await app.press("Wider");
  expect(canvas.shapes[0].w).toBe(Number(before.w) + 8);
  await app.press("Edit shape text");
  await app.type("label:Shape text", " Agent");
  await app.press("Save shape text");
  await app.press("Green");
  await app.press("Export selection as SVG");
  await app.waitUntil(() => exports.length === 1);
  const svg = String(exports[0].content);
  expect(svg.includes("Agent")).toBe(true);
  expect(svg.includes("#30a46c")).toBe(true);
});

test("i18n_chat_error_switch retains an invalid preview notice without requesting another frame", async () => {
  const { app, previews } = await designFixture("feedback", "Add text", false, true);
  await app.waitFor("Website feedback");
  await app.press("Open preview 1");
  await app.waitFor("Invalid preview frame.");
  const reads = previews.length;
  await app.setLocaleSettings({ languages: ["zh-CN"] });
  await app.waitFor("预览画面无效。");
  await app.setLocaleSettings({ languages: ["en-US"] });
  await app.waitFor("Invalid preview frame.");
  expect(previews.length).toBe(reads);
});

test("feedback cannot write", async () => {
  const { app, writes: pageWrites, links, previews } = await designFixture("feedback");
  await app.waitFor("Website feedback");
  await app.press("Open preview 1");
  await app.waitFor("id:design-preview-frame");
  await app.press("id:design-preview-frame");
  await app.waitFor(designSelectionFixture().capture.locator);
  expect(app.shows("Add text")).toBe(false);
  await app.press("id:workspace-close");
  await app.waitUntil(() => previews.some(row => (row.operation as Params).action === "close"));
  expect(app.shows("id:design-preview-frame")).toBe(false);
  await openChatView(app, "Design preview");
  await app.waitFor("Open preview 1");
  await app.press("Open preview 1");
  await app.waitFor("id:design-preview-frame");
  expect(previews.filter(row => (row.operation as Params).action === "open").length).toBe(2);
  expect(previews.every(row => row.session_key === "s")).toBe(true);
  await app.host.send("aleph.connection", { ...CONNECTION, state: "disconnected", subject: null });
  await app.waitUntil(() => !app.shows("id:design-preview-frame"));
  expect(app.shows(designSelectionFixture().capture.locator)).toBe(false);
  expect(pageWrites).toEqual([]);
  expect(links).toEqual([]);
});

test("Design draft survives a browser and approvals round trip without resolving the request", async () => {
  const { app, writes } = await designFixture("pending", "Add image frame", true);
  await app.type("label:Image prompt", "Still editing");
  await openChatView(app, "Browser");
  await app.waitFor("label:Browser address");
  expect(app.value("label:Browser address")).toBe("https://fixture.test");
  await openChatView(app, "Approvals");
  await app.waitFor("Fixture reason");
  expect(app.texts()).not.toContain("Foreign request");
  await app.waitFor("Deny");
  await openChatView(app, "cv-fixture · Design drafts");
  await app.waitFor("label:Canvas drawing");
  expect(app.value("label:Image prompt")).toBe("Still editing");
  expect(writes.length).toBe(1);
});

test("CanvasEditor cancels a text draft without a second write", async () => {
  const host = fixture();
  const app = await openCanvas(host);
  await app.press("Add text");
  await app.waitUntil(() => host.batches.length === 1);
  await app.press("Edit shape text");
  await app.type("label:Shape text", "temporary");
  await app.press("Cancel");
  expect(app.shows("label:Shape text")).toBe(false);
  expect(host.batches.length).toBe(1);
});

test("Design draft cancels a text edit without changing the saved shape", async () => {
  const { app, writes, canvas } = await designFixture();
  const before = canvas.shapes[0].text;
  await app.press("Edit shape text");
  await app.type("label:Shape text", "temporary");
  await app.press("Cancel");
  expect(app.shows("label:Shape text")).toBe(false);
  expect(canvas.shapes[0].text).toBe(before);
  expect(writes.length).toBe(1);
});

async function reconnectDesign(app: App, offline?: () => void, review = false) {
  const connected = { ...CONNECTION, workspace_v1: true, native_browser_workspace: false,
    ...(review && { live_events: true, workspace_design_review_v1: true }) };
  await app.host.send("aleph.connection", { ...connected, state: "disconnected", subject: null });
  offline?.();
  await app.host.send("aleph.connection", connected);
  await app.waitUntil(() => app.shows("Dashboard menu") || app.shows("label:Open sessions") || app.shows("Studio ready") || app.shows("label:Canvas drawing"));
  if (!app.shows("Studio ready") && !app.shows("label:Canvas drawing")) {
    if (app.shows("Dashboard menu")) await app.press("Dashboard menu");
    if (!app.shows("label:Open chat Studio")) await app.press("label:Open sessions");
    await app.press("label:Open chat Studio");
    await app.waitFor("Studio ready");
  }
  await app.waitFor("label:Canvas drawing");
}

for (const input of ["Shape text", "Image prompt"] as const) test(`design keeps ${input} through a Shell reconnect`, async () => {
  const { app, writes, canvas } = await designFixture("edit", input === "Shape text" ? "Add text" : "Add image frame");
  if (input === "Shape text") await app.press("Edit shape text");
  const label = "label:" + input;
  await app.type(label, "本地未提交");
  const original = app.value(label);
  await app.compose(label, "zhong");
  await reconnectDesign(app);
  expect(app.shows(label)).toBe(true);
  expect(app.value(label)).toBe(original);
  expect(writes.length).toBe(1);
  if (input === "Shape text") {
    const target = canvas.shapes[0].id;
    await app.press("Save shape text");
    expect(writes).toHaveLength(2);
    expect(canvas.shapes[0]).toMatchObject({ id: target, text: original });
  }
});

for (const change of ["deleted", "replaced", "changed type"]) test(`design keeps text if the target was ${change} during Shell reconnect`, async () => {
  const { app, writes, canvas } = await designFixture();
  await app.press("Edit shape text");
  await app.type("label:Shape text", "未提交的本地草稿");
  const text = app.value("label:Shape text");
  await reconnectDesign(app, () => {
    canvas.revision++;
    const shape = canvas.shapes[0];
    canvas.shapes = change === "deleted" ? [] : [change === "replaced" ? { ...shape, id: "other" } : { ...shape, type: "note" }];
  });
  expect(app.shows("Save shape text")).toBe(false);
  expect(app.shows("Copy draft")).toBe(true);
  expect(app.texts()).toContain(`Your draft: ${text}`);
  await reconnectDesign(app);
  expect(app.texts()).toContain(`Your draft: ${text}`);
  await app.press("Discard draft and reload");
  expect(app.shows("Copy draft")).toBe(false);
  expect(app.enabled("Add text")).toBe(true);
  expect(writes).toHaveLength(1);
});

test("i18n_canvas_switch translates add actions without changing deck and shape defaults", async () => {
  const host = fixture();
  const app = await openCanvas(host);
  await app.setLocaleSettings({ languages: ["zh-CN"] });
  await app.press("新建演示文稿");
  expect(host.batches[0]).toMatchObject({ ops: [{ op: "upsert_deck", deck: { title: "New deck" } }] });
  await app.waitFor("text:添加 First slide");
  await app.waitFor("label:添加幻灯片 First slide");
  await app.setLocaleSettings({ languages: ["en-US"] });
  await app.waitFor("text:Add First slide");
  await app.waitFor("label:Add slide First slide");
  await app.setLocaleSettings({ languages: ["zh-CN"] });
  await app.press("添加便签");
  await app.press("添加文本");
  await app.press("添加幻灯片画框");
  expect(host.batches[1]).toMatchObject({ ops: [{ op: "upsert_shape", shape: { text: "Note" } }] });
  expect(host.batches[2]).toMatchObject({ ops: [{ op: "upsert_shape", shape: { text: "Text" } }] });
  expect(host.batches[3]).toMatchObject({ ops: [{ op: "upsert_shape", shape: { title: "Slide frame" } }] });
});

async function openChatView(app: App, view: string) {
  if (app.shows("label:Open workspace")) await app.press("label:Open workspace");
  if (!app.shows("label:Workspace views")) await app.press("id:workspace-title");
  await app.press(`label:Workspace views >> ${view}`);
}

for (const action of ["send", "reorder", "remove", "recreate", "unlink", "duplicate", "revision", "before", "session", "kind", "late revision"] as const) test(`design selection ${action}`, async () => {
  const { app, sends, writes, canvas, previews, recreate, unlink, access, settle, reads } = await designFixture();
  await app.waitFor("label:Selection note");
  await app.type("label:Selection note", "复核标题");
  const shape = canvas.shapes[0].id;
  const summary = `Canvas · cv-fixture · ${shape} · v1`;
  if (action === "reorder") canvas.shapes.push({ ...canvas.shapes[0], id: "second", text: "Other" });
  if (action === "before") recreate();
  await app.press("Return selection to chat");
  const unavailable = "This selection is no longer available. Select it again.";
  if (action === "before") {
    await app.waitFor(unavailable);
    expect(app.shows(summary)).toBe(false);
    expect(sends.length).toBe(0);
    return;
  }
  await app.waitFor(summary);
  expect(sends.length).toBe(0);
  expect(writes.length).toBe(1);
  expect(previews.length).toBe(0);
  if (action === "remove") await app.press(`label:Remove ${summary}`);
  if (action === "recreate") recreate();
  if (action === "unlink") unlink();
  if (action === "reorder") canvas.shapes.reverse();
  if (action === "duplicate") canvas.shapes.push({ ...canvas.shapes[0] });
  if (action === "revision") ++canvas.revision;
  if (action === "session") access.session = "other";
  if (action === "kind") access.kind = "canvas";
  const before = reads.length;
  if (action === "late revision") access.delay = true;
  const sending = app.press("label:Send");
  if (action === "late revision") {
    try {
      await app.waitUntil(() => access.started);
      await app.host.send("aleph.event", { topic: "canvas.updated", data: { canvas_id: canvas.id, revision: ++canvas.revision, ops: [] } });
    } finally { settle(true); }
  }
  await sending;
  if (["session", "kind", "unlink", "recreate"].includes(action)) expect(reads.length).toBe(before);
  if (action === "send" || action === "reorder" || action === "remove") {
    await app.waitUntil(() => sends.length === 1);
    expect(sends[0].session_key).toBe("s");
    const parts = String(sends[0].message).split("\n");
    expect(parts.length).toBe(action === "remove" ? 1 : 2);
    expect(sends[0].attachments).toBe(undefined);
    const [note, ref] = parts;
    expect(note).toBe("复核标题");
    if (action === "remove") expect(ref).toBe(undefined);
    else expect(JSON.parse(ref)).toEqual({ key: { kind: "canvas", session: "s", id: canvas.id }, revision: "1", selection: { shape_id: shape } });
  } else {
    await app.waitFor(unavailable);
    expect(app.shows(summary)).toBe(false);
    expect(sends.length).toBe(0);
    expect(app.value("label:Message")).toBe("复核标题");
  }
});

for (const change of ["switch", "edit", "revision", "late"] as const) test(`design selection restore ${change}`, async () => {
  const { app, access, settle, canvas, sends } = await designFixture();
  await app.waitFor("label:Selection note");
  await app.compose("label:Selection note", "核对");
  await app.submit("label:Selection note");
  if (change === "edit") {
    await app.press("Edit shape text");
    await app.type("label:Shape text", " pending");
    expect(app.shows("Return selection to chat")).toBe(false);
  }
  if (change === "switch") {
    access.other = true;
    await app.compose("label:Selection note", "zhong");
    expect(app.enabled("Return selection to chat")).toBe(false);
    expect(app.enabled("Back to canvases")).toBe(false);
    await app.submit("label:Selection note");
    expect(app.value("label:Selection note")).toBe("核对zhong");
    expect(app.enabled("Back to canvases")).toBe(true);
  }
  access.delay = change === "late";
  if (access.delay) {
    await app.press("Return selection to chat");
    await app.waitUntil(() => access.started);
    expect(app.enabled("Return selection to chat")).toBe(false);
  }
  await app.press("Back to canvases");
  await app.waitFor("label:Open canvas Banner");
  if (access.delay) { access.delay = false; settle(true); }
  if (change === "switch") {
    await app.press("label:Open canvas Other");
    await app.waitFor("label:Canvas drawing");
    expect(app.shows("label:Selection note")).toBe(false);
    await app.press("Back to canvases");
  }
  if (change === "revision") ++canvas.revision;
  await app.press("label:Open canvas Banner");
  await app.waitFor("label:Canvas drawing");
  if (change === "edit") {
    expect(app.value("label:Shape text")).toBe("Text pending");
    await app.press("Cancel");
  }
  if (change === "revision") expect(app.shows("label:Selection note")).toBe(false);
  else expect(app.value("label:Selection note")).toBe(change === "switch" ? "核对zhong" : "核对");
  expect(sends.length).toBe(0);
  expect(app.value("label:Message")).toBe("");
});

test("design selection returns on a narrow Chinese workspace", async () => {
  const { app, sends } = await designFixture();
  await app.waitFor("label:Selection note");
  await app.setViewport(390, 850);
  await app.setLocaleSettings({ languages: ["zh-CN"] });
  await app.waitFor("label:选区说明");
  await app.type("label:选区说明", "核对");
  await app.press("将选区带回对话");
  await app.waitFor("label:消息");
  expect(app.value("label:消息")).toBe("核对");
  expect(sends.length).toBe(0);
});

for (const change of ["erase", "saved", "away", "later"] as const) test(`design selection prompt ${change}`, async () => {
  const { app, writes, settle, sends } = await designFixture("pending", "Add image frame");
  await app.waitFor("label:Selection note");
  await app.type("label:Image prompt", "x");
  expect(app.shows("label:Selection note")).toBe(false);
  if (change === "erase") {
    await app.keyboard.press("Backspace");
    expect(app.value("label:Image prompt")).toBe("");
  } else {
    const saving = app.press("Generate image");
    try {
      await app.waitUntil(() => writes.length === 2);
      expect(app.shows("label:Selection note")).toBe(false);
      if (change === "away") await openChatView(app, "Canvas");
      if (change === "later") await app.type("label:Image prompt", "y");
    } finally { settle(true); await saving; }
    if (change === "away") {
      await openChatView(app, "cv-fixture · Design drafts");
      await app.waitFor("label:Image prompt");
      expect(sends.length).toBe(0);
    } else await app.waitUntil(() => sends.length === 1);
    if (change === "later") {
      expect(app.value("label:Image prompt")).toBe("xy");
      expect(app.shows("label:Selection note")).toBe(false);
      await app.keyboard.press("Backspace");
    }
    expect(app.value("label:Image prompt")).toBe("x");
  }
  await app.waitFor("label:Selection note");
  await openChatView(app, "Canvas");
  await openChatView(app, "cv-fixture · Design drafts");
  await app.waitFor("label:Selection note");
});

for (const scenario of ["restore", "different", "reject"] as const)
  test(`design selection style prompt ${scenario}`, async () => {
    const { app, writes, settle, sends } = await designFixture("pending", "Add image frame");
    await app.waitFor("label:Selection note");
    const saving = app.press("Blue");
    try {
      await app.waitUntil(() => writes.length === 2);
      await app.type("label:Image prompt", "x");
      if (scenario !== "different") await app.keyboard.press("Backspace");
      expect(app.value("label:Image prompt")).toBe(scenario === "different" ? "x" : "");
      expect(app.shows("label:Selection note")).toBe(false);
    } finally { settle(scenario !== "reject"); await saving; }
    if (scenario === "reject") await app.waitFor("Save unconfirmed. Check the latest version before editing.");
    if (scenario === "restore") await app.waitFor("label:Selection note");
    else expect(app.shows("label:Selection note")).toBe(false);
    expect(app.value("label:Image prompt")).toBe(scenario === "different" ? "x" : "");
    expect(writes.length).toBe(2);
    expect(sends.length).toBe(0);
  });

for (const scenario of ["original", "later space"] as const)
  test(`design selection lost generation prompt ${scenario}`, async () => {
    const { app, writes, reads, settle, sends, canvas } = await designFixture("pending", "Add image frame");
    await app.waitFor("label:Selection note");
    await app.type("label:Image prompt", " x ");
    const saving = app.press("Generate image");
    try {
      await app.waitUntil(() => writes.length === 2);
      if (scenario === "later space") await app.type("label:Image prompt", " ");
    } finally { settle("lost"); await saving; }
    await app.waitFor("Save unconfirmed. Check the latest version before editing.");
    expect(canvas.shapes[0].prompt).toBe("x");
    expect(reads[reads.length - 1]).toBe(2);
    expect(app.value("label:Image prompt")).toBe(scenario === "original" ? " x " : " x  ");
    expect(app.shows("label:Selection note")).toBe(false);
    await openChatView(app, "Canvas");
    await openChatView(app, "cv-fixture · Design drafts");
    await app.waitFor("label:Image prompt");
    expect(app.value("label:Image prompt")).toBe(scenario === "original" ? "x" : " x  ");
    if (scenario === "original") await app.waitFor("label:Selection note");
    else expect(app.shows("label:Selection note")).toBe(false);
    expect(writes.length).toBe(2);
    expect(sends.length).toBe(0);
  });

for (const scenario of ["reject", "confirm", "trimmed away", "edited away", "later space"] as const)
  test(`design selection pending prompt ${scenario}`, async () => {
    const { app, writes, settle, sends } = await designFixture("pending", "Add image frame");
    const away = scenario.endsWith("away");
    await app.waitFor("label:Selection note");
    await app.type("label:Image prompt", away ? " x " : "x");
    const saving = app.press("Generate image");
    try {
      await app.waitUntil(() => writes.length === 2);
      if (scenario === "reject" || scenario === "confirm") {
        await app.type("label:Image prompt", "y");
        await app.keyboard.press("Backspace");
        expect(app.value("label:Image prompt")).toBe("x");
      } else if (scenario === "edited away" || scenario === "later space") {
        await app.type("label:Image prompt", " ");
      }
      expect(app.shows("label:Selection note")).toBe(false);
      if (away) await openChatView(app, "Canvas");
    } finally { settle(scenario !== "reject"); await saving; }
    if (away) {
      await openChatView(app, "cv-fixture · Design drafts");
      await app.waitFor("label:Image prompt");
      expect(sends.length).toBe(0);
    } else if (scenario === "reject") {
      await app.waitFor("Save unconfirmed. Check the latest version before editing.");
      expect(sends.length).toBe(0);
    } else await app.waitUntil(() => sends.length === 1);
    expect(app.value("label:Image prompt")).toBe(scenario === "edited away" ? " x  " : scenario === "later space" ? "x " : "x");
    if (scenario === "confirm" || scenario === "trimmed away") await app.waitFor("label:Selection note");
    else expect(app.shows("label:Selection note")).toBe(false);
    expect(writes.length).toBe(2);
  });

test("design selection after removing the last annotation", async () => {
  const { app, canvas } = await designFixture("pending");
  await openChatView(app, "Canvas");
  const text = canvas.shapes[0];
  canvas.shapes = [{ ...text, type: "image", asset_id: "asset" }, { ...text, id: "mark" }];
  await openChatView(app, "cv-fixture · Design drafts");
  await app.press("Use mark Text");
  expect(app.shows("label:Selection note")).toBe(false);
  await app.press("Remove mark Text");
  expect(app.shows("label:Selection note")).toBe(true);
});

for (const width of [390, 1320]) for (const granted of [false, true]) {
  test(`design review entry ${width} ${granted}`, async () => {
    const calls: Params[] = [];
    const { app, writes, links, sends } = await designFixture("edit", "Add text", false, false, {
      width, granted, call(method, params) {
        calls.push({ method, ...params });
        return { result: { session_instance: "one", reviews: [] } };
      },
    });
    await app.waitFor("Edit shape text");
    expect(calls.length).toBe(0);
    if (granted) {
      await app.press("Compare designs");
      await app.waitFor("Back to draft");
      expect(calls).toEqual([{ method: "workbench.list", session: "s", session_instance: "one", presentation: "design_review" }]);
      await app.press("Back to draft");
      await app.waitFor("Edit shape text");
    } else expect(app.shows("Compare designs")).toBe(false);
    expect(writes.length).toBe(1);
    expect(links.length + sends.length).toBe(0);
  });
}

async function reviewFixture(width: number, fault?: "compose" | "configure" | "prototype" | "receipt" | "chunk" | "pending" | "capacity" | "reading" | "images" | "large" | "conflict" | "lost" | "saving" | "wrongRead" | "duplicate" | "third" | "busy" | "denied", matchLabelJson = "April invoice") {
  const assets: Params[] = [];
  const creates: Params[] = [], reads: Params[] = [], applies: Params[] = [];
  type Option = { source: Params; interaction: unknown; decision: unknown; annotations: Params[] };
  const reviews = new Map<unknown, Option[][]>();
  const receipts = new Map<unknown, Params>();
  const compositions = new Map<string, Params>();
  function collaborate(recompose = false) {
    const [id, versions] = [...reviews.entries()][0];
    if (recompose) {
      const previous = compositions.get(`${id}:${versions.length}`)!;
      compositions.set(`${id}:${versions.length + 1}`, { ...previous, appearance: previous.layout, layout: previous.appearance });
    }
    versions.push(versions[versions.length - 1].map((option, i) => ({ ...option, decision: "keep",
      annotations: [...option.annotations, { id: `note${versions.length}-${i}`, anchor: { kind: "element", element_id: fault === "large" ? "box0" : "box" }, text: `Check spacing ${i}` }] })));
  }
  let lists = 0, release!: () => void;
  const waiting = new Promise<void>(resolve => { release = resolve; });
  const state = { fault, wrongComposition: "", delayPrototype: false, changeTargets: false, hidden: new Set<unknown>(), listFailed: false };
  const fixture = await designFixture("edit", "Add text", false, false, {
    chatDraft: fault === "compose" ? "Existing draft" : undefined,
    choices: fault === "compose" ? [{ id: "second", title: "Other", revision: 1 }, { id: "third", title: "Search", revision: 2 }] : undefined,
    granted: true, width, call(method, params) {
      const { review_id, session_instance, revision, source, chunk } = params;
      const key = { review_id, session_instance, revision };
      if (method === "workbench.list") {
        lists++;
        if (state.listFailed) return { error: { code: -32603, message: "Unavailable" } };
        return { result: { session_instance, reviews: [...reviews].map(([review_id, versions]) =>
          ({ review_id, revision: String(versions.length) })).filter(row => !state.hidden.has(row.review_id)) } };
      }
      const busy = { error: { code: -32099, message: "Busy", data: { outcome: "not_executed" } } };
      if (method === "workbench.create") {
        creates.push(params);
        if (state.fault === "busy") return busy;
        if (state.fault === "capacity") return { error: { code: -32602, message: "Capacity" } };
        if (!reviews.has(review_id)) reviews.set(review_id, [(params.sources as Params[]).map(source =>
          ({ source, interaction: null, decision: null, annotations: [] }))]);
        const result = { ...key, revision: "1", session_instance: state.fault === "receipt" ? "other" : session_instance };
        return state.fault === "pending" ? waiting.then(() => ({ result })) : { result };
      }
      if (method === "canvas.asset.read_chunk") {
        assets.push(params);
        if (params.canvas_id !== "second") return { error: { code: -32003, message: "Denied" } };
        return waiting.then(() => ({ result: { offset: 0, next_offset: 49152, size: 49153, mime_type: "image/png", data: "A".repeat(65536) } }));
      }
      const versions = reviews.get(review_id);
      if (!versions) return { error: { code: -32004, message: "Unknown review" } };
      if (method === "workbench.apply") {
        applies.push(params);
        if (state.fault === "busy") return busy;
        if (receipts.has(params.request_id)) return { result: receipts.get(params.request_id) };
        if (state.fault === "conflict") collaborate();
        if (params.base_revision !== String(versions.length)) return { error: { code: -32031, message: "Conflict" } };
        const change = params.change as Params;
        const selected = change.source as Params;
        if (change.op === "compose") {
          const { appearance, layout, behavior } = change;
          const interaction = versions[versions.length - 1].find(option => option.source.canvas_id === (behavior as Params).canvas_id &&
            option.source.revision === (behavior as Params).revision)?.interaction;
          compositions.set(`${review_id}:${versions.length + 1}`, { appearance, layout, behavior, interaction });
        }
        versions.push(versions[versions.length - 1].map(option => {
          if (change.op === "compose") return option;
          if (option.source.canvas_id !== selected.canvas_id || option.source.revision !== selected.revision) return option;
          return change.op === "decide" ? { ...option, decision: change.decision }
            : change.op === "configure" ? { ...option, interaction: change.interaction }
            : change.op === "clear_interaction" ? { ...option, interaction: null }
            : { ...option, annotations: [...option.annotations, change.annotation as Params] };
        }));
        const result = { ...key, revision: String(versions.length) };
        receipts.set(params.request_id, result);
        if (state.fault === "lost") return { result: { ...result, revision: "99" } };
        if (state.fault === "third") collaborate();
        return state.fault === "saving" ? waiting.then(() => ({ result })) : { result };
      }
      if (method !== "workbench.get") throw new Error(method);
      reads.push(params);
      if (state.fault === "denied") return { error: { code: -32008, message: "Denied" } };
      if (!source) {
        const sources = versions[state.fault === "wrongRead" ? 0 : Number(revision) - 1];
        if (!sources) return { error: { code: -32602, message: "Unknown revision" } };
        if (state.fault === "prototype") {
          const interaction = { input: "box", action: width === 390 ? "filter" : "toggle",
            targets: state.changeTargets ? ["other", "match"] : ["match", "other"] };
          const derived = { appearance: { source: sources[0].source, element_id: "box" },
            layout: { source: sources[1].source, element_id: "box" }, behavior: sources[1].source, interaction };
          const reply = { result: { session_instance, review: { review_id, revision, derived,
            sources: sources.map((option, i) => i === 1 ? { ...option, interaction } : option) } } };
          return state.delayPrototype ? waiting.then(() => reply) : reply;
        }
        let derived = compositions.get(`${review_id}:${revision}`) ?? null;
        if (derived && state.wrongComposition === "appearance") derived = { ...derived, appearance: derived.layout };
        if (derived && state.wrongComposition === "layout") derived = { ...derived, layout: derived.appearance };
        if (derived && state.wrongComposition === "behavior") derived = { ...derived, behavior: sources[1].source };
        if (derived && state.wrongComposition === "interaction") derived = { ...derived, interaction: { input: "box", action: "toggle", targets: ["match"] } };
        if (derived && state.wrongComposition === "both") {
          const interaction = { input: "box", action: "toggle", targets: ["match"] };
          return { result: { session_instance, review: { review_id, revision, derived: { ...derived, interaction },
            sources: sources.map((option, i) => i === 2 ? { ...option, interaction } : option) } } };
        }
        const reply = { result: { session_instance, review: { review_id, revision, sources, derived } } };
        if (state.fault === "reading") return waiting.then(() => state.fault === "denied"
          ? { error: { code: -32008, message: "Denied" } } : reply);
        return state.fault === "third" && revision === "3" ? waiting.then(() => reply) : reply;
      }
      const first = (source as Params).canvas_id === "second";
      const box = { id: "box", x: first ? -150 : 150, y: -80, w: 120, h: 40, z: "a1", style: { color: "blue" } };
      const shapes = state.fault === "large" ? Array.from({ length: 5000 }, (_, i) => ({ ...box,
        id: `box${i}`, x: i % 100 * 130 - 6500, y: Math.floor(i / 100) * 50, type: "text", text: `Line ${i}` }))
        : state.fault === "duplicate" ? [{ ...box, type: "text", text: "Find offers" }, { ...box, type: "text", text: "Another box" }]
        : state.fault === "images" ? [{ ...box, type: "image", asset_id: first ? "old" : "other" },
          { ...box, id: "html", type: "html", asset_id: "never", z: "a2", x: 0 }]
        : (fault === "compose" || fault === "configure" || state.fault === "prototype") && !first ? [{ ...box, type: "text", text: "Latest deals" },
          { ...box, id: "match", y: 10, z: "a2", type: "text", text: "April invoice" },
          { ...box, id: "other", y: 60, z: "a3", type: "text", text: "March invoice" }]
        : [{ ...box, type: "text", text: first ? "Find offers" : "Latest deals" }];
      const drawing = JSON.stringify({ title: first ? "Archived search" : "Archived layout", decks: [], timeline: null, shapes })
        .replace("April invoice", matchLabelJson);
      const start = Number(chunk) * 524288;
      const piece = drawing.slice(start, start + 524288);
      const data = [];
      for (let i = 0; i < piece.length; i += 49152) data.push(btoa(piece.slice(i, i + 49152)));
      return { result: { ...key, source, chunk: state.fault === "chunk" && !first ? 1 : chunk,
        chunks: Math.ceil(drawing.length / 524288), data } };
    },
  });
  const { app, access } = fixture;
  await app.waitFor("Edit shape text");
  access.other = fault !== "compose";
  await app.press("Compare designs");
  await app.waitFor("Create review");
  expect(app.enabled("Create review")).toBe(false);
  await app.press("#2 · v1 · Other");
  await app.press("#1 · v1 · Banner");
  if (fault === "compose") await app.press("#3 · v2 · Search");
  await app.press("Create review");
  const notify = (instance: string) => app.host.send("aleph.event", { topic: "workbench.changed",
    data: { session_key: "s", session_instance: instance, kind: "design_review" } });
  return { ...fixture, assets, creates, reads, applies, collaborate, reviews, state, release, notify, lists: () => lists };
}

for (const width of [390, 1320]) test(`design review retained sources and history ${width}`, async () => {
  const { collaborate, app, creates, reads, writes, sends, links, access, canvas, notify, release } = await reviewFixture(width, "pending");
  await app.waitUntil(() => creates.length === 1);
  await notify("one");
  expect(app.shows("Create review")).toBe(false);
  expect(creates[0].sources).toEqual([{ canvas_id: "second", revision: "1" }, { canvas_id: canvas.id, revision: "1" }]);
  expect(creates[0].review_id === creates[0].request_id).toBe(false);
  release();
  await app.waitFor("Find offers");
  await app.waitFor("label:Design preview");
  expect(app.layout("label:Design preview")!.width > 100).toBe(true);
  expect(reads[0]).toEqual({ session: "s", session_instance: "one", presentation: "design_review", review_id: creates[0].review_id, revision: "1" });
  await app.press("Option 2");
  await app.waitFor("Latest deals");
  expect(app.shows("Find offers")).toBe(false);
  collaborate();
  access.other = false;
  canvas.revision++;
  await app.press("Review list");
  await app.press("Review 1 · v2");
  await app.waitFor("Check spacing 0");
  await app.waitFor("label:Design preview");
  expect(app.shows("Kept")).toBe(true);
  await app.type("label:Review version", "1");
  await app.press("View version");
  await app.waitFor("Undecided");
  expect(app.shows("Check spacing 0")).toBe(false);
  expect(creates.length).toBe(1);
  expect(writes.length).toBe(1);
  expect(sends.length + links.length).toBe(0);
});

test("design review wrong receipt and final chunk fail closed, retry retains request", async () => {
  const { app, reads, creates, state, notify } = await reviewFixture(1320, "receipt");
  await app.waitFor("Retry same request");
  expect(reads.length).toBe(0);
  await app.press("Back to draft");
  await app.press("Compare designs");
  state.fault = "chunk";
  await app.press("Retry same request");
  await app.waitUntil(() => reads.length === 3 && app.shows("Refresh"));
  expect(creates[1]).toEqual(creates[0]);
  expect(app.shows("Find offers")).toBe(false);
  state.fault = undefined;
  await app.press("Refresh");
  await app.waitFor("Find offers");
  expect(creates.length).toBe(2);
  await notify("other");
  expect(reads.length).toBe(6);
  state.fault = "chunk";
  await notify("one");
  await app.waitFor("Could not verify this review. Refresh to try again.");
  expect(app.shows("Find offers")).toBe(false);
  expect(creates.length).toBe(2);
});

test("design review needs a writable role", async () => {
  const { app } = await designFixture("readOnly", "Add text", false, false, {
    width: 1320, granted: true, call() { throw new Error("unexpected review RPC"); },
  });
  await app.press("label:Open canvas Banner");
  await app.waitFor("label:Canvas drawing");
  expect(app.shows("Compare designs")).toBe(false);
});

test("design review reconnect clears contents and requires a fresh directory", async () => {
  const { collaborate, app, lists, reads, creates } = await reviewFixture(1320);
  await app.waitFor("Find offers");
  collaborate();
  await reconnectDesign(app, () => expect(app.shows("Find offers")).toBe(false), true);
  expect(app.shows("Find offers")).toBe(false);
  expect(lists()).toBe(1);
  await app.press("Compare designs");
  await app.waitFor("Review 1 · v2");
  expect(lists()).toBe(2);
  expect(reads.length).toBe(3);
  expect(creates.length).toBe(1);
});

test("design review late receipt after disconnect cannot trigger reads", async () => {
  const { app, reads, creates, release } = await reviewFixture(390, "pending");
  await app.waitUntil(() => creates.length === 1);
  await reconnectDesign(app, release);
  expect(app.shows("Compare designs")).toBe(false);
  expect(app.shows("Find offers")).toBe(false);
  expect(reads.length).toBe(0);
});

test("design review protects active editing and rejects replaced instance", async () => {
  const { app, recreate, writes } = await designFixture("edit", "Add text", false, false, {
    width: 1320, granted: true, call() { return { result: { session_instance: "one", reviews: [] } }; },
  });
  await app.waitFor("Edit shape text");
  await app.compose("label:Selection note", "复核");
  expect(app.enabled("Compare designs")).toBe(false);
  await app.submit("label:Selection note");
  await app.press("Edit shape text");
  await app.type("label:Shape text", "unsaved");
  expect(app.enabled("Compare designs")).toBe(false);
  await app.press("Cancel");
  recreate();
  await app.press("Compare designs");
  await app.waitFor("Could not verify this review. Refresh to try again.");
  expect(app.shows("Create review")).toBe(false);
  expect(writes.length).toBe(1);
});

test("design review limits ordered choices to eight trusted linked revisions", async () => {
  const title = "Duplicate long design title for comparison";
  const choices = Array.from({ length: 8 }, (_, i) => ({ id: `item${i}`, title, revision: 1 }));
  choices.push({ id: "unsafe", title: "Unsafe", revision: Number.MAX_SAFE_INTEGER + 1 });
  const { app, writes, links, sends } = await designFixture("edit", "Add text", false, false, {
    width: 390, granted: true, choices, call() { return { result: { session_instance: "one", reviews: [] } }; },
  });
  await app.waitFor("label:Selection note");
  await app.type("label:Selection note", "Check me");
  await app.press("Compare designs");
  await app.waitFor("Create review");
  expect(app.shows("#10 · v1 · Unlinked")).toBe(false);
  expect(app.shows("#10 · v9007199254740992 · Unsafe")).toBe(false);
  const option = (i: number) => `#${i} · v1 · ${title.slice(0, 24)}`;
  for (let i = 2; i <= 9; i++) await app.press(option(i));
  expect(app.enabled("#1 · v1 · Banner")).toBe(false);
  await app.press(`✓ 1 · ${option(2)}`);
  expect(app.shows(`✓ 1 · ${option(3)}`)).toBe(true);
  expect(app.enabled("#1 · v1 · Banner")).toBe(true);
  await app.press("Back to draft");
  expect(app.value("label:Selection note")).toBe("Check me");
  expect(writes.length).toBe(1);
  expect(links.length + sends.length).toBe(0);
});

test("design review Chinese narrow workspace and permission revocation", async () => {
  const { collaborate, app, reads, creates } = await reviewFixture(390);
  await app.waitFor("Find offers");
  collaborate();
  await app.setLocaleSettings({ languages: ["zh-CN"] });
  await app.waitFor("方案 2");
  await app.waitFor("label:设计预览");
  await app.press("批注 box");
  await app.waitFor("label:批注");
  expect(app.enabled("添加批注")).toBe(false);
  await app.press("方案 2");
  await app.waitFor("Latest deals");
  await app.press("评审列表");
  await app.press("评审 1 · 版本 2");
  await app.waitFor("已保留");
  await app.host.send("aleph.connection", { ...CONNECTION, workspace_v1: true, live_events: true, workspace_design_review_v1: false });
  await app.waitUntil(() => !app.shows("Check spacing 0"));
  expect(app.shows("Find offers")).toBe(false);
  expect(app.shows("比较方案")).toBe(false);
  expect(creates.length).toBe(1);
  expect(reads.length).toBe(6);
});

for (const width of [390, 1320]) {
  test(`design review rejected create allows reselection ${width}`, async () => {
    const { app, creates, reads, state, canvas } = await reviewFixture(width, "capacity");
    await app.waitFor("Could not verify this review. Refresh to try again.");
    expect(app.shows("Retry same request")).toBe(false);
    state.fault = undefined;
    await app.press("Refresh");
    await app.waitFor("Create review");
    expect(app.enabled("Create review")).toBe(false);
    expect(creates.length).toBe(1);
    expect(app.shows("Review 1 · v2")).toBe(false);
    await app.press("#1 · v1 · Banner");
    await app.press("#2 · v1 · Other");
    await app.press("Create review");
    await app.waitFor("Latest deals");
    expect(creates[1].request_id === creates[0].request_id).toBe(false);
    expect(creates[1].review_id === creates[0].review_id).toBe(false);
    expect(creates[1].sources).toEqual([{ canvas_id: canvas.id, revision: "1" }, { canvas_id: "second", revision: "1" }]);
    expect(reads.length).toBe(3);
    expect(reads.every(row => row.review_id === creates[1].review_id)).toBe(true);
    await app.press("Review list");
    await app.press("Review 1 · v1");
    await app.waitFor("Latest deals");
  });

  test(`design review revalidates ordered choices ${width}`, async () => {
    const { app, creates, canvas, notify, lists } = await reviewFixture(width);
    await app.waitFor("Find offers");
    await app.press("Review list");
    await app.press("#2 · v1 · Other");
    await app.press("#1 · v1 · Banner");
    const before = lists();
    await notify("one");
    await app.waitUntil(() => lists() > before && app.shows("Create review"));
    expect(app.shows("✓ 1 · #2 · v1 · Other")).toBe(true);
    expect(app.shows("✓ 2 · #1 · v1 · Banner")).toBe(true);
    canvas.revision++;
    await notify("one");
    await app.waitFor("#1 · v2 · Banner");
    expect(app.enabled("Create review")).toBe(false);
    expect(app.shows("✓ 1 · #2 · v1 · Other")).toBe(true);
    expect(creates.length).toBe(1);
  });

  test(`design review coalesces reads during composition ${width}`, async () => {
    const { app, creates, reads, state, notify, release } = await reviewFixture(width);
    await app.waitFor("Find offers");
    await app.press("Option 2");
    await app.waitFor("Latest deals");
    const label = "label:Review version";
    await app.type(label, "12");
    await app.compose(label, "san");
    state.fault = "reading";
    await notify("one");
    await app.waitUntil(() => reads.length === 4);
    expect(app.shows("Latest deals")).toBe(false);
    expect(app.shows("label:Design preview")).toBe(false);
    expect(app.value(label)).toBe("12");
    await notify("one");
    await notify("one");
    release();
    await app.waitFor("Latest deals");
    expect(reads.length).toBe(7);
    expect(app.enabled("View version")).toBe(false);
    await app.compose(label, "");
    expect(app.value(label)).toBe("12");
    await notify("one");
    await app.waitUntil(() => reads.length === 10 && app.shows("Latest deals"));
    await app.keyboard.press("Backspace");
    expect(app.value(label)).toBe("1");
    expect(creates.length).toBe(1);
  });

  test(`design review canvas denial retires pending receipt ${width}`, async () => {
    const { app, access, canvas, creates, reads, release } = await reviewFixture(width, "pending");
    await app.waitUntil(() => creates.length === 1);
    access.denial = width === 390 ? -32008 : -32009;
    const update = (canvas_id: string) => app.host.send("aleph.event", { topic: "canvas.updated",
      data: { canvas_id, revision: canvas.revision + 1, ops: [] } });
    await update("second");
    expect(access.started).toBe(false);
    await update(canvas.id);
    await app.waitUntil(() => access.started && !app.shows("Back to draft"));
    release();
    await app.waitFor("label:Canvas drawing");
    expect(app.shows("Compare designs")).toBe(false);
    expect(app.shows("Find offers")).toBe(false);
    expect(reads.length).toBe(0);
  });
}

for (const width of [390, 1320]) {
  test(`design review preview drops stale image chunks ${width}`, async () => {
    const { app, assets, release } = await reviewFixture(width, "images");
    await app.waitFor("label:Design preview");
    await app.waitUntil(() => assets.length === 1);
    expect(assets[0]).toEqual({ canvas_id: "second", asset_id: "old", offset: 0 });
    await app.press("Option 2");
    await app.waitFor("The original image is unavailable.");
    release();
    await app.press("Review list");
    await app.waitFor("Create review");
    expect(app.shows("label:Design preview")).toBe(false);
    expect(assets.length).toBe(2);
    expect(assets[1]).toEqual({ canvas_id: "cv-fixture", asset_id: "other", offset: 0 });
  });

  test(`design review preview pages 5000 shapes ${width}`, async () => {
    const { app, reads } = await reviewFixture(width, "large");
    await app.waitFor("label:Design preview");
    await app.waitFor("Line 0");
    expect(app.shows("Line 24")).toBe(false);
    await app.press("Next shapes");
    await app.waitFor("Line 24");
    expect(app.shows("Line 0")).toBe(false);
    await app.press("Option 2");
    await app.waitFor("Line 0");
    expect(reads.length).toBe(5);
  });
}

for (const width of [390, 1320]) test(`design review preview fits same-name shapes and preserves layers ${width}`, () => {
  const left = { type: "text", text: "Same", id: "a", z: "a2", x: -200, y: -50, w: 100, h: 40 };
  const right = { ...left, id: "b", z: "a1", x: 300, y: 50 };
  const shapes = [left, right];
  const frame = previewFrame(shapes, width, 224)!;
  expect(frame.x + left.x * frame.scale > 0).toBe(true);
  expect(frame.y + left.y * frame.scale > 0).toBe(true);
  expect(frame.x + (right.x + right.w) * frame.scale < width).toBe(true);
  expect(frame.y + (right.y + right.h) * frame.scale < 224).toBe(true);
  expect((right.x - left.x) * frame.scale > 200).toBe(true);
  expect(shapes.sort(canvasLayerOrder).map(shape => shape.id)).toEqual(["b", "a"]);
  expect(previewFrame([], width, 224)).toBe(undefined);
});

for (const width of [390, 1320]) test(`design review writes and historical annotations ${width}`, async () => {
  const { app, writes, sends } = await reviewFixture(width);
  await app.waitFor("Find offers");
  await app.press("Adopt");
  await app.waitFor("Adopted");
  await app.press("Keep");
  await app.waitFor("Kept");
  await app.press("Discard");
  await app.waitFor("Discarded");
  await app.press("Annotate box");
  await app.type("label:Annotation", "Spacing");
  await app.press("Add annotation");
  await app.waitFor("Spacing");
  await app.waitFor("Element · box");
  await app.type("label:Review version", "2");
  await app.press("View version");
  await app.waitFor("Adopted");
  expect(app.shows("Spacing")).toBe(false);
  expect(app.shows("Adopt")).toBe(false);
  expect(app.shows("Annotate box")).toBe(false);
  await app.press("Latest version");
  await app.waitFor("Spacing");
  expect(writes.length).toBe(1);
  expect(sends.length).toBe(0);
});

test("design review apply retries the same annotation after a wrong receipt", async () => {
  const { app, applies, creates, reads, notify, state } = await reviewFixture(390, "lost");
  await app.waitFor("Find offers");
  await app.press("Annotate box");
  await app.type("label:Annotation", "Keep this");
  await app.press("Add annotation");
  await app.waitFor("Retry same request");
  await notify("one");
  expect(reads.length).toBe(3);
  expect(applies.length).toBe(1);
  const { request_id, change } = applies[0];
  const { id } = (change as { annotation: Params }).annotation;
  expect(typeof id).toBe("string");
  expect(typeof request_id).toBe("string");
  expect(applies[0]).toEqual({ session: "s", session_instance: "one", presentation: "design_review",
    review_id: creates[0].review_id, request_id, base_revision: "1", change: { op: "annotate",
      source: { canvas_id: "second", revision: "1" }, annotation: { id, text: "Keep this", anchor: { kind: "element", element_id: "box" } } } });
  await app.press("Back to draft");
  await app.press("Compare designs");
  state.fault = undefined;
  await app.press("Retry same request");
  await app.waitFor("Keep this");
  expect(applies[1]).toEqual(applies[0]);
  expect(applies.length).toBe(2);
});

test("design review apply conflict preserves only the matching draft and requires confirmation", async () => {
  const { app, applies, state, notify, canvas } = await reviewFixture(1320, "conflict");
  await app.waitFor("Find offers");
  const label = "label:Annotation";
  await app.press("Option 2");
  await app.press("Annotate box");
  await app.type(label, "Original");
  await app.compose(label, "san");
  await notify("one");
  expect(app.enabled("Add annotation")).toBe(false);
  expect(app.enabled("Option 1")).toBe(false);
  await app.compose(label, "");
  await app.waitFor("Latest deals");
  expect(app.value(label)).toBe("Original");
  await app.press("Option 1");
  await app.press("Annotate box");
  expect(app.value(label)).toBe("");
  await app.type(label, "Other note");
  await app.press("Option 2");
  expect(app.value(label)).toBe("Original");
  await app.press("Add annotation");
  await app.waitFor("Review changed. Refresh and confirm your change again.");
  state.fault = undefined;
  await app.press("Refresh");
  await app.waitFor("Check spacing 1");
  expect(app.value(label)).toBe("Original");
  expect(applies.length).toBe(1);
  await app.press("Add annotation");
  await app.waitFor("Original");
  expect(app.shows("Check spacing 1")).toBe(true);
  expect(applies[1].base_revision).toBe("2");
  expect(applies[1].change).toEqual(applies[0].change);
  expect(applies[1].request_id === applies[0].request_id).toBe(false);
  expect((applies[1].change as Params).source).toEqual({ canvas_id: canvas.id, revision: "1" });
  expect(app.value(label)).toBe("");
  await app.press("Option 1");
  expect(app.value(label)).toBe("Other note");
});

test("design review apply checks its exact revision before a newer notification", async () => {
  const { app, applies, reads, notify, collaborate, release } = await reviewFixture(390, "saving");
  await app.waitFor("Find offers");
  await app.press("Adopt");
  await app.waitUntil(() => applies.length === 1);
  expect(app.shows("Adopt")).toBe(false);
  collaborate();
  await notify("one");
  release();
  await app.waitFor("Check spacing 0");
  expect(reads.filter(row => !row.source).map(row => row.revision)).toEqual(["1", "2", "3"]);
  expect(applies.length).toBe(1);
  expect(app.shows("Kept")).toBe(true);
});

test("design review apply rejects missing content and refreshes without writing again", async () => {
  const { app, applies, state } = await reviewFixture(390, "wrongRead");
  await app.waitFor("Find offers");
  await app.press("Discard");
  await app.waitFor("Could not verify this review. Refresh to try again.");
  expect(app.shows("Undecided")).toBe(false);
  state.fault = undefined;
  await app.press("Refresh");
  await app.waitFor("Discarded");
  expect(applies.length).toBe(1);
});

test("design review apply rejects ambiguous and unavailable targets", async () => {
  const { app, applies, notify, state } = await reviewFixture(390);
  await app.waitFor("Find offers");
  await app.press("Annotate box");
  await app.type("label:Annotation", "Bound to box");
  state.fault = "duplicate";
  await notify("one");
  await app.waitFor("Another box");
  expect(app.shows("Annotate box")).toBe(false);
  expect(app.shows("label:Annotation")).toBe(false);
  state.fault = "images";
  await notify("one");
  await app.waitFor("label:Design preview");
  expect(app.shows("Annotate box")).toBe(false);
  expect(app.shows("Annotate html")).toBe(false);
  expect(applies.length).toBe(0);
});

test("design review apply preserves a draft across notifications and explicit history", async () => {
  const { app, collaborate, notify, applies } = await reviewFixture(390);
  await app.waitFor("Find offers");
  await app.press("Annotate box");
  await app.type("label:Annotation", "Draft");
  collaborate();
  await notify("one");
  await app.waitFor("Check spacing 0");
  expect(app.value("label:Annotation")).toBe("Draft");
  expect(app.shows("Review version · v2")).toBe(true);
  await app.type("label:Review version", "1");
  await app.press("View version");
  await app.waitFor("Undecided");
  await notify("one");
  await app.waitFor("Latest version");
  expect(app.shows("Add annotation")).toBe(false);
  await app.press("Latest version");
  await app.waitFor("Check spacing 0");
  expect(app.value("label:Annotation")).toBe("Draft");
  expect(applies.length).toBe(0);
});

test("design review apply retires a late receipt on disconnect", async () => {
  const { app, release, reads, applies } = await reviewFixture(390, "saving");
  await app.waitFor("Find offers");
  await app.press("Keep");
  await app.waitUntil(() => applies.length === 1);
  await reconnectDesign(app, release, true);
  await app.press("Compare designs");
  await app.waitFor("Review 1 · v2");
  expect(app.shows("Retry same request")).toBe(false);
  expect(applies.length).toBe(1);
  expect(reads.length).toBe(3);
});

test("design review apply follows a second update while reading the latest version", async () => {
  const { app, applies, reads, notify, collaborate, release } = await reviewFixture(390, "third");
  await app.waitFor("Find offers");
  await app.press("Adopt");
  await app.waitUntil(() => reads.some(row => row.revision === "3"));
  collaborate();
  await notify("one");
  release();
  await app.waitFor("Review version · v4");
  expect(app.shows("Adopt")).toBe(true);
  expect(applies.length).toBe(1);
});

for (const operation of ["create", "apply"]) for (const retry of [false, true]) {
  test(`design review refresh after busy ${operation} retry=${retry}`, async () => {
    const create = operation === "create";
    const { app, creates, applies, state, collaborate } = await reviewFixture(390, create ? (retry ? "receipt" : "busy") : undefined);
    const calls = create ? creates : applies;
    if (!create) {
      await app.waitFor("Find offers");
      await app.press("Annotate box");
      await app.type("label:Annotation", "Draft");
      state.fault = retry ? "lost" : "busy";
      await app.press("Add annotation");
    }
    if (retry) {
      await app.waitFor("Retry same request");
      state.fault = "busy";
      await app.press("Retry same request");
      await app.waitUntil(() => calls.length === 2);
      await app.waitFor("Retry same request");
      state.fault = undefined;
      await app.press("Retry same request");
      await app.waitFor("Find offers");
      expect(calls.length).toBe(3);
      expect(calls[1]).toEqual(calls[0]);
      expect(calls[2]).toEqual(calls[0]);
    } else {
      await app.waitFor("Refresh");
      expect(app.shows("Retry same request")).toBe(false);
      state.fault = undefined;
      if (!create) collaborate();
      await app.press("Refresh");
      if (create) {
        await app.waitFor("Create review");
        await app.press("#1 · v1 · Banner");
        await app.press("#2 · v1 · Other");
        await app.press("Create review");
      } else {
        await app.waitFor("Find offers");
        expect(app.value("label:Annotation")).toBe("Draft");
        expect(app.shows("Review version · v2")).toBe(true);
        await app.type("label:Annotation", "Edited");
        await app.press("Add annotation");
      }
      await app.waitFor(create ? "Latest deals" : "DraftEdited");
      expect(calls.length).toBe(2);
      expect(calls[1].request_id === calls[0].request_id).toBe(false);
    }
  });
}

for (const ime of [false, true]) test(`design review refresh keeps annotation focus ime=${ime}`, async () => {
  const { app, reads, applies, notify, state, release } = await reviewFixture(1320);
  await app.waitFor("Find offers");
  await app.press("Annotate box");
  const field = "label:Annotation";
  await app.type(field, "Draft");
  if (ime) await app.compose(field, "pin");
  state.fault = "reading";
  await notify("one");
  await app.waitUntil(() => reads.length === 4);
  expect(app.shows(field)).toBe(true);
  expect(app.enabled("Add annotation")).toBe(false);
  if (!ime) await app.keyboard.press("Backspace");
  release();
  await app.waitFor("Find offers");
  if (ime) {
    expect(app.enabled("Add annotation")).toBe(false);
    await app.compose(field, "");
  }
  await app.keyboard.press("Backspace");
  expect(app.value(field)).toBe(ime ? "Draf" : "Dra");
  await app.press("Add annotation");
  await app.waitFor(ime ? "Draf" : "Dra");
  expect(applies.length).toBe(1);
});

test("design review refresh clears a composing draft on denial", async () => {
  const { app, notify, applies, state } = await reviewFixture(390);
  await app.waitFor("Find offers");
  await app.press("Annotate box");
  await app.type("label:Annotation", "Private");
  await app.compose("label:Annotation", "san");
  state.fault = "denied";
  await notify("one");
  await app.waitFor("Refresh");
  expect(app.shows("label:Annotation")).toBe(false);
  state.fault = undefined;
  await app.press("Refresh");
  await app.waitFor("Review 1 · v1");
  await app.press("Review 1 · v1");
  await app.waitFor("Find offers");
  await app.press("Annotate box");
  expect(app.value("label:Annotation")).toBe("");
  expect(applies.length).toBe(0);
});

test("design review refresh retires the active editor on disconnect", async () => {
  const { app, notify, applies, state, reads, release } = await reviewFixture(390);
  await app.waitFor("Find offers");
  await app.press("Annotate box");
  await app.type("label:Annotation", "Private");
  state.fault = "reading";
  await notify("one");
  await app.waitUntil(() => reads.length === 4);
  await reconnectDesign(app, release, true);
  expect(app.shows("label:Annotation")).toBe(false);
  expect(applies.length).toBe(0);
  expect(reads.length).toBe(4);
});

for (const [escape, allowed] of [["\\u0085", false], ["\\ufeff", true]] as const) {
  test(`design review Unicode result label ${escape}`, async () => {
    const { app } = await reviewFixture(390, "configure", escape);
    await app.waitFor("Find offers");
    await app.press("Option 2");
    await app.press("Annotate box");
    await app.type("label:Annotation", JSON.parse(`"${escape}"`));
    expect(app.enabled("Add annotation")).toBe(allowed);
    await app.press("Configure interaction");
    await app.waitFor("Result match");
    expect(app.enabled("Result other")).toBe(true);
    expect(app.enabled("Result match")).toBe(allowed);
  });
}

test("design review saves interactions and notes separately across revisions of the same canvas", async () => {
  const { app, reviews, notify, applies, reads, canvas } = await reviewFixture(1320, "configure");
  await app.waitFor("Find offers");
  await app.press("Review list");
  const sources = ["1", "2"].map(revision => ({ canvas_id: canvas.id, revision }));
  reviews.set("history", [sources.map(source => ({ source, interaction: null, decision: null, annotations: [] }))]);
  await notify("one");
  await app.waitFor("Review 2 · v1");
  await app.press("Review 2 · v1");
  await app.waitFor("Latest deals");
  for (const [index, target] of ["other", "match"].entries()) {
    await app.press(`Option ${index + 1}`);
    await app.press("Annotate box");
    await app.type("label:Annotation", `Note ${target}`);
    await app.press("Configure interaction");
    await app.press("Input box");
    await app.press(`Result ${target}`);
    await app.press("Toggle visibility");
    const before = reads.length;
    await notify("one");
    await app.waitUntil(() => reads.length > before && app.enabled("Save interaction"));
    await app.press("Save interaction");
    await app.waitFor("Show results");
    expect(applies[index * 2].change).toEqual({ op: "configure", source: sources[index],
      interaction: { action: "toggle", input: "box", targets: [target] } });
    expect(app.value("label:Annotation")).toBe(`Note ${target}`);
    await app.press("Add annotation");
    await app.waitFor(`Note ${target}`);
    expect((applies[index * 2 + 1].change as Params).source).toEqual(sources[index]);
  }
  await app.press("Review list");
  await app.press("Review 2 · v5");
  await app.waitFor("Note other");
  expect(app.shows("Note match")).toBe(false);
  await app.press("Configure interaction");
  await app.waitFor("✓ Result other");
  await app.press("Cancel interaction");
  await app.press("Option 2");
  await app.waitFor("Note match");
  expect(app.shows("Note other")).toBe(false);
  await app.press("Configure interaction");
  await app.waitFor("✓ Result match");
});

test("design review refresh isolates two revisions of the same canvas after blur", async () => {
  const { app, reviews, notify, applies, reads } = await reviewFixture(390);
  await app.waitFor("Find offers");
  await app.press("Review list");
  await app.waitFor("Review 1 · v1");
  reviews.set("history", [["1", "2"].map(revision => ({ source: { canvas_id: "second", revision },
    interaction: null, decision: null, annotations: [] }))]);
  await notify("one");
  await app.waitFor("Review 2 · v1");
  await app.press("Review 2 · v1");
  await app.waitFor("Find offers");
  await app.press("Annotate box");
  await app.type("label:Annotation", "First");
  await app.press("Option 2");
  await app.press("Annotate box");
  expect(app.value("label:Annotation")).toBe("");
  await app.type("label:Annotation", "Second");
  await app.type("label:Review version", "1");
  await notify("one");
  await app.waitUntil(() => reads.length === 9 && app.shows("Find offers"));
  expect(app.value("label:Annotation")).toBe("Second");
  await app.press("Option 1");
  expect(app.value("label:Annotation")).toBe("First");
  await app.press("Add annotation");
  await app.waitFor("First");
  expect((applies[0].change as Params).source).toEqual({ canvas_id: "second", revision: "1" });
  expect(applies[0].review_id).toBe("history");
});

for (const width of [390, 1320]) test(`design review filtered during refresh clears the target and drafts ${width}`, async () => {
  const { app, state, creates, reads, applies, notify, release } = await reviewFixture(width);
  await app.waitFor("Find offers");
  await app.press("Annotate box");
  await app.type("label:Annotation", "Private");
  await app.press("Option 2");
  await app.press("Annotate box");
  await app.type("label:Annotation", "Second");
  await app.compose("label:Annotation", "pin");
  state.fault = "reading";
  await notify("one");
  await app.waitUntil(() => reads.length === 4);
  state.hidden.add(creates[0].review_id);
  await notify("one");
  release();
  await app.waitFor("Refresh");
  expect(app.shows("label:Annotation")).toBe(false);
  const before = reads.length;
  state.hidden.clear();
  await app.press("Refresh");
  await app.waitFor("Review 1 · v1");
  expect(reads.length).toBe(before);
  await app.press("Review 1 · v1");
  await app.waitFor("Find offers");
  for (const position of [1, 2]) {
    await app.press(`Option ${position}`);
    expect(app.shows("label:Annotation")).toBe(false);
    await app.press("Annotate box");
    expect(app.value("label:Annotation")).toBe("");
  }
  expect(applies.length).toBe(0);
});

test("design review filtered in directory retires all canvas revisions but keeps eligible notes", async () => {
  const { app, reviews, notify, state, applies } = await reviewFixture(1320);
  await app.waitFor("Find offers");
  await app.press("Annotate box");
  await app.type("label:Annotation", "Keep");
  await app.press("Review list");
  await app.waitFor("Review 1 · v1");
  reviews.set("history", [["1", "2"].map(revision => ({ source: { canvas_id: "second", revision },
    interaction: null, decision: null, annotations: [] }))]);
  await notify("one");
  await app.waitFor("Review 2 · v1");
  await app.press("Review 2 · v1");
  await app.waitFor("Find offers");
  for (const position of [1, 2]) {
    await app.press(`Option ${position}`);
    await app.press("Annotate box");
    await app.type("label:Annotation", `Private ${position}`);
  }
  state.hidden.add("history");
  await app.press("Review list");
  await app.waitFor("Review 1 · v1");
  expect(app.shows("Review 2 · v1")).toBe(false);
  state.hidden.clear();
  await app.press("Review 1 · v1");
  await app.waitFor("Find offers");
  state.listFailed = true;
  await notify("one");
  await app.waitFor("Refresh");
  state.listFailed = false;
  await app.press("Refresh");
  await app.waitFor("Find offers");
  expect(app.value("label:Annotation")).toBe("Keep");
  await app.press("Review list");
  await app.waitFor("Review 2 · v1");
  await app.press("Review 2 · v1");
  await app.waitFor("Find offers");
  for (const position of [1, 2]) {
    await app.press(`Option ${position}`);
    expect(app.shows("label:Annotation")).toBe(false);
    await app.press("Annotate box");
    expect(app.value("label:Annotation")).toBe("");
  }
  expect(applies.length).toBe(0);
});

test("design review filtered before a late write receipt forgets the confirmed target without resending", async () => {
  const { app, state, creates, reads, applies, notify, release } = await reviewFixture(390, "saving");
  await app.waitFor("Find offers");
  await app.press("Annotate box");
  await app.type("label:Annotation", "Sent once");
  await app.press("Add annotation");
  await app.waitUntil(() => applies.length === 1);
  state.hidden.add(creates[0].review_id);
  await notify("one");
  release();
  await app.waitFor("Refresh");
  expect(app.shows("Retry same request")).toBe(false);
  state.hidden.clear();
  await app.press("Refresh");
  await app.waitFor("Review 1 · v2");
  expect(reads.length).toBe(3);
  await app.press("Review 1 · v2");
  await app.waitFor("Sent once");
  expect(app.shows("label:Annotation")).toBe(false);
  expect(applies.length).toBe(1);
});

for (const width of [390, 1320]) test(`design review local prototype and combined design ${width}`, async () => {
  const { app, applies, creates, writes, sends } = await reviewFixture(width, "prototype");
  await app.waitFor("Find offers");
  await app.press("Option 2");
  if (width === 1320) await app.press("Show results");
  await app.press("Annotate other");
  await app.type("label:Annotation", "Private draft");
  if (width === 390) await app.type("label:Filter results", "APriL");
  else await app.press("Hide results");
  await app.waitUntil(() => !app.shows("March invoice"));
  expect(app.shows("Annotate other")).toBe(false);
  expect(app.shows("label:Annotation")).toBe(false);
  expect(app.shows("April invoice")).toBe(width === 390);
  await app.press("Combined design");
  await app.waitFor("Find offers");
  await app.waitFor("Appearance · Option 1 · v1 · box");
  await app.waitFor("Position · Option 2 · v1 · box");
  await app.waitFor("Interaction · Option 2 · v1 · box");
  expect(app.shows("Configure interaction")).toBe(false);
  expect(app.shows("Adopt")).toBe(false);
  expect(app.shows("Annotate box")).toBe(false);
  if (width === 1320) await app.press("Show results");
  await app.waitFor("March invoice");
  if (width === 390) await app.type("label:Filter results", "none");
  else await app.press("Hide results");
  await app.waitUntil(() => !app.shows("April invoice"));
  await app.press("Option 2");
  if (width === 1320) await app.press("Show results");
  await app.waitFor("March invoice");
  await app.press("Annotate other");
  expect(app.value("label:Annotation")).toBe("Private draft");
  // The edit fixture adds one text shape before opening the review.
  expect([creates.length, applies.length, writes.length, sends.length]).toEqual([1, 0, 1, 0]);
});

test("design review combined filter resets on notification and clears on denial", async () => {
  const { app, notify, state, applies } = await reviewFixture(390, "prototype");
  await app.waitFor("Find offers");
  await app.press("Combined design");
  const field = "label:Filter results";
  await app.waitFor(field);
  await app.compose(field, "san");
  expect(app.enabled("Option 1")).toBe(false);
  await app.compose(field, "");
  await app.type(field, "none");
  await app.waitUntil(() => !app.shows("March invoice"));
  await notify("one");
  await app.waitFor("March invoice");
  expect(app.value(field)).toBe("");
  expect(app.shows("Adopt")).toBe(false);
  state.fault = "denied";
  await notify("one");
  await app.waitFor("Refresh");
  expect(app.shows(field)).toBe(false);
  expect(app.shows("March invoice")).toBe(false);
  expect(applies.length).toBe(0);
});

test("design review combined origins distinguish versions of one canvas in history", async () => {
  const { app, reviews, collaborate, applies } = await reviewFixture(390, "prototype");
  await app.waitFor("Find offers");
  const options = [...reviews.values()][0][0];
  options[0].source = { ...options[1].source, revision: "3" };
  collaborate();
  await app.press("Review list");
  await app.press("Review 1 · v2");
  await app.waitFor("Latest deals");
  await app.press("Combined design");
  await app.waitFor("Appearance · Option 1 · v3 · box");
  await app.waitFor("Position · Option 2 · v1 · box");
  await app.type("label:Filter results", "none");
  await app.type("label:Review version", "1");
  await app.press("View version");
  await app.waitFor("Review version · v1");
  await app.waitFor("March invoice");
  expect(app.shows("Interaction · Option 2 · v1 · box")).toBe(true);
  expect(app.shows("Annotate match")).toBe(false);
  expect(applies.length).toBe(0);
});

test("design review toggle keeps hidden result notes with their element", async () => {
  const { app, applies } = await reviewFixture(1320, "prototype");
  await app.waitFor("Find offers");
  await app.press("Option 2");
  await app.press("Show results");
  await app.press("Annotate match");
  await app.type("label:Annotation", "Confirm amount");
  await app.press("Add annotation");
  await app.waitFor("Review version · v2");
  expect(app.shows("Confirm amount")).toBe(false);
  await app.press("Show results");
  await app.waitFor("Confirm amount");
  await app.press("Hide results");
  expect(app.shows("Confirm amount")).toBe(false);
  expect(applies.length).toBe(1);
});

for (const mode of ["source", "combined", "annotation", "filtered annotation"]) {
  const filter = mode === "source" || mode === "combined";
  const field = filter ? "label:Filter results" : "label:Annotation";
  const draft = filter ? "Mar" : "Draft";
  for (const outcome of ["same", "commit during read", "denied", "revision", "interaction"]) {
    test(`design review prototype composition ${mode} ${outcome}`, async () => {
      const { app, notify, reads, state, release, collaborate, applies, writes, sends } = await reviewFixture(mode === "annotation" ? 1320 : 390, "prototype");
      await app.waitFor("Find offers");
      await app.press(mode === "combined" ? "Combined design" : "Option 2");
      if (mode === "filtered annotation") {
        await app.type("label:Filter results", "Mar");
        await app.waitUntil(() => !app.shows("April invoice") && app.shows("March invoice"));
        await app.press("Annotate other");
      } else if (!filter) {
        await app.press("Show results");
        await app.press("Annotate match");
      }
      await app.type(field, draft);
      await app.compose(field, "pin");
      expect(app.enabled("Option 1")).toBe(false);
      const before = reads.length;
      state.delayPrototype = true;
      await notify("one");
      await app.waitUntil(() => reads.length === before + 1);
      expect(app.shows("label:Design preview")).toBe(false);
      expect(app.shows("March invoice")).toBe(false);
      if (!filter) expect(app.enabled("Add annotation")).toBe(false);
      expect(app.value(field)).toBe(draft);
      await notify("one");
      const committed = outcome === "commit during read";
      if (committed) {
        await app.compose(field, "");
        await app.type(field, "A");
        expect(app.value(field)).toBe(draft + "A");
        if (!filter) expect(app.enabled("Add annotation")).toBe(false);
      }
      if (outcome === "denied") state.fault = "denied";
      if (outcome === "revision") collaborate();
      if (outcome === "interaction") state.changeTargets = true;
      release();
      if (outcome === "denied") {
        await app.waitFor("Refresh");
        expect(app.shows(field)).toBe(false);
        expect(app.shows("label:Design preview")).toBe(false);
      } else if (outcome === "revision" || outcome === "interaction") {
        await app.waitFor("Option 2");
        expect(app.shows(outcome === "revision" ? "Review version · v2" : "Review version · v1")).toBe(true);
        expect(app.enabled("Option 1")).toBe(true);
        if (mode === "filtered annotation") {
          // The same canvas revision still exposes the anchor, so its saved draft returns.
          expect(app.value(field)).toBe("Draft");
          expect(app.value("label:Filter results")).toBe("");
        } else if (filter) expect(app.value(field)).toBe("");
        else expect(app.shows(field)).toBe(false);
      } else {
        await app.waitFor("Option 2");
        expect(reads.slice(before).map(read => !!read.source)).toEqual([false, false, true, true]);
        expect(app.enabled("Option 1")).toBe(committed);
        if (mode === "filtered annotation") {
          expect(app.value("label:Filter results")).toBe("");
          expect(app.shows("April invoice")).toBe(true);
        }
        const value = committed ? draft + "A" : draft;
        expect(app.value(field)).toBe(value);
        if (!committed) await app.compose(field, "");
        // No selector after the read in the committed case: a remounted input loses focus.
        await app.keyboard.press("Backspace");
        expect(app.value(field)).toBe(value.slice(0, -1));
        await app.type(field, "A");
        expect(app.value(field)).toBe(value.slice(0, -1) + "A");
        await app.press("Option 1");
        await app.waitFor("Find offers");
        expect(app.shows(field)).toBe(false);
      }
      expect([applies.length, writes.length, sends.length]).toEqual([0, 1, 0]);
    });
  }
}

for (const width of [390, 1320]) {
  test(`design review configure interaction ${width}`, async () => {
    const { app, applies, writes, sends, creates, notify, reads, canvas } = await reviewFixture(width, "configure");
    await app.waitFor("Find offers");
    await app.press("Option 2");
    await app.waitFor("Configure interaction");
    await app.press("Annotate box");
    await app.compose("label:Annotation", "pin");
    expect(app.enabled("Configure interaction")).toBe(false);
    await app.compose("label:Annotation", "");
    await app.type("label:Annotation", "Private");
    await app.press("Configure interaction");
    expect(app.enabled("Save interaction")).toBe(false);
    await app.press("Input box");
    expect(app.enabled("Result box")).toBe(false);
    await app.press("Result other");
    await app.press("Result match");
    expect(app.enabled("Save interaction")).toBe(false);
    await app.press("Toggle visibility");
    const before = reads.length;
    await notify("one");
    await app.waitUntil(() => reads.length > before && app.enabled("Save interaction"));
    expect(applies.length).toBe(0);
    await app.press("Save interaction");
    await app.waitFor("Show results");
    const source = { canvas_id: canvas.id, revision: "1" };
    expect(applies[0].change).toEqual({ op: "configure", source, interaction: { action: "toggle", input: "box", targets: ["other", "match"] } });
    expect(app.value("label:Annotation")).toBe("Private");
    expect(app.shows("March invoice")).toBe(false);
    await app.press("Review list");
    await app.press("Review 1 · v2");
    await app.waitFor("Find offers");
    await app.press("Option 2");
    await app.press("Configure interaction");
    await app.waitFor("✓ Result other");
    await app.press("Filter by text");
    await app.press("Cancel interaction");
    expect(applies.length).toBe(1);
    await app.press("Configure interaction");
    await app.press("Filter by text");
    await app.press("Save interaction");
    await app.waitFor("label:Filter results");
    await app.type("label:Filter results", "March");
    expect(app.shows("April invoice")).toBe(false);
    await app.press("Configure interaction");
    await app.waitFor("✓ Result match");
    await app.press("Remove interaction");
    await app.waitFor("April invoice");
    expect(app.shows("label:Filter results")).toBe(false);
    expect(applies[2].change).toEqual({ op: "clear_interaction", source });
    expect(applies.length).toBe(3);
    expect([creates.length, writes.length, sends.length]).toEqual([1, 1, 0]);
  });
}

for (const width of [390, 1320]) test(`design review configure conflict and revocation ${width}`, async () => {
  const { app, applies, notify, state } = await reviewFixture(width, "configure");
  await app.waitFor("Find offers");
  await app.press("Option 2");
  await app.press("Configure interaction");
  await app.press("Input box");
  await app.press("Result match");
  await app.press("Filter by text");
  state.fault = "conflict";
  await app.press("Save interaction");
  await app.waitFor("Review changed. Refresh and confirm your change again.");
  state.fault = undefined;
  await app.press("Refresh");
  await app.waitFor("Latest deals");
  await app.press("Configure interaction");
  await app.press("Input other");
  state.fault = "denied";
  await notify("one");
  await app.waitFor("Could not verify this review. Refresh to try again.");
  expect(app.shows("✓ Input other")).toBe(false);
  state.fault = undefined;
  await app.press("Refresh");
  await app.waitFor("Review 1 · v2");
  await app.press("Review 1 · v2");
  await app.waitFor("Find offers");
  await app.press("Option 2");
  await app.press("Configure interaction");
  expect(app.shows("✓ Input other")).toBe(false);
  expect(applies.length).toBe(1);
});

test("design review configure rejects reordered readback and never resends acknowledged changes", async () => {
  const { app, state, applies } = await reviewFixture(390, "configure");
  await app.waitFor("Find offers");
  await app.press("Option 2");
  await app.press("Configure interaction");
  await app.press("Input box");
  await app.press("Result other");
  await app.press("Result match");
  await app.press("Filter by text");
  state.fault = "prototype";
  await app.press("Save interaction");
  await app.waitFor("Could not verify this review. Refresh to try again.");
  state.fault = undefined;
  await app.press("Refresh");
  await app.waitFor("label:Filter results");
  expect(applies.length).toBe(1);
});

test("design review configure paginates candidates and rejects changed revisions", async () => {
  const { app, applies, notify, collaborate } = await reviewFixture(390, "large");
  await app.waitFor("Line 0");
  await app.press("Configure interaction");
  await app.press("Input box0");
  await app.press("Next elements");
  await app.press("Result box24");
  await app.press("Filter by text");
  expect(app.enabled("Save interaction")).toBe(true);
  collaborate();
  await notify("one");
  await app.waitFor("Review changed. Refresh and confirm your change again.");
  expect(app.shows("Save interaction")).toBe(false);
  await app.press("Refresh");
  await app.waitFor("Review version · v2");
  await app.type("label:Review version", "1");
  await app.press("View version");
  await app.waitFor("Review version · v1");
  expect(app.shows("Configure interaction")).toBe(false);
  expect(applies.length).toBe(0);
});

test("design review configure lost receipt reuses the exact change", async () => {
  const { app, applies, state } = await reviewFixture(1320, "configure");
  await app.waitFor("Find offers");
  await app.press("Configure interaction");
  await app.waitFor("This option needs two distinct text, note or geometry elements, including a result with text.");
  await app.press("Cancel interaction");
  await app.press("Option 2");
  await app.press("Configure interaction");
  await app.press("Input box");
  await app.press("Result other");
  await app.press("Filter by text");
  state.fault = "lost";
  await app.press("Save interaction");
  await app.waitFor("Retry same request");
  expect(applies.length).toBe(1);
  await app.press("Retry same request");
  await app.waitFor("label:Filter results");
  expect(applies).toEqual([applies[0], applies[0]]);
  await app.compose("label:Filter results", "pin");
  expect(app.enabled("Configure interaction")).toBe(false);
});

async function composeFixture(width: number) {
  const fixture = await reviewFixture(width, "compose");
  const { app } = fixture;
  await app.waitFor("Find offers");
  await app.press("Option 3");
  await app.press("Configure interaction");
  await app.press("Input box");
  await app.press("Result match");
  await app.press("Filter by text");
  await app.press("Save interaction");
  await app.waitFor("label:Filter results");
  await app.press("Option 1");
  await app.waitFor("Compose design");
  await app.press("Compose design");
  expect(app.enabled("Save combined design")).toBe(false);
  expect(app.shows("Use interaction")).toBe(false);
  await app.press("Use appearance box");
  await app.press("Option 2");
  await app.press("Use layout box");
  await app.press("Option 3");
  expect(app.enabled("Save combined design")).toBe(false);
  await app.press("Use interaction");
  return fixture;
}

for (const width of [390, 1320]) test(`design review compose three sources ${width}`, async () => {
  const { app, applies, creates, reads, writes, sends, notify, reviews, canvas } = await composeFixture(width);
  const original = JSON.stringify(canvas);
  const before = reads.length;
  await notify("one");
  await app.waitUntil(() => reads.length === before + 4 && app.enabled("Save combined design"));
  expect(applies.length).toBe(1);
  await app.press("Save combined design");
  await app.waitFor("Interaction · Option 3 · v2 · box");
  await app.waitFor("Appearance · Option 1 · v1 · box");
  await app.waitFor("Position · Option 2 · v1 · box");
  await app.waitFor("Find offers");
  expect(app.shows("Compose design")).toBe(false);
  expect(app.shows("Annotate box")).toBe(false);
  expect(reads.length).toBe(before + 8);
  const [a, b, c] = creates[0].sources as Params[];
  expect(applies.length).toBe(2);
  expect(applies[1].base_revision).toBe("2");
  expect(applies[1].change).toEqual({ op: "compose", appearance: { source: a, element_id: "box" },
    layout: { source: b, element_id: "box" }, behavior: c });
  const versions = [...reviews.values()][0];
  expect(versions[2]).toEqual(versions[1]);
  expect(JSON.stringify(canvas)).toBe(original);
  await app.type("label:Filter results", "no match");
  await app.waitUntil(() => !app.shows("April invoice"));
  await app.press("id:workspace-close");
  await app.waitFor("label:Message");
  expect(app.value("label:Message")).toBe("Existing draft");
  expect(writes.length).toBe(1);
  expect(sends.length).toBe(0);
});

for (const width of [390, 1320]) for (const recompose of [false, true]) {
  test(`design review compose receipt stays visible ${width} recompose=${recompose}`, async () => {
    const { app, state, collaborate, release, applies, reads, notify, writes } = await composeFixture(width);
    const before = reads.length;
    state.fault = "saving";
    await app.press("Save combined design");
    await app.waitUntil(() => applies.length === 2);
    collaborate(recompose);
    await notify("one");
    state.fault = undefined;
    release();
    await app.waitUntil(() => app.shows("Review version · v3") || app.shows("Review version · v4"));
    expect(reads.slice(before).map(read => read.revision)).toEqual(["3", "3", "3", "3"]);
    await app.waitFor("Appearance · Option 1 · v1 · box");
    await app.waitFor("Interaction · Option 3 · v2 · box");
    await app.waitFor("Latest version");
    await app.press("Latest version");
    await app.waitFor("Review version · v4");
    await app.waitFor(recompose ? "Appearance · Option 2 · v1 · box" : "Check spacing 0");
    expect(reads.slice(before + 4).map(read => read.revision)).toEqual(["4", "4", "4", "4"]);
    expect([applies.length, writes.length]).toEqual([2, 1]);
  });
}

for (const width of [390, 1320]) for (const event of ["overlap", "edit", "edit with recomposition"]) {
  test(`design review compose receipt survives notification ${width} ${event}`, async () => {
    const editing = event !== "overlap";
    const recompose = event !== "edit";
    const { app, state, collaborate, release, applies, reads, notify } = await composeFixture(width);
    await app.press("Save combined design");
    await app.waitFor("Combined design · Read only");
    const before = reads.length;
    if (editing) {
      await app.press("Option 1");
      await app.press("Compose design");
      await app.waitFor("Save combined design");
    } else {
      state.fault = "reading";
      await notify("one");
      await app.waitUntil(() => reads.length === before + 1);
    }
    collaborate(recompose);
    await notify("one");
    if (editing) {
      await app.waitFor("Review changed. Refresh and confirm your change again.");
      await app.press("Refresh");
    } else {
      state.fault = undefined;
      release();
    }
    await app.waitUntil(() => app.shows("Latest version") || app.shows("Review version · v4"));
    expect(reads.slice(before).map(read => read.revision)).toEqual(Array(editing ? 4 : 5).fill("3"));
    await app.waitFor("Review version · v3");
    await app.waitFor("Appearance · Option 1 · v1 · box");
    await app.press("Latest version");
    await app.waitFor("Review version · v4");
    await app.waitFor(recompose ? "Appearance · Option 2 · v1 · box" : "Check spacing 0");
    expect(reads.slice(before + (editing ? 4 : 5)).map(read => read.revision)).toEqual(Array(4).fill("4"));
    expect(applies.length).toBe(2);
  });
}

test("design review compose receipt retires on denial during overlapping notifications", async () => {
  const { app, state, release, reads, notify } = await composeFixture(390);
  await app.press("Save combined design");
  await app.waitFor("Combined design · Read only");
  const before = reads.length;
  state.fault = "reading";
  await notify("one");
  await app.waitUntil(() => reads.length === before + 1);
  await notify("one");
  state.fault = "denied";
  release();
  await app.waitFor("Refresh");
  expect(app.shows("Combined design")).toBe(false);
  state.fault = undefined;
  await app.press("Refresh");
  await app.waitFor("Review 1 · v3");
  expect(reads.length).toBe(before + 1);
});

test("design review compose receipt survives late and overlapping notifications until explicit navigation", async () => {
  const { app, state, collaborate, release, applies, reads, notify } = await composeFixture(390);
  await app.press("Save combined design");
  await app.waitFor("Combined design · Read only");
  const before = reads.length;
  state.fault = "reading";
  await notify("one");
  await app.waitUntil(() => reads.length === before + 1);
  collaborate(true);
  await notify("one");
  state.fault = undefined;
  release();
  await app.waitFor("Latest version");
  await app.waitFor("Appearance · Option 1 · v1 · box");
  expect(reads.slice(before).map(read => read.revision)).toEqual(Array(5).fill("3"));
  state.wrongComposition = "both";
  await notify("one");
  await app.waitFor("Could not verify this review. Refresh to try again.");
  expect(app.shows("Combined design")).toBe(false);
  state.wrongComposition = "";
  await app.press("Refresh");
  await app.waitFor("Appearance · Option 1 · v1 · box");
  await app.type("label:Review version", "4");
  await app.press("View version");
  await app.waitFor("Appearance · Option 2 · v1 · box");
  collaborate();
  await notify("one");
  await app.waitFor("Review version · v5");
  expect(applies.length).toBe(2);
});

test("design review compose receipt retains option selection and hides revoked content", async () => {
  const { app, state, collaborate, notify, applies, reads } = await composeFixture(390);
  await app.press("Save combined design");
  await app.waitFor("Combined design · Read only");
  await app.press("Option 1");
  await app.waitFor("Compose design");
  const before = reads.length;
  collaborate(true);
  await notify("one");
  await app.waitFor("Latest version");
  expect(app.shows("Review version · v3")).toBe(true);
  expect(app.shows("Combined design · Read only")).toBe(false);
  expect(app.shows("Compose design")).toBe(false);
  expect(reads.length).toBe(before + 4);
  await app.press("Combined design");
  await app.waitFor("Appearance · Option 1 · v1 · box");
  state.fault = "denied";
  await notify("one");
  await app.waitFor("Refresh");
  expect(app.shows("Combined design")).toBe(false);
  expect(app.shows("Find offers")).toBe(false);
  expect(app.shows("Latest version")).toBe(false);
  state.fault = undefined;
  await app.press("Refresh");
  await app.waitFor("Review 1 · v4");
  expect(applies.length).toBe(2);
});

test("design review compose receipt isolates review IDs and behavior revisions", async () => {
  const { app, reviews, applies, notify, state, collaborate, reads } = await composeFixture(1320);
  await app.press("Cancel composition");
  const versions = [...reviews.values()][0];
  const options = versions[1];
  options[1] = { ...options[1], source: { ...options[2].source, revision: "1" },
    interaction: { input: "box", action: "toggle", targets: ["match"] } };
  await notify("one");
  await app.waitFor("Compose design");
  await app.press("Compose design");
  await app.press("Use interaction");
  await app.press("Option 1");
  await app.press("Use appearance box");
  await app.press("Option 2");
  await app.press("Use layout box");
  state.fault = "lost";
  const before = reads.length;
  await app.press("Save combined design");
  await app.waitFor("Retry same request");
  expect(reads.length).toBe(before);
  reviews.set("other", versions.slice());
  collaborate(true);
  state.fault = undefined;
  state.wrongComposition = "both";
  await app.press("Retry same request");
  await app.waitFor("Could not verify this review. Refresh to try again.");
  expect(app.shows("Combined design")).toBe(false);
  expect(reads.length).toBe(before + 4);
  state.wrongComposition = "";
  await app.press("Refresh");
  await app.waitFor("Interaction · Option 3 · v2 · box");
  await app.waitFor("label:Filter results");
  await app.waitFor("Latest version");
  expect(applies[2]).toEqual(applies[1]);
  expect(reads.slice(before).map(read => read.revision)).toEqual(Array(8).fill("3"));
  await app.press("Review list");
  await app.waitFor("Review 2 · v3");
  await app.press("Review 2 · v3");
  await app.waitFor("Review version · v3");
  expect(app.shows("Combined design")).toBe(false);
  expect(applies.length).toBe(3);
});

test("design review compose handles cancellation, discarded sources and unconfigured behavior", async () => {
  const { app, applies } = await composeFixture(390);
  await app.press("Cancel composition");
  expect(applies.length).toBe(1);
  await app.press("Discard");
  await app.waitFor("Discarded");
  await app.press("Compose design");
  expect(app.shows("Use interaction")).toBe(false);
  expect(app.shows("Use layout box")).toBe(false);
  expect(app.shows("Use appearance box")).toBe(false);
  await app.press("Option 1");
  await app.press("Use appearance box");
  await app.press("Use layout box");
  expect(app.enabled("Save combined design")).toBe(false);
  expect(applies.length).toBe(2);
});

for (const event of ["denied", "changed", "conflict"]) test(`design review compose ${event}`, async () => {
  const { app, applies, collaborate, state, notify } = await composeFixture(1320);
  if (event === "conflict") {
    state.fault = "conflict";
    await app.press("Save combined design");
  } else {
    if (event === "changed") collaborate();
    else state.fault = "denied";
    await notify("one");
  }
  await app.waitFor(event === "denied" ? "Could not verify this review. Refresh to try again." : "Review changed. Refresh and confirm your change again.");
  expect(app.shows("Save combined design")).toBe(false);
  expect(applies.length).toBe(event === "conflict" ? 2 : 1);
  state.fault = undefined;
  await app.press("Refresh");
  await app.waitFor(event === "denied" ? "Create review" : "Compose design");
  expect(app.shows("Save combined design")).toBe(false);
});

test("design review compose lost receipt retries identical request and preserves previous composition", async () => {
  const { app, state, applies } = await composeFixture(390);
  state.fault = "lost";
  await app.press("Save combined design");
  await app.waitFor("Retry same request");
  await app.press("Retry same request");
  await app.waitFor("Appearance · Option 1 · v1 · box");
  expect(applies[2]).toEqual(applies[1]);
  state.fault = undefined;
  await app.press("Option 2");
  await app.press("Compose design");
  await app.press("Use appearance other");
  await app.press("Use layout box");
  await app.press("Option 3");
  await app.press("Use interaction");
  await app.press("Save combined design");
  await app.waitFor("Appearance · Option 2 · v1 · other");
  await app.type("label:Review version", "3");
  await app.press("View version");
  await app.waitFor("Appearance · Option 1 · v1 · box");
  await app.press("Option 1");
  expect(app.shows("Compose design")).toBe(false);
  expect(applies.length).toBe(4);
});

test("design review compose verifies every origin and interaction on readback without resubmitting", async () => {
  const { app, state, applies, collaborate, reads } = await composeFixture(390);
  const before = reads.length;
  for (const part of ["appearance", "layout", "behavior", "interaction", "both"]) {
    if (part === "layout") collaborate(true);
    state.wrongComposition = part;
    await app.press(part === "appearance" ? "Save combined design" : "Refresh");
    await app.waitFor("Could not verify this review. Refresh to try again.");
    expect(app.shows("Combined design")).toBe(false);
  }
  state.wrongComposition = "";
  await app.press("Refresh");
  await app.waitFor("Combined design · Read only");
  await app.waitFor("Latest version");
  expect(reads.slice(before).every(read => read.revision === "3")).toBe(true);
  expect(applies.length).toBe(2);
});

test("design review compose distinguishes identical element names at different retained revisions", async () => {
  const { app, reviews, applies, notify } = await composeFixture(390);
  await app.press("Cancel composition");
  const options = [...reviews.values()][0][1];
  options[0] = { ...options[0], source: { ...options[1].source, revision: "3" } };
  await notify("one");
  await app.waitFor("Compose design");
  await app.press("Compose design");
  await app.press("Use interaction");
  await app.press("Option 1");
  await app.press("Use appearance box");
  await app.press("Option 2");
  await app.press("Use layout box");
  await app.waitFor("Appearance · Option 1 · v3 · box");
  await app.waitFor("Position · Option 2 · v1 · box");
  await app.press("Save combined design");
  await app.waitFor("Combined design · Read only");
  expect(applies[1].change).toEqual({ op: "compose", appearance: { source: options[0].source, element_id: "box" },
    layout: { source: options[1].source, element_id: "box" }, behavior: options[2].source });
});

for (const source of ["duplicate", "images"] as const) test(`design review compose excludes ${source}`, async () => {
  const { app, applies, release } = await reviewFixture(390, source);
  await app.waitFor("Compose design");
  await app.press("Compose design");
  expect(app.shows("Use appearance box")).toBe(false);
  expect(app.shows("Use layout box")).toBe(false);
  expect(app.enabled("Save combined design")).toBe(false);
  release();
  expect(applies.length).toBe(0);
});

for (const role of [0, 1, 2]) test(`design review compose clears a discarded selection on same-version refresh ${role}`, async () => {
  const { app, reviews, notify, applies } = await composeFixture(390);
  const options = [...reviews.values()][0][1];
  options[role].decision = "discard";
  await notify("one");
  await app.waitFor("Could not verify this review. Refresh to try again.");
  expect(app.shows("Save combined design")).toBe(false);
  expect(applies.length).toBe(1);
});
