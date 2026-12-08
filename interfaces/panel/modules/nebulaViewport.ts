import type { CanvasRenderingContext2D } from "nsh";

export type Point = [number, number];
export type Point3 = [number, number, number];
export type ProjectedPoint = { x: number; y: number; depth: number };
export type Edge = { from: number; to: number; kind: string | null; surprising?: boolean; confidence?: number };
export type Scene = { points: (Point3 | null)[]; edges: Edge[]; communities?: (number | null)[]; bridges?: boolean[] };
export type Viewport = { scale: number; x: number; y: number };
export type Camera = Viewport & { yaw: number; pitch: number; distance?: number };
export type DragState = { x: number; y: number; startX: number; startY: number; moved: boolean };

const MIN_SCALE = 0.2;
const MAX_SCALE = 8;
const DRAG_THRESHOLD = 5;
const ARROW_TIP_GAP = Math.sqrt(40);

export function relationBudget(density: number, edgeCount: number): number {
  const level = Math.max(0, Math.min(10, Math.round(density)));
  const maximum = Math.min(edgeCount, 640);
  const backbone = Math.min(64, Math.ceil(maximum / 10));
  if (level <= 5) return Math.round(backbone + (Math.min(320, Math.ceil(maximum / 2)) - backbone) * level / 5);
  return Math.round(maximum * level / 10);
}

export function fitViewport(points: ProjectedPoint[], width: number, height: number, anchor?: ProjectedPoint): Viewport {
  if (points.length === 0 || width <= 0 || height <= 0) return { scale: 1, x: width / 2, y: height / 2 };
  let left = Infinity;
  let right = -Infinity;
  let top = Infinity;
  let bottom = -Infinity;
  for (const { x, y } of points) {
    if (!Number.isFinite(x) || !Number.isFinite(y)) continue;
    left = Math.min(left, x);
    right = Math.max(right, x);
    top = Math.min(top, y);
    bottom = Math.max(bottom, y);
  }
  if (left === Infinity) return { scale: 1, x: width / 2, y: height / 2 };
  const centerX = anchor?.x ?? (left + right) / 2;
  const centerY = anchor?.y ?? (top + bottom) / 2;
  const spanX = 2 * Math.max(centerX - left, right - centerX);
  const spanY = 2 * Math.max(centerY - top, bottom - centerY);
  const scale = Math.min(MAX_SCALE,
    Math.max(1, width - 48) / Math.max(1, spanX),
    Math.max(1, height - 48) / Math.max(1, spanY),
  );
  return { scale, x: width / 2 - centerX * scale, y: height / 2 - centerY * scale };
}

export function sceneCameraDistance(points: Scene["points"]): number {
  let bound = 0;
  for (const point of points) {
    if (!point) continue;
    const radius = Math.hypot(...point);
    if (Number.isFinite(radius)) bound = Math.max(bound, radius);
  }
  return Math.max(1, bound * 3);
}

function cameraDistance(points: Scene["points"], camera: Camera): number {
  const distance = camera.distance ?? 0;
  return Number.isFinite(distance) && distance > 0 ? distance : sceneCameraDistance(points);
}

export function projectScene(points: Scene["points"], camera: Camera): ProjectedPoint[] {
  const distance = cameraDistance(points, camera);
  const cy = Math.cos(camera.yaw);
  const sy = Math.sin(camera.yaw);
  const cp = Math.cos(camera.pitch);
  const sp = Math.sin(camera.pitch);
  return points.map((point) => {
    if (!point) return { x: NaN, y: NaN, depth: -Infinity };
    const [x, y, z] = point;
    const orbitX = x * cy + z * sy;
    const orbitZ = z * cy - x * sy;
    const depth = y * sp + orbitZ * cp;
    const gap = distance - depth;
    if (!(gap > 0)) return { x: NaN, y: NaN, depth: -Infinity };
    const scale = camera.scale * (distance / gap);
    return { x: camera.x + orbitX * scale, y: camera.y + (y * cp - orbitZ * sp) * scale, depth };
  });
}

export function fitCamera(points: Scene["points"], width: number, height: number, yaw = 0, pitch = 0): Camera {
  const distance = sceneCameraDistance(points);
  const rotated = projectScene(points, { x: 0, y: 0, scale: 1, yaw, pitch, distance });
  return { ...fitViewport(rotated, width, height), yaw, pitch, distance };
}

function isFinitePoint(point: Point3 | null | undefined): point is Point3 {
  return point !== null && point !== undefined && point.every(Number.isFinite);
}

