import { expect, open, test } from "nsh/test";
import * as kit from "../index";
const { glassStyle } = kit;

test("material routes respect opt-out", () => {
  expect(typeof kit.glassBackend).toBe("function");
  for (const os of ["macos", "android", "linux", "windows", "web", "ios", "other"]) {
    expect(kit.glassBackend(os, false)).toBe("solid");
    expect(kit.glassBackend(os, true)).toBe(
      ["linux", "windows"].includes(os) ? "shader" : os === "macos" ? "native" : "solid");
  }
});

test("no device keeps a readable fill", async () => {
  const app = await open("./Toolbar.fixture.tsx", { platform: "web" });
  expect(!!app.viewStyle("id:item")?.backgroundColor).toBe(true);
  expect(kit.glassBackend("windows", true, false)).toBe("solid");
  expect(kit.glassBackend("linux", true, false)).toBe("solid");
  expect(kit.glassBackend("android", true, true, "32")).toBe("solid");
  expect(kit.glassBackend("android", true, true, "33")).toBe("native");
  expect(kit.glassBackend("android", true, true, "?")).toBe("solid");
  await app.press("id:item");
  expect(app.shows("Pressed")).toBe(true);
});

test("motion and material policy", () => {
  expect(glassStyle(true, true, false).glassEffect).toBe("regular interactive");
  expect(glassStyle(true, true, true).glassEffect).toBe("regular");
  expect(glassStyle(true, false, false).glassEffect).toBe("regular");
  expect(glassStyle(false, true, false).glassEffect).toBe("none");
});

test("gallery motion respects the system preference", async () => {
  const app = await open("./App.tsx", { platform: "macos", reducedMotion: true });
  expect(app.enabled("id:motion")).toBe(false);
  expect(app.shows("Still")).toBe(true);
  expect(app.enabled("id:count")).toBe(true);
});

test("gallery keeps input and selection", async () => {
  for (const platform of ["macos", "windows", "linux", "android"] as const) {
    const mobile = platform === "android";
    const app = await open(mobile ? "./Mobile.tsx" : "./App.tsx",
      { platform, width: mobile ? 390 : 760, height: mobile ? 820 : 520, fontScale: 1.2 });
    expect(app.count("id:editor")).toBe(1);
    await app.type("id:editor", "Jade");
    if (!mobile) await app.hover("id:lake");
    expect(app.accessibility("id:hill")?.selected).toBe(true);
    expect(app.accessibility("id:lake")?.selected).toBe(false);
    await app.press("id:lake");
    await app.press("id:menu");
    await app.waitFor("id:close");
    await app.press("id:close");
    await app.press("id:motion");
    await app.press("id:tone");
    for (const title of ["Clear", "Solid", "Frosted"]) {
      await app.press("id:material");
      expect(app.shows(title)).toBe(true);
    }
    await app.setLifecycle("background");
    await app.setLifecycle("active");
    expect(app.accessibility("id:lake")?.selected).toBe(true);
    expect(app.count("id:editor")).toBe(1);
    expect(app.value("id:editor")).toBe("Jade");
    await app.press("id:bottom");
    await app.press("id:top");
  }
});

test("Linux offers a readable solid mode and keeps controls usable", async () => {
  const app = await open("./App.tsx", { platform: "linux", width: 720, height: 530 });
  await app.press("id:material");
  await app.press("id:material");
  expect(app.shows("Solid")).toBe(true);
  expect(!!app.viewStyle("id:count")?.backgroundColor).toBe(true);
  await app.press("id:count");
  expect(app.shows("Count 1")).toBe(true);
});

test("disabled toolbar never animates and preserves caller styling", async () => {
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
