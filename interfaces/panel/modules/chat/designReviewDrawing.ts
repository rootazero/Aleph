import type { CanvasModel } from "aleph/panel";
import { Path2D, type CanvasRenderingContext2D } from "nsh";
import { canvasLayerOrder, drawShape, type DrawingShape } from "./canvasDrawing";
import { canvasPreviewBounds } from "./canvasPaint";

function previewShape(shape: DrawingShape, htmlLabel?: string) {
  return shape.type === "html" && htmlLabel !== undefined ? { ...shape, title: htmlLabel } : shape;
}

export function previewFrame(shapes: DrawingShape[], width: number, height: number, htmlLabel?: string) {
  let left = Infinity, top = Infinity, right = -Infinity, bottom = -Infinity;
  for (const shape of shapes) {
    const box = canvasPreviewBounds(previewShape(shape, htmlLabel));
    left = Math.min(left, box.x);
    top = Math.min(top, box.y);
    right = Math.max(right, box.x + box.w);
    bottom = Math.max(bottom, box.y + box.h);
  }
  if (!shapes.length || width <= 16 || height <= 16) return;
  const scale = Math.min((width - 16) / (right - left), (height - 16) / (bottom - top));
  return { scale, x: (width - (left + right) * scale) / 2, y: (height - (top + bottom) * scale) / 2 };
}

export function preparePreview(shapes: DrawingShape[]) {
  const ordered = [...shapes].sort(canvasLayerOrder);
  const images = new Set<string>();
  for (const shape of ordered) {
    if (shape.type === "image" && shape.asset_id) images.add(shape.asset_id);
  }
  function draw(cx: CanvasRenderingContext2D, size: { width: number; height: number },
    model: CanvasModel, sources: Map<string, string>, htmlLabel: string) {
    cx.fillStyle = "#f5f7fb";
    cx.fillRect(0, 0, size.width, size.height);
    const frame = previewFrame(ordered, size.width, size.height, htmlLabel);
    if (!frame) return;
    cx.save();
    cx.translate(frame.x, frame.y);
    cx.scale(frame.scale, frame.scale);
    for (const shape of ordered) {
      const image = shape.type === "image" && shape.asset_id ? sources.get(shape.asset_id) : undefined;
      drawShape(cx, previewShape(shape, htmlLabel), false,
        (item, clean, width) => new Path2D(item.style?.stroke === "sketch" ? model.sketchPath(clean, item.id, width) ?? clean : clean), image);
    }
    cx.restore();
  }
  return { images, draw };
}
