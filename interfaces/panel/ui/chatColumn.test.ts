import { expect, test } from "nsh/test";
import { chatColumnWidth, chatToolDisplay } from "./chatColumn";

test("desktop composer sheds labels one at a time and keeps permissions longest", () => {
  const labels = (width: number, factor = 1) =>
    (["directory", "model", "mode", "tier", "reasoning"] as const)
      .filter((tool) => chatToolDisplay(tool, width, factor) === "label");
  expect(labels(758)).toEqual(["directory", "model", "mode", "tier", "reasoning"]);
  expect(labels(600)).toEqual(["directory", "model", "mode", "tier"]);
  expect(labels(492)).toEqual(["model", "mode", "tier"]);
  expect(labels(430)).toEqual(["model", "tier"]);
  expect(labels(370)).toEqual(["tier"]);
  expect(labels(320)).toEqual([]);
  expect(labels(600, 1.5)).toEqual(["model", "tier"]);
  expect(labels(430, 1.5)).toEqual([]);
});

test("chat column grows continuously with the visible pane", () => {
  expect(chatColumnWidth(320)).toBe(280);
  expect(chatColumnWidth(500)).toBe(460);
  expect(Math.abs(chatColumnWidth(948) - 758.4)).toBeLessThan(0.01);
  expect(chatColumnWidth(1295)).toBe(850);
  for (let width = 321; width <= 1295; width++) {
    const step = chatColumnWidth(width) - chatColumnWidth(width - 1);
    expect(step >= 0 && step <= 1.001).toBe(true);
  }
});
