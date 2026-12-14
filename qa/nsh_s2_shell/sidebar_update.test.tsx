// Copy beside App.tsx and run `nsh test interfaces/panel/sidebar_update.test.tsx`.
import { expect, open, test } from "nsh/test";

const endpoint = "https://aleph.test";
const subject = "0123456789abcdef0123456789abcdef";
const layout = { version: 1, order: [], hidden: [], active: { plugin_id: "aleph", tab_id: "overview" } };
const answers: Record<string, unknown> = {
  health: { status: "healthy" },
  "general_config.get": { language: "en" },
  "panel.capabilities.snapshot": { revision: 1, declarations: [], project_context: { project_id: null, generation: 0 } },
  "gateway.metrics.run_concurrency": { running_seq: 1, running_sessions: ["a", "b"] },
  "sessions.list": { sessions: [], count: 0 },
  "teams.list": { teams: [] },
  "agents.list": { agents: [{ id: "main", name: "Main Agent" }], default_id: "main" },
};

async function desktop() {
  const app = await open("./App.tsx", {
    platform: "linux", width: 1024, height: 768,
    storage: { [`aleph.panel.layout.v1:${endpoint}:${subject}`]: JSON.stringify(layout) },
    host: { handlers: {
      "aleph.connection": () => ({ state: "connected", endpoint, subject, pairing: false }),
      "aleph.updateStatus": () => ({ state: "idle", revision: 0 }),
      "aleph.rpc": ({ method }: { method: string }) => method in answers
        ? { result: answers[method] } : { error: { code: -32601, message: "Unavailable in fixture" } },
    } },
  });
  await app.waitFor("id:desktop-chat-sidebar");
  return app;
}

const offer = { state: "available", version: "2.0.0", revision: 1 };

async function measureToggle(withOffer: boolean) {
  const app = await desktop();
  const pane = () => app.layout("id:panel-main-pane");
  const before = pane();
  expect(before!.width).toBeGreaterThan(0);
  const statusReads = () => app.host.calls().filter(c => c.name === "aleph.updateStatus").length;
  const initial = statusReads();
  await app.wait(250);
  const idleReads = statusReads() - initial;
  expect(idleReads).toBe(0);
  if (withOffer) await app.host.send("aleph.update.changed", offer);
  const times: number[] = [];
  for (let i = 0; i < 13; i++) {
    const start = performance.now();
    await app.press("label:Hide sidebar");
    expect(app.shows("id:desktop-chat-sidebar")).toBe(false);
    await app.press("label:Show sidebar");
    expect(app.shows("id:desktop-chat-sidebar")).toBe(true);
    if (i >= 3) times.push(performance.now() - start);
    expect(pane()).toEqual(before);
  }
  const reads = statusReads();
  expect(reads).toBe(initial);
  const visible = app.shows("label:Update");
  return { before, after: pane(), visible, reads, idleReads, times };
}

test("sidebar update layout and toggle timing", async () => {
  const idle = await measureToggle(false);
  expect(idle.visible).toBe(false);
  const offered = await measureToggle(true);
  expect(idle.before).toEqual(offered.before);
  expect(idle.reads).toBe(offered.reads);
  console.log(`SIDEBAR_BENCH ${JSON.stringify({ ...offered, idleTimes: idle.times })}`);
}, 60_000);

test("sidebar update stays below content and confirms without side effects", async () => {
  const app = await desktop();
  const before = app.layout("id:panel-main-pane");
  expect(app.shows("label:Update")).toBe(false);
  await app.host.send("aleph.update.changed", offer);
  await app.waitFor("label:Update");
  const action = app.layout("label:Update")!;
  const sidebar = app.layout("id:desktop-chat-sidebar")!;
  await app.host.send("aleph.event", {
    topic: "stream.running_set_changed", data: { seq: 2, running: ["a", "b"] },
  });
  await app.waitFor("2 active sessions");
  const count = app.layout("id:sidebar-running-sessions")!;
  expect(action.y + action.height).toBeLessThanOrEqual(count.y);
  expect(count.clipped).toBe(false);
  expect(action.clipped).toBe(false);
  expect(action.x + action.width).toBeLessThanOrEqual(sidebar.x + sidebar.width);
  expect(action.y).toBeGreaterThan(sidebar.y + sidebar.height / 2);
  expect(app.layout("id:panel-main-pane")).toEqual(before);
  const opens: number[] = [];
  for (let i = 0; i < 6; i++) {
    const start = performance.now();
    await app.press("label:Update");
    await app.waitFor("Update to Aleph 2.0.0?");
    if (i > 0) opens.push(performance.now() - start);
    await app.press("Cancel");
    await app.waitUntil(() => !app.shows("Update to Aleph 2.0.0?"));
  }
  expect(app.host.calls().filter(c => c.name === "aleph.updateInstall").length).toBe(0);
  expect(app.host.calls().filter(c => c.name === "aleph.updateStatus").length).toBe(1);
  console.log(`SIDEBAR_LAYOUT ${JSON.stringify({ before, sidebar, action, count, opens })}`);
});