export function focusCamera(scene: Scene, index: number, width: number, height: number, camera: Camera): Camera | null {
  if (!Number.isInteger(index) || index < 0 || index >= scene.points.length ||
      !Number.isFinite(width) || !Number.isFinite(height) || width <= 0 || height <= 0 ||
      !isFinitePoint(scene.points[index])) return null;
  const indices = new Set([index]);
  for (const edge of scene.edges) {
    if (edge.from === index && isFinitePoint(scene.points[edge.to])) indices.add(edge.to);
    if (edge.to === index && isFinitePoint(scene.points[edge.from])) indices.add(edge.from);
  }
  const focusedPoints = [...indices].map((pointIndex) => scene.points[pointIndex]);
  const distance = cameraDistance(scene.points, camera);
  const projected = projectScene(focusedPoints, { ...camera, x: 0, y: 0, scale: 1, distance });
  const anchor = projected[0];
  if (!Number.isFinite(anchor.x) || !Number.isFinite(anchor.y)) return null;
  return { ...camera, ...fitViewport(projected, width, height, anchor), distance };
}

export function zoomAt<T extends Viewport>(viewport: T, anchor: Point, factor: number): T {
  const floor = Math.min(MIN_SCALE, viewport.scale);
  const scale = Math.max(floor, Math.min(MAX_SCALE, viewport.scale * factor));
  const ratio = scale / viewport.scale;
  return { ...viewport, scale, x: anchor[0] - (anchor[0] - viewport.x) * ratio, y: anchor[1] - (anchor[1] - viewport.y) * ratio };
}

export function panBy<T extends Viewport>(viewport: T, dx: number, dy: number): T {
  return { ...viewport, x: viewport.x + dx, y: viewport.y + dy };
}

export function beginDrag(x: number, y: number): DragState {
  return { x, y, startX: x, startY: y, moved: false };
}

export function moveDrag(drag: DragState, x: number, y: number): { drag: DragState; delta: Point } {
  const moved = drag.moved || Math.hypot(x - drag.startX, y - drag.startY) >= DRAG_THRESHOLD;
  return { drag: { ...drag, x, y, moved }, delta: moved ? [x - drag.x, y - drag.y] : [0, 0] };
}

export function endDrag(drag: DragState, x: number, y: number): { dragged: boolean; point: Point } {
  return { dragged: drag.moved || Math.hypot(x - drag.startX, y - drag.startY) >= DRAG_THRESHOLD, point: [x, y] };
}

export function suppressPick(drag: DragState): DragState {
  return { ...drag, moved: true };
}

export function isVisible(point: ProjectedPoint, width: number, height: number, margin = 12): boolean {
  return point.x >= -margin && point.x <= width + margin && point.y >= -margin && point.y <= height + margin;
}

export function pickedNode(points: ProjectedPoint[], x: number, y: number, width = Infinity, height = Infinity, selected = -1): number {
  let closest = -1;
  let distance = 100;
  let depth = -Infinity;
  for (const [index, point] of points.entries()) {
    if (!isVisible(point, width, height)) continue;
    const candidate = (point.x - x) ** 2 + (point.y - y) ** 2;
    const radius = index === selected ? 6 : 3;
    if (candidate <= radius ** 2 && point.depth >= depth) {
      depth = point.depth;
      closest = index;
    } else if (depth === -Infinity && candidate < distance) {
      closest = index;
      distance = candidate;
    }
  }
  return closest;
}

export function pickOnRelease(drag: DragState, points: ProjectedPoint[], x: number, y: number, width = Infinity, height = Infinity, selected = -1): number | null {
  const result = endDrag(drag, x, y);
  return result.dragged ? null : pickedNode(points, result.point[0], result.point[1], width, height, selected);
}

function isIncident({ from, to }: Edge, selected: number): boolean {
  return from === selected || to === selected;
}

export function drawSlots(edges: Edge[], selected: number, budget: number): Edge[] {
  if (budget <= 0) return [];
  if (selected < 0) return edges.slice(0, budget);
  const emphasized: Edge[] = [];
  const background: Edge[] = [];
  for (const edge of edges) {
    if (isIncident(edge, selected)) {
      emphasized.push(edge);
      if (emphasized.length === budget) return emphasized;
    } else if (background.length + emphasized.length < budget) {
      background.push(edge);
    }
  }
  background.length = Math.min(background.length, budget - emphasized.length);
  return background.concat(emphasized);
}

type EdgePen = Pick<CanvasRenderingContext2D, "strokeStyle" | "beginPath" | "moveTo" | "lineTo" | "stroke"> &
  Partial<Pick<CanvasRenderingContext2D, "quadraticCurveTo">>;

