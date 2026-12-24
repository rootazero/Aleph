import { expect, open, test } from "nsh/test";

async function create(title: string, run = true) {
  const app = await open("./Workbench.fixture.tsx", { platform: "web", width: 860, height: 900 });
  await app.waitFor("No tasks yet");
  await app.press("New task");
  await app.type("label:Task title", title);
  await app.type("label:Description", "Build");
  if (run) await app.press("Run first turn after creation");
  await app.press("Create task");
  return app;
}

test("Worktree Workbench runs a new task once and saves the title against the original revision", async () => {
  const app = await create("Fresh");
  await app.waitFor("Sends 1");
  await app.press("Manage task");
  await app.type("label:Task title", " edit");
  await app.press("Save title");
  await app.waitFor("one@1 Fresh edit");
});

for (const reopen of [false, true]) {
  test(`Worktree Workbench keeps a draft without repeating a completed first turn on ${reopen ? "reopen" : "inline retry"}`, async () => {
    const app = await create("Lost");
    await app.waitFor("text:complete");
    if (reopen) {
      await app.press("Cancel");
      await app.press("Recover unconfirmed creation");
    }
    await app.press("Create task");
    await app.waitFor("Manage task");
    expect(app.shows("Sends 0")).toBe(true);
    expect(app.shows("Draft Build")).toBe(true);
  });
}

test("Worktree Workbench runs a new task when the unconfirmed creation parameters change", async () => {
  const app = await create("Lost");
  await app.type("label:Task title", " changed");
  await app.press("Create task");
  await app.waitFor("Sends 1");
});

test("Worktree Workbench keeps a stale title draft until the user reloads the remote title", async () => {
  const app = await create("Fresh", false);
  await app.press("Manage task");
  await app.type("label:Task title", " edit");
  await app.press("Remote rename");
  await app.press("Refresh tasks");
  expect(app.value("label:Task title")).toBe("Fresh edit");
  expect(app.enabled("Save title")).toBe(false);
  await app.press("Reload title");
  expect(app.value("label:Task title")).toBe("Remote");
  await app.type("label:Task title", " edit");
  await app.press("Save title");
  await app.waitFor("one@2 Remote edit");
});

test("Worktree Workbench switches the open editor to Chinese without losing input", async () => {
  const app = await open("./Workbench.fixture.tsx", { platform: "web", width: 860, height: 900 });
  await app.waitFor("No tasks yet");
  await app.press("New task");
  await app.type("label:Task title", "Keep {title}");
  await app.press("中文");
  await app.waitFor("创建任务");
  expect(app.value("label:任务标题")).toBe("Keep {title}");
  expect(app.shows("Create task")).toBe(false);
});
