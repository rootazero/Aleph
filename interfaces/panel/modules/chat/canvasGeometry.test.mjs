import assert from "node:assert/strict";
import test from "node:test";
import { presentationViewport, moveDeckSlide, playableDeckFrames } from "./canvasGeometry.ts";

test("deck playback keeps stored order, skips deleted frames and excludes non-frame shapes", () => {
  const first = { id: "first", type: "frame", x: 0, y: 0, w: 30, h: 20 };
  const second = { id: "second", type: "frame", x: 40, y: 0, w: 30, h: 20 };
  const note = { id: "note", type: "note", x: 0, y: 0, w: 30, h: 20 };
  assert.deepEqual(playableDeckFrames(["second", "deleted", "note", "first"], [first, note, second]), [second, first]);
  assert.deepEqual(moveDeckSlide(["first", "second"], 1, -1), ["second", "first"]);
  assert.equal(moveDeckSlide(["first", "second"], 0, -1), null);
});

test("presentation viewport fits and centers the live slide without changing its geometry", () => {
  const slide = { x: 400, y: 100, w: 300, h: 200 };
  assert.deepEqual(presentationViewport(slide, { width: 900, height: 400 }), { scale: 2, x: -650, y: -200 });
  assert.deepEqual(slide, { x: 400, y: 100, w: 300, h: 200 });
  assert.deepEqual(presentationViewport({ x: 0, y: 0, w: 0, h: 200 }, { width: 900, height: 400 }), { scale: 1, x: 0, y: 0 });
});
