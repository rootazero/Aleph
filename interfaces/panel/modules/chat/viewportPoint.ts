type Size = { width: number; height: number };
type Point = { x: number; y: number };

export function viewportPoint(position: Point, box: Size, viewport: Size): Point | null {
  if (viewport.width <= 0 || viewport.height <= 0) return null;
  const scale = Math.min(box.width / viewport.width, box.height / viewport.height);
  if (!Number.isFinite(scale) || scale <= 0) return null;
  const x = (position.x - (box.width - viewport.width * scale) / 2) / scale;
  const y = (position.y - (box.height - viewport.height * scale) / 2) / scale;
  return Number.isFinite(x) && Number.isFinite(y) && x >= 0 && y >= 0 && x < viewport.width && y < viewport.height
    ? { x, y } : null;
}
