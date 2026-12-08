import assert from "node:assert/strict";
import test from "node:test";
import { beginDrag, clipEdge, drawSegment, drawSlots, endDrag, fitCamera, focusCamera, moveDrag, panBy, pickOnRelease, pickedNode, projectScene, relationBudget, suppressPick, zoomAt } from "./nebulaViewport.ts";

test("perspective projects nearer points larger and preserves depth picking", () => {
  const camera = fitCamera([[0, 0, 0], [10, 0, 20], [10, 0, -20]], 500, 300);
  assert.ok(Number.isFinite(camera.distance));
  assert.equal(camera.distance, fitCamera([[0, 0, 0], [10, 0, 20], [10, 0, -20]], 500, 300, 0.9, -0.5).distance);
  const projected = projectScene([[0, 0, 0], [10, 0, 20], [10, 0, -20]], camera);
  const nearSpacing = Math.hypot(projected[1].x - projected[0].x, projected[1].y - projected[0].y);
  const farSpacing = Math.hypot(projected[2].x - projected[0].x, projected[2].y - projected[0].y);
  assert.ok(nearSpacing > farSpacing);
  assert.equal(pickedNode([
    { x: 100, y: 100, depth: 1 },
    { x: 100, y: 100, depth: 2 },
  ], 100, 100), 1);
});

test("focus fits one-hop links outside the drawn edge budget", () => {
  const points = [[-120, 0, 0], [0, 0, 0], [140, 0, 0], [200, 0, 0]];
  const scene = {
    points,
    edges: [edge(0, 1), edge(1, 2), edge(1, 3), edge(0, 3)],
  };
  const camera = { ...fitCamera(points, 180, 120, 0.4, -0.2), scale: 2 };
  const focused = focusCamera(scene, 1, 180, 120, camera);
  assert.ok(focused);
  assert.equal(focused.yaw, camera.yaw);
  assert.equal(focused.pitch, camera.pitch);
  assert.equal(focused.distance, camera.distance);
  assert.equal(drawSlots(scene.edges, 1, 1).includes(scene.edges[2]), false);
  assert.deepEqual(focusCamera({ points, edges: [] }, -1, 180, 120, camera), null);
  assert.deepEqual(focusCamera({ points: [null], edges: [] }, 0, 180, 120, camera), null);
  assert.deepEqual(focusCamera({ points, edges: [] }, 1, Number.NaN, 120, camera), null);
  assert.deepEqual(focusCamera({ points: [], edges: [] }, 0, 180, 120, camera), null);
  assert.deepEqual(focusCamera(scene, 1, 0, 120, camera), null);
  const projected = projectScene(points, focused);
  assert.deepEqual([projected[1].x, projected[1].y], [90, 60]);
  for (const index of [0, 1, 2, 3]) assert.ok(Number.isFinite(projected[index].x));
  for (const index of [0, 1, 2, 3]) {
    assert.ok(projected[index].x >= 24 && projected[index].x <= 156);
    assert.ok(projected[index].y >= 24 && projected[index].y <= 96);
  }
  const narrow = focusCamera(scene, 1, 64, 180, camera);
  assert.ok(narrow && Number.isFinite(narrow.scale));
  assert.ok(focusCamera({ points: [[5, 6, 7]], edges: [] }, 0, 64, 180, camera));
});

