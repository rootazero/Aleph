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
  start?: { x: number; y: number };
  end?: { x: number; y: number };
  style?: CanvasStyle;
};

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

export function canvasOutline(shape: PaintShape): string {
  const { w, h } = shape;
  if (shape.type === "text") return "";
  if (shape.type === "path") return shape.d ?? "";
  if (shape.type === "ink") {
    return (shape.points ?? []).map(([x, y], index) => `${index ? "L" : "M"} ${x} ${y}`).join(" ");
  }
  if (shape.type === "arrow" && shape.start && shape.end) {
    return `M ${shape.start.x} ${shape.start.y} L ${shape.end.x} ${shape.end.y}`;
  }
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
