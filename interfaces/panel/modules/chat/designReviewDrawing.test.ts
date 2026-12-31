import { CanvasModel } from "aleph/panel";
import { OffscreenCanvas } from "nsh";
import { expect, test } from "nsh/test";
import { readCanvasAsset, type AssetLimits } from "./canvasAsset";
import { canvasExportBounds, canvasPreviewBounds } from "./canvasPaint";
import { preparePreview, previewFrame } from "./designReviewDrawing";

for (const width of [390, 1320]) test(`design review draws retained content in layer order ${width}`, () => {
  const htmlLabel = width === 390 ? "画布 HTML 画框" : "Canvas HTML frame";
  const shape = { type: "text", text: "Same", id: "left", z: "a1", x: -200, y: -50, w: 100, h: 40 };
  const preview = preparePreview([
    { ...shape, id: "right", z: "a4", x: 300 },
    { type: "html", id: "static", z: "a3", x: 100, y: 10, w: 80, h: 40, asset_id: "never" },
    { type: "image", id: "image", z: "a2", x: 0, y: 10, w: 80, h: 40, asset_id: "historical" },
    shape,
  ]);
  expect([...preview.images]).toEqual(["historical"]);
  const canvas = new OffscreenCanvas(width, 224);
  const context = canvas.getContext("2d");
  const calls: unknown[] = [];
  context.fillText = (label, x, y) => calls.push([label, x, y]);
  context.drawImage = (image, ...args) => calls.push([image, ...args]);
  const model = new CanvasModel();
  try {
    preview.draw(context, canvas, model, new Map([["historical", "archived-image"], ["never", "blocked"]]), htmlLabel);
  } finally { model.dispose(); }
  expect(calls).toEqual([["Same", -192, -42], ["archived-image", 0, 10, 80, 40], [htmlLabel, 108, 18], ["Same", 308, -42]]);
});

test("design review reads a complete historical image and rejects inconsistent chunks", async () => {
  const model = new CanvasModel();
  const limits = model.assetLimits() as AssetLimits;
  const source = { kind: "image" as const, id: "old" };
  const prefix = "A".repeat(limits.chunk / 3 * 4);
  const size = limits.chunk + 1;
  const calls: unknown[] = [];
  let malformed = false;
  const sdk = {
    async invoke(method: string, params?: Record<string, unknown>) {
      calls.push([method, params]);
      const offset = Number(params?.offset);
      return { mime_type: "image/png", size, offset, data: offset ? "AQ==" : prefix,
        next_offset: offset ? (malformed ? size - 1 : size) : limits.chunk };
    },
  };
  try {
    const read = () => readCanvasAsset(sdk, model, limits, "archived", source, () => true);
    expect(await read() === `data:image/png;base64,${prefix}AQ==`).toBe(true);
    expect(calls).toEqual([0, limits.chunk].map(offset =>
      ["canvas.asset.read_chunk", { canvas_id: "archived", asset_id: "old", offset }]));
    malformed = true;
    let failure = "";
    try { await read(); } catch (error) { failure = String(error); }
    expect(failure.includes("Invalid Canvas asset chunk")).toBe(true);
  } finally { model.dispose(); }
});

for (const width of [390, 1320]) test(`design review fits painted text in the transformed preview ${width}`, () => {
  const canvas = new OffscreenCanvas(width, 224);
  const cx = canvas.getContext("2d");
  const model = new CanvasModel();
  const tiny = { type: "text", id: "tiny", z: "a1", x: 52, y: 18, w: 1, h: 1, text: "A" };
  const htmlLabel = width === 390 ? "画布 HTML 画框" : "Canvas HTML frame";
  const long = "宽W".repeat(4096);
  try {
    for (const [shape, expected] of [
      [tiny, ["A"]],
      [{ ...tiny, x: -250, y: -120, h: 52, text: `行\n第二行中文\n${long}` }, ["行", "第二行中文"]],
      [{ ...tiny, text: long }, [long]],
      [{ ...tiny, type: "html", text: undefined, title: "X" }, [htmlLabel]],
    ] as const) {
      let tx = 0, ty = 0, scale = 0;
      cx.translate = (x, y) => { if (!scale) { tx = Number(x); ty = Number(y); } };
      cx.scale = (x) => { scale = Number(x); };
      const painted: string[] = [];
      cx.fillText = (line, x, y) => {
        painted.push(line);
        const left = tx + Number(x) * scale, top = ty + Number(y) * scale;
        expect(left >= 8 && top >= 8).toBe(true);
        expect(top + 14 * scale <= 216).toBe(true);
        const measured = cx.measureText(line).width;
        expect(measured > 0 && left + measured * scale <= width - 8).toBe(true);
      };
      preparePreview([shape]).draw(cx, canvas, model, new Map(), htmlLabel);
      expect(painted).toEqual([...expected]);
      expect(Number.isFinite(scale) && scale > 0).toBe(true);
      if (shape.h === 52) expect(scale > 1).toBe(true);
    }
  } finally { model.dispose(); }
});

for (const width of [390, 1320]) test(`design review ignores trailing whitespace only when framing ${width}`, () => {
  const shape = { type: "text", id: "text", z: "a1", x: -52, y: -18, w: 100, h: 40 };
  const spaces = " ".repeat(8191);
  const frame = (text: string) => previewFrame([{ ...shape, text }], width, 224)!;
  expect(frame(`A${spaces}`)).toEqual(frame("A"));
  expect(frame(`${spaces}A`).scale < frame("A").scale).toBe(true);
  expect(frame("宽W".repeat(4096)).scale < frame("A").scale).toBe(true);
  const tiny = { ...shape, w: 1, h: 1, text: spaces };
  expect(canvasPreviewBounds(tiny)).toEqual(canvasExportBounds(tiny));

  const rect = { ...shape, type: "rect", id: "rect", z: "a2", x: 60 };
  const lines = [`宽W${" ".repeat(32)}`, " \t ", "  B\t "];
  const multiline = { ...shape, h: 70, text: lines.join("\n") };
  expect(previewFrame([multiline, rect], width, 224)).toEqual(
    previewFrame([{ ...multiline, text: "宽W\n\n  B" }, rect], width, 224));
  const canvas = new OffscreenCanvas(width, 224);
  const cx = canvas.getContext("2d");
  const model = new CanvasModel();
  try {
    const painted: [string, number][] = [];
    cx.fillText = (line, _x, y) => { painted.push([line, Number(y)]); };
    preparePreview([multiline, rect]).draw(cx, canvas, model, new Map(), "HTML");
    expect(painted).toEqual(lines.map((line, index) => [line, shape.y + 8 + index * 18]));
  } finally { model.dispose(); }
});

test("design review preserves export bounds and curved arrow labels", () => {
  const tiny = { type: "text", x: 52, y: 18, w: 1, h: 1, text: "A" };
  expect(canvasExportBounds(tiny)).toEqual({ x: 47, y: 13, w: 11, h: 11 });
  expect(canvasPreviewBounds({ ...tiny, text: "" })).toEqual(canvasExportBounds(tiny));
  const arrow = { type: "arrow", x: -50, y: -60, w: 100, h: 1,
    start: { x: 0, y: 0 }, end: { x: 100, y: 0 }, bend: 35, label: "Plan <review>" };
  expect(canvasPreviewBounds(arrow)).toEqual(canvasExportBounds(arrow));
});
