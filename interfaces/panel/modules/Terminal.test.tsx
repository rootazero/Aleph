import { expect, open, test } from "nsh/test";

const openTask = () => open("./Terminal.fixture.tsx", { platform: "web", width: 1000, height: 700 });

test("Terminal relists only its current task after a late spawn or close", async () => {
  const app = await openTask();
  await app.waitFor("Listed A");
  for (const action of ["spawn", "close"]) {
    await app.press(action === "spawn" ? "New terminal" : "label:Close screen-real");
    await app.waitFor(`Pending pty.${action}`);
    await app.press("Switch");
    await app.waitFor("Listed B");
    await app.press("Switch");
    await app.waitFor("Listed A");
    await app.press("Settle");
    await app.waitFor(action === "spawn" ? "label:Close screen-real" : "Terminal exited");
    expect(app.shows("label:Close screen-stale")).toBe(false);
  }
});

test("Terminal restores an exit while away or disconnected and clears it on replacement", async () => {
  const app = await openTask();
  await app.waitFor("Listed A");
  for (const away of [true, false]) {
    await app.press("New terminal");
    await app.waitFor("Pending pty.spawn");
    await app.press("Settle");
    await app.waitFor("label:Close screen-real");
    expect(app.shows("Terminal exited")).toBe(false);
    if (away) {
      await app.press("Switch");
      await app.waitFor("Listed B");
    }
    await app.press("Exit");
    await app.press(away ? "Switch" : "Reconnect");
    await app.waitFor("Terminal exited");
  }
});

test("Terminal ignores a different task's late spawn until switching back", async () => {
  const app = await openTask();
  await app.waitFor("Listed A");
  await app.press("New terminal");
  await app.waitFor("Pending pty.spawn");
  await app.press("Switch");
  await app.waitFor("Listed B");
  await app.press("Settle");
  await app.waitFor("Settled B-1");
  expect(app.shows("No terminal sessions")).toBe(true);
  await app.press("Switch");
  await app.waitFor("label:Close screen-real");
});

test("Terminal keeps the second selection until the first valid list after a late spawn", async () => {
  const app = await openTask();
  await app.waitFor("Listed A");
  await app.press("Pair");
  await app.waitFor("label:Close screen-real");
  await app.press("second");
  await app.waitFor("label:Close screen-second");
  await app.press("New terminal");
  await app.waitFor("Pending pty.spawn");
  await app.press("Switch");
  await app.waitFor("Listed B");
  await app.press("Hold");
  await app.press("Switch");
  await app.waitFor("List held");
  await app.press("Settle");
  await app.waitFor("Settled B-1");
  await app.press("Release");
  await app.waitFor("label:Close screen-second");
  expect(app.shows("label:Close screen-real")).toBe(false);
});

test("Terminal keeps a new selection made before the returning task's first list settles", async () => {
  const app = await openTask();
  await app.waitFor("Listed A");
  await app.press("Pair");
  await app.waitFor("label:Close screen-real");
  await app.press("second");
  await app.waitFor("label:Close screen-second");
  await app.press("Switch");
  await app.waitFor("Listed B");
  await app.press("Hold");
  await app.press("Switch");
  await app.waitFor("List held");
  await app.press("New terminal");
  await app.waitFor("Pending pty.spawn");
  await app.press("Settle");
  await app.waitFor("label:Close third");
  await app.press("Release");
  await app.waitFor("label:Close screen-third");
  expect(app.shows("Attached/third!")).toBe(true);
});
