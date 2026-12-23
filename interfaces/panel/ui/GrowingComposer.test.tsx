import { expect, test } from "nsh/test";
import { composerBounds } from "./GrowingComposer";
import { chatColumnWidth } from "./chatColumn";

test("composerBounds shares the continuous chat column and caps text at six lines or a quarter viewport", () => {
  const normal = composerBounds(948, 815, 22, 180);
  expect(Math.round(normal.width * 10)).toBe(7584);
  expect(normal.maxTextHeight).toBe(132);
  expect(normal.stacked).toBe(false);
  expect(composerBounds(948, 412, 22, 180).maxTextHeight).toBe(103);
  expect(composerBounds(1295, 920, 32, 180).maxTextHeight).toBe(192);
  for (let width = 320; width <= 1295; width++) {
    expect(composerBounds(width, 815, 22, 180).width).toBe(chatColumnWidth(width));
  }
});

test("composerBounds puts actions below the input when two more actions would crowd it", () => {
  const controls = 3 * 32 + 36;
  expect(composerBounds(333, 815, 22, controls).stacked).toBe(false);
  expect(composerBounds(333, 815, 22, controls + 2 * 32).stacked).toBe(true);
  expect(composerBounds(333, 815, 33, controls).stacked).toBe(true);
  expect(composerBounds(948, 815, 33, controls + 2 * 32).stacked).toBe(false);
});
