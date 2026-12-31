import { CanvasModel } from "aleph/panel";
import { OffscreenCanvas } from "nsh";
import { expect, test } from "nsh/test";
import { readCanvasAsset, type AssetLimits } from "./canvasAsset";
import { preparePreview } from "./designReviewDrawing";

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
