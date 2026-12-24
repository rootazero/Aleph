import { expect, open, test } from "nsh/test";

const openChanges = () => open("./Changes.fixture.tsx", { platform: "web", width: 1000, height: 700 });

test("Worktree Changes drops late patches on selection and task changes", async () => {
  const app = await openChanges();
  for (const id of ["A", "B"]) {
    await app.waitFor(`M ${id}-slow`);
    await app.press(`M ${id}-slow`);
    await app.waitFor(`Pending ${id}`);
    if (id === "A") await app.press("Switch");
    await app.waitFor("M B-fast");
    await app.press("M B-fast");
    await app.waitFor("B-1-fast-0");
    await app.press("Settle");
    await app.waitFor(`Settled ${id}`);
    expect(app.shows(`${id}-1-slow-0`)).toBe(false);
    expect(app.shows("B-1-fast-0")).toBe(true);
  }
});

test("Worktree Changes pages files and patches and clears on reconnect", async () => {
  const app = await openChanges();
  await app.waitFor("加载更多文件");
  await app.press("加载更多文件");
  await app.waitFor("M A-more");
  await app.press("M A-more");
  await app.waitFor("A-1-more-0");
  expect(app.shows("before")).toBe(true);
  await app.press("加载更多补丁");
  await app.waitFor("A-1-more-1");
  await app.press("Reconnect");
  await app.waitFor("M A-fast");
  expect(app.shows("A-1-more-1")).toBe(false);
  await app.press("M A-fast");
  await app.waitFor("A-2-fast-0");
});

test("Worktree Changes invalidates visible and pending patches on projects.changed before reauthorization", async () => {
  const app = await openChanges();
  await app.waitFor("M A-fast");
  await app.press("M A-fast");
  await app.waitFor("A-1-fast-0");
  await app.press("加载更多补丁");
  await app.waitFor("Pending A");
  await app.press("Revoke");
  expect(app.shows("A-1-fast-0")).toBe(false);
  expect(app.shows("M A-fast")).toBe(false);
  await app.waitFor("Checking access");
  await app.press("Settle");
  await app.waitFor("Settled A");
  expect(app.shows("A-1-fast-1")).toBe(false);
  await app.press("Deny");
  await app.waitFor("无法读取变更，请刷新后重试");
  expect(app.shows("M A-fast")).toBe(false);
});

test("Worktree Changes reports throttling and automatically retries the same read", async () => {
  const app = await openChanges();
  await app.waitFor("M A-fast");
  await app.press("Throttle");
  await app.press("M A-fast");
  await app.waitFor("请求过于频繁，稍后自动刷新 1s");
  expect(app.enabled("刷新")).toBe(false);
  expect(app.shows("M A-fast")).toBe(true);
  await app.waitFor("A-1-fast-0");
  expect(app.enabled("刷新")).toBe(true);
});

test("Worktree Changes switches scope and patch labels without replacing Git data", async () => {
  const app = await openChanges();
  await app.waitFor("M A-fast");
  await app.press("M A-fast");
  await app.waitFor("加载更多补丁");
  await app.press("English");
  await app.waitFor("More patch");
  expect(app.shows("Untracked")).toBe(true);
  expect(app.shows("M A-fast")).toBe(true);
  expect(app.shows("A-1-fast-0")).toBe(true);
});
