import { Path2D, type CanvasRenderingContext2D } from "nsh";
import { CANVAS_LINE_HEIGHT, canvasArrow, canvasLabel, canvasOutline, canvasPaint, type PaintShape } from "./canvasPaint";

export type DrawingShape = PaintShape & {
  id: string; x: number; y: number; z: string; asset_id?: string;
};

export function canvasLayerOrder(left: DrawingShape, right: DrawingShape) {
  if (left.z !== right.z) return left.z < right.z ? -1 : 1;
  return left.id < right.id ? -1 : Number(left.id !== right.id);
}

export function drawShape(cx: CanvasRenderingContext2D, shape: DrawingShape, selected: boolean,
  outline: (shape: DrawingShape, clean: string, width: number) => Path2D, image?: string) {
  const { x, y, w, h } = shape;
  const paint = canvasPaint(shape);
  const arrow = canvasArrow(shape);
  cx.save();
  cx.lineWidth = paint.width;
  cx.strokeStyle = paint.color;
  cx.fillStyle = paint.fill ?? paint.color;
  if (image) {
    cx.drawImage(image, x, y, w, h);
  } else {
    const clean = canvasOutline(shape, arrow);
    if (clean) {
      cx.save();
      cx.translate(x, y);
      if (paint.fill) cx.fill(new Path2D(clean));
      cx.setLineDash(paint.dash);
      cx.stroke(outline(shape, clean, paint.width));
      cx.setLineDash([]);
      for (const mark of arrow?.heads ?? []) {
        const path = new Path2D(mark.path);
        if (mark.fill) cx.fill(path);
        cx.stroke(path);
      }
      cx.restore();
    }
  }
  const label = canvasLabel(shape, arrow);
  if (label) {
    cx.fillStyle = label.color;
    cx.font = `${label.size}px sans-serif`;
    cx.textBaseline = "top";
    cx.textAlign = label.center ? "center" : "left";
    for (const [index, line] of label.lines.entries()) {
      cx.fillText(line, x + label.x, y + label.y + index * CANVAS_LINE_HEIGHT);
    }
  }
  if (selected) {
    cx.strokeStyle = "#386be1";
    cx.lineWidth = 2;
    cx.strokeRect(x - 3, y - 3, w + 6, h + 6);
  }
  cx.restore();
}
