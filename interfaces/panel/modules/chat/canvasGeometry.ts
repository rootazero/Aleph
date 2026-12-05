type Bounds = { x: number; y: number; w: number; h: number };
export type InkPoint = [number, number, number];

export function inkGeometry(points: InkPoint[]): (Bounds & { points: InkPoint[] }) | null {
  if (points.length < 2) return null;
  let [x, y] = points[0];
  let right = x;
  let bottom = y;
  for (const [px, py] of points) {
    x = Math.min(x, px);
    y = Math.min(y, py);
    right = Math.max(right, px);
    bottom = Math.max(bottom, py);
  }
  if (right === x && bottom === y) return null;
  return { x, y, w: Math.max(1, right - x), h: Math.max(1, bottom - y),
    points: points.map(([px, py, pressure]) => [px - x, py - y, pressure]) };
}

export function presentationViewport(slide: Bounds, viewport: { width: number; height: number }) {
  if (slide.w <= 0 || slide.h <= 0 || viewport.width <= 0 || viewport.height <= 0) return { scale: 1, x: 0, y: 0 };
  const scale = Math.min(viewport.width / slide.w, viewport.height / slide.h);
  return { scale, x: (viewport.width - slide.w * scale) / 2 - slide.x * scale,
    y: (viewport.height - slide.h * scale) / 2 - slide.y * scale };
}

export function presentationClip(slide: Bounds | null | undefined, shape: Bounds, scale: number): string | null | undefined {
  if (!slide) return undefined;
  const top = Math.max(0, slide.y - shape.y);
  const right = Math.max(0, shape.x + shape.w - slide.x - slide.w);
  const bottom = Math.max(0, shape.y + shape.h - slide.y - slide.h);
  const left = Math.max(0, slide.x - shape.x);
  if (top + bottom >= shape.h || left + right >= shape.w) return null;
  return `inset(${top * scale}px ${right * scale}px ${bottom * scale}px ${left * scale}px)`;
}

export function playableDeckFrames<T extends Bounds & { id: string; type: string }>(ids: string[], shapes: T[]): T[] {
  return ids.flatMap(id => {
    const frame = shapes.find(shape => shape.id === id && shape.type === "frame" && shape.w > 0 && shape.h > 0);
    return frame ? [frame] : [];
  });
}

export function moveDeckSlide(ids: string[], index: number, direction: -1 | 1): string[] | null {
  const target = index + direction;
  if (index < 0 || index >= ids.length || target < 0 || target >= ids.length) return null;
  const next = [...ids];
  [next[index], next[target]] = [next[target], next[index]];
  return next;
}
