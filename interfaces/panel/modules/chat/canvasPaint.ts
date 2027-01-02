export type CanvasStyle = {
  color?: string;
  fill?: boolean;
  size?: "small" | "medium" | "large";
  stroke?: "solid" | "sketch" | "dashed" | "dotted";
};

export type PaintShape = {
  type: string;
  w: number;
  h: number;
  form?: string;
  d?: string;
  closed?: boolean;
  points?: [number, number, number][];
  start?: Point;
  end?: Point;
  bend?: number;
  head_start?: ArrowHead;
  head_end?: ArrowHead;
  label?: string;
  text?: string;
  title?: string;
  style?: CanvasStyle;
};

type Point = { x: number; y: number };
type ArrowHead = "none" | "arrow" | "triangle" | "dot" | "bar";
type Mark = { path: string; fill: boolean };
type ArrowGeometry = { path: string; heads: Mark[]; midpoint: Point; extent: Point[] };

const HEAD_LENGTH = 12;
const HEAD_HALF_WIDTH = 5;
const DOT_RADIUS = 4;
const point = ({ x, y }: Point) => `${x} ${y}`;

function arrowHead(kind: ArrowHead, tip: Point, direction: Point): Mark[] {
  if (kind === "none") return [];
  const { x, y } = tip;
  if (kind === "dot") {
    const radius = DOT_RADIUS;
    const k = radius * 0.5522847498;
    return [{ path: `M ${x + radius} ${y} C ${x + radius} ${y + k} ${x + k} ${y + radius} ${x} ${y + radius}`
      + ` C ${x - k} ${y + radius} ${x - radius} ${y + k} ${x - radius} ${y}`
      + ` C ${x - radius} ${y - k} ${x - k} ${y - radius} ${x} ${y - radius}`
      + ` C ${x + k} ${y - radius} ${x + radius} ${y - k} ${x + radius} ${y} Z`, fill: true }];
  }
  const length = kind === "bar" ? 0 : HEAD_LENGTH;
  const base = { x: x - direction.x * length, y: y - direction.y * length };
  const normal = { x: -direction.y * HEAD_HALF_WIDTH, y: direction.x * HEAD_HALF_WIDTH };
  const a = { x: base.x + normal.x, y: base.y + normal.y };
  const b = { x: base.x - normal.x, y: base.y - normal.y };
  return [{ path: kind === "bar" ? `M ${point(a)} L ${point(b)}` : `M ${point(tip)} L ${point(a)} L ${point(b)} Z`,
    fill: kind === "arrow" }];
}

export function canvasArrow(shape: PaintShape): ArrowGeometry | null {
  const { start, end } = shape;
  if (shape.type !== "arrow" || !start || !end) return null;
  const dx = end.x - start.x;
  const dy = end.y - start.y;
  const chord = Math.hypot(dx, dy);
  const midpoint = { x: (start.x + end.x) / 2, y: (start.y + end.y) / 2 };
  const extent = [start, end];
  if (chord < 1e-6) return { path: `M ${point(start)}`, heads: [], midpoint, extent };
  const direction = { x: dx / chord, y: dy / chord };
  const normal = { x: -direction.y, y: direction.x };
  const bend = shape.bend ?? 0;
  let path = `M ${point(start)} L ${point(end)}`;
  let startDirection = direction;
  let endDirection = direction;
  if (Number.isFinite(bend) && Math.abs(bend) >= 8) {
    // The circle passes through both endpoints and the displaced midpoint.
    // Cubic segments preserve the same outline for Canvas, SVG and sketching.
    const half = chord / 2;
    const displacement = (bend * bend - half * half) / (2 * bend);
    const radius = Math.hypot(half, displacement);
    const center = { x: midpoint.x + normal.x * displacement, y: midpoint.y + normal.y * displacement };
    const startAngle = Math.atan2(start.y - center.y, start.x - center.x);
    const sweep = -4 * Math.atan2(bend, half);
    const segments = Math.ceil(Math.abs(sweep) / (Math.PI / 2));
    const step = sweep / segments;
    const sign = Math.sign(sweep);
    const tangent = (angle: number) => ({ x: -Math.sin(angle) * sign, y: Math.cos(angle) * sign });
    const tangentScale = radius * 4 / 3 * Math.tan(Math.abs(step) / 4);
    path = `M ${point(start)}`;
    let previous = start;
    for (let i = 0; i < segments; i++) {
      const first = startAngle + step * i;
      const last = first + step;
      const a = tangent(first);
      const b = tangent(last);
      const next = i === segments - 1 ? end : { x: center.x + radius * Math.cos(last), y: center.y + radius * Math.sin(last) };
      const c1 = { x: previous.x + a.x * tangentScale, y: previous.y + a.y * tangentScale };
      const c2 = { x: next.x - b.x * tangentScale, y: next.y - b.y * tangentScale };
      path += ` C ${point(c1)} ${point(c2)} ${point(next)}`;
      extent.push(c1, c2, next);
      previous = next;
    }
    startDirection = tangent(startAngle);
    endDirection = tangent(startAngle + sweep);
    midpoint.x += normal.x * bend;
    midpoint.y += normal.y * bend;
  }
  const heads = [
    ...arrowHead(shape.head_start ?? "none", start, { x: -startDirection.x, y: -startDirection.y }),
    ...arrowHead(shape.head_end ?? "arrow", end, endDirection),
  ];
  return { path, heads, midpoint, extent };
}

export const CANVAS_LINE_HEIGHT = 18;

