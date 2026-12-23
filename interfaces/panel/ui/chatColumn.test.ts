import { expect, test } from "nsh/test";
import { chatColumnWidth } from "./chatColumn";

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
