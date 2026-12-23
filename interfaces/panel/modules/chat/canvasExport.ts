import { canvasArrow, canvasLabel, canvasOutline, canvasPaint, type PaintShape } from "./canvasPaint";

export type Reveal = {
  start_ms: number;
  duration_ms: number;
  ease?: "linear" | "ease_out" | "ease_in_out";
  mode?: "draw" | "fade" | "wipe";
};

type ExportShape = PaintShape & {
  id: string;
  x: number;
  y: number;
  reveal?: Reveal;
};

type Bounds = { x: number; y: number; w: number; h: number };

function escapeXml(text: string): string {
  return text.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;").replaceAll("'", "&apos;");
}

export function canvasSvg<T extends ExportShape>(bounds: Bounds, shapes: T[],
  sketch: (shape: T, clean: string, width: number) => string,
  imageSource: (shape: T) => string | undefined): string {
  const items = shapes.map((shape, index) => {
    const { x, y, w, h, reveal } = shape;
    const paint = canvasPaint(shape);
    const arrow = canvasArrow(shape);
    const clean = canvasOutline(shape, arrow);
    const image = imageSource(shape);
    const label = canvasLabel(shape, arrow);
    const animate = (attribute: string, from: number, to: number) => {
      if (!reveal) return "";
      const curve = reveal.ease === "ease_in_out" ? "0.42 0 0.58 1" : "0.2 0.65 0.3 1";
      const timing = reveal.ease === "linear" ? "" : ` calcMode="spline" keyTimes="0;1" keySplines="${curve}"`;
      return `<animate attributeName="${attribute}" from="${from}" to="${to}" begin="${reveal.start_ms}ms" dur="${reveal.duration_ms}ms" fill="freeze"${timing}/>`;
    };
    let shapeMarkup: string;
    if (image && /^data:image\/(?:png|jpeg|webp|gif);base64,[a-z0-9+/]+=*$/i.test(image)) {
      shapeMarkup = `<image href="${image}" width="${w}" height="${h}" preserveAspectRatio="none"/>`;
    } else {
      shapeMarkup = clean && paint.fill ? `<path d="${escapeXml(clean)}" fill="${paint.fill}"/>` : "";
      if (clean) {
        const path = escapeXml(sketch(shape, clean, paint.width));
        const draw = reveal && (reveal.mode === "draw" || reveal.mode === undefined);
        const dash = draw ? ' pathLength="1" stroke-dasharray="1" stroke-dashoffset="1"'
          : paint.dash.length ? ` stroke-dasharray="${paint.dash.join(" ")}"` : "";
        shapeMarkup += `<path d="${path}" fill="none" stroke="${paint.color}" stroke-width="${paint.width}"${dash}>${draw ? animate("stroke-dashoffset", 1, 0) : ""}</path>`;
        for (const mark of arrow?.heads ?? []) {
          shapeMarkup += `<path d="${mark.path}" fill="${mark.fill ? paint.color : "none"}" stroke="${paint.color}" stroke-width="${paint.width}"/>`;
        }
      }
    }
    if (label) {
      const anchor = label.center ? ' text-anchor="middle"' : "";
      shapeMarkup += label.lines.map((line, row) => `<text x="${label.x}" y="${label.y + label.size + row * 18}"${anchor} fill="${label.color}" font-family="sans-serif" font-size="${label.size}">${escapeXml(line)}</text>`).join("");
    }
    if (reveal?.mode === "wipe") {
      return `<g transform="translate(${x} ${y})"><clipPath id="reveal-${index}"><rect x="-5" y="-5" width="0" height="${h + 10}">${animate("width", 0, w + 10)}</rect></clipPath><g clip-path="url(#reveal-${index})">${shapeMarkup}</g></g>`;
    }
    return `<g transform="translate(${x} ${y})"${reveal ? ' opacity="0"' : ""}>${reveal ? animate("opacity", 0, 1) : ""}${shapeMarkup}</g>`;
  });
  const { x, y, w, h } = bounds;
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="${x} ${y} ${w} ${h}" width="${w}" height="${h}"><rect x="${x}" y="${y}" width="${w}" height="${h}" fill="#fff"/>${items.join("")}</svg>`;
}
