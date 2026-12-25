import { expect, open, test } from "nsh/test";
import { glassStyle } from "../index";

test("motion and material policy", () => {
  expect(glassStyle(true, true, false).glassEffect).toBe("regular interactive");
  expect(glassStyle(true, true, true).glassEffect).toBe("regular");
  expect(glassStyle(true, false, false).glassEffect).toBe("regular");
  expect(glassStyle(false, true, false).glassEffect).toBe("none");
});

test("Linux uses a readable solid surface and keeps controls usable", async () => {
  const app = await open("./App.tsx", { platform: "linux", width: 720, height: 530 });
  expect(app.shows("Solid")).toBe(true);
  expect(app.enabled("id:material")).toBe(false);
  expect(!!app.viewStyle("id:count")?.backgroundColor).toBe(true);
  await app.press("id:count");
  expect(app.shows("Count 1")).toBe(true);
});

test("toolbar disable and re-enable preserve caller styling", async () => {
  for (const reducedMotion of [false, true]) {
    const app = await open("./Toolbar.fixture.tsx", { platform: "macos", reducedMotion });
    expect(app.enabled("id:item")).toBe(true);
    await app.press("id:switch");
    expect(app.enabled("id:item")).toBe(false);
    expect(app.viewStyle("id:item")!.opacity).toBe(0.5);
    await app.press("id:switch");
    expect(app.enabled("id:item")).toBe(true);
    await app.press("id:item");
    expect(app.shows("Pressed")).toBe(true);
  }
});

test("independent controls retain semantics", async () => {
  const app = await open("./App.tsx", { platform: "macos", width: 720, height: 530 });
  await app.press("id:count");
  expect(app.shows("Count 1")).toBe(true);
  expect(app.enabled("id:disabled")).toBe(false);
  expect(app.count("id:count")).toBe(1);
  await app.press("id:material");
  expect(app.shows("Count 1")).toBe(true);
  await app.press("id:reset");
  expect(app.shows("Count 0")).toBe(true);
});
