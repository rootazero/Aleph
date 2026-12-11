import { expect, open, test } from "nsh/test";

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
