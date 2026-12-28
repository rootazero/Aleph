import { expect, open, test } from "nsh/test";
import * as kit from "../index";
import * as policy from "../material";
const { glassStyle } = kit;

test("Android protects text before the first backdrop without covering glass", () => {
  expect(typeof policy.androidGlassFill).toBe("function");
  for (const dark of [false, true]) {
    const fill = policy.androidGlassFill(dark);
    const alpha = parseInt(fill.slice(7), 16) / 255;
    expect(alpha).toBeLessThanOrEqual(0.65);
    const luminance = (hex: string, opacity = 1) => [0.2126, 0.7152, 0.0722].reduce((sum, weight, i) => {
      const value = parseInt(hex.slice(1 + i * 2, 3 + i * 2), 16) / 255;
      const c = value * opacity + (dark ? 1 : 0) * (1 - opacity);
      return sum + weight * (c <= 0.04045 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4));
    }, 0);
    const bg = luminance(fill, alpha) + 0.05;
    const text = luminance(dark ? "#ffffff" : "#0a1628") + 0.05;
    expect(dark ? text / bg : bg / text).toBeGreaterThanOrEqual(4.5);
  }
});

test("desktop glass hover follows toolbar disable and re-enable", async () => {
  for (const platform of ["windows", "linux"] as const) {
    const app = await open("./Toolbar.fixture.tsx", { platform });
    const feedback = () => app.viewStyle("id:item-hover")?.opacity;
    await app.hover("id:item");
    expect(feedback()).toBe(1);
    await app.press("id:switch");
    expect(feedback()).toBe(0);
    await app.hover("id:switch");
    await app.hover("id:item");
    expect(feedback()).toBe(0);
    await app.press("id:switch");
    await app.hover("id:item");
    expect(feedback()).toBe(1);
  }
});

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

test("Android maps the app's variant to the native material", () => {
  // The clear material is a native one of its own, not a tinted regular one.
  expect(policy.nativeGlassStyle("android", true, false, false, "clear").glassEffect).toBe("clear");
  expect(policy.nativeGlassStyle("android", true, true, false, "clear").glassEffect).toBe("clear interactive");
  expect(policy.nativeGlassStyle("android", true, false, false, "frosted").glassEffect).toBe("regular");
  expect(policy.nativeGlassStyle("android", true, true, false, "frosted").glassEffect).toBe("regular interactive");
  // Less motion keeps the material, not the reaction to presses.
  expect(policy.nativeGlassStyle("android", true, true, true, "clear").glassEffect).toBe("clear");
  expect(policy.nativeGlassStyle("android", true, true, true, "frosted").glassEffect).toBe("regular");
  // Without a native material there is no glass at all.
  expect(policy.nativeGlassStyle("android", false, true, false, "clear").glassEffect).toBe("none");
  // Only Android renders the app's variant. The other platforms keep their own effect.
  for (const os of ["macos", "linux", "windows", "web", "ios"]) {
    expect(policy.nativeGlassStyle(os, true, false, false, "clear").glassEffect).toBe("regular");
    expect(policy.nativeGlassStyle(os, true, true, false, "clear").glassEffect).toBe("regular interactive");
  }
  // The public style keeps its own signature and its own material.
  expect(glassStyle(true, true, false).glassEffect).toBe("regular interactive");
  expect(glassStyle(true, false, false).glassEffect).toBe("regular");
  expect(glassStyle(false, true, false).glassEffect).toBe("none");
});

test("Android without a usable API level keeps a solid fill", async () => {
  for (const version of ["32", "?", "", undefined]) {
    expect(policy.glassBackend("android", true, true, version)).toBe("solid");
    expect(policy.glassStyle(policy.glassBackend("android", true, true, version) === "native", false, false).glassEffect).toBe("none");
  }
  expect(policy.glassBackend("android", true, true, "33")).toBe("native");
  expect(policy.glassBackend("android", true, true, "36")).toBe("native");
  // A headless Android reports no API level, so the surface keeps a readable fill.
  const app = await open("./Mobile.tsx", { platform: "android", width: 390, height: 820 });
  expect(!!app.viewStyle("id:count")?.backgroundColor).toBe(true);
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
    for (const title of ["Lens", "Bare"]) {
      await app.press("id:scene");
      expect(app.shows(title)).toBe(true);
      expect(app.accessibility("id:menu")).toBe(null);
      expect(app.accessibility("id:editor")).toBe(null);
    }
    await app.press("id:scene");
    await app.setLifecycle("background");
    await app.setLifecycle("active");
    expect(app.accessibility("id:lake")?.selected).toBe(true);
    expect(app.count("id:editor")).toBe(1);
    expect(app.value("id:editor")).toBe("Jade");
    await app.press("id:bottom");
    await app.press("id:top");
  }
});

test("mobile controls stay inside the safe area across rotation and keyboard changes", async () => {
  for (const [width, height, scale, side, keyboard] of [
    [320, 640, 1.2, 0, 250], [390, 820, 1.6, 0, 330], [820, 390, 1.2, 44, 210], [690, 320, 1, 32, 180],
  ]) {
    const app = await open("./Mobile.tsx", { platform: "android", width, height, fontScale: scale,
      safeArea: { top: 24, bottom: 20, left: side, right: side } });
    const box = (id: string) => app.layout(`id:${id}`)!;
    const inside = (id: string, inset: number) => {
      const r = box(id);
      expect(r.x).toBeGreaterThanOrEqual(side);
      expect(r.x + r.width).toBeLessThanOrEqual(width - side);
      expect(r.y).toBeGreaterThanOrEqual(24);
      expect(r.y + r.height).toBeLessThanOrEqual(height - inset);
    };
    for (const id of ["material", "tone", "motion", "scene", "hill", "lake", "reset", "menu", "count", "bottom"]) {
      inside(id, 20);
      expect(box(id).height).toBeGreaterThanOrEqual(44);
      expect(box(id).width).toBeGreaterThanOrEqual(44);
    }
    inside("route", 20);
    expect(box("route").y).toBeGreaterThanOrEqual(box("material").y + box("material").height);
    expect(box("lake").x + box("lake").width).toBeLessThanOrEqual(box("disabled").x);
    if (app.count("id:lens")) expect(box("lens").y + box("lens").height).toBeLessThanOrEqual(box("menu").y);
    await app.type("id:editor", "Jade");
    await app.setKeyboardHeight(keyboard);
    for (const id of ["count", "editor", "bottom"]) inside(id, keyboard);
    await app.setKeyboardHeight(0);
    await app.setViewport(height, width);
    expect(app.count("id:editor")).toBe(1);
    expect(app.value("id:editor")).toBe("Jade");
    expect(app.enabled("id:menu")).toBe(true);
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
