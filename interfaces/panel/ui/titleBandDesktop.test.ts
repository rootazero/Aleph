import { expect, open, test } from "nsh/test";
import { bandLayout, desktopRail, foldPosition } from "./titleBandModel";

test("desktop rail geometry respects the viewport and preferred width", () => {
  expect(desktopRail(1200)).toBe(252);
  expect(desktopRail(900)).toBe(246);
  expect(desktopRail(1600)).toBe(305);
  expect(desktopRail(1200, 280)).toBe(280);
  expect(desktopRail(1200, 0)).toBe(252);
  expect(desktopRail(1200, NaN)).toBe(252);
});

test("desktop rail geometry follows the live macOS traffic light inset", () => {
  const chrome = { top: 34, left: 78, right: 0 };
  expect(foldPosition(chrome, 252, 28)).toBe(216);
  expect(foldPosition(chrome, 0, 28)).toBe(86);
  expect(foldPosition({ ...chrome, left: 100 }, 0, 28)).toBe(108);
  expect(foldPosition({ ...chrome, left: 0, top: 0 }, 0, 28)).toBe(8);
  expect(foldPosition({ ...chrome, left: 220 }, 252, 28)).toBe(228);
});

test("desktop rail geometry keeps the Linux toggle outside left and split caption controls", () => {
  const left = { top: 46, left: 96, right: 0 };
  const split = { top: 46, left: 40, right: 96 };
  expect(foldPosition(left, 188, 28)).toBe(152);
  expect(foldPosition(left, 126, 28)).toBe(104);
  expect(foldPosition(split, 126, 28)).toBe(90);
  expect(foldPosition(split, 0, 28)).toBe(48);
  expect(foldPosition(left, 0, 28)).toBe(104);
});

test("desktop rail geometry reserves only the wider of the workspace and the caption controls", () => {
  const chrome = { top: 32, left: 0, right: 138 };
  const clusters = { left: 28, right: 64 };
  expect(foldPosition(chrome, 252, 28)).toBe(216);
  expect(foldPosition(chrome, 0, 28)).toBe(8);
  expect(bandLayout(chrome, 1200, clusters, 96).right).toBe(146);
  expect(bandLayout(chrome, 1200, clusters, 400).right).toBe(408);
});

test("desktop title band lets content receive presses outside the controls in full screen", async () => {
  const app = await open("./TitleBand.fixture.tsx", { platform: "macos", width: 1024, height: 240 });
  await app.waitFor("Right button");
  await app.press("Content button", { position: { x: 22, y: 3 } });
  await app.waitFor("Content presses: 1");
  await app.press("Left button");
  await app.waitFor("Left presses: 1");
  await app.press("Right button");
  await app.waitFor("Right presses: 1");
});
