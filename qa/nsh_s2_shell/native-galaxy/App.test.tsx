import { expect, open, test } from "nsh/test";

test("Galaxy shortcuts and search focus on the Windows development host", async () => {
  const app = await open("./App.tsx", { width: 900, height: 650, reducedMotion: true });
  await app.waitFor("Orbit note selected");
  await app.type("label:Search notes", "orbit");
  await app.keyboard.press("escape");
  expect(app.value("label:Search notes")).toBe("");
  expect(app.shows("Orbit note selected")).toBe(true);
  await app.press("role:button[Fit graph]");
  await app.keyboard.press("shift+2");
  await app.keyboard.press("escape");
  await app.waitFor("No note selected");
});

test("Galaxy drops its shortcuts when hidden", async () => {
  const app = await open("./App.tsx", { width: 900, height: 650, reducedMotion: true });
  await app.waitFor("Orbit note selected");
  await app.press("Hide graph");
  await app.keyboard.press("escape");
  expect(app.shows("Orbit note selected")).toBe(true);
});