export function clipEdge(points: ProjectedPoint[], edge: Edge, width: number, height: number, margin = 12): [Point, Point] | null {
  const start = points[edge.from];
  const end = points[edge.to];
  if (!start || !end || start.depth === -Infinity || end.depth === -Infinity || width <= 0 || height <= 0) return null;
  const right = width - margin;
  const bottom = height - margin;
  if (right < margin || bottom < margin) return null;
  if (start.x >= margin && start.x <= right && start.y >= margin && start.y <= bottom &&
      end.x >= margin && end.x <= right && end.y >= margin && end.y <= bottom) {
    return [[start.x, start.y], [end.x, end.y]];
  }
  const dx = end.x - start.x;
  const dy = end.y - start.y;
  let low = 0;
  let high = 1;
  if (dx === 0) {
    if (start.x < margin || start.x > right) return null;
  } else {
    const leftCrossing = (margin - start.x) / dx;
    const rightCrossing = (right - start.x) / dx;
    low = Math.max(low, Math.min(leftCrossing, rightCrossing));
    high = Math.min(high, Math.max(leftCrossing, rightCrossing));
    if (low > high) return null;
  }
  if (dy === 0) {
    if (start.y < margin || start.y > bottom) return null;
  } else {
    const topCrossing = (margin - start.y) / dy;
    const bottomCrossing = (bottom - start.y) / dy;
    low = Math.max(low, Math.min(topCrossing, bottomCrossing));
    high = Math.min(high, Math.max(topCrossing, bottomCrossing));
    if (low > high) return null;
  }
  return [[start.x + low * dx, start.y + low * dy], [start.x + high * dx, start.y + high * dy]];
}

export function drawSegment(pen: EdgePen, start: Point, end: Point, kind: string | null, emphasized: boolean, surprising = false, control?: Point): void {
  const [x, y] = start;
  const [endX, endY] = end;
  const dx = endX - x;
  const dy = endY - y;
  const lengthSquared = dx * dx + dy * dy;
  const similarity = kind === "related_similarity";
  const curve = pen.quadraticCurveTo ? control : undefined;
  let startX = x;
  let startY = y;
  let tipX = endX;
  let tipY = endY;
  let controlX = curve?.[0] ?? 0;
  let controlY = curve?.[1] ?? 0;
  let ux = 0;
  let uy = 0;

  if (!similarity && curve) {
    const controlDx = controlX - x;
    const controlDy = controlY - y;
    if (lengthSquared < 100) {
      const visible = lengthSquared === 0
        ? controlDx * controlDx + controlDy * controlDy > 0.25
        : (dx * controlDy - dy * controlDx) ** 2 > 0.25 * lengthSquared;
      if (!visible) return;
    } else {
      const tangentX = endX - controlX;
      const tangentY = endY - controlY;
      const tangentLength = Math.hypot(tangentX, tangentY);
      if (tangentLength > 0) {
        const t = 1 - Math.min(0.3, ARROW_TIP_GAP / (2 * tangentLength));
        const inverse = 1 - t;
        const arrowX = inverse * controlDx + t * tangentX;
        const arrowY = inverse * controlDy + t * tangentY;
        const arrowLength = Math.hypot(arrowX, arrowY);
        if (arrowLength > 0) {
          ux = arrowX / arrowLength;
          uy = arrowY / arrowLength;
          tipX = inverse * inverse * x + 2 * inverse * t * controlX + t * t * endX;
          tipY = inverse * inverse * y + 2 * inverse * t * controlY + t * t * endY;
          controlX = x + t * controlDx;
          controlY = y + t * controlDy;
        }
      }
    }
  } else if (!similarity) {
    if (lengthSquared < 100) return;
    const length = Math.sqrt(lengthSquared);
    ux = dx / length;
    uy = dy / length;
    startX -= uy * 2;
    startY += ux * 2;
    tipX -= ux * 6 + uy * 2;
    tipY -= uy * 6 - ux * 2;
  }

  pen.strokeStyle = similarity
    ? surprising ? "#f9a8d4" : emphasized ? "#d8b4fe" : "#745c90"
    : surprising && !emphasized ? "#f9a8d4" : emphasized ? "#7dd3fc" : "#3e506d";
  pen.beginPath();
  pen.moveTo(startX, startY);
  if (curve) pen.quadraticCurveTo?.(controlX, controlY, tipX, tipY);
  else pen.lineTo(tipX, tipY);
  if (ux !== 0 || uy !== 0) {
    pen.moveTo(tipX - ux * 5 - uy * 2, tipY - uy * 5 + ux * 2);
    pen.lineTo(tipX, tipY);
    pen.lineTo(tipX - ux * 5 + uy * 2, tipY - uy * 5 - ux * 2);
  }
  pen.stroke();
}
