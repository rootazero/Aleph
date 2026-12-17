import { expect, open, test, type App, type OpenOptions } from "nsh/test";
import { canvasArrow, canvasExportBounds, canvasLabel } from "./canvasPaint";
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
  await app.press("label:Open workspace");
  await app.press("label:Workspace views >> Canvas");
}

async function openCanvas(host: ReturnType<typeof fixture>) {
  const app = await host.openPanel();
  await openCanvasWorkspace(app);
  await app.press("label:Open canvas Canvas fixture");
  await app.waitFor("label:Canvas drawing");
  return app;
}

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
  await app.press("label:Close Canvas library");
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

test("compact Chat opens Canvas from the workspace tabs", async () => {
  const host = fixture();
  const app = await host.openPanel({ platform: "web", width: 390, height: 844 });
  await app.host.send("aleph.route.changed", { module: "aleph:chat" });
  await openCanvasWorkspace(app);
  await app.waitFor("label:Open canvas Canvas fixture");
  await app.press("Close Canvas library");
  await app.waitFor("label:Open workspace");
});