test("curved drawSegment keeps clipped endpoints and existing relationship styling", () => {
  const drawn = [];
  const pen = {
    beginPath: () => {}, moveTo: (...point) => drawn.push(["move", ...point]),
    lineTo: (...point) => drawn.push(["line", ...point]),
    quadraticCurveTo: (...point) => drawn.push(["curve", ...point]), stroke: () => {},
  };
  drawSegment(pen, [12, 50], [88, 50], "related_similarity", true, false, [50, 40]);
  assert.ok(Math.abs(40 - 50) <= Math.hypot(88 - 12, 50 - 50) * 0.16);
  assert.deepEqual(drawn, [["move", 12, 50], ["curve", 50, 40, 88, 50]]);
  assert.equal(pen.strokeStyle, "#d8b4fe");

  drawn.length = 0;
  drawSegment(pen, [12, 50], [88, 50], "refers", true, false, [50, 40]);
  const curve = drawn.find((call) => call[0] === "curve");
  const arrowTip = drawn.filter((call) => call[0] === "line")[0];
  assert.ok(curve && arrowTip);
  assert.deepEqual(drawn[0], ["move", 12, 50]);
  assert.deepEqual(curve.slice(3), arrowTip.slice(1));
  assert.equal(pen.strokeStyle, "#7dd3fc");

  drawn.length = 0;
  drawSegment(pen, [12, 50], [88, 50], "refers", true);
  const straightShaftTip = drawn.filter((call) => call[0] === "line")[0];
  const straightArrowTip = drawn.filter((call) => call[0] === "line")[1];
  assert.deepEqual(straightShaftTip.slice(1), straightArrowTip.slice(1));

  drawn.length = 0;
  drawSegment(pen, [10, 10], [16, 10], "refers", false, false, [13, 10.8]);
  assert.deepEqual(drawn, [["move", 10, 10], ["curve", 13, 10.8, 16, 10]]);

  drawn.length = 0;
  drawSegment(pen, [10, 10], [10, 10], "refers", false, false, [12, 10]);
  assert.deepEqual(drawn, [["move", 10, 10], ["curve", 12, 10, 10, 10]]);

  drawn.length = 0;
  drawSegment(pen, [12, 10], [32, 10], "refers", false, false, [32, 10]);
  assert.deepEqual(drawn, [["move", 12, 10], ["curve", 32, 10, 32, 10]]);

  drawn.length = 0;
  drawSegment(pen, [10, 10], [15, 10], "refers", false, false, [12.5, 10]);
  assert.deepEqual(drawn, []);
});

 test("picking returns the foreground node after orbit", () => {
  const camera = { yaw: Math.PI / 2, pitch: 0, scale: 1, x: 100, y: 80 };
  const projected = projectScene([[30, 0, 0], [-30, 0, 0]], camera);
  assert.equal(pickedNode(projected, 100, 80, 200, 160), 1);
  assert.equal(pickedNode(projectScene([[-30, 0, 0], [30, 0, 0]], camera), 100, 80, 200, 160), 0);
});

test("pinch release cannot pick", () => {
  const drag = suppressPick(beginDrag(10, 10));
  const point = { x: 10, y: 10, depth: 0 };
  assert.equal(pickOnRelease(drag, [point], 10, 10), null);
  assert.equal(pickOnRelease(beginDrag(30, 10), [point], 30, 10), -1);
});

test("absent projected coordinates are never picked, connected or included in a fit", () => {
  const scene = [null, [15, 20, 0]];
  const camera = fitCamera(scene, 160, 120);
  const projected = projectScene(scene, camera);
  assert.equal(pickedNode(projected, 80, 60, 160, 120), 1);
  assert.equal(clipEdge(projected, { from: 0, to: 1 }, 160, 120), null);
  assert.deepEqual(fitCamera([null], 160, 120), { scale: 1, x: 80, y: 60, yaw: 0, pitch: 0, distance: 1 });
  const nearCamera = { ...camera, x: 80, y: 60, distance: 3 };
  const behindCamera = projectScene([[0, 0, 4], [0, 0, 0]], nearCamera);
  assert.equal(behindCamera[0].depth, -Infinity);
  assert.equal(pickedNode(behindCamera, 80, 60, 160, 120), 1);
});

test("link density controls a bounded and monotone edge budget", () => {
  assert.equal(relationBudget(5, 4096), 320);
  assert.equal(relationBudget(10, 4096), 640);
  assert.equal(relationBudget(4, 0), 0);
  for (const count of [1, 17, 111, 4096]) {
    let previous = 0;
    for (let level = 0; level <= 10; level++) {
      const budget = relationBudget(level, count);
      assert.ok(budget >= previous && budget <= Math.min(count, 640));
      previous = budget;
    }
  }
});

const edge = (from, to, kind = null) => ({ from, to, kind });

test("reciprocal incident rows take the drawing budget before background rows", () => {
  const edges = [edge(0, 1), edge(1, 0), edge(2, 3), edge(3, 4), edge(4, 3)];
  assert.deepEqual(drawSlots(edges, 4, 3), [edges[0], edges[3], edges[4]]);
});

