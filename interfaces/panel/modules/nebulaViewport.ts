import type { CanvasRenderingContext2D } from "nsh";

export type Point = [number, number];
export type Point3 = [number, number, number];
export type ProjectedPoint = { x: number; y: number; depth: number };
export type Edge = { from: number; to: number; kind: string | null; surprising?: boolean };
export type Scene = { points: (Point3 | null)[]; edges: Edge[]; communities?: (number | null)[]; bridges?: boolean[] };
export type Viewport = { scale: number; x: number; y: number };
export type Camera = Viewport & { yaw: number; pitch: number; distance?: number };
export type DragState = { x: number; y: number; startX: number; startY: number; moved: boolean };

const MIN_SCALE = 0.2;
const MAX_SCALE = 8;
const DRAG_THRESHOLD = 5;
const MAX_CURVE_BEND = 18;
const EDGE_COLORS = ["#354660", "#745c90", "#f9a8d4", "#7dd3fc", "#d8b4fe"];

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

type EdgeCurve = { start: Point; control: Point; end: Point; arrow?: Point };
type EdgeGroup = { color: string; curves: EdgeCurve[] };
type EdgePen = Pick<CanvasRenderingContext2D, "strokeStyle" | "beginPath" | "moveTo" | "lineTo" | "quadraticCurveTo" | "stroke">;
type ViewportFrame = { points: ProjectedPoint[]; order: number[]; neighbors: Set<number>; edges: EdgeGroup[] };

export function createViewportFrame() {
  let projection: { scene: Scene; camera: Camera; points: ProjectedPoint[]; order: number[] } | undefined;
  let selection: { scene: Scene; index: number; budget: number; neighbors: Set<number>; slots: Edge[] } | undefined;
  let frame: { width: number; height: number; selected: number; budget: number; value: ViewportFrame } | undefined;
  return (scene: Scene, camera: Camera, width: number, height: number, selected: number, budget: number): ViewportFrame => {
    if (projection?.scene !== scene || projection.camera !== camera) {
      const points = projectScene(scene.points, camera);
      const order = points.map((_, index) => index).sort((a, b) => points[a].depth - points[b].depth);
      projection = { scene, camera, points, order };
      frame = undefined;
    }
    if (frame?.width === width && frame.height === height && frame.selected === selected && frame.budget === budget) {
      return frame.value;
    }
    if (selection?.scene !== scene || selection.index !== selected) {
      const neighbors = new Set<number>();
      if (selected >= 0) {
        for (const { from, to } of scene.edges) {
          if (from === selected) neighbors.add(to);
          if (to === selected) neighbors.add(from);
        }
      }
      selection = { scene, index: selected, neighbors, budget, slots: drawSlots(scene.edges, selected, budget) };
    } else if (selection.budget !== budget) {
      selection.budget = budget;
      selection.slots = drawSlots(scene.edges, selected, budget);
    }
    const { points } = projection;
    const order = projection.order.filter((index) => isVisible(points[index], width, height));
    const edges = EDGE_COLORS.map((color): EdgeGroup => ({ color, curves: [] }));
    for (const edge of selection.slots) {
      // Account for the bow of a curve whose chord is just outside the viewport.
      const clipped = clipEdge(points, edge, width, height, -MAX_CURVE_BEND / 2);
      if (!clipped) continue;
      const similarity = edge.kind === "related_similarity";
      const incident = isIncident(edge, selected);
      const highlight = incident && !(similarity && edge.surprising);
      const group = highlight ? (similarity ? 4 : 3) : edge.surprising ? 2 : similarity ? 1 : 0;
      const target = points[edge.to];
      const [start, end] = clipped;
      const tipGap = incident && !similarity && isVisible(target, width, height, 0) &&
        end[0] === target.x && end[1] === target.y ? (edge.to === selected ? 9 : 5) : 0;
      edges[group].curves.push(edgeCurve(start, end, tipGap));
    }
    const value = { points, order, neighbors: selection.neighbors, edges };
    frame = { width, height, selected, budget, value };
    return value;
  };
}

function edgeCurve(start: Point, end: Point, tipGap: number): EdgeCurve {
  const dx = end[0] - start[0];
  const dy = end[1] - start[1];
  const bend = Math.min(0.16, MAX_CURVE_BEND / Math.max(1, Math.abs(dx), Math.abs(dy)));
  const control: Point = [(start[0] + end[0]) / 2 - dy * bend, (start[1] + end[1]) / 2 + dx * bend];
  if (!tipGap || dx * dx + dy * dy < (tipGap + 5) ** 2) return { start, control, end };
  const t = 1 - Math.min(0.5, tipGap / (2 * Math.hypot(end[0] - control[0], end[1] - control[1])));
  const first: Point = [start[0] + t * (control[0] - start[0]), start[1] + t * (control[1] - start[1])];
  const second: Point = [control[0] + t * (end[0] - control[0]), control[1] + t * (end[1] - control[1])];
  const tip: Point = [first[0] + t * (second[0] - first[0]), first[1] + t * (second[1] - first[1])];
  const length = Math.hypot(second[0] - first[0], second[1] - first[1]);
  return { start, control: first, end: tip, arrow: [(second[0] - first[0]) / length, (second[1] - first[1]) / length] };
}

export function drawEdges(pen: EdgePen, groups: EdgeGroup[]): void {
  for (const { color, curves } of groups) {
    if (!curves.length) continue;
    pen.strokeStyle = color;
    pen.beginPath();
    for (const { start, control, end: [x, y], arrow } of curves) {
      pen.moveTo(...start);
      pen.quadraticCurveTo(...control, x, y);
      if (arrow) {
        const [ux, uy] = arrow;
        pen.moveTo(x - ux * 5 - uy * 2, y - uy * 5 + ux * 2);
        pen.lineTo(x, y);
        pen.lineTo(x - ux * 5 + uy * 2, y - uy * 5 - ux * 2);
      }
    }
    pen.stroke();
  }
}
