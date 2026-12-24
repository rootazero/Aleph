import { expect, open, test } from "nsh/test";

const openChanges = () => open("./ChangesSelection.fixture.tsx", { platform: "web", width: 1000, height: 700 });

test("Worktree Changes restores the deletion and drops ambiguous selections", async () => {
  const app = await openChanges();
  await app.waitFor("one-D");
  await app.press("Ambiguous");
  await app.waitFor("D file");
  expect(app.shows("one-D")).toBe(false);
  expect(app.shows("2 first 1 next 1 reads")).toBe(true);
});

test("Worktree Changes does not append a second page twice after the selection disappears", async () => {
  const app = await openChanges();
  await app.waitFor("one-D");
  await app.press("Remove");
  await app.waitFor("M other");
  expect(app.shows("one-D")).toBe(false);
  await app.press("Poll");
  expect(app.shows("3 first 2 next 1 reads")).toBe(true);
  expect(app.shows("M other")).toBe(true);
});
