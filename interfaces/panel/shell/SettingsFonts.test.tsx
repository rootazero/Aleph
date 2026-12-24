import { expect, open, test } from "nsh/test";

const fixture = () => open("./SettingsFonts.fixture.tsx", { platform: "macos", width: 280, height: 780 });

test("appearance_config distinguishes inherited, default, legacy and exact body sizes", async () => {
  const app = await fixture();
  await app.waitFor("System ✓");
  expect(app.shows("Default ✓")).toBe(false);
  await app.press("id:Text size default");
  await app.waitFor("fontScale=default");
  await app.waitFor("Default ✓");
  await app.type("label:Font size (pt)", "14");
  await app.press("label:Apply font size");
  await app.waitFor("fontSize=14");
  await app.waitFor("14 pt ✓");
  expect(app.shows("Default ✓")).toBe(false);
  await app.press("id:Text size system");
  await app.waitFor("fontSize=system");
  await app.waitFor("System ✓");
  await app.press("Legacy scale");
  await app.waitFor("Large ✓");
  for (const scale of ["compact", "default", "cozy", "large", "largest"]) {
    await app.press(`id:Text size ${scale}`);
    await app.waitFor(`fontScale=${scale}`);
  }
});

test("appearance_config validates before submit and keeps family and size independent", async () => {
  const app = await fixture();
  for (const invalid of ["5", "12.5", "73", "1e1"]) {
    await app.clear("label:Font size (pt)");
    await app.type("label:Font size (pt)", invalid);
    await app.press("label:Apply font size");
    await app.waitFor("Enter a whole number from 6 to 72.");
    expect(app.shows("Untouched")).toBe(true);
  }
  await app.type("label:Font family", "Bad,Face");
  await app.press("label:Apply font family");
  await app.waitFor("Enter one font family (up to 128 characters).");
  expect(app.shows("Untouched")).toBe(true);
  await app.clear("label:Font family");
  await app.type("label:Font family", "思源黑体 SC");
  await app.press("id:Text size large");
  await app.press("label:Apply font family");
  await app.waitFor("fontFamily=思源黑体 SC");
  await app.waitFor("Font unavailable. Using the system font.");
  await app.press("中文");
  await app.waitFor("无法确认字体是否可用");
  await app.waitFor("此平台不支持调整字号");
  await app.press("label:使用系统字体");
  await app.waitFor("fontFamily=system");
  await app.waitFor("大 ✓");
  expect(app.shows("无法确认字体是否可用")).toBe(false);
});

test("appearance_config accepts both point limits and keeps the selection on invalid font input", async () => {
  const app = await fixture();
  for (const limit of ["6", "72"]) {
    await app.clear("label:Font size (pt)");
    await app.type("label:Font size (pt)", limit);
    await app.press("label:Apply font size");
    await app.waitFor(`fontSize=${limit}`);
    await app.waitFor(`${limit} pt ✓`);
  }
  for (const invalid of ["-option", "A".repeat(129), "..."]) {
    await app.clear("label:Font family");
    await app.type("label:Font family", invalid);
    await app.press("label:Apply font family");
    await app.waitFor("Enter one font family (up to 128 characters).");
    expect(app.shows("fontSize=72")).toBe(true);
  }
  await app.press("label:Use system font");
  await app.waitFor("fontFamily=system");
  expect(app.shows("72 pt ✓")).toBe(true);
});

test("appearance_config keeps font controls within a narrow column", async () => {
  const app = await fixture();
  for (const selector of ["label:Font family", "label:Apply font family", "label:Use system font", "id:Text size largest",
    "label:Font size (pt)", "label:Apply font size"]) {
    const box = app.layout(selector)!;
    expect(box.width).toBeGreaterThan(0);
    expect(box.x + box.width).toBeLessThan(281);
  }
});

test("i18n_appearance_switch keeps a font draft and the selected size", async () => {
  const app = await fixture();
  await app.type("label:Font family", "Example Font");
  await app.press("中文");
  await app.waitFor("label:界面字体");
  expect(app.value("label:界面字体")).toBe("Example Font");
  await app.press("id:Text size large");
  await app.waitFor("大 ✓");
  await app.press("English");
  await app.waitFor("Large ✓");
  expect(app.value("label:Font family")).toBe("Example Font");
});