export function canvasLabel(shape: PaintShape, arrow = canvasArrow(shape)) {
  if (arrow && shape.label) return { lines: [shape.label], x: arrow.midpoint.x, y: arrow.midpoint.y - 18,
    center: true, color: canvasPaint(shape).color, size: 12 };
  const label = shape.text ?? shape.title;
  if (!label) return null;
  return { lines: label.split("\n", Math.max(1, Math.floor((shape.h - 16) / CANVAS_LINE_HEIGHT))),
    x: 8, y: 8, center: false, color: shape.style?.color ? canvasPaint(shape).color : "#172235", size: 14 };
}

export function canvasExportBounds(shape: PaintShape & Point) {
  return canvasBounds(shape, false);
}

export function canvasPreviewBounds(shape: PaintShape & Point) {
  return canvasBounds(shape, true);
}

function canvasBounds(shape: PaintShape & Point, preview: boolean) {
  const arrow = canvasArrow(shape);
  const label = (preview || arrow) && canvasLabel(shape, arrow);
  const labelHalf = arrow && label ? Array.from(label.lines[0]).length * label.size / 2 : 0;
  const padding = arrow ? HEAD_LENGTH + HEAD_HALF_WIDTH : 5;
  const extent = arrow ? [...arrow.extent, ...(label ? [
    { x: label.x - labelHalf, y: label.y }, { x: label.x + labelHalf, y: label.y + label.size },
  ] : [])] : [];
  let labelRight = 0, labelBottom = 0;
  if (preview && label && !label.center) {
    // Allow a full em per UTF-16 unit plus slack for wide glyphs without shaping every line twice.
    for (const [index, line] of label.lines.entries()) {
      const length = line.trimEnd().length;
      if (!length) continue;
      labelRight = Math.max(labelRight, label.x + length * label.size * 1.125);
      labelBottom = label.y + index * CANVAS_LINE_HEIGHT + label.size;
    }
  }
  const left = Math.min(0, ...extent.map(p => p.x)) - padding;
  const top = Math.min(0, ...extent.map(p => p.y)) - padding;
  const right = Math.max(1, shape.w, labelRight, ...extent.map(p => p.x)) + padding;
  const bottom = Math.max(1, shape.h, labelBottom, ...extent.map(p => p.y)) + padding;
  return { x: shape.x + left, y: shape.y + top, w: right - left, h: bottom - top };
}

const COLORS = new Map([
  ["red", "#e5484d"], ["orange", "#f5a623"], ["yellow", "#d4a72c"],
  ["green", "#30a46c"], ["blue", "#0091ff"], ["violet", "#6e56cf"],
]);

export function canvasPaint(shape: PaintShape) {
  const slot = shape.style?.color ?? "";
  const color = /^#[0-9a-f]{6}$/i.test(slot) ? slot : COLORS.get(slot) ?? "#465164";
  const width = shape.style?.size === "large" ? 3 : shape.style?.size === "small" ? 1 : 1.5;
  const dash = shape.style?.stroke === "dashed" ? [width * 4, width * 3]
    : shape.style?.stroke === "dotted" ? [width, width * 2] : [];
  const isOpen = shape.type === "frame" || shape.type === "ink" || shape.type === "arrow" || shape.type === "text"
    || shape.type === "path" && !shape.closed;
  const fill = isOpen ? null : shape.type === "note" ? "#fff0ae"
    : shape.style ? (shape.style.fill ? `${color}33` : null) : "#e4ebf6";
  return { color, width, dash, fill };
}

export function canvasOutline(shape: PaintShape, arrow = canvasArrow(shape)): string {
  const { w, h } = shape;
  if (shape.type === "text") return "";
  if (shape.type === "path") return shape.d ?? "";
  if (shape.type === "ink") {
    return (shape.points ?? []).map(([x, y], index) => `${index ? "L" : "M"} ${x} ${y}`).join(" ");
  }
  if (arrow) return arrow.path;
  if (shape.type === "geo") {
    if (shape.form === "diamond") return `M ${w / 2} 0 L ${w} ${h / 2} L ${w / 2} ${h} L 0 ${h / 2} Z`;
    if (shape.form === "triangle") return `M ${w / 2} 0 L ${w} ${h} L 0 ${h} Z`;
    if (shape.form === "hexagon") {
      return `M ${w / 4} 0 L ${w * 3 / 4} 0 L ${w} ${h / 2} L ${w * 3 / 4} ${h} L ${w / 4} ${h} L 0 ${h / 2} Z`;
    }
    if (shape.form === "ellipse") {
      const x = w / 2, y = h / 2, k = 0.5522847498;
      return `M ${w} ${y} C ${w} ${y * (1 + k)} ${x * (1 + k)} ${h} ${x} ${h}`
        + ` C ${x * (1 - k)} ${h} 0 ${y * (1 + k)} 0 ${y}`
        + ` C 0 ${y * (1 - k)} ${x * (1 - k)} 0 ${x} 0 C ${x * (1 + k)} 0 ${w} ${y * (1 - k)} ${w} ${y} Z`;
    }
    if (shape.form === "pill") {
      const r = Math.min(w, h) / 2;
      return `M ${r} 0 H ${w - r} Q ${w} 0 ${w} ${r} V ${h - r} Q ${w} ${h} ${w - r} ${h}`
        + ` H ${r} Q 0 ${h} 0 ${h - r} V ${r} Q 0 0 ${r} 0 Z`;
    }
  }
  return `M 0 0 H ${w} V ${h} H 0 Z`;
}
