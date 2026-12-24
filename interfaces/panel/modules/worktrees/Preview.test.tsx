import { expect, open, test } from "nsh/test";

test("Worktree Preview drops late frames and clears revoked tabs", async () => {
  const app = await open("./Preview.fixture.tsx", { platform: "web", width: 1000, height: 850 });
  await app.waitFor("Pending A");
  await app.press("Switch");
  await app.waitFor("text:http://B/");
  await app.press("Settle");
  await app.waitFor("Settled A");
  expect(app.shows("text:http://A-late/")).toBe(false);
  expect(app.shows("text:http://B/")).toBe(true);
  await app.press("Revoke");
  await app.waitFor("预览访问已失效");
  expect(app.shows("text:http://B/")).toBe(false);
});

test("Worktree Preview displays approved argv and denies without launching", async () => {
  const app = await open("./Preview.fixture.tsx", { platform: "web", width: 1000, height: 850 });
  await app.waitFor("预设 dev");
  await app.press("预设 dev");
  await app.press("保存项目预设");
  await app.waitFor("项目预设已保存");
  await app.press("启动预览");
  await app.waitFor("dev --port 4100");
  await app.press("拒绝");
  await app.waitFor("已拒绝启动");
  expect(app.shows("Denied A")).toBe(true);
});

test("Worktree Preview retries an approval with the same required key", async () => {
  const app = await open("./Preview.fixture.tsx", { platform: "web", width: 1000, height: 850 });
  await app.waitFor("预设 dev");
  await app.press("预设 dev");
  await app.press("启动预览");
  await app.waitFor("dev --port 4100");
  await app.press("允许一次");
  await app.waitFor("Retry A");
  await app.press("允许一次");
  await app.waitFor("Allowed A");
});

test("Worktree Preview keeps the address bar after the last tab closes", async () => {
  const app = await open("./Preview.fixture.tsx", { platform: "web", width: 1000, height: 850 });
  await app.waitFor("Pending A");
  await app.press("Switch");
  await app.waitFor("text:http://B/");
  await app.waitFor("关闭标签页");
  await app.press("English");
  await app.press("Close tab");
  await app.waitFor("Closed B");
  expect(app.shows("New tab")).toBe(true);
  expect(app.shows("Isolated browser unavailable. Built-in preview disabled.")).toBe(false);
  expect(app.shows("隔离浏览器不可用，已禁用内置预览")).toBe(false);
});

test("Worktree Preview distinguishes an unavailable provider from an empty workspace", async () => {
  const app = await open("./Preview.fixture.tsx", { platform: "web", width: 1000, height: 850 });
  await app.waitFor("Pending A");
  await app.press("Offline");
  await app.waitFor("隔离浏览器不可用，已禁用内置预览");
  expect(app.shows("新建标签页")).toBe(false);
  expect(app.shows("New tab")).toBe(false);
  expect(app.shows("预览访问已失效")).toBe(false);
});

test("Worktree Preview revalidates the saved request and approval key after remount and drops expired cards", async () => {
  const app = await open("./Preview.fixture.tsx", { platform: "web", width: 1000, height: 850 });
  await app.waitFor("预设 dev");
  await app.press("预设 dev"); await app.press("启动预览"); await app.waitFor("dev --port 4100");
  await app.press("允许一次"); await app.waitFor("Retry A");
  await app.press("Toggle"); await app.press("Toggle"); await app.waitFor("dev --port 4100");
  await app.press("允许一次"); await app.waitFor("Allowed A");
  await app.press("Expire"); await app.press("预设 dev"); await app.press("启动预览"); await app.waitFor("dev --port 4100");
  await app.press("Toggle"); await app.press("Toggle"); await app.waitFor("审批已过期或已处理，请重新申请");
  expect(app.shows("允许一次")).toBe(false);
});

test("Worktree Preview a late start cannot replace the next approval after remount", async () => {
  const app = await open("./Preview.fixture.tsx", { platform: "web", width: 1000, height: 850 });
  await app.waitFor("预设 dev"); await app.press("Hold start");
  await app.press("预设 dev"); await app.press("启动预览"); await app.waitFor("Start held");
  await app.press("Toggle"); await app.press("Toggle"); await app.waitFor("预设 dev");
  await app.press("预设 dev"); await app.press("启动预览"); await app.waitFor("dev --port 4100");
  await app.press("Release start"); await app.waitFor("Start released");
  await app.press("Toggle"); await app.press("Toggle"); await app.waitFor("dev --port 4100");
  expect(app.shows("old command")).toBe(false);
});

test("Worktree Preview translates a visible notice and preset name on language change", async () => {
  const app = await open("./Preview.fixture.tsx", { platform: "web", width: 1200, height: 850 });
  await app.waitFor("预设 dev");
  await app.press("预设 dev");
  await app.press("保存项目预设");
  await app.waitFor("项目预设已保存");
  await app.press("English");
  await app.waitFor("Project preset saved");
  expect(app.shows("Preset dev")).toBe(true);
  expect(app.value("label:Executable")).toBe("dev");
});