test("similarity is drawn without an arrow and with a distinct color", () => {
  const drawn = [];
  const pen = {
    beginPath: () => {},
    moveTo: () => {},
    lineTo: (...point) => drawn.push(point),
    stroke: () => {},
  };
  const positions = [[10, 10], [100, 10]];
  drawSegment(pen, positions[0], positions[1], "related_similarity", true);
  assert.deepEqual(drawn, [[100, 10]]);
  const similarityColor = pen.strokeStyle;
  drawn.length = 0;
  drawSegment(pen, positions[0], positions[1], "refers", true);
  assert.equal(drawn.length, 3);
  assert.notEqual(pen.strokeStyle, similarityColor);
});

test("inverse projection preserves the pointer anchor through zoom", () => {
  const before = { scale: 2, x: -40, y: 30 };
  const anchor = [121, 88];
  const world = [(anchor[0] - before.x) / before.scale, (anchor[1] - before.y) / before.scale];
  const after = zoomAt(before, anchor, 1.75);
  const projected = [after.x + world[0] * after.scale, after.y + world[1] * after.scale];
  assert.ok(Math.abs(projected[0] - anchor[0]) < 1e-9);
  assert.ok(Math.abs(projected[1] - anchor[1]) < 1e-9);
});

test("clipped edges retain crossings through the viewport", () => {
  const positions = (points) => points.map(([x, y]) => ({ x, y, depth: 0 }));
  const clipped = clipEdge(positions([[-30, 50], [130, 50]]), edge(0, 1), 100, 100);
  assert.deepEqual(clipped, [[12, 50], [88, 50]]);
  assert.equal(clipEdge(positions([[-30, -30], [-10, -10]]), edge(0, 1), 100, 100), null);
  assert.deepEqual(clipEdge(positions([[50, 130], [50, -30]]), edge(0, 1), 100, 100), [[50, 88], [50, 12]]);
  assert.equal(clipEdge(positions([[5, -30], [5, 130]]), edge(0, 1), 100, 100), null);
  assert.equal(clipEdge(positions([[-30, 11], [130, 11]]), edge(0, 1), 100, 23), null);
  assert.deepEqual(clipEdge(positions([[-8, 20], [-8, 50]]), edge(0, 1), 100, 100, -9), [[-8, 20], [-8, 50]]);
});

test("drag release never picks even when it ends over a node", () => {
  let drag = beginDrag(10, 10);
  const moved = moveDrag(drag, 40, 10);
  drag = moved.drag;
  const release = endDrag(drag, 50, 10);
  assert.equal(release.dragged, true);
  const nodes = [{ x: 50, y: 10, depth: 0 }];
  assert.equal(pickedNode(nodes, ...release.point), 0);
  assert.equal(pickOnRelease(drag, nodes, ...release.point), null);
  assert.equal(endDrag(beginDrag(10, 10), 12, 11).dragged, false);
});

test("drawSegment renders clipped endpoints instead of stale graph indices", () => {
  const drawn = [];
  const pen = { beginPath: () => {}, moveTo: (...point) => drawn.push(point), lineTo: (...point) => drawn.push(point), stroke: () => {} };
  drawSegment(pen, [12, 50], [88, 50], null, false);
  assert.deepEqual(drawn[0], [12, 52]);
});

test("picking uses the projected positions at every supported zoom", () => {
  const points = [[-60, 20, 10], [10, -25, 40], [50, 30, -12]];
  const fitted = fitCamera(points, 360, 190, 0.5, -0.25);
  for (const zoom of [0.5, 1, 1.25, 4]) {
    const drawn = projectScene(points, zoomAt(fitted, [180, 95], zoom));
    for (const [index, { x, y }] of drawn.entries()) {
      if (x >= -12 && x <= 372 && y >= -12 && y <= 202) assert.equal(pickedNode(drawn, x, y), index);
    }
  }
  assert.equal(pickedNode([], 180, 95), -1);
});

test("empty and zero-size fits stay finite and resize preserves the camera angles", () => {
  assert.deepEqual(fitCamera([], 0, 0), { scale: 1, x: 0, y: 0, yaw: 0, pitch: 0, distance: 1 });
  const points = [[1, 2, 3]];
  const fitted = fitCamera(points, 200, 100, 1, 0.5);
  const next = panBy(fitted, 20, 30);
  const [{ x, y }] = projectScene(points, next);
  assert.ok(Math.abs(x - 120) < 1e-9 && Math.abs(y - 80) < 1e-9);
  assert.equal(next.yaw, fitted.yaw);
  assert.equal(next.pitch, fitted.pitch);
});
