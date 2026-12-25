import { expect, open, test } from "nsh/test";

test("title glass follows its actual controls", async () => {
  const app = await open("./TitleBand.fixture.tsx", { platform: "macos", width: 1024, height: 480 });
  expect(app.count("id:chat-glass-right")).toBe(1);
  await app.press("label:Right button");
  await app.waitFor("Right presses: 1");
  expect(app.count("id:chat-glass-right")).toBe(0);
  await app.press("label:Left button");
  await app.waitFor("Left presses: 1");
});

test("PanelTitleBand lets web content receive presses in both cluster gaps", async () => {
  const app = await open("./TitleBand.fixture.tsx", { platform: "web", width: 1024, height: 240 });
  await app.waitFor("Right button");
  await app.press("Content button", { position: { x: 22, y: 3 } });
  expect(app.shows("Content presses: 1")).toBe(true);
  await app.press("Content button", { position: { x: 984, y: 37 } });
  expect(app.shows("Content presses: 2")).toBe(true);
  await app.press("Left button");
  expect(app.shows("Left presses: 1")).toBe(true);
  await app.press("Right button");
  expect(app.shows("Right presses: 1")).toBe(true);
});

test("PanelPaneTitle keeps a long title inside the safe area on one line", async () => {
  const app = await open("./TitleBand.fixture.tsx", { platform: "linux", width: 1024, height: 240 });
  const name = "这是一个很长的工作区标题 A long workspace title that needs truncation";
  const title = app.layout(`role:header[${name}]`)!;
  expect(app.layout("id:title-region")!.height).toBe(40);
  expect(title.x).toBe(36);
  expect(title.x + title.width).toBeLessThanOrEqual(288 - 12 - 138);
  expect(title.height).toBeLessThan(40);
});

test("PanelPaneTitle grows to contain large text", async () => {
  const app = await open("./TitleBand.fixture.tsx", { platform: "macos", width: 1024, height: 480, fontScale: 3 });
  const region = app.layout("id:title-region")!;
  const title = app.layout("id:title-region >> role:header")!;
  expect(title.y).toBeGreaterThanOrEqual(region.y);
  expect(title.y + title.height).toBeLessThanOrEqual(region.y + region.height);
});
