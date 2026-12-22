import { designSelectionFixture } from "./modules/chat/designSelectionFixture";
// The shell's flows against a stand-in embedding host: `aleph.rpc` answers
// like the Gateway's v1 method set, `aleph.connection` like a host that is
// already connected.
import { projectPanelView } from "./shell/view";
import { expect, open, type OpenOptions, test } from "nsh/test";
import { createAgentSettingsState } from "./modules/AgentSettings";
import { dispatchAppearanceCommand } from "./modules/chat/appearanceCommand";
import { DEVICE_TOKEN_KEY, GATEWAY_TOKEN_KEY } from "./shell/auth";
import { formatMemoryValue, matchesMemoryValues, memoryPatch, memorySections, readMemoryValues } from "./shell/memorySettings";
import { bandLayout } from "./ui";

const ENDPOINT = "https://aleph.test";
const SUBJECT = "0123456789abcdef0123456789abcdef";
const LAYOUT_KEY = `aleph.panel.layout.v1:${ENDPOINT}:${SUBJECT}`;
const CONNECTED = { state: "connected", endpoint: ENDPOINT, subject: SUBJECT, pairing: false, workspace_v1: false };

const COMMUNITY_TAB = {
  descriptor: {
    key: { plugin_id: "community.fixture", tab_id: "notes" },
    label: "Notes",
    icon: "note",
    order: 5,
    entry: "./tabs/community.fixture/1.0.0/notes.js",
    api_major: 1,
    trust: "trusted",
    permissions: [],
    status: "enabled",
    status_detail: null,
  },
  origin: "community",
  plugin_version: "1.0.0",
  asset_integrity: `sha256-${"A".repeat(43)}=`,
  public_base: "./tabs/",
  source_revision: 4,
};

// Most flow tests start from a returning user's Dashboard. Pass an empty store
// to exercise the first-launch desktop workbench.
const OVERVIEW_LAYOUT = JSON.stringify({
  version: 1, order: [], hidden: [], active: { plugin_id: "aleph", tab_id: "overview" },
});
const openPanel = (options: OpenOptions) => open("./App.tsx", {
  platform: "macos", width: 1024, height: 768,
  storage: { [LAYOUT_KEY]: OVERVIEW_LAYOUT },
  ...options,
});

// NSH's waits drive the app. During a held RPC, observe the current state
// without starting another driver step that could wait on the fixture.
async function waitForView(description: string, condition: () => boolean) {
  const deadline = Date.now() + 5000;
  while (!condition()) {
    if (Date.now() >= deadline) throw new Error(`Expected ${description}`);
    await new Promise(resolve => setTimeout(resolve, 16));
  }
}

async function openModuleTab(app: Awaited<ReturnType<typeof openPanel>>, tab: string) {
  if (tab === "Sessions") {
    await openModuleTab(app, "Dashboard");
    await app.waitUntil(() => app.shows("Dashboard menu") || app.shows("label:Open sessions"));
    if (app.shows("Dashboard menu")) await app.press("Dashboard menu");
    await app.press("label:Open sessions");
    return;
  }
  const row = `label:Open ${tab}`;
  const switcher = "label:Chat tools and pages";
  const more = "label:More";
  await app.waitUntil(() => app.shows(row) || app.shows(switcher) || app.shows(more));
  if (app.shows(row)) {
    await app.press(row);
  } else {
    await app.press(app.shows(switcher) ? switcher : more);
    await app.waitFor(`label:More: ${tab}`);
    await app.press(`label:More: ${tab}`);
  }
}

async function openCanvasWorkspace(app: Awaited<ReturnType<typeof openPanel>>) {
  await app.press("label:Open workspace");
  await app.press("label:Workspace views >> Canvas");
}

type Answers = Record<string, (params: unknown) => unknown>;

// A concurrent NSH wait can receive the very RPC it is waiting for and
// block on its own reply. Signal entry from the handler before suspending.
function deferredReply<T>() {
  let enter!: () => void;
  let resolve!: (value: T) => void;
  const started = new Promise<void>(done => { enter = done; });
  const reply = new Promise<T>(done => { resolve = done; });
  return { started, resolve, wait() { enter(); return reply; } };
}

class FixtureRefusal {
  constructor(readonly message: string, readonly code = -32000) {}
}

function gateway(answers: Answers = {}) {
  const methods: Answers = {
    health: () => ({ status: "healthy" }),
    "general_config.get": () => ({ language: null }),
    "sessions.directory": () => ({ state: "default", revision: 0 }),
    "sessions.list": () => ({ sessions: [{ key: "s-1", label: "Release notes", message_count: 3 }], count: 1 }),
    "teams.list": () => ({ teams: [] }),
    "agents.list": () => ({ agents: [{ id: "main", name: "Main Agent" }], default_id: "main" }),
    "panel.capabilities.snapshot": () => ({
      revision: 4,
      declarations: [COMMUNITY_TAB],
      project_context: { project_id: null, generation: 0 },
    }),
    ...answers,
  };
  return {
    "aleph.connection": () => CONNECTED,
    "aleph.connect": () => null,
    "aleph.navigate": () => ({ result: null }),
    "aleph.pair": () => ({ result: null }),
    "aleph.rpc": async (call: { method: string; params: unknown }) => {
      const answer = methods[call.method];
      if (!answer) return { error: { code: -32601, message: "method unavailable on Web v1" } };
      const result = await answer(call.params);
      if (result instanceof FixtureRefusal) return { error: { code: result.code, message: result.message } };
      return { result };
    },
  };
}

const rpcCalls = (app: { host: { calls(): { name: string; data: unknown }[] } }, method: string) =>
  app.host.calls().filter((call) => call.name === "aleph.rpc" && (call.data as { method: string }).method === method).length;

test("Web Dashboard routes follow bookmarks, section actions and browser history", async () => {
  const base = gateway({
    "runtimes.list": () => ({ runtimes: [] }),
    "subagent.tree": () => ({ nodes: [] }),
  });
  const app = await openPanel({ platform: "web", host: { handlers: {
    ...base,
    "aleph.initialRoute": () => ({ section: "runtimes" }),
    "aleph.navigate": () => ({ result: null }),
    "aleph.rpc": (call: { method: string; params: unknown }) => call.method === "daemon.logs"
      ? { error: { code: -32000, message: "Permission denied" } }
      : base["aleph.rpc"](call),
  } } });
  await app.waitFor("Rescan runtimes");
  const navigation = app.layout("label:Dashboard navigation")!;
  const main = app.layout("id:panel-main-pane")!;
  expect(navigation.x + navigation.width).toBeLessThanOrEqual(main.x);
  expect(app.count("label:Open overview home")).toBe(1);
  expect(app.count("label:Open Chat")).toBe(0);
  await openModuleTab(app, "Dashboard");
  await app.waitFor("Gateway: healthy");
  await app.press("label:Open Gateway logs");
  expect(app.host.calls().filter((call) => call.name === "aleph.navigate").map((call) => call.data))
    .toEqual([{ section: "overview" }, { section: "logs" }]);
  await app.host.send("aleph.route.changed", { section: "runtimes" });
  await app.waitFor("Rescan runtimes");
  await app.host.send("aleph.route.changed", null);
  await app.waitFor("Gateway: healthy");
  await app.host.send("aleph.route.changed", { section: "overview" });
  await app.waitFor("Gateway: healthy");
  await app.host.send("aleph.route.changed", { section: "logs" });
  await app.waitFor("Gateway logs require administrator permission.");
  await app.host.send("aleph.route.changed", { section: "subagents" });
  await app.waitFor("No subagents in visible sessions.");
});

test("compact Dashboard index opens the menu and its overview bookmark opens home", async () => {
  const app = await openPanel({ platform: "web", width: 390, host: { handlers: {
    ...gateway(), "aleph.initialRoute": () => ({ section: "dashboard" }),
  } } });
  await app.waitFor("Scheduled Tasks");
  expect(rpcCalls(app, "health")).toBe(0);
  expect(app.count("label:Open overview home")).toBe(1);
  expect(app.count("label:Open Chat")).toBe(0);
  await app.press("label:More");
  await app.press("label:More: Dashboard");
  await app.waitFor("Gateway: healthy");
  await app.press("Dashboard menu");
  await app.waitFor("Scheduled Tasks");
  expect(app.texts()).not.toContain("Gateway: healthy");
  await app.press("label:Open Gateway logs");
  await app.waitFor("Back to Dashboard menu");
  await app.press("label:More");
  await app.press("label:Close more");
  await app.waitFor("Back to Dashboard menu");
  await app.press("Back to Dashboard menu");
  await app.waitFor("Scheduled Tasks");
  await app.host.send("aleph.route.changed", { section: "overview" });
  await app.waitFor("Gateway: healthy");
  await app.host.send("aleph.route.changed", { section: "dashboard" });
  await app.waitFor("Scheduled Tasks");
});

test("Scheduled Tasks bookmarks highlight their shared Dashboard navigation", async () => {
  const app = await openPanel({ platform: "web", width: 1100, host: { handlers: {
    ...gateway({ "cron.list": () => ({ jobs: [] }), "heartbeat.list": () => ({ tasks: [] }) }),
    "aleph.initialRoute": () => ({ section: "tasks" }),
  } } });
  await app.waitFor("No scheduled jobs.");
  expect(app.accessibility("label:Open scheduled jobs")?.selected).toBe(true);
  await app.host.send("aleph.route.changed", { section: "heartbeat" });
  await app.waitFor("No Heartbeat tasks.");
  expect(app.accessibility("label:Open scheduled jobs")?.selected).toBe(true);
  expect(app.accessibility("label:Heartbeat tab")?.selected).toBe(true);
  await app.host.send("aleph.route.changed", { section: "jobs" });
  await app.waitFor("No scheduled jobs.");
  expect(app.accessibility("label:Open scheduled jobs")?.selected).toBe(true);
});

test("Scheduled Tasks keeps the list and selection across compact Back and resize", async () => {
  const app = await openPanel({ platform: "web", width: 390, host: { handlers: {
    ...gateway({
      "cron.list": () => ({ jobs: [{ id: "release", name: "Release notes", enabled: true,
        schedule_kind: { kind: "every", every_ms: 60000 }, agent_id: "main", session_target: "isolated" }] }),
      "cron.runs": () => ({ runs: [] }),
    }),
    "aleph.initialRoute": () => ({ section: "tasks" }),
  } } });
  const job = "label:Open scheduled job Release notes";
  await app.waitFor(job);
  await app.press(job);
  await app.waitFor("Back to task list");
  await app.waitFor("Schedule · Every 60 seconds");
  await app.press("Back to task list");
  await app.waitFor(job);
  expect(app.accessibility(job)?.selected).toBe(true);
  await app.press(job);
  await app.waitFor("Schedule · Every 60 seconds");
  await app.setViewport(1100, 844);
  await app.waitFor(job);
  const list = app.layout("id:scheduled-task-list")!;
  const detail = app.layout("id:scheduled-task-detail")!;
  expect(list.x + list.width).toBeLessThanOrEqual(detail.x);
  expect(app.shows("Schedule · Every 60 seconds")).toBe(true);
});

test("Dashboard shows a real zero and only records admitted activity topics", async () => {
  const app = await openPanel({ host: { handlers: gateway({ "activity.stats": () => ({ active_total: 0 }) }) } });
  await app.waitFor("Active tasks");
  await app.waitFor("0");
  await app.host.send("aleph.event", { topic: "stream.response_chunk", data: { content: "Private stream chunk" } });
  await app.host.send("aleph.event", { topic: "presence.joined", data: { timestamp: 1755000000000 } });
  await app.waitFor("A client connected");
  await app.host.send("aleph.event", { topic: "stream.run_complete", data: { run_id: "fixture-run" } });
  await app.waitFor("Agent run completed");
  expect(app.shows("Private stream chunk")).toBe(false);
  await app.press("Clear activity");
  await app.waitFor("No recent activity");
  expect(rpcCalls(app, "chat.clear")).toBe(0);
  await app.press("View all logs");
  await app.waitFor("View recent log output from Aleph Core.");
  expect(rpcCalls(app, "activity.stats")).toBe(1);
});

test("Dashboard distinguishes forbidden activity reads from a task count", async () => {
  const app = await openPanel({ host: { handlers: gateway({ "activity.stats": () => new FixtureRefusal("Permission denied") }) } });
  await app.waitFor("Administrator access required");
  expect(app.shows("0")).toBe(false);
});

test("Dashboard disconnect uses the current Host and can reconnect", async () => {
  const app = await openPanel({ host: { handlers: {
    ...gateway(),
    "aleph.disconnect": () => null,
    "aleph.connect": () => null,
  } } });
  await app.waitFor("Gateway: healthy");
  expect(app.shows("Disconnect from Gateway")).toBe(false);
  await app.host.send("aleph.connection", { ...CONNECTED, can_disconnect: true });
  await app.press("Disconnect from Gateway");
  expect(app.host.calls().filter((call) => call.name === "aleph.disconnect").length).toBe(1);
  await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
  await app.waitFor("Disconnected from Aleph");
  await app.press("Reconnect");
  expect(app.host.calls().filter((call) => call.name === "aleph.connect").length).toBe(1);
  await app.host.send("aleph.connection", { ...CONNECTED, can_disconnect: true });
  await app.waitFor("Gateway: healthy");
});

test("firstAI starts before Panel and only hands off after a verified save", async () => {
  const app = await openPanel({ width: 900, host: { handlers: {
    ...gateway({
      "wizard.firstAIStatus": () => ({ status: "Eligible", local: true, version: "1" }),
      "wizard.discoverLocal": () => ({ services: [{ service: "ollama", status: "Ready", models: ["qwen3"] }] }),
      "wizard.connectFirstAI": () => ({ status: "Connected", chatOnly: false }),
      "sessions.list": () => ({ sessions: [], count: 0 }),
      "chat.send": () => ({ run_id: "first", session_key: "first-session", streaming: true }),
    }),
    "aleph.connection": () => ({ ...CONNECTED, first_ai_required: true }),
  } } });
  await app.waitFor("Welcome to Aleph");
  expect(rpcCalls(app, "panel.capabilities.snapshot")).toBe(0);
  await app.press("Ollama · qwen3");
  await app.waitFor("AI connected");
  expect(rpcCalls(app, "wizard.connectFirstAI")).toBe(1);
  expect(rpcCalls(app, "panel.capabilities.snapshot")).toBe(1);
  expect(rpcCalls(app, "chat.send")).toBe(0);
  await app.press("Help me set up Aleph");
  await waitForView("first message", () => rpcCalls(app, "chat.send") === 1);
  expect(rpcParams(app, "chat.send")[0].message).toBe("I'm new to Aleph. Ask what I want to do, then help me set it up.");
});

test("firstAI retries activity reads refused before dispatch without replaying chat", async () => {
  let reads = 0;
  const { handlers } = chatGateway({
    "teams.list": () => ({ teams: [] }),
    "workflow.list_runs": () => ++reads === 1 ? new FixtureRefusal("the ordinary RPC queue is full", -32090) : { runs: [] },
    "workflow.pending": () => ({ pending: [] }),
    "swarm.list_runs": () => ({ runs: [] }), "swarm.pending": () => ({ pending: [] }),
  });
  const app = await openChat(handlers);
  await waitForView("retry rejected activity read", () => reads >= 2);
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("firstAI Windows retries a failed probe and requires chat-only consent", async () => {
  let attempts = 0;
  const app = await openPanel({ platform: "windows", width: 620, host: { handlers: {
    ...gateway({
      "wizard.firstAIStatus": () => ({ status: "Eligible", local: true, version: "1" }),
      "wizard.discoverLocal": () => ({ services: [{ service: "lmstudio", status: "Ready", models: ["local"] }] }),
      "wizard.connectFirstAI": params => ++attempts === 1 ? { status: "RecoverableFailure", error: "timeout" }
        : (params as { confirmChatOnly: boolean }).confirmChatOnly ? { status: "Connected", chatOnly: true } : { status: "ChatOnlyConfirmation" },
    }),
    "aleph.connection": () => ({ ...CONNECTED, first_ai_required: true }),
  } } });
  await app.waitFor("LM Studio · local");
  await app.press("LM Studio · local");
  await app.waitFor("No reply yet. The model may still be loading. Try again.");
  await app.press("LM Studio · local");
  await app.waitFor("Start chatting anyway");
  expect(rpcCalls(app, "panel.capabilities.snapshot")).toBe(0);
  await app.press("Start chatting anyway");
  await app.waitFor("What can you help me with?");
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("firstAI Linux offers manual installation and a rescan without starting Panel", async () => {
  const app = await openPanel({ platform: "linux", width: 480, host: { handlers: {
    ...gateway({
      "wizard.firstAIStatus": () => ({ status: "Eligible", local: true, version: "1" }),
      "wizard.discoverLocal": () => ({ services: [] }),
    }),
    "aleph.connection": () => ({ ...CONNECTED, first_ai_required: true }),
  } } });
  await app.waitFor("Run AI on this computer");
  await app.press("Run AI on this computer");
  await app.waitFor("Ollama ↗");
  await app.press("Back to search");
  await app.waitFor("Search again");
  expect(rpcCalls(app, "wizard.discoverLocal")).toBe(2);
  expect(rpcCalls(app, "panel.capabilities.snapshot")).toBe(0);
});

test("firstAI online credentials are cleared when returning to search", async () => {
  const app = await openPanel({ width: 720, host: { handlers: {
    ...gateway({
      "wizard.firstAIStatus": () => ({ status: "Eligible", local: true, version: "1" }),
      "wizard.discoverLocal": () => ({ services: [] }),
      "providers.catalog": () => ({ items: [{ id: "fixture", display_name: "Example AI", default_model: "suggested", base_url: "https://fixture.invalid", protocol: "openai" }] }),
      "wizard.connectFirstAI": () => ({ status: "RecoverableFailure", error: "credentials" }),
    }),
    "aleph.connection": () => ({ ...CONNECTED, first_ai_required: true }),
  } } });
  await app.waitFor("Use an online AI");
  await app.press("Use an online AI");
  await app.press("Example AI");
  await app.type("label:Access key (API key)", "test-only");
  await app.press("Test and connect");
  await app.waitFor("Check your access key or sign in again.");
  expect(rpcParams(app, "wizard.connectFirstAI")[0].model).toBe("suggested");
  await app.press("Back to search");
  await app.press("Use an online AI");
  await app.press("Example AI");
  expect(app.value("label:Access key (API key)")).toBe("");
  expect(rpcCalls(app, "panel.capabilities.snapshot")).toBe(0);
});

test("firstAI existing config skips every wizard request", async () => {
  const app = await openPanel({ width: 900, host: { handlers: gateway() } });
  await app.waitFor("label:Settings");
  expect(rpcCalls(app, "wizard.firstAIStatus")).toBe(0);
  expect(rpcCalls(app, "wizard.discoverLocal")).toBe(0);
});

const desktopOffer = { state: "available", revision: 7, version: "2.0.0" };

const desktopEmbeddingProvider = { id: "ollama", name: "Ollama", preset: "ollama", models: ["saved"],
  api_base: "http://localhost:11434/v1", dimensions: 3, enabled: true, is_active: true };

test("desktop update confirms once, returns focus and preserves a settings draft on failure", async () => {
  const app = await openPanel({ width: 1320, host: { handlers: {
    ...gateway({ "embedding_providers.list": () => [desktopEmbeddingProvider] }),
    "aleph.updateStatus": () => ({ state: "idle", revision: 0 }),
    "aleph.updateInstall": () => ({ ...desktopOffer, state: "installing", revision: 8 }),
  } } });
  const installs = () => app.host.calls().filter(call => call.name === "aleph.updateInstall").map(call => call.data);
  await app.press("label:Settings");
  await app.press("label:Settings page: Embedding");
  const field = "label:Embedding provider models";
  await app.type(field, ", draft");
  expect(app.shows("label:Update")).toBe(false);
  await app.host.send("aleph.update.changed", desktopOffer);
  expect(app.layout("id:desktop-chat-sidebar >> label:Update")!.width).toBeGreaterThan(48);
  await app.press("id:desktop-chat-sidebar >> label:Update");
  await app.waitFor("Update to Aleph 2.0.0?");
  expect(app.shows("Aleph will install the verified update and restart. You may lose unsaved changes.")).toBe(true);
  expect(app.shows("Discard unsaved changes?")).toBe(false);
  await app.press("Cancel");
  expect(app.value(field)).toBe("saved, draft");
  await app.keyboard.press("enter");
  await app.waitFor("Update and restart");
  await app.keyboard.press("escape");
  expect(app.shows("Update and restart")).toBe(false);
  expect(installs()).toEqual([]);
  await app.keyboard.press("enter");
  await app.press("Update and restart");
  await app.keyboard.press("enter");
  expect(app.enabled("label:Updating…")).toBe(false);
  expect(installs()).toEqual([{ revision: 7 }]);
  await app.host.send("aleph.update.changed", { ...desktopOffer, state: "failed", revision: 9 });
  await app.waitFor("Update failed.");
  expect(app.value(field)).toBe("saved, draft");
  await app.press("label:Retry");
  await app.waitFor("Update to Aleph 2.0.0?");
  expect(installs()).toEqual([{ revision: 7 }]);
  await app.press("Update and restart");
  expect(installs()).toEqual([{ revision: 7 }, { revision: 9 }]);
});

for (const scenario of ["disconnect first", "failure first", "withdrawn", "replaced", "different endpoint", "different subject", "discard", "no install"]) {
  test(`desktop update protects the embedding draft on reconnect: ${scenario}`, async () => {
    const provider = { ...desktopEmbeddingProvider };
    const app = await openPanel({ width: 1320, host: { handlers: {
      ...gateway({ "embedding_providers.list": () => [provider] }),
      "aleph.updateStatus": () => desktopOffer,
    } } });
    const field = "label:Embedding provider models";
    const openEmbedding = async () => {
      await app.press("label:Settings");
      await app.press("label:Settings page: Embedding");
      await app.waitFor(field);
    };
    const reconnect = async (target = CONNECTED) => {
      await app.host.send("aleph.connection", target);
      await app.waitFor("Connected");
      await openEmbedding();
    };
    const disconnect = () => app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
    await openEmbedding();
    await app.type(field, ", draft");
    await app.type("label:Embedding API key", "unsaved-key");
    const fail = () => app.host.send("aleph.update.changed", { ...desktopOffer, state: "failed", revision: 9 });
    const endedFirst = scenario === "failure first" || scenario === "withdrawn" || scenario === "replaced";
    if (scenario === "no install") {
      await app.host.send("aleph.update.changed", { ...desktopOffer, state: "failed", revision: 6 });
    } else {
      await app.host.send("aleph.update.changed", { ...desktopOffer, state: "installing", revision: 8 });
      if (scenario === "failure first") await fail();
      if (scenario === "withdrawn") await app.host.send("aleph.update.changed", { state: "idle", revision: 9 });
      if (scenario === "replaced") await app.host.send("aleph.update.changed", { ...desktopOffer, version: "2.1.0", revision: 9 });
      if (scenario === "discard") {
        await app.press("label:Settings page: Model providers");
        await app.press("Discard changes");
      }
    }
    await disconnect();
    expect(app.shows(field)).toBe(false);
    if (scenario !== "no install" && !endedFirst) await fail();
    provider.name = "Updated elsewhere";
    const target = scenario === "different endpoint" ? { ...CONNECTED, endpoint: "https://second.test" }
      : scenario === "different subject" ? { ...CONNECTED, subject: "another-member" } : CONNECTED;
    await reconnect(target);
    const recover = scenario === "disconnect first" || endedFirst;
    expect(app.value(field)).toBe(recover ? "saved, draft" : "saved");
    expect(app.value("label:Embedding API key")).toBe("");
    expect(app.value("label:Embedding provider name")).toBe("Updated elsewhere");
    expect(app.enabled("Save embedding provider")).toBe(recover);
    if (target !== CONNECTED) {
      await reconnect();
      expect(app.value(field)).toBe("saved");
    }
    if (scenario === "disconnect first") {
      await app.host.send("aleph.update.changed", { ...desktopOffer, state: "installing", revision: 10 });
      await disconnect();
      await app.host.send("aleph.update.changed", { ...desktopOffer, state: "failed", revision: 11 });
      await reconnect();
      expect(app.value(field)).toBe("saved, draft");
    }
    if (recover) {
      await app.press("label:Settings page: Model providers");
      await app.press("Discard changes");
      await app.press("label:Settings page: Embedding");
      await app.waitFor(field);
      expect(app.value(field)).toBe("saved");
      await app.type(field, ", unrelated");
      await disconnect();
      await reconnect();
      expect(app.value(field)).toBe("saved");
    }
  });
}

test("desktop update ignores invalid and stale statuses and invalidates an open confirmation", async () => {
  const app = await openPanel({ host: { handlers: { ...gateway(), "aleph.updateStatus": () => desktopOffer } } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Update");
  for (const revision of [-1, 6, 8.5, 4294967296]) {
    await app.host.send("aleph.update.changed", { state: "idle", revision });
  }
  await app.host.send("aleph.update.changed", { state: "available", revision: 8, version: "" });
  expect(app.shows("Update to Aleph 2.0.0?")).toBe(true);
  await app.host.send("aleph.update.changed", { ...desktopOffer, revision: 8 });
  expect(app.shows("Update and restart")).toBe(false);
  await app.keyboard.press("enter");
  expect(app.shows("Update and restart")).toBe(true);
  await app.host.send("aleph.update.changed", { state: "idle", revision: 9 });
  await app.host.send("aleph.update.changed", desktopOffer);
  expect(app.shows("Update and restart")).toBe(false);
  expect(app.shows("label:Update")).toBe(false);
  expect(app.host.calls().filter(call => call.name === "aleph.updateInstall")).toHaveLength(0);
});

test("desktop update follows the Panel language and remains reachable on compact, offline and remounted sidebars", async () => {
  const app = await openPanel({ locale: "en-US", host: { handlers: {
    ...gateway({ "general_config.get": () => ({ language: "zh-CN" }) }),
    "aleph.updateStatus": () => desktopOffer,
  } } });
  await app.waitFor("label:外观与设置");
  await app.press("label:更新");
  await app.waitFor("更新到 Aleph 2.0.0？");
  expect(app.shows("校验通过后将安装并重启 Aleph。未保存的更改可能会丢失。")).toBe(true);
  expect(app.shows("更新并重启")).toBe(true);
  await app.press("取消");
  await app.setViewport(390, 844);
  expect(app.shows("text:更新")).toBe(true);
  expect(app.layout("label:更新")!.width).toBeLessThanOrEqual(48);
  await app.press("label:更新");
  await app.press("取消");
  await app.host.send("aleph.update.changed", { ...desktopOffer, state: "failed", revision: 8 });
  expect(app.shows("text:重试")).toBe(true);
  expect(app.layout("label:重试")!.width).toBeLessThanOrEqual(48);
  await app.press("label:重试");
  await app.press("取消");
  await app.host.send("aleph.update.changed", { ...desktopOffer, revision: 9 });
  await app.setViewport(1024, 768);
  await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
  await app.waitFor("Disconnected from Aleph");
  await app.press("label:Update");
  await app.press("Cancel");
  await app.press("label:Hide sidebar");
  await app.host.send("aleph.update.changed", { ...desktopOffer, version: "2.1.0", revision: 10 });
  expect(app.shows("label:Update")).toBe(false);
  await app.press("label:Show sidebar");
  await app.host.send("aleph.connection", CONNECTED);
  await app.waitFor("label:外观与设置");
  await app.press("label:更新");
  await app.waitFor("更新到 Aleph 2.1.0？");
  expect(app.host.calls().filter(call => call.name === "aleph.updateStatus")).toHaveLength(1);
});

test("desktop update keeps the newer event when a status read arrives late", async () => {
  const held = deferredReply<void>();
  let reads = 0;
  const app = await openPanel({ host: { handlers: {
    ...gateway(),
    "aleph.updateStatus": async () => {
      if (++reads === 1) return desktopOffer;
      await held.wait();
      return { state: "idle", revision: 8 };
    },
    "aleph.updateInstall": () => { throw new Error("The update offer is no longer available"); },
  } } });
  await app.press("label:Update");
  const confirm = app.press("Update and restart");
  await held.started;
  const changed = app.host.send("aleph.update.changed", { ...desktopOffer, revision: 9, version: "2.1.0" });
  try {
    await waitForView("the replacement offer before the late read", () => app.shows("label:Update"));
  } finally {
    held.resolve();
    await Promise.all([changed, confirm]);
  }
  await app.press("label:Update");
  await app.waitFor("Update to Aleph 2.1.0?");
});

test("desktop update refreshes a rejected confirmation and avoids resubmitting it", async () => {
  let current = desktopOffer;
  const app = await openPanel({ host: { handlers: {
    ...gateway(),
    "aleph.updateStatus": () => current,
    "aleph.updateInstall": () => {
      current = { ...desktopOffer, revision: 8, version: "2.1.0" };
      throw new Error("The update offer is no longer available");
    },
  } } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Update");
  await app.press("Update and restart");
  await app.press("label:Update");
  await app.waitFor("Update to Aleph 2.1.0?");
  expect(app.host.calls().filter(call => call.name === "aleph.updateInstall")).toHaveLength(1);
});

test("desktop update translates an open confirmation when General finishes refreshing", async () => {
  const held = deferredReply<void>();
  let reads = 0;
  const app = await openPanel({ host: { handlers: {
    ...gateway({ "general_config.get": async () => {
      if (++reads === 1) return { language: "en" };
      await held.wait();
      return { language: "zh" };
    } }),
    "aleph.updateStatus": () => desktopOffer,
  } } });
  await app.press("label:Settings");
  await app.press("label:Settings page: General");
  const refresh = app.press("Refresh general settings");
  await held.started;
  const dialog = app.press("label:Update");
  try {
    await waitForView("the English confirmation before language change", () => app.shows("Update to Aleph 2.0.0?"));
  } finally {
    held.resolve();
    await Promise.all([dialog, refresh]);
  }
  await app.waitFor("更新到 Aleph 2.0.0？");
  expect(app.shows("label:更新并重启")).toBe(true);
  await app.press("取消");
  expect(app.shows("label:更新")).toBe(true);
});

test("desktop update offers a labelled compact retry after a host refusal", async () => {
  const app = await openPanel({ width: 390, host: { handlers: {
    ...gateway(),
    "aleph.updateStatus": () => desktopOffer,
    "aleph.updateInstall": () => { throw new Error("The desktop updater is unavailable or busy"); },
  } } });
  expect(app.shows("label:Update >> text:↑")).toBe(true);
  expect(app.layout("label:Update")!.width).toBeLessThanOrEqual(48);
  await app.press("label:Update");
  await app.press("Update and restart");
  expect(app.shows("label:Retry >> text:↻")).toBe(true);
  await app.press("label:Retry");
  await app.waitFor("Update to Aleph 2.0.0?");
  await app.press("Cancel");
  expect(app.host.calls().filter(call => call.name === "aleph.updateInstall")).toHaveLength(1);
});

test("desktop update stays hidden on unsupported hosts and ignores Web offers", async () => {
  const native = await openPanel({ host: { handlers: gateway() } });
  await native.waitFor("Gateway: healthy");
  expect(native.shows("label:Update")).toBe(false);
  const web = await openPanel({ platform: "web", host: { handlers: { ...gateway(), "aleph.updateStatus": () => desktopOffer } } });
  await web.waitFor("Gateway: healthy");
  await web.host.send("aleph.update.changed", desktopOffer);
  expect(web.shows("label:Update")).toBe(false);
  expect(web.host.calls().filter(call => call.name === "aleph.updateStatus")).toHaveLength(0);
});

test("Gateway restart uses confirmation and retains status through disconnect", async () => {
  const app = await openPanel({ host: { handlers: {
    ...gateway(),
    "aleph.localRestartStatus": () => ({ available: true, state: "idle" }),
    "aleph.localRestart": () => ({ available: false, state: "restarting" }),
  } } });
  await app.waitFor("Restart Gateway");
  await app.press("Restart Gateway");
  await app.press("Cancel");
  expect(app.host.calls().filter((call) => call.name === "aleph.localRestart").length).toBe(0);
  await app.press("Restart Gateway");
  await app.press("Confirm Gateway restart");
  await app.waitFor("Restarting Gateway…");
  await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
  await app.waitFor("Disconnected from Aleph");
  expect(app.shows("Restarting Gateway…")).toBe(true);
  await app.host.send("aleph.localRestart.changed", { available: false, state: "failed", message: "Port no longer owned" });
  await app.waitFor("Gateway restart failed.");
  await app.waitFor("Port no longer owned");
  expect(app.host.calls().filter((call) => call.name === "aleph.localRestart").length).toBe(1);
  await app.host.send("aleph.connection", CONNECTED);
  await app.waitFor("Gateway: healthy");
  expect(app.shows("Gateway restart failed.")).toBe(true);
});

test("opens the overview with the gateway's health", async () => {
  const app = await openPanel({ host: { handlers: gateway() } });
  await app.waitFor("Gateway: healthy");
  expect(app.texts()).toContain("Dashboard");
  await app.waitFor("label:Open sessions");
  await app.press("label:Chat tools and pages");
  await app.waitFor("label:More: Chat");
  expect(app.shows("label:More: Sessions")).toBe(false);
});

test("Gateway logs bookmark waits for pairing and clears old logs across identities", async () => {
  let response = 0;
  const held = deferredReply<void>();
  const handlers = {
    ...gateway({ "daemon.logs": async (params) => {
      expect(params).toEqual({ lines: 100 });
      response += 1;
      if (response === 1) return { logs: ["First identity log"] };
      await held.wait();
      return { logs: ["Late first identity log"] };
    } }),
    "aleph.connection": () => ({ state: "unavailable", endpoint: ENDPOINT, subject: null, pairing: true }),
    "aleph.initialRoute": () => ({ section: "logs" }),
  };
  const app = await openPanel({ platform: "web", width: 390, host: { handlers } });
  await app.waitFor("Pair this browser with Aleph");
  expect(rpcCalls(app, "daemon.logs")).toBe(0);
  await app.host.send("aleph.connection", CONNECTED);
  await app.waitFor("First identity log");
  expect(rpcCalls(app, "daemon.logs")).toBe(1);

  const refresh = app.press("Refresh Gateway logs");
  try {
    await held.started;
    expect(rpcCalls(app, "daemon.logs")).toBe(2);
    await app.host.send("aleph.connection", { ...CONNECTED, subject: "different" });
  } finally {
    held.resolve();
    await refresh;
  }
  await app.waitFor("Dashboard menu");
  expect(app.shows("First identity log")).toBe(false);
  expect(app.shows("Late first identity log")).toBe(false);
  expect(rpcCalls(app, "daemon.logs")).toBe(2);
});

test("Gateway logs bookmark uses the live Overview slot and preserves normal navigation on denial", async () => {
  const base = gateway();
  const app = await openPanel({ platform: "web", host: { handlers: {
    ...base,
    "aleph.initialRoute": () => ({ section: "logs" }),
    "aleph.rpc": (call: { method: string; params: unknown }) => call.method === "daemon.logs"
      ? { error: { code: -32000, message: "Permission denied" } }
      : base["aleph.rpc"](call),
  } } });
  await app.waitFor("Gateway logs require administrator permission.");
  expect(rpcCalls(app, "daemon.logs")).toBe(1);
  await openModuleTab(app, "Sessions");
  await app.waitFor("Release notes");
  await openModuleTab(app, "Dashboard");
  await app.waitFor("Gateway: healthy");
  expect(rpcCalls(app, "daemon.logs")).toBe(1);
});

test("Gateway logs bookmark falls back when the Core capability snapshot is unavailable", async () => {
  const app = await openPanel({ platform: "web", host: { handlers: {
    ...gateway({ "panel.capabilities.snapshot": () => null }),
    "aleph.initialRoute": () => ({ section: "logs" }),
  } } });
  await app.waitFor("Gateway: healthy");
  expect(rpcCalls(app, "daemon.logs")).toBe(0);
});

test("Gateway logs bookmark falls back when Core disables the Overview capability", async () => {
  const overview = {
    ...COMMUNITY_TAB,
    descriptor: {
      ...COMMUNITY_TAB.descriptor,
      key: { plugin_id: "aleph", tab_id: "overview" },
      label: "Dashboard",
      entry: "shell/overview",
      trust: "verified",
      status: "disabled",
    },
    origin: "builtin",
    asset_integrity: null,
    public_base: "shell/",
  };
  const app = await openPanel({ platform: "web", host: { handlers: {
    ...gateway({ "panel.capabilities.snapshot": () => ({ revision: 4, declarations: [overview] }) }),
    "aleph.initialRoute": () => ({ section: "logs" }),
  } } });
  await app.waitFor("Release notes");
  expect(app.count("label:Open Dashboard")).toBe(0);
  expect(rpcCalls(app, "daemon.logs")).toBe(0);
});

test("Dashboard reads scoped metrics and rescans the Core runtime inventory", async () => {
  const runtime = { name: "fixture-runtime", status: "missing", deps: [], supported_on_current_os: true };
  const app = await openPanel({ width: 390, host: { handlers: gateway({
    "system.info": () => ({ version: "fixture-version", platform: "linux-aarch64", uptime_secs: 7200,
      cpu_usage_percent: 5, cpu_count: 8, memory_used_bytes: 1073741824, memory_total_bytes: 2147483648,
      disk_used_bytes: 1073741824, disk_total_bytes: 4294967296 }),
    "memory.stats": (params) => {
      expect(params).toEqual({ agent_id: "main" });
      return { totalFacts: 5, totalMemories: 2 };
    },
    "runtimes.list": () => ({ runtimes: [runtime] }),
    "runtimes.refresh": () => ({ runtimes: [{ ...runtime, status: "ready", version: "fixture-runtime-v2" }] }),
  }) } });
  await app.waitFor("Version · fixture-version");
  await app.waitFor("5 facts · 2 memories");
  expect(app.shows("Gateway: healthy")).toBe(true);
  await app.press("Dashboard menu");
  await app.press("label:Open runtimes");
  await app.waitFor("fixture-runtime");
  await app.waitFor("Missing");
  await app.press("Rescan runtimes");
  await app.waitFor("fixture-runtime-v2");
  expect(app.shows("Missing")).toBe(false);
  expect(rpcCalls(app, "runtimes.refresh")).toBe(1);
  await app.press("Back to Dashboard menu");
  await app.waitFor("Scheduled Tasks");
});

test("Runtimes consumes install progress and reloads the resolved inventory", async () => {
  const runtime = { name: "git", status: "missing", deps: [], supported_on_current_os: true };
  const app = await openPanel({ host: { handlers: gateway({
    "runtimes.list": () => ({ runtimes: [runtime] }),
    "runtimes.install": params => {
      expect(params).toEqual({ capability: "git" });
      return { accepted: true };
    },
  }) } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Open runtimes");
  await app.waitFor("Install git");
  await app.press("Install git");
  await app.waitFor("Installing git…");
  const progress = (status: string, error?: string) => app.host.send("aleph.event", {
    topic: "runtimes.install.progress", data: { step: "git", status, error },
  });
  await progress("started");
  await progress("failed", "Fixture install failed");
  await app.waitFor("Fixture install failed");
  await app.press("Install git");
  runtime.status = "ready";
  await progress("done");
  await app.waitFor("Ready");
  expect(app.shows("Install git")).toBe(false);
  expect(rpcCalls(app, "runtimes.install")).toBe(2);
});

test("Heartbeat shows the selected task's recorded runs and clears the detail when removed", async () => {
  const task = { id: "heartbeat-qa", name: "Probe availability", agent_id: "main", enabled: true,
    interval_ms: 60000, probe: { tool_name: "fixture_probe" }, state: { consecutive_errors: 0, next_due_ms: 1700000060000 } };
  let tasks = [task];
  const app = await openPanel({ host: { handlers: gateway({
    "heartbeat.list": () => ({ tasks }),
    "heartbeat.get": (params) => {
      expect(params).toEqual({ task_id: task.id });
      return { task };
    },
    "heartbeat.runs": (params) => {
      expect(params).toEqual({ task_id: task.id, limit: 20 });
      return { runs: [{ id: "current-run", created_at: 1700000000000,
        trigger_source: "Interval", l1_status: "Ok", l1_duration_ms: 17, l2_status: "Error", l2_duration_ms: 83,
        delivery_status: "not_delivered", error: "Probe unavailable" }] };
    },
  }) } });
  await app.waitFor("Gateway: healthy");
  await app.press("Open Heartbeat");
  await app.waitFor("Probe availability · Enabled");
  await app.press("label:Open Heartbeat task Probe availability");
  await app.waitFor("Probe unavailable");
  expect(app.shows("Probe fixture_probe · Every 60 seconds")).toBe(true);
  expect(app.shows("L1 probe · Ok · 17 ms")).toBe(true);
  expect(app.shows("L2 Agent · Error · 83 ms")).toBe(true);
  expect(app.shows("Delivery · Not delivered")).toBe(true);
  tasks = [];
  await app.host.send("aleph.event", { topic: "heartbeat.task.changed", data: { task_id: task.id } });
  await app.waitFor("No Heartbeat tasks.");
  expect(app.shows("Probe unavailable")).toBe(false);
  expect(rpcCalls(app, "heartbeat.runs")).toBe(1);
});

test("Overview plots only actual scheduled runs from oldest to newest", async () => {
  const app = await openPanel({ host: { handlers: gateway({
    "cron.list": () => ({ jobs: [{ id: "review", name: "Review" }, { id: "empty", name: "Empty" }] }),
    "cron.runs": (params) => ({ runs: (params as { job_id: string }).job_id === "review" ? [
      { id: "newer", status: "ok", started_at: 2 },
      { id: "older", status: "failed", started_at: 1 },
    ] : [] }),
  }) } });
  await app.waitFor("label:Review, oldest to newest: failed, ok");
  await app.waitFor("No recent runs");
  expect(rpcParams(app, "cron.runs")).toEqual([
    { job_id: "review", limit: 12 }, { job_id: "empty", limit: 12 },
  ]);
});

test("Dashboard Cron pulse keeps partial results and job state", async () => {
  const app = await openPanel({ host: { handlers: gateway({
    "cron.list": () => ({ jobs: [
      { id: "nightly", name: "Nightly", enabled: true, consecutive_errors: 2 },
      { id: "paused", name: "Paused", enabled: false },
      { id: "legacy", name: "Legacy" },
    ] }),
    "cron.runs": (params) => {
      const { job_id } = params as { job_id: string };
      if (job_id === "nightly") return { runs: [{ id: "failed", status: "error", started_at: 1000, duration_ms: 12, error: "Fixture Job Failure" }] };
      if (job_id === "paused") return new FixtureRefusal("Permission denied");
      return { runs: [] };
    },
  }) } });
  await app.waitFor("Nightly · Enabled");
  await app.waitFor("2 consecutive failures");
  await app.waitFor("Paused · Disabled");
  await app.waitFor("Scheduled jobs require administrator permission.");
  await app.waitFor("Legacy");
  await app.waitFor("No recent runs");
  await app.press("label:Nightly, oldest to newest: error");
  await app.waitFor("12 ms");
  await app.waitFor("Fixture Job Failure");
  await app.press("label:Nightly, oldest to newest: error");
  expect(app.shows("Fixture Job Failure")).toBe(false);
});

test("Overview localizes system metrics and scheduled activity", async () => {
  const app = await openPanel({ locale: "zh-CN", host: { handlers: gateway({
    "general_config.get": () => ({ language: "zh-CN" }),
    "cron.list": () => ({ jobs: [{ id: "review", name: "Review" }] }),
    "cron.runs": () => ({ runs: [{ id: "recent", status: "ok", started_at: 2 }] }),
  }) } });
  await app.waitFor("网关系统");
  await app.waitFor("定时任务活动");
  await app.waitFor("label:Review，从旧到新：成功");
  await app.press("label:计划任务");
  await app.waitFor("label:Session wakeups tab");
});

test("Overview shows recent Gateway activity only for the current visit", async () => {
  const app = await openPanel({ host: { handlers: gateway() } });
  await app.waitFor("No recent activity");
  await app.host.send("aleph.event", { topic: "stream.response_chunk", data: { text: "Fixture stream data" } });
  expect(app.shows("No recent activity")).toBe(true);
  await app.host.send("aleph.event", { topic: "projects.changed", data: { project_id: "fixture-private-id" } });
  await app.waitFor("Project updated");
  expect(app.shows("fixture-private-id")).toBe(false);
  await app.press("label:Open scheduled jobs");
  await app.waitFor("Session wakeups tab");
  await app.host.send("aleph.event", { topic: "projects.changed", data: {} });
  await openModuleTab(app, "Dashboard");
  await app.waitFor("No recent activity");
  expect(app.shows("Project updated")).toBe(false);
});

test("Scheduled jobs shows scoped history and confirms status changes through Core", async () => {
  const job = { id: "job-qa", name: "Release notes", enabled: false, parked: false,
    schedule_kind: { kind: "every", every_ms: 60000 }, agent_id: "main",
    session_target: "isolated", prompt: "Release reminder", last_delivery_status: "not_delivered",
    failure_alert: { after: 3, cooldown_ms: 90000, target: { kind: "Webhook", url: "https://example.test/private" } } };
  const changes: unknown[] = [];
  let deleted = false;
  const app = await openPanel({ host: { handlers: gateway({
    "cron.list": () => ({ jobs: deleted ? [] : [{ ...job }] }),
    "cron.toggle": (params) => {
      changes.push(params);
      const { job_id, enabled } = params as { job_id: string; enabled: boolean };
      if (enabled) job.enabled = true;
      return { job_id, enabled };
    },
    "cron.run": (params) => {
      expect(params).toEqual({ job_id: job.id });
      return { triggered: job.id, status: "queued" };
    },
    "cron.delete": (params) => {
      expect(params).toEqual({ job_id: job.id });
      deleted = true;
      return { deleted: job.id };
    },
    "cron.runs": (params) => {
      expect(params).toEqual({ job_id: job.id, limit: 20 });
      return { runs: [{ id: "run-qa", status: "ok", started_at: 1700000000000, duration_ms: 23,
        delivery_status: "NotRequested" }] };
    },
  }) } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Open scheduled jobs");
  await app.waitFor("Release notes · Disabled");
  const previousRunReads = rpcCalls(app, "cron.runs");
  await app.press("label:Open scheduled job Release notes");
  await app.waitFor("Schedule · Every 60 seconds");
  await app.waitFor("Last delivery · Not delivered");
  await app.waitFor("Failure alert · After 3 consecutive failures");
  await app.waitFor("Cooldown · 90 seconds");
  await app.waitFor("Alert target · Webhook");
  expect(app.shows("text:https://example.test/private")).toBe(false);
  await app.waitFor("Delivery · Not requested");
  await app.waitFor("text:✓");
  await app.waitFor("23 ms");
  expect(rpcCalls(app, "cron.runs")).toBe(previousRunReads + 1);
  await app.press("Enable scheduled job");
  await app.waitFor("Job status · Enabled");
  await app.press("Disable scheduled job");
  await app.waitFor("The requested job status could not be confirmed.");
  expect(app.shows("Job status · Enabled")).toBe(true);
  expect(changes).toEqual([{ job_id: job.id, enabled: true }, { job_id: job.id, enabled: false }]);
  await app.waitFor("Release notes · Enabled");
  expect(app.shows("23 ms")).toBe(true);
  await app.press("Run scheduled job now");
  await app.waitFor("Run queued. Check Recent runs for its result.");
  expect(rpcCalls(app, "cron.run")).toBe(1);
  await app.press("Delete scheduled job");
  await app.waitFor("Delete Release notes?");
  await app.press("Cancel deletion");
  expect(rpcCalls(app, "cron.delete")).toBe(0);
  await app.press("Delete scheduled job");
  await app.press("Confirm job deletion");
  await app.waitFor("Scheduled job deleted.");
  await app.waitFor("No scheduled jobs.");
});

test("Scheduled job notifications refresh the current job and defer reads while editing", async () => {
  const job = { id: "cron-live", name: "Original reminder", enabled: false, parked: false,
    schedule_kind: { kind: "every", every_ms: 60000 }, agent_id: "main",
    session_target: "isolated", prompt: "Reminder" };
  let durationMs = 1200;
  const app = await openPanel({ host: { handlers: gateway({
    "cron.list": () => ({ jobs: [{ ...job }] }),
    "cron.runs": () => ({ runs: [{ id: "run-qa", status: "ok", started_at: 1700000000000, duration_ms: durationMs }] }),
  }) } });
  const notify = () => app.host.send("aleph.event", { topic: "cron.job.changed", data: { job_id: job.id } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Open scheduled jobs");
  await app.waitFor("Original reminder · Disabled");
  await app.press("label:Open scheduled job Original reminder");
  await app.waitFor("1200 ms");
  const beforeManual = rpcCalls(app, "cron.list");
  durationMs = 1600;
  await app.press("Refresh scheduled jobs");
  await app.waitFor("1600 ms");
  expect(rpcCalls(app, "cron.list")).toBe(beforeManual + 1);
  durationMs = 1900;
  await notify();
  await app.waitFor("1900 ms");
  await app.press("Edit scheduled job");
  await app.waitFor("Save job changes");
  const before = rpcCalls(app, "cron.list");
  job.name = "Renamed elsewhere";
  await notify();
  await notify();
  expect(rpcCalls(app, "cron.list")).toBe(before);
  expect(app.shows("Save job changes")).toBe(true);
  await app.press("Return to scheduled jobs");
  await app.waitFor("Renamed elsewhere");
  expect(rpcCalls(app, "cron.list")).toBe(before + 1);
  job.name = "Renamed during event gap";
  await app.host.send("aleph.event", { topic: "connection.warning", data: {} });
  await app.waitFor("Renamed during event gap · Disabled");
});

test("Scheduled job selection ignores a slow history for the previous job", async () => {
  const jobs = [{ id: "first", name: "First job", enabled: true }, { id: "second", name: "Second job", enabled: true }];
  const slow = deferredReply<void>();
  const app = await openPanel({ host: { handlers: gateway({
    "cron.list": () => ({ jobs }),
    "cron.runs": async (params) => {
      const { job_id, limit } = params as { job_id: string; limit: number };
      if (limit !== 20) return { runs: [] };
      if (job_id === "first") await slow.wait();
      return { runs: [{ id: job_id, status: "error", started_at: 1700000000000, error: `${job_id} history` }] };
    },
  }) } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Open scheduled jobs");
  await app.waitFor("First job · Enabled");
  const before = rpcCalls(app, "cron.runs");
  const first = app.press("label:Open scheduled job First job");
  try {
    await slow.started;
    expect(rpcCalls(app, "cron.runs")).toBe(before + 1);
    await app.press("label:Open scheduled job Second job");
    await app.waitUntil(() => rpcCalls(app, "cron.runs") === before + 2);
    slow.resolve();
  } finally {
    slow.resolve();
    await first;
  }
  await app.waitFor("second history");
  expect(app.shows("first history")).toBe(false);
});

test("Scheduled job keeps a queue acknowledgement when readback fails", async () => {
  const job = { id: "acknowledged-job", name: "Acknowledged job", enabled: true };
  let readable = true;
  const app = await openPanel({ host: { handlers: gateway({
    "cron.list": () => readable ? { jobs: [job] } : new FixtureRefusal("Permission denied"),
    "cron.runs": () => ({ runs: [] }),
    "cron.run": () => {
      readable = false;
      return { triggered: job.id, status: "queued" };
    },
  }) } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Open scheduled jobs");
  await app.press("label:Open scheduled job Acknowledged job");
  await app.waitFor("No recorded runs.");
  await app.press("Run scheduled job now");
  await app.waitFor("Scheduled jobs require administrator permission.");
  expect(app.shows("Run queued. Check Recent runs for its result.")).toBe(true);
  expect(app.shows("Acknowledged job · Enabled")).toBe(false);
  readable = true;
  await app.press("Refresh scheduled jobs");
  await app.waitFor("Acknowledged job · Enabled");
  expect(rpcCalls(app, "cron.run")).toBe(1);
});

test("Scheduled job editor preserves a single-time schedule when only the name changes", async () => {
  const created = { id: "new-qa-job", parked: false } as Record<string, unknown>;
  const app = await openPanel({ host: { handlers: gateway({
    "cron.list": () => ({ jobs: "name" in created ? [created] : [] }),
    "cron.create": (params) => {
      const fields = params as Record<string, unknown>;
      expect(fields.schedule_kind).toEqual({ kind: "at", at: Date.parse("2030-01-13T09:30:00Z"), delete_after_run: true });
      expect(fields.enabled).toBe(false);
      Object.assign(created, fields);
      return { job: created };
    },
    "cron.runs": () => ({ runs: [] }),
    "cron.update": (params) => {
      const fields = params as Record<string, unknown>;
      if ("failure_alert" in fields) {
        expect(params).toEqual({ job_id: created.id, failure_alert: {
          after: 2, cooldown_ms: 3600000, target: { kind: "Gateway", channel: "fixture", chat_id: "room" },
        } });
        created.failure_alert = fields.failure_alert;
      } else {
        expect(params).toEqual({ job_id: created.id, name: "One time QA revised" });
        created.name = "One time QA revised";
      }
      return { job: created };
    },
  }) } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Open scheduled jobs");
  await app.waitFor("No scheduled jobs.");
  await app.press("New scheduled job");
  await app.type("label:Job name", "One time QA");
  await app.press("label:One time");
  await app.type("label:Schedule value", "2030-01-12T10:30:00+01:00");
  await app.waitFor("2030-01-12 09:30:00 UTC");
  await app.press("label:Choose one-time date and time (UTC)");
  await app.press("label:2030-01-13");
  await app.waitFor("2030-01-13 09:30:00 UTC");
  if (app.shows("label:2030-01-13")) await app.press("label:2030-01-13");
  await app.press("Create scheduled job");
  await app.waitFor("Scheduled job created.");
  await app.press("label:Open scheduled job One time QA");
  await app.waitFor("No recorded runs.");
  await app.press("Edit scheduled job");
  await app.type("label:Job name", " revised");
  await app.press("Save job changes");
  await app.waitFor("Scheduled job updated.");
  await app.waitFor("One time QA revised · Disabled");
  await app.press("label:Open scheduled job One time QA revised");
  await app.press("Edit scheduled job");
  await app.press("label:Enable failure alert");
  await app.type("label:Failure alert channel", "fixture");
  await app.type("label:Failure alert conversation", "room");
  await app.press("Save job changes");
  await app.waitFor("Scheduled job updated.");
  await app.press("label:Open scheduled job One time QA revised");
  await app.waitFor("Failure alert · After 2 consecutive failures");
});

test("session wakeups create edit pause resume stop and open", async () => {
  const requests: Record<string, unknown>[] = [];
  const rows: Record<string, unknown>[] = [];
  const sessionQueries: unknown[] = [];
  const sessions = [{ key: "s-2", label: "Release notes", message_count: 3 }];
  const app = await openPanel({ host: { handlers: gateway({
    "sessions.list": (params) => {
      if ((params as { owned_only?: boolean } | null)?.owned_only) sessionQueries.push(params);
      return { sessions: [...sessions], count: sessions.length };
    },
    "loop.list": () => ({ loops: [], rows: rows.map((row) => ({ ...row })) }),
    "loop.wakeup.manage": (params) => {
      const request = params as Record<string, unknown>;
      requests.push(request);
      const action = request.action;
      if (action === "list") {
        return { type: "rows", rows: rows.map((row) => ({ ...row })), success: true, message: "" };
      }
      const current = rows[0] ?? {};
      if (action === "start" || action === "update") {
        const trigger = request.trigger as { kind?: string; interval_ms?: number };
        const row = { key: { session_id: "s-1", instance_id: 1 }, revision: 1, prompt: request.prompt,
          status: "active", cadence: { kind: "fixed", interval_ms: 300000 }, next_wake_ms: 1700000300000,
          iterations_used: 0, max_iterations: 10, deadline_ms: null, token_budget: 1000, stop_reason: null,
          scope_id: "owner", allowed_actions: ["update", "pause", "resume", "stop"], trigger,
          cleanup_pending: false, last_wake_ms: null };
        rows.splice(0, rows.length, row);
        return { type: "row", row, success: true, message: "" };
      }
      const row = { ...current, status: action === "pause" ? "paused" : action === "resume" ? "active" : "stopped",
        allowed_actions: action === "pause" ? ["update", "resume", "stop"]
          : action === "resume" ? ["update", "pause", "stop"] : ["update"] };
      rows.splice(0, rows.length, row);
      return { type: "row", row, success: true, message: "" };
    },
  }) } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Open scheduled jobs");
  await app.press("label:Session wakeups tab");
  await app.waitFor("No session wakeups.");
  await app.waitUntil(() => sessionQueries.length === 1);
  sessions.push({ key: "s-1", label: "Release notes", message_count: 3 });
  await app.press("New session wakeup");
  await app.waitFor("Release notes · s-2");
  await app.press("label:Wakeup session Release notes · s-1");
  expect(sessionQueries).toEqual([{ owned_only: true }, { owned_only: true }]);
  await app.type("label:Session wakeup prompt", "Check the release");
  await app.press("Create session wakeup");
  await app.waitFor("Session wakeup created.");
  await app.waitFor("Release notes · s-1 · active");
  const withoutKey = () => requests.map(({ idempotency_key, ...fields }) => {
    expect(idempotency_key).toMatch(/^[0-9a-f-]{36}$/);
    return fields;
  });
  expect(withoutKey()).toContainEqual({ action: "start", session: "s-1", prompt: "Check the release",
    trigger: { kind: "fixed", interval_ms: 300000 } });
  await app.press("label:Open session wakeup Release notes · s-1");
  await app.waitFor("Status · active");
  await app.waitFor("Trigger · Fixed · every 5m");
  await app.waitFor("Target session · s-1");
  await app.waitFor("Iterations · 0 / 10");
  await app.waitFor("Token budget · 1000");
  await app.press("Pause session wakeup");
  await app.waitFor("Session wakeup paused.");
  await app.waitFor("Status · paused");
  await app.press("Resume session wakeup");
  await app.waitFor("Session wakeup resumed.");
  await app.press("Edit session wakeup");
  await app.waitFor("Save session wakeup");
  await app.type("label:Session wakeup prompt", " again");
  await app.press("Save session wakeup");
  await app.waitFor("Session wakeup updated.");
  expect(withoutKey()).toContainEqual({ action: "update", session: "s-1", prompt: "Check the release again",
    trigger: { kind: "fixed", interval_ms: 300000 }, max_iterations: 10, token_budget: 1000 });
  await app.press("label:Open session wakeup Release notes · s-1");
  await app.waitFor("Status · active");
  await app.press("Stop session wakeup");
  await app.waitFor("Session wakeup stopped.");
  await app.waitFor("Status · stopped");
  const actions = withoutKey();
  for (const action of ["pause", "resume", "stop"]) {
    expect(actions).toContainEqual({ action, session: "s-1" });
  }
  expect(new Set(requests.map((request) => request.idempotency_key)).size).toBe(requests.length);
  await app.press("Open session");
  await app.waitUntil(() => rpcParams(app, "chat.history").some((params) => params.session_key === "s-1"));
});

test("session wakeups resnapshot on commit and reconnect", async () => {
  let prompt = "Original prompt";
  let status = "active";
  const app = await openPanel({ host: { handlers: gateway({
    "loop.list": () => ({ loops: [], rows: [{ key: { session_id: "s-1", instance_id: 1 }, revision: 1, prompt,
      status, cadence: { kind: "fixed", interval_ms: 300000 }, next_wake_ms: 1700000300000,
      allowed_actions: ["update", "pause"], trigger: { kind: "fixed", interval_ms: 300000 },
      cleanup_pending: false }] }),
    "loop.wakeup.manage": (params) => {
      const request = params as Record<string, unknown>;
      if (request.action === "list") return { type: "rows", rows: [], success: true, message: "" };
      return { type: "row", row: null, success: true, message: "" };
    },
  }) } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Open scheduled jobs");
  await app.press("label:Session wakeups tab");
  await app.waitFor("Release notes · active");
  const before = rpcCalls(app, "loop.list");
  prompt = "Prompt after commit";
  status = "paused";
  await app.host.send("aleph.event", { topic: "loop.wakeup.changed", data: { scope_id: "owner" } });
  await app.waitFor("Release notes · paused");
  expect(rpcCalls(app, "loop.list")).toBe(before + 1);
  await app.host.send("aleph.connection", { state: "unavailable", endpoint: ENDPOINT, subject: null, pairing: true });
  await app.host.send("aleph.connection", CONNECTED);
  await app.waitFor("Gateway: healthy");
  await app.press("label:Open scheduled jobs");
  await app.press("label:Session wakeups tab");
  await app.waitFor("Release notes · paused");
  expect(rpcCalls(app, "loop.list")).toBeGreaterThan(before + 1);
});

test("Dashboard subagents refreshes the scoped tree after an event or live gap", async () => {
  const root = {
    node_id: "root", parent_id: null, task: "Inspect primary session", root_session: "agent:main:qa",
    lifecycle: "running", tool_count: 0, started_at_ms: 1, elapsed_ms: 0, depth: 1, model: null, last_tool: null,
  };
  const child = { ...root, node_id: "child", parent_id: root.node_id, task: "Check nested work", started_at_ms: 2, depth: 2, lifecycle: "failed" };
  const completed = { ...root, node_id: "completed", task: "Archive reports", lifecycle: "completed", tool_count: 5 };
  let nodes = [child, root, completed];
  const app = await openPanel({ host: { handlers: gateway({
    "subagent.tree": (params) => {
      expect(params).toEqual({});
      return { nodes };
    },
  }) } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Open subagents");
  await app.waitFor("Check nested work");
  // A session missing from `sessions.list` keeps its key as the group's name.
  expect(app.shows("text:agent:main:qa")).toBe(true);
  const displayed = app.texts();
  expect(displayed.indexOf(root.task)).toBeLessThan(displayed.indexOf(child.task));
  expect(displayed.indexOf(root.task)).toBeLessThan(displayed.indexOf(completed.task));
  await app.press("Failed");
  await app.waitFor(child.task);
  expect(app.shows(root.task)).toBe(true);
  expect(app.shows(completed.task)).toBe(false);
  await app.press("Leaves");
  await app.waitFor(completed.task);
  expect(app.shows(root.task)).toBe(false);
  await app.press("All subagents");
  await app.press("Tool calls");
  expect(app.texts().indexOf(completed.task)).toBeLessThan(app.texts().indexOf(root.task));
  expect(rpcCalls(app, "subagent.tree")).toBe(1);
  nodes = [root, { ...child, lifecycle: "completed", tool_count: 2 }];
  await app.host.send("aleph.event", { topic: "run.subagent_tree", data: {} });
  await app.waitFor("completed · 2 tool calls");
  nodes = [];
  await app.host.send("aleph.event", { topic: "connection.warning", data: {} });
  await app.waitFor("No subagents in visible sessions.");
  expect(app.shows(root.task)).toBe(false);
  expect(rpcCalls(app, "subagent.tree")).toBe(3);
});

test("Dashboard subagents summarize authorized nodes independently of the filter", async () => {
  const root = { node_id: "root", task: "Investigate latency", root_session: "session-a",
    lifecycle: "running", tool_count: 3, started_at_ms: 1, elapsed_ms: 1000, depth: 1 };
  const child = { ...root, node_id: "child", parent_id: root.node_id, lifecycle: "failed",
    task: "Inspect traces", depth: 2, tool_count: 1, elapsed_ms: 1000 };
  const separate = { ...root, node_id: "separate", task: "Review build", root_session: "session-b", tool_count: 8 };
  let nodes = [root, child, separate];
  const app = await openPanel({ host: { handlers: gateway({
    "subagent.tree": () => ({ nodes }),
  }) } });
  await app.press("label:Open subagents");
  await app.waitFor("All visible sessions");
  const globalSummary = "3 agents · 2 active · 12 tool calls · max depth 2";
  await app.waitFor(globalSummary);
  await app.waitFor("label:Agent depth distribution");
  await app.waitFor("2 agents · 1 active · 4 tool calls · max depth 2");
  await app.waitFor("1 agent · 1 active · 8 tool calls · max depth 1");
  await app.press("Failed");
  await app.waitFor("2 agents · 1 active · 4 tool calls · max depth 2");
  expect(app.shows(globalSummary)).toBe(true);
  expect(app.shows("Review build")).toBe(false);
  await app.press("label:Show subagent details · Investigate latency");
  await app.waitFor("Branch activity · 2.00 tool calls/s");
  nodes = [];
  await app.host.send("aleph.event", { topic: "run.subagent_tree", data: {} });
  await app.waitFor("No subagents match this filter.");
});

test("Dashboard subagents read transcripts only on explicit activation and show the Core's authorization result", async () => {
  const root = { node_id: "root", task: "Inspect primary session", root_session: "agent:main:qa",
    child_session: "agent:main:subagent:qa", lifecycle: "completed", tool_count: 0,
    started_at_ms: 1, elapsed_ms: 60, depth: 1, total_tokens: 80 };
  let reads = 0;
  const app = await openPanel({ host: { handlers: gateway({
    "subagent.tree": () => ({ nodes: [root] }),
    "chat.history": (params) => {
      expect(params).toEqual({ session_key: root.child_session, limit: 50 });
      if (++reads > 1) return new FixtureRefusal("Forbidden");
      return { session_key: root.child_session, messages: [{ role: "assistant", content: "Scoped child reply" }] };
    },
  }) } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Open subagents");
  await app.waitFor(root.task);
  expect(reads).toBe(0);
  await app.press("label:Show subagent details · Inspect primary session");
  await app.waitFor("Open transcript");
  expect(reads).toBe(0);
  await app.press("Open transcript");
  await app.waitFor("Scoped child reply");
  await app.waitFor("80 tokens");
  await app.press("Refresh transcript");
  await app.waitFor("This account cannot read the child transcript.");
  expect(app.shows("Scoped child reply")).toBe(false);
  expect(reads).toBe(2);
});

test("Dashboard subagents show localized details in a compact window", async () => {
  const node = { node_id: "embedded", task: "Embedded inspection", root_session: "s-1", child_session: "child-1",
    lifecycle: "running", tool_count: 1, started_at_ms: 1, elapsed_ms: 1000, depth: 1 };
  const app = await openPanel({ width: 390, host: { handlers: gateway({
    "general_config.get": () => ({ language: "zh-CN" }),
    "subagent.tree": () => ({ nodes: [node] }),
  }) } });
  await app.waitFor("仪表盘菜单");
  await app.press("仪表盘菜单");
  await app.press("label:子 Agent");
  await app.waitFor(node.task);
  await app.press(`label:查看子 Agent 详情 · ${node.task}`);
  await app.waitFor("返回子 Agent 列表");
  await app.waitFor("打开会话记录");
  expect(app.shows("id:subagents-list")).toBe(false);
  expect(rpcCalls(app, "chat.history")).toBe(0);
  await app.press("返回子 Agent 列表");
  await app.waitFor(`label:查看子 Agent 详情 · ${node.task}`);
});

test("Dashboard subagents open Sessions with the subagents' conversation selected", async () => {
  const node = {
    node_id: "root", parent_id: null, task: "Draft the changelog", root_session: "s-2",
    lifecycle: "running", tool_count: 1, started_at_ms: 1, elapsed_ms: 0, depth: 1, model: null, last_tool: null,
  };
  const app = await openPanel({ host: { handlers: gateway({
    "sessions.list": () => ({ sessions: [
      { key: "s-1", label: "Release notes", message_count: 3 },
      { key: "s-2", label: "Build notes", message_count: 5 },
    ], count: 2 }),
    "subagent.tree": () => ({ nodes: [node] }),
  }) } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Open subagents");
  await app.waitFor(node.task);
  await app.waitFor("Build notes");
  expect(app.shows("s-2")).toBe(false);
  await app.press("label:Show Build notes in Sessions");
  await app.waitFor("label:Open chat Build notes");
  expect(app.accessibility("label:Open chat Build notes")?.selected).toBe(true);
  expect(app.accessibility("label:Open chat Release notes")?.selected).toBe(false);
});

test("Dashboard subagents show the new title of a conversation renamed in Chat", async () => {
  const node = {
    node_id: "root", parent_id: null, task: "Draft the changelog", root_session: "s-2",
    lifecycle: "running", tool_count: 1, started_at_ms: 1, elapsed_ms: 0, depth: 1, model: null, last_tool: null,
  };
  const sessions: { key: string; label: string; topic?: string; message_count: number }[] = [
    { key: "s-1", label: "Release notes", message_count: 3 },
    { key: "s-2", label: "Build notes", message_count: 5 },
  ];
  const app = await openPanel({ host: { handlers: gateway({
    "sessions.list": () => ({ sessions: sessions.map((row) => ({ ...row })), count: sessions.length }),
    "sessions.set_topic": (params) => {
      const { session_key, topic } = params as { session_key: string; topic: string };
      const row = sessions.find((candidate) => candidate.key === session_key);
      if (row) row.topic = topic;
      return { ok: true };
    },
    "subagent.tree": () => ({ nodes: [node] }),
  }) } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Open subagents");
  await app.waitFor("label:Show Build notes in Sessions");
  await app.press("label:Show Build notes in Sessions");
  await app.waitFor("label:Open chat Build notes");
  await app.press("label:Open chat Build notes");
  await app.press("label:Rename Build notes");
  await app.clear("label:Conversation title");
  await app.type("label:Conversation title", "Ship notes");
  await app.press("Save conversation title");
  await app.waitFor("label:Open chat Ship notes");
  await openModuleTab(app, "Sessions");
  await app.waitFor("label:Open chat Ship notes");
  await openModuleTab(app, "Dashboard");
  await app.press("label:Open subagents");
  await app.waitFor("label:Show Ship notes in Sessions");
  expect(app.shows("Build notes")).toBe(false);
});

test("Dashboard subagents follow a rename made in another window while open", async () => {
  const node = {
    node_id: "root", parent_id: null, task: "Draft the changelog", root_session: "s-2",
    lifecycle: "running", tool_count: 1, started_at_ms: 1, elapsed_ms: 0, depth: 1, model: null, last_tool: null,
  };
  const sessions: { key: string; label: string; topic?: string; message_count: number }[] = [
    { key: "s-1", label: "Release notes", message_count: 3 },
    { key: "s-2", label: "Build notes", message_count: 5 },
  ];
  const app = await openPanel({ host: { handlers: gateway({
    "sessions.list": () => ({ sessions: sessions.map((row) => ({ ...row })), count: sessions.length }),
    "subagent.tree": () => ({ nodes: [node] }),
  }) } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Open subagents");
  await app.waitFor("label:Show Build notes in Sessions");
  const listReads = rpcCalls(app, "sessions.list");

  // A turn finishing, or a change to a conversation not shown here, renames nothing.
  await app.host.send("aleph.event", { topic: "stream.session_updated",
    data: { type: "session_updated", session_key: "s-2", origin_channel: "gui:chat", origin_run_id: "r-1" } });
  await app.host.send("aleph.event", { topic: "stream.session_updated",
    data: { type: "session_updated", session_key: "s-1" } });
  expect(rpcCalls(app, "sessions.list")).toBe(listReads);

  // Another window renames the subagents' conversation; the Gateway announces it.
  sessions[1].topic = "Ship notes";
  await app.host.send("aleph.event", { topic: "stream.session_updated",
    data: { type: "session_updated", session_key: "s-2" } });
  await app.waitFor("label:Show Ship notes in Sessions");
  expect(app.shows("Build notes")).toBe(false);

  // Deleted there too: the group falls back to its key instead of a stale title.
  sessions.splice(1, 1);
  await app.host.send("aleph.event", { topic: "stream.session_updated",
    data: { type: "session_updated", session_key: "s-2" } });
  await app.waitFor("label:Show s-2 in Sessions");
  expect(app.shows("Ship notes")).toBe(false);
});

test("Dashboard Sessions shows and filters ordinary and team conversations together", async () => {
  const app = await openPanel({ host: { handlers: gateway({
    "teams.list": () => ({ teams: [{ id: "review", name: "Review team", status: "active" }] }),
    "teams.chat.history": () => ({ items: [] }),
  }) } });
  await openModuleTab(app, "Sessions");
  await app.waitFor("label:Open chat Release notes");
  await app.waitFor("label:Review team");
  expect(app.shows("label:Rename Release notes")).toBe(false);
  expect(app.shows("label:Delete Release notes")).toBe(false);
  expect(app.shows("label:Manage Review team")).toBe(false);
  const search = "label:Search conversations";
  await app.type(search, "review");
  await app.waitFor("No matching conversations");
  expect(app.shows("label:Review team")).toBe(true);
  await app.clear(search);
  await app.type(search, "release");
  await app.waitFor("No matching team chats");
  expect(app.shows("label:Open chat Release notes")).toBe(true);
  await app.clear(search);
  await app.type(search, "review");
  await app.press("label:Review team");
  await app.waitUntil(() => rpcCalls(app, "teams.chat.history") === 1);
  expect(rpcParams(app, "teams.chat.history")).toEqual([{ team_id: "review" }]);
});

test("Sessions follows a rename and a delete made in another window", async () => {
  const sessions: { key: string; label: string; topic?: string; message_count: number }[] = [
    { key: "s-1", label: "Release notes", message_count: 3 },
    { key: "s-2", label: "Build notes", message_count: 5 },
  ];
  const app = await openPanel({ host: { handlers: gateway({
    "sessions.list": () => ({ sessions: sessions.map((row) => ({ ...row })), count: sessions.length }),
  }) } });
  await app.waitFor("Gateway: healthy");
  await openModuleTab(app, "Sessions");
  await app.waitFor("label:Open chat Build notes");
  const listReads = rpcCalls(app, "sessions.list");

  // A settled turn refreshes activity for the listed conversation only.
  sessions[1].message_count = 6;
  await app.host.send("aleph.event", { topic: "stream.session_updated",
    data: { type: "session_updated", session_key: "s-2", origin_channel: "gui:chat", origin_run_id: "r-1" } });
  await app.waitFor("6 messages");
  await app.host.send("aleph.event", { topic: "stream.session_updated",
    data: { type: "session_updated", session_key: "s-9" } });
  expect(rpcCalls(app, "sessions.list")).toBe(listReads + 1);

  // Another window renames it; the Gateway announces it.
  sessions[1].topic = "Ship notes";
  await app.host.send("aleph.event", { topic: "stream.session_updated",
    data: { type: "session_updated", session_key: "s-2" } });
  await app.waitFor("label:Open chat Ship notes");
  expect(app.shows("Build notes")).toBe(false);

  // The directory reflects external deletions without offering editing controls.
  expect(app.shows("label:Rename Ship notes")).toBe(false);
  sessions.splice(1, 1);
  await app.host.send("aleph.event", { topic: "stream.session_updated",
    data: { type: "session_updated", session_key: "s-2" } });
  await app.waitUntil(() => !app.shows("label:Open chat Ship notes"));
  expect(app.shows("label:Conversation title")).toBe(false);
  expect(app.shows("label:Open chat Release notes")).toBe(true);
});

test("Dashboard usage refreshes Core metrics and clears unavailable rows", async () => {
  let laneReads = 0;
  let runReads = 0;
  const app = await openPanel({ host: { handlers: gateway({
    "gateway.metrics.lanes": () => ({ lanes: laneReads++ === 0
      ? [{ lane: "query", shared_available: 5, shared_total: 8, desktop_available: 1, desktop_total: 2 }]
      : undefined }),
    "gateway.metrics.run_concurrency": () => ({
      run_concurrency: { global_in_use: ++runReads === 3 ? 0 : runReads,
        global_total: runReads === 3 ? 0 : 4, per_agent_cap: 2, waiting: 1 },
      busy_queue: { total_waiting: 3, per_session: [{ session_key: "agent:main:main:s1", depth: 3 }] },
    }),
  }) } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Open usage");
  await app.waitFor("1 / 4 slots in use");
  await app.waitFor("Shared · 3 / 8");
  await app.waitFor("Desktop reserve · 1 / 2");
  await app.waitFor("text:agent:main:main:s1 · 3 waiting");
  await app.press("Refresh usage");
  await app.waitFor("2 / 4 slots in use");
  await app.waitFor("Lane metrics are unavailable.");
  expect(app.shows("Shared · 3 / 8")).toBe(false);
  await app.press("Refresh usage");
  await app.waitFor("This Gateway does not report run-slot limits.");
  expect(app.shows("0 / 0 slots in use")).toBe(false);
  expect(app.shows("Queued messages · 3")).toBe(true);
});

test("Dashboard usage coalesces run updates without reloading teams", async () => {
  let reads = 0;
  const held = deferredReply<void>();
  const app = await openPanel({ host: { handlers: gateway({
    "gateway.metrics.run_concurrency": async () => {
      const slots = ++reads;
      if (slots === 2) await held.wait();
      return { run_concurrency: { global_in_use: slots, global_total: 4, per_agent_cap: 2, waiting: 0 } };
    },
    "teams.list": () => ({ teams: [{ id: "review", name: "Review team" }] }),
    "teams.usage": () => new FixtureRefusal("Fixture account cannot read team usage"),
  }) } });
  await app.press("label:Open usage");
  await app.waitFor("1 / 4 slots in use");
  await app.waitFor("Team usage is unavailable.");
  const teamReads = rpcCalls(app, "teams.list");
  const usageReads = rpcCalls(app, "teams.usage");
  const send = (topic: string) => app.host.send("aleph.event", { topic, data: { run_id: "fixture-run" } });
  const accepted = send("stream.run_accepted");
  try {
    await held.started;
    expect(reads >= 2).toBe(true);
    await send("stream.run_complete");
    await send("stream.run_error");
    expect(reads).toBe(2);
  } finally {
    held.resolve();
    await accepted;
  }
  await app.waitFor("3 / 4 slots in use");
  expect(reads).toBe(3);
  expect(app.shows("No runs in flight.")).toBe(false);
  expect(app.shows("Per-agent run slots")).toBe(false);
  expect(rpcCalls(app, "teams.list")).toBe(teamReads);
  expect(rpcCalls(app, "teams.usage")).toBe(usageReads);
});

test("Dashboard manual usage refresh waits for its queued slot read", async () => {
  let slotReads = 0;
  let laneReads = 0;
  const held = deferredReply<void>();
  const app = await openPanel({ host: { handlers: gateway({
    "gateway.metrics.run_concurrency": async () => {
      const slots = ++slotReads;
      if (slots === 2) await held.wait();
      return { run_concurrency: { global_in_use: slots, global_total: 4, per_agent_cap: 2, waiting: 0 } };
    },
    "gateway.metrics.lanes": () => ({
      lanes: [{ lane: "query", shared_total: 4, shared_available: 4 - ++laneReads }],
    }),
  }) } });
  await app.press("label:Open usage");
  await app.waitFor("1 / 4 slots in use");
  await app.waitFor("Shared · 1 / 4");
  const notification = app.host.send("aleph.event", { topic: "stream.run_accepted", data: { run_id: "fixture-run" } });
  try {
    await held.started;
    expect(slotReads).toBe(2);
    await app.press("Refresh usage");
    await app.waitFor("Shared · 2 / 4");
    await app.waitFor("Checking usage…");
    expect(slotReads).toBe(2);
  } finally {
    held.resolve();
    await notification;
  }
  await app.waitFor("3 / 4 slots in use");
  expect(slotReads).toBe(3);
});

const queuedSessions = (perSession: { session_key: string; depth: number }[], sessions = [
  { key: "s-1", label: "Release notes", message_count: 3 },
  { key: "s-2", label: "Build notes", message_count: 5 },
]) => gateway({
  "sessions.list": () => ({ sessions, count: sessions.length }),
  "gateway.metrics.run_concurrency": () => ({
    run_concurrency: { global_in_use: 1, global_total: 4, per_agent_cap: 2, waiting: 0 },
    busy_queue: { total_waiting: perSession.length, per_session: perSession },
  }),
});

test("Dashboard usage opens Sessions with the queued conversation selected once", async () => {
  const app = await openPanel({ host: { handlers: queuedSessions([{ session_key: "s-2", depth: 2 }]) } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Open usage");
  await app.press("label:Show s-2 in Sessions");
  await app.waitFor("label:Open chat Build notes");
  expect(app.accessibility("label:Open chat Build notes")?.selected).toBe(true);
  expect(app.accessibility("label:Open chat Release notes")?.selected).toBe(false);
  // Opening Sessions again from the sidebar starts without the handed-over selection.
  await openModuleTab(app, "Dashboard");
  await openModuleTab(app, "Sessions");
  await app.waitFor("label:Open chat Build notes");
  expect(app.accessibility("label:Open chat Build notes")?.selected).toBe(false);
});

test("Dashboard usage scrolls a long Sessions list to the queued conversation", async () => {
  const many = Array.from({ length: 60 }, (_, index) => ({ key: `s-${index + 1}`, label: `Notes ${index + 1}`, message_count: 1 }));
  const app = await openPanel({ host: { handlers: queuedSessions([{ session_key: "s-55", depth: 1 }], many) } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Open usage");
  await app.press("label:Show s-55 in Sessions");
  await app.waitFor("label:Open chat Notes 55");
  const row = app.layout("label:Open chat Notes 55");
  expect(row?.hidden).toBe(false);
  expect(row?.clipped).toBe(false);
  expect(app.accessibility("label:Open chat Notes 55")?.selected).toBe(true);
});

test("Dashboard usage says when a queued conversation is not in Sessions", async () => {
  const app = await openPanel({ host: { handlers: queuedSessions([{ session_key: "s-gone", depth: 1 }]) } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Open usage");
  await app.press("label:Show s-gone in Sessions");
  await app.waitFor("That conversation is no longer in your sessions.");
  expect(app.accessibility("label:Open chat Release notes")?.selected).toBe(false);
});

test("Dashboard team usage follows the selected team and clears withdrawn rows", async () => {
  let visible = true;
  const totals = { call_count: 1, input_tokens: 382, output_tokens: 176, cache_read_tokens: 7,
    cache_creation_tokens: 2, reasoning_tokens: 19, cache_hit_ratio: 0.018 };
  const app = await openPanel({ host: { handlers: gateway({
    "teams.list": () => ({ teams: visible ? [{ id: "one", name: "Editing" }, { id: "two", name: "Review" }] : [] }),
    "teams.usage": (params) => {
      const { team_id } = params as { team_id: string };
      return { team_id, member_count: 1, total: totals, per_agent: [{ ...totals, agent_id: `agent-${team_id}` }] };
    },
  }) } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Open usage");
  await app.waitFor("agent-one");
  await app.waitFor("Input · 382 (65%)");
  await app.press("label:Team");
  await app.press("Review");
  await app.waitFor("agent-two");
  expect(app.shows("agent-one")).toBe(false);
  visible = false;
  await app.press("Refresh usage");
  await app.waitFor("No visible teams.");
  expect(app.shows("agent-two")).toBe(false);
  expect(rpcParams(app, "teams.usage").map((params) => params.team_id)).toEqual(["one", "two"]);
});

test("Dashboard team runs uses Core totals and ignores an out-of-order time filter", async () => {
  const counts = { call_count: 2, input_tokens: 50, output_tokens: 30, cache_read_tokens: 20,
    cache_creation_tokens: 0, reasoning_tokens: 15, cache_hit_ratio: 0 };
  const report = (team_id: string, tag: string) => ({ team_id, mode: "team_runs", member_count: 1,
    total: { ...counts, context_tokens: 100, cache_reported_calls: 1,
      cost: { usd: 0, complete_calls: 1, partial_calls: 0, unpriced_calls: 1,
        rate_basis: { configured: 1, direct: 0, vendor_inferred: 0 } } },
    per_agent: [{ ...counts, agent_id: tag }],
    by_model: [{ provider: "openai", dispatched_model: "gpt-4o", reported_model: "gpt-4o-2024-08-06",
      totals: { ...counts, context_tokens: 100, cost: { complete_calls: 0, partial_calls: 0, unpriced_calls: 1 } } }],
  });
  const sevenDays = deferredReply<void>();
  const app = await openPanel({ platform: "web", width: 390, host: { handlers: {
    ...gateway({
      "teams.list": () => ({ teams: [{ id: "ops", name: "Operations" }] }),
      "teams.usage": async (params) => {
        const { team_id, mode, since, until } = params as { team_id: string; mode?: string; since?: number; until?: number };
        if (!mode) return { team_id, total: counts, member_count: 1, per_agent: [{ ...counts, agent_id: "roster" }] };
        if (since === undefined || until === undefined) return report(team_id, "all-runs");
        if (until - since === 7 * 86400) {
          await sevenDays.wait();
          return report(team_id, "seven-day-runs");
        }
        return report(team_id, "thirty-day-runs");
      },
    }),
    "aleph.initialRoute": () => ({ section: "dashboard" }),
  } } });
  await app.press("label:Open usage");
  await app.waitFor("roster");
  await app.press("label:Usage scope");
  await app.press("Team runs");
  await app.waitFor("all-runs");
  expect(rpcParams(app, "teams.usage").at(-1)).toEqual({ team_id: "ops", mode: "team_runs" });
  expect(app.shows("≥ $0.00")).toBe(true);
  expect(app.shows("Estimated cost · —")).toBe(true);
  expect(app.shows("configured tariff 1")).toBe(true);
  expect(app.shows("vendor reference 0")).toBe(false);
  expect(app.shows("Reasoning within output · 15")).toBe(true);
  expect(app.shows("Output · 30 (30%)")).toBe(true);
  expect(app.shows("openai · gpt-4o-2024-08-06")).toBe(true);
  expect(app.shows("Reported model")).toBe(true);
  expect(app.shows("Dispatched model · gpt-4o")).toBe(true);
  const slotReads = rpcCalls(app, "gateway.metrics.run_concurrency");
  await app.press("label:Time range");
  const previous = app.press("Last 7 days");
  try {
    await sevenDays.started;
    await app.press("label:Time range");
    await app.waitFor("Last 30 days");
    await app.press("Last 30 days");
    await app.waitFor("thirty-day-runs");
    sevenDays.resolve();
    await previous;
    expect(app.shows("seven-day-runs")).toBe(false);
    expect(rpcCalls(app, "gateway.metrics.run_concurrency")).toBe(slotReads);
    const ranges = rpcParams(app, "teams.usage").slice(-2);
    expect(ranges.map(({ since, until }) => Number(until) - Number(since))).toEqual([7 * 86400, 30 * 86400]);
  } finally {
    sevenDays.resolve();
    await previous;
  }
});

test("Dashboard usage restores lane, slot and team details in historical order", async () => {
  const totals = { call_count: 12, input_tokens: 400, output_tokens: 200, cache_read_tokens: 100,
    cache_creation_tokens: 50, reasoning_tokens: 250, cache_hit_ratio: 0.2 };
  const app = await openPanel({ host: { handlers: gateway({
    "gateway.metrics.lanes": () => ({ lanes: [
      { lane: "query", shared_total: 10, shared_available: 4 },
      { lane: "control", shared_total: 10, shared_available: 3 },
      { lane: "execute", shared_total: 10, shared_available: 1, desktop_total: 2, desktop_available: 1 },
      { lane: "empty", shared_total: 0, shared_available: 0 },
    ] }),
    "gateway.metrics.run_concurrency": () => ({
      run_concurrency: { global_total: 8, global_in_use: 3, waiting: 2, per_agent_cap: 4,
        per_agent: [{ agent_id: "active-agent", in_use: 3 }] },
    }),
    "teams.list": () => ({ teams: [{ id: "ops", name: "Operations" }] }),
    "teams.usage": () => ({ team_id: "ops", total: totals, member_count: 2,
      per_agent: [{ ...totals, agent_id: "usage-agent" }] }),
  }) } });
  await app.press("label:Open usage");
  await app.waitFor("usage-agent");
  const texts = app.texts();
  const headings = ["Gateway Lane Saturation", "Run-Slot Concurrency", "Per-Team Token Usage"];
  expect(texts.filter((text) => headings.includes(text))).toEqual(headings);
  expect(app.accessibility("label:Open usage")?.selected).toBe(true);
  for (const text of ["Usage & Saturation", "Desktop reserve · 1 / 2", "Shared · 0 / 0", "3 / 8 slots in use",
    "2 waiting for a slot", "3 / 4 slots in use", "Calls", "Input Tokens", "Output Tokens", "Members", "Cache Hit Rate",
    "20%", "Token Breakdown", "Cache Creation · 50 (5%)", "Reasoning · 250 (25%)", "Per-Agent Breakdown"]) {
    expect(app.shows(text)).toBe(true);
  }
  expect(app.accessibility("label:execute shared occupancy")?.role).toBe("progressbar");
  expect(app.accessibility("label:Reasoning share of reported token categories")?.role).toBe("progressbar");
});

test("Dashboard usage keeps compact rows readable when lane metrics are denied", async () => {
  const agent = "wide-agent-identifier-without-natural-line-breaks-0123456789";
  const zero = { call_count: 0, input_tokens: 0, output_tokens: 0, cache_read_tokens: 0,
    cache_creation_tokens: 0, reasoning_tokens: 0 };
  const app = await openPanel({ platform: "web", width: 390, host: { handlers: {
    ...gateway({
      "gateway.metrics.lanes": () => new FixtureRefusal("Admin only"),
      "gateway.metrics.run_concurrency": () => ({
        run_concurrency: { global_total: 0, global_in_use: 0, waiting: 2, per_agent_cap: 4, per_agent: [] },
      }),
      "teams.list": () => ({ teams: [{ id: "ops", name: "Operations" }] }),
      "teams.usage": () => ({ team_id: "ops", total: zero, member_count: 1, per_agent: [{ ...zero, agent_id: agent }] }),
    }),
    "aleph.initialRoute": () => ({ section: "dashboard" }),
  } } });
  await app.press("label:Open usage");
  await app.waitFor(agent);
  expect(app.shows("Lane metrics require administrator permission.")).toBe(true);
  expect(app.shows("This Gateway does not report run-slot limits.")).toBe(true);
  expect(app.shows("2 waiting for a slot")).toBe(true);
  expect(app.shows("No runs in flight.")).toBe(true);
  expect(app.shows("Reasoning · 0 (0%)")).toBe(true);
  expect(app.layout(`text:${agent}`)!.width).toBeLessThanOrEqual(390);
  await app.press("Back to Dashboard menu");
  expect(app.shows("label:Open usage")).toBe(true);
  expect(app.shows(agent)).toBe(false);
});

test("Dashboard usage ignores a team's delayed response after switching or leaving", async () => {
  const zero = { call_count: 0, input_tokens: 0, output_tokens: 0, cache_read_tokens: 0,
    cache_creation_tokens: 0, reasoning_tokens: 0 };
  const held = [deferredReply<void>(), deferredReply<void>()];
  let oldRead = 0;
  const app = await openPanel({ host: { handlers: gateway({
    "teams.list": () => ({ teams: [{ id: "old", name: "Editing" }, { id: "new", name: "Review" }] }),
    "teams.usage": async (params) => {
      const { team_id } = params as { team_id: string };
      const read = team_id === "old" ? ++oldRead : 0;
      if (read === 1 || read === 2) await held[read - 1].wait();
      return { team_id, total: zero, member_count: 1,
        per_agent: [{ ...zero, agent_id: read ? `old-read-${read}` : "new-team-agent" }] };
    },
  }) } });
  const actions = [app.press("label:Open usage")];
  try {
    await held[0].started;
    await app.press("label:Team");
    await app.waitFor("Review");
    await app.press("Review");
    await app.waitFor("new-team-agent");
    held[0].resolve();
    await Promise.all(actions);
    expect(app.shows("old-read-1")).toBe(false);

    await app.press("label:Open overview home");
    actions.push(app.press("label:Open usage"));
    await held[1].started;
    await app.press("label:Open overview home");
    await app.waitFor("Gateway: healthy");
    await app.press("label:Open usage");
    await app.waitFor("old-read-3");
    held[1].resolve();
    await Promise.all(actions);
    expect(app.shows("old-read-2")).toBe(false);
    expect(app.shows("old-read-3")).toBe(true);
  } finally {
    for (const reply of held) reply.resolve();
    await Promise.allSettled(actions);
  }
});

test("the compact Overview home bookmark survives a Web reconnect", async () => {
  let routeReads = 0;
  const app = await openPanel({ platform: "web", width: 390, host: { handlers: {
    ...gateway(),
    "aleph.initialRoute": () => { routeReads++; return { section: "overview" }; },
  } } });
  await app.waitFor("Gateway: healthy");
  await app.press("Reconnect Gateway");
  await app.host.send("aleph.connection", { ...CONNECTED, state: "connecting" });
  await app.host.send("aleph.connection", CONNECTED);
  await app.waitFor("Gateway: healthy");
  await app.waitFor("Dashboard menu");
  expect(routeReads).toBe(2);
});

test("the Overview rail counts distinct failing trace runs and clears when opened", async () => {
  const app = await openPanel({ host: { handlers: gateway() } });
  await app.waitFor("Gateway: healthy");
  const ended = (run_id: string, outcome: string) => app.host.send("aleph.event", {
    topic: "stream.agent_trace", data: { run_id, seq: 12, event: { kind: "session_completed", outcome } },
  });
  await ended("one", "failed");
  await ended("one", "failed");
  await ended("two", "hit_limit");
  await ended("three", "completed");
  await app.waitFor("text:2");
  await app.press("label:Open Agent Trace");
  await app.waitFor("Waiting for agent trace events…");
  expect(app.shows("text:2")).toBe(false);
});

test("an ordinary Web entry preserves the saved active tab", async () => {
  const notes = { plugin_id: "community.fixture", tab_id: "notes" };
  const stored = JSON.stringify({
    version: 1,
    order: [notes],
    hidden: [],
    active: notes,
  });
  const app = await openPanel({ platform: "web", storage: { [LAYOUT_KEY]: stored }, host: { handlers: {
    ...gateway(),
    "aleph.initialRoute": () => null,
    "aleph.navigate": () => ({ result: null }),
  } } });
  await app.waitFor("Loading Notes…");
  expect(app.texts()).not.toContain("Gateway: healthy");
  await app.host.send("aleph.route.changed", null);
  expect(app.texts()).toContain("Loading Notes…");
  expect(app.texts()).not.toContain("Gateway: healthy");
});

test("Web restores the first available tab after retiring the Capabilities tab", async () => {
  const retired = { plugin_id: "aleph", tab_id: "capabilities" };
  const stored = JSON.stringify({ version: 1, order: [retired], hidden: [], active: retired });
  const app = await openPanel({ platform: "web", storage: { [LAYOUT_KEY]: stored }, host: { handlers: gateway() } });
  await app.waitFor("Gateway: healthy");
  expect(app.shows("label:Open Capabilities")).toBe(false);
  await app.press("label:Settings");
  await app.press("label:Settings page: Tab layout");
  await app.waitFor("label:Hide Chat");
  expect(app.shows("text:aleph:capabilities")).toBe(false);
  expect(app.shows("label:Hide Capabilities")).toBe(false);
  expect(app.shows("label:Hide Sessions")).toBe(false);
});

test("layout round-trips through storage", async () => {
  const first = await openPanel({ host: { handlers: gateway() } });
  await first.waitFor("Gateway: healthy");
  await first.press("label:Settings");
  await first.press("label:Settings page: Tab layout");
  await first.press("label:Move Chat up");
  await first.press("label:Hide Notes");
  await first.waitFor("Tab layout saved");
  const saved = (await first.storage())[LAYOUT_KEY];
  expect(JSON.parse(saved).order.slice(0, 2)).toEqual([
    { plugin_id: "aleph", tab_id: "chat" },
    { plugin_id: "aleph", tab_id: "overview" },
  ]);
  first.dispose();

  const second = await openPanel({ host: { handlers: gateway() }, storage: { [LAYOUT_KEY]: saved } });
  await second.waitFor("Gateway: healthy");
  await second.press("label:Chat tools and pages");
  await second.waitFor("label:More: Chat");
  expect(second.count("label:More: Notes")).toBe(0);
  expect((await second.storage())[LAYOUT_KEY]).toBe(saved);
});

test("a failed native layout save survives reconnect and can be retried", async () => {
  let disk = OVERVIEW_LAYOUT;
  let fail = false;
  const connected = { ...CONNECTED, durable_layout_storage: true } as const;
  const app = await openPanel({ host: { handlers: {
    ...gateway(),
    "aleph.connection": () => connected,
    "aleph.layout.read": () => disk,
    "aleph.layout.write": (request: { key: string; value: string }) => {
      expect(request.key).toBe(LAYOUT_KEY);
      if (fail) throw new Error("Disk is full");
      disk = request.value;
      return null;
    },
  } } });
  await app.waitFor("Gateway: healthy");
  const enterEditor = async () => {
    await app.press("label:Settings");
    await app.press("label:Settings page: Tab layout");
  };
  await enterEditor();
  fail = true;
  await app.press("label:Hide Chat");
  await app.waitFor("Retry saving tab layout");
  expect(JSON.parse(disk).hidden).toEqual([]);
  await app.host.send("aleph.connection", { ...connected, state: "disconnected" });
  await app.host.send("aleph.connection", connected);
  await app.waitFor("Gateway: healthy");
  await enterEditor();
  await app.waitFor("label:Show Chat");
  fail = false;
  await app.press("Retry saving tab layout");
  await app.waitFor("Tab layout saved");
  expect(JSON.parse(disk).hidden).toEqual([{ plugin_id: "aleph", tab_id: "chat" }]);
});

test("a Dashboard bookmark repairs a corrupt layout even when Overview is already active", async () => {
  const app = await openPanel({ platform: "web", storage: { [LAYOUT_KEY]: "broken" }, host: { handlers: {
    ...gateway(),
    "aleph.initialRoute": () => ({ section: "overview" }),
  } } });
  await app.waitFor("Gateway: healthy");
  const repaired = JSON.parse((await app.storage())[LAYOUT_KEY]);
  expect(repaired.active).toEqual({ plugin_id: "aleph", tab_id: "overview" });
});

test("a settings bookmark uses the connected Gateway language", async () => {
  const app = await openPanel({ platform: "web", host: { handlers: {
    ...gateway({ "general_config.get": () => ({ language: "zh-CN" }) }),
    "aleph.initialRoute": () => ({ settings: "menu" }),
  } } });
  await app.waitFor("调整切换器中的页签显隐和顺序。");
  expect(rpcCalls(app, "general_config.get")).toBe(1);
});

test("a stored tab the gateway no longer offers renders unavailable", async () => {
  const stored = JSON.stringify({
    version: 1,
    order: [{ plugin_id: "gone.plugin", tab_id: "old" }],
    hidden: [],
    active: null,
  });
  const app = await openPanel({ host: { handlers: gateway() }, storage: { [LAYOUT_KEY]: stored } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Chat tools and pages");
  await app.waitFor("gone.plugin:old · unavailable");
  expect(app.count("label:More: gone.plugin:old")).toBe(0);
});

test("Web opens a DOM-ABI community tab in its isolated frame", async () => {
  const app = await openPanel({ platform: "web", host: { handlers: gateway() } });
  await openModuleTab(app, "Notes");
  await app.waitFor("Loading Notes…");
});

test("Desktop keeps native Browser and paired browser Panel navigation on the same connection", async () => {
  const app = await openPanel({ host: { handlers: {
    ...gateway({ "browser.workspace": () => ({ type: "tabs", tabs: [] }) }),
    "aleph.connection": () => ({ ...CONNECTED, native_browser_workspace: true, browser_origin: "https://aleph.test" }),
  } } });
  await openModuleTab(app, "Chat");
  const trigger = "label:Chat tools and pages";
  const notes = "label:More: Notes";
  await app.press(trigger);
  await app.waitFor(notes);
  const footer = app.layout(trigger)!;
  const item = app.layout(notes)!;
  expect(item.y + item.height).toBeLessThanOrEqual(footer.y);
  expect(item.x).toBeGreaterThanOrEqual(footer.x);
  expect(item.x + item.width).toBeLessThanOrEqual(footer.x + footer.width);
  expect(app.shows("text:More modules")).toBe(false);
  await app.keyboard.press("escape");
  expect(app.shows(notes)).toBe(false);
  await app.press(trigger);
  await app.press(trigger);
  expect(app.shows(notes)).toBe(false);
  await app.press(trigger);
  await app.press("label:More: Alerts");
  await app.waitFor("label:Close alerts");
  expect(app.shows("label:Back to more")).toBe(false);
  await app.press("label:Close alerts");
  expect(app.shows(notes)).toBe(false);
  await app.press(trigger);
  await app.press("Browser");
  await app.waitFor("label:Browser address");
  expect(app.shows(notes)).toBe(false);
  expect(rpcParams(app, "browser.workspace")).toContainEqual({ action: "list" });
  await app.press("Back to Chat");
  await app.waitFor("label:Message");
  await app.press(trigger);
  await app.press(notes);
  await app.waitFor("Open community module in browser");
  expect(app.shows(notes)).toBe(false);
  expect(app.count("Loading Notes…")).toBe(0);
  expect(rpcCalls(app, "panel.module.get")).toBe(0);
});

test("desktop tabs keep the sidebar and switcher in place across modules", async () => {
  const app = await openPanel({ host: { handlers: gateway() }, storage: { [LAYOUT_KEY]: OVERVIEW_LAYOUT } });
  await app.waitFor("Gateway: healthy");
  await openModuleTab(app, "Chat");
  await app.waitFor("label:Message");
  const trigger = "label:Chat tools and pages";
  const sidebar = "id:desktop-chat-sidebar";
  const sidebarFrame = app.layout(sidebar);
  const footerFrame = app.layout(trigger);
  expect(sidebarFrame).toBeDefined();
  expect(footerFrame).toBeDefined();
  const main = "id:panel-main-pane";
  const mainFrame = app.layout(main);
  expect(mainFrame).toBeDefined();
  expect(app.accessibility(main)?.role).toBe("region");
  await app.press(trigger);
  await app.waitFor("label:More: Chat");
  expect(app.accessibility("label:More: Chat")?.selected).toBe(true);
  await app.keyboard.press("escape");
  await app.waitFor("label:More: Chat", { state: "gone" });
  await app.keyboard.press("enter");
  await app.waitFor("label:More: Chat");
  await app.keyboard.press("escape");
  for (const [tab, screen] of [
    ["Dashboard", "Gateway: healthy"],
    ["Notes", "Browser access is unavailable for this connection."],
    ["Chat", "label:Message"],
    ["Dashboard", "Gateway: healthy"],
    ["Chat", "label:Message"],
  ]) {
    await app.press(trigger);
    await app.press(`label:More: ${tab}`);
    await app.waitFor(screen);
    expect(app.count(sidebar)).toBe(1);
    expect(app.layout(sidebar)).toEqual(sidebarFrame);
    expect(app.layout(main)).toEqual(mainFrame);
    expect(app.layout(trigger)).toEqual(footerFrame);
    expect(app.shows(`label:More: ${tab}`)).toBe(false);
  }
  await app.press(trigger);
  const settings = "label:More: Settings";
  await app.waitFor(settings);
  const settingsFrame = app.layout(settings)!;
  expect(settingsFrame.y + settingsFrame.height).toBeLessThanOrEqual(footerFrame!.y);
  await app.press(settings);
  await app.waitFor("label:Search settings");
  await app.press("label:Settings page: Shortcuts");
  await app.waitFor("label:Shortcut for Settings");
  expect(app.shows(settings)).toBe(false);
  expect(app.layout(trigger)).toEqual(footerFrame);
  await app.press(trigger);
  await app.press(settings);
  expect(app.shows("label:Shortcut for Settings")).toBe(true);
  await app.press(trigger);
  await app.press("label:More: Chat");
  await app.waitFor("label:Message");
  expect(app.shows("label:Shortcut for Settings")).toBe(false);
});

test("title band holds the sidebar toggle, workspace toggle and alerts", async () => {
  const app = await openPanel({ host: { handlers: {
    ...gateway({ "browser.workspace": () => ({ type: "tabs", tabs: [] }) }),
    "aleph.connection": () => ({ ...CONNECTED, native_browser_workspace: true }),
  } }, storage: {} });
  await app.waitFor("label:Message");
  const labels = ["Hide sidebar", "Open workspace", "Alerts"];
  const main = "id:panel-main-pane";
  for (const label of labels) {
    const selector = `label:${label}`;
    expect(app.count(selector)).toBe(1);
    const button = app.layout(selector)!;
    expect(button.y).toBeGreaterThanOrEqual(0);
    expect(button.y + button.height).toBeLessThanOrEqual(40);
    expect(app.shows(`${main} >> ${selector}`)).toBe(false);
  }
  const positions = labels.map((label) => app.layout(`label:${label}`)!.x);
  expect(positions[0]).toBeLessThan(positions[1]);
  expect(positions[1]).toBeLessThan(positions[2]);
  expect(app.count("id:panel-workspace-toggle")).toBe(1);
  expect(app.shows(`${main} >> text:Alerts`)).toBe(false);
  await app.waitFor("label:Browser");
  expect(app.count("label:Browser")).toBe(1);
  expect(app.shows(`${main} >> label:Browser`)).toBe(true);
  expect(app.count("label:Open Canvas library")).toBe(0);
});

test("sidebar toggle collapses the sidebar on every tab", async () => {
  const app = await openPanel({ host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([{
      ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
        key: { plugin_id: "aleph", tab_id: "agents" }, label: "Agents", entry: "shell/agents" },
    }]),
  }) } });
  await openModuleTab(app, "Agents");
  await app.waitFor("label:Agent directory");
  const sidebar = "id:desktop-chat-sidebar";
  expect(app.shows(sidebar)).toBe(true);
  await app.press("label:Hide sidebar");
  expect(app.shows(sidebar)).toBe(false);
  expect(app.shows("label:Show sidebar")).toBe(true);
});

test("desktop Chat sidebar toggle hands focus to the composer and sessions search", async () => {
  const app = await openPanel({ host: { handlers: gateway() } });
  await openModuleTab(app, "Chat");
  await app.waitFor("label:Message");
  await app.press("label:Hide sidebar");
  await app.keyboard.press("d");
  expect(app.value("label:Message")).toBe("d");
  await app.press("label:Show sidebar");
  await app.waitFor("label:Search conversations");
  await app.keyboard.press("s");
  expect(app.value("label:Search conversations")).toBe("s");
});

test("sidebar toggle also collapses the wide Web sidebar", async () => {
  const app = await openPanel({ platform: "web", host: { handlers: gateway() } });
  await openModuleTab(app, "Notes");
  await app.waitFor("label:Search tabs");
  expect(app.shows("id:desktop-chat-sidebar")).toBe(false);
  await app.press("label:Hide sidebar");
  expect(app.shows("label:Search tabs")).toBe(false);
  expect(app.shows("label:Show sidebar")).toBe(true);
  await app.press("label:Show sidebar");
  await openModuleTab(app, "Chat");
  const toggle = "id:panel-workspace-toggle";
  const localToggle = `id:panel-main-pane >> ${toggle}`;
  await app.waitFor(toggle);
  expect(app.count(toggle)).toBe(1);
  expect(app.shows(localToggle)).toBe(false);
  await app.setViewport(390, 844);
  expect(app.count(toggle)).toBe(1);
  expect(app.shows(localToggle)).toBe(true);
  await app.setViewport(1024, 768);
  expect(app.count(toggle)).toBe(1);
  expect(app.shows(localToggle)).toBe(false);
});

test("band reacts to window chrome events", async () => {
  const initial = { top: 28, left: 78, right: 0 };
  const changed = { top: 28, left: 0, right: 0 };
  const app = await openPanel({ host: { handlers: { ...gateway(), "aleph.windowChrome": () => initial } } });
  await app.waitFor("Gateway: healthy");
  expect(app.host.calls().filter((call) => call.name === "aleph.windowChrome")).toHaveLength(1);
  await app.host.send("aleph.windowChrome.changed", changed);
  // The headless driver reads layout before translateX. Check the two targets.
  const clusters = { left: 28, right: 64 };
  expect(bandLayout(initial, 1024, clusters).left).toBe(86);
  expect(bandLayout(changed, 1024, clusters).left).toBe(8);
});

test("panel reports its scheme to the host", async () => {
  const app = await openPanel({ host: { handlers: { ...gateway(), "aleph.windowScheme": () => null } } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Appearance");
  await app.press("id:Scheme dark");
  await app.waitFor("Dark ✓");
  const scheme = () => app.host.calls().filter((call) => call.name === "aleph.windowScheme").at(-1)?.data;
  expect(scheme()).toEqual({ scheme: "dark" });
  await app.press("id:Scheme light");
  await app.waitFor("Light ✓");
  expect(scheme()).toEqual({ scheme: "light" });
});

async function openWideWebSettingsDraft() {
  const provider = { id: "ollama", name: "Ollama", preset: "ollama", models: ["saved"],
    api_base: "http://localhost:11434/v1", dimensions: 3, enabled: true,
    verified: true, is_active: true, has_api_key: false };
  const app = await openPanel({ platform: "web", width: 1320, height: 844, host: { handlers: {
    ...gateway({ "embedding_providers.list": () => [provider] }),
    "aleph.initialRoute": () => ({ settings: "embedding-providers" }),
  } } });
  const field = "label:Embedding provider models";
  await app.waitFor(field);
  await app.type(field, ", draft");
  return { app, field };
}

test("wide Web band alerts preserve a Settings draft", async () => {
  const { app, field } = await openWideWebSettingsDraft();
  await app.press("label:Alerts");
  await app.waitFor("label:Close alerts");
  expect(app.shows(field)).toBe(true);
  expect(app.value(field)).toBe("saved, draft");
  await app.press("label:Close alerts");
  expect(app.shows("label:Close alerts")).toBe(false);
  expect(app.value(field)).toBe("saved, draft");
  expect(app.host.calls().filter(({ name }) => name === "aleph.navigate")).toEqual([]);
});

test("Web band bell over More keeps the Settings draft and route", async () => {
  const { app, field } = await openWideWebSettingsDraft();
  const navigations = () => app.host.calls().filter(({ name }) => name === "aleph.navigate");
  await app.setViewport(390, 844);
  await app.press("label:More");
  await app.waitFor("label:Close more");
  expect(navigations()).toEqual([]);

  await app.setViewport(1320, 844);
  // The More drawer covers the band bell for pointer input.
  await app.keyboard.press("shift+tab");
  await app.keyboard.press("enter");
  await app.waitFor("label:Close alerts");
  expect(app.shows("label:Close more")).toBe(false);
  expect(app.shows(field)).toBe(true);
  expect(app.value(field)).toBe("saved, draft");
  expect(navigations()).toEqual([]);

  await app.press("label:Close alerts");
  expect(app.shows("label:Close alerts")).toBe(false);
  expect(app.shows("label:Close more")).toBe(false);
  expect(app.value(field)).toBe("saved, draft");
  expect(navigations()).toEqual([]);
});

test("macOS alerts have a pressable scrim that closes the overlay", async () => {
  const app = await openPanel({ host: { handlers: gateway() } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Alerts");
  await app.waitFor("label:Close alerts");
  await app.press("id:alerts-scrim", { position: { x: 100, y: 8 } });
  expect(app.shows("label:Close alerts")).toBe(false);
  expect(app.shows("label:Settings page: Appearance")).toBe(false);
});

test("native compact band bell over Settings returns to More", async () => {
  const app = await openPanel({ width: 390, height: 844, host: { handlers: gateway() } });
  await app.waitFor("Gateway: healthy");
  await app.keyboard.press("mod+,");
  await app.waitFor("label:Settings page: Appearance");
  await app.press("label:More");
  await app.waitFor("text:More modules");

  // The More drawer covers the band bell for pointer input.
  await app.keyboard.press("shift+tab");
  await app.keyboard.press("enter");
  await app.waitFor("label:Back to more");
  await app.press("label:Back to more");
  await app.waitFor("label:Back to more", { state: "gone" });
  expect(app.shows("text:More modules")).toBe(true);
});

test("closing native compact alerts opened from More returns keyboard focus to the bell", async () => {
  const app = await openPanel({ width: 390, height: 844, host: { handlers: gateway() } });
  await app.waitFor("Gateway: healthy");
  await app.keyboard.press("mod+,");
  await app.waitFor("label:Settings page: Appearance");
  await app.press("label:More");
  await app.waitFor("text:More modules");
  await app.keyboard.press("shift+tab");
  await app.keyboard.press("enter");
  await app.waitFor("label:Back to more");

  await app.press("label:Close alerts");
  expect(app.shows("label:Close alerts")).toBe(false);
  expect(app.shows("text:More modules")).toBe(false);
  await app.keyboard.press("enter");
  await app.waitFor("label:Close alerts");
  await app.press("label:Back to more");
  expect(app.shows("label:Close alerts")).toBe(false);
  expect(app.shows("text:More modules")).toBe(false);
});

async function openWideWebAgentDeepLink() {
  const id = "release/reviewer";
  const app = await openPanel({ platform: "web", host: { handlers: {
    ...gateway({
      "panel.capabilities.snapshot": () => nebulaSnapshot([{
        ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
          key: { plugin_id: "aleph", tab_id: "agents" }, label: "Agents", entry: "shell/agents" },
      }]),
      "agents.list": () => ({ agents: [{ id, name: "Release reviewer" }] }),
      "agents.get": () => ({ definition: { id, name: "Release reviewer" }, file_count: 0 }),
    }),
    "aleph.initialRoute": () => ({ module: "aleph:agents", agent: id, tab: "overview" }),
  } } });
  await app.waitFor("Workspace files · 0");
  return app;
}

test("wide Web band alerts preserve the Agent deep link through resize", async () => {
  const app = await openWideWebAgentDeepLink();
  await app.press("label:Alerts");
  await app.waitFor("label:Close alerts");
  await app.press("label:Close alerts");
  expect(app.shows("Workspace files · 0")).toBe(true);
  expect(app.host.calls().filter(({ name }) => name === "aleph.navigate")).toEqual([]);
  await app.press("label:Alerts");
  await app.setViewport(390, 844);
  await app.press("label:Back to more");
  expect(app.shows("label:Close alerts")).toBe(false);
  expect(app.shows("More modules")).toBe(false);
  expect(app.shows("Workspace files · 0")).toBe(true);
  expect(app.host.calls().filter(({ name }) => name === "aleph.navigate")).toEqual([]);
});

test("opening Settings over local band alerts preserves the Web history entry", async () => {
  const app = await openWideWebAgentDeepLink();
  await app.press("label:Alerts");
  await app.waitFor("label:Close alerts");
  await app.keyboard.press("mod+,");
  await app.waitFor("label:Settings page: Appearance");
  expect(app.shows("label:Close alerts")).toBe(false);
  expect(app.host.calls().filter(({ name }) => name === "aleph.navigate").map(({ data }) => data))
    .toEqual([{ settings: "all" }]);
});

test("Web band bell preserves the routed Alerts overlay through widening", async () => {
  const app = await openPanel({ platform: "web", width: 390, height: 844, host: { handlers: {
    ...gateway(),
    "aleph.initialRoute": () => ({ section: "overview" }),
  } } });
  const navigations = () => app.host.calls().filter(({ name }) => name === "aleph.navigate").map(({ data }) => data);
  await app.waitFor("Gateway: healthy");
  await app.press("label:More");
  await app.press("label:More: Alerts");
  await app.waitFor("label:Close alerts");
  expect(navigations()).toEqual([{ overlay: "more" }, { overlay: "alerts" }]);
  await app.setViewport(1024, 844);
  // The overlay intercepts the pointer; Shift+Tab reaches the band bell.
  await app.keyboard.press("shift+tab");
  await app.keyboard.press("enter");
  await app.press("label:Close alerts");
  expect(app.shows("label:Close alerts")).toBe(false);
  expect(navigations()).toEqual([{ overlay: "more" }, { overlay: "alerts" }, { section: "overview", replace: true }]);
  expect(app.shows("Gateway: healthy")).toBe(true);
});

test("band buttons keep their accessible names", async () => {
  const app = await openPanel({ host: { handlers: gateway({
    "exec.approvals.pending": () => ({ pending: [{
      record: { id: "approval-one", session_key: "s-1", command: "Fixture action", allowed_decisions: ["deny"] }, remaining_ms: 60_000,
    }] }),
  }) } });
  await app.waitFor("Gateway: healthy");
  const label = "label:Alerts";
  await app.host.send("aleph.event", { topic: "alerts.system.health", data: { severity: "warning", message: "Fixture warning" } });
  expect(app.shows(`id:desktop-chat-sidebar >> ${label}`)).toBe(false);
  expect(app.accessibility(label)?.description).toBe("0 pending approvals, 1 alerts");
  await app.press(label);
  await app.waitFor("Fixture action");
  expect(app.accessibility(label)?.description).toBe("1 pending approvals, 1 alerts");
  await app.press("label:Close alerts");
  expect(app.shows("Fixture action")).toBe(false);
  await app.keyboard.press("enter");
  await app.waitFor("Fixture action");
  await app.press("label:Close alerts");
});

test("tablet Dashboard keeps the sidebar alerts button", async () => {
  const app = await openPanel({ platform: "ios", host: { handlers: gateway() } });
  await app.waitFor("Gateway: healthy");
  expect(app.shows("id:desktop-chat-sidebar")).toBe(true);
  expect(app.shows("id:desktop-chat-sidebar >> label:Alerts")).toBe(true);
  expect(app.count("label:Alerts")).toBe(1);
  expect(app.shows("label:Hide sidebar")).toBe(false);
  expect(app.shows("label:Show sidebar")).toBe(false);
});

test("desktop Overview and Agents keep one scoped navigation above the tab menu", async () => {
  const app = await openPanel({ host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([{
      ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
        key: { plugin_id: "aleph", tab_id: "agents" }, label: "Agents", entry: "shell/agents" },
    }]),
    "agents.list": () => ({ agents: [{ id: "main", name: "Main Agent", is_default: true }] }),
    "agents.get": () => ({ definition: { id: "main", name: "Main Agent" }, file_count: 0 }),
    "agents.bindings": () => ({ bindings: {} }),
    "runtimes.list": () => ({ runtimes: [] }),
  }) } });
  await app.waitFor("Gateway: healthy");
  const sidebar = app.layout("id:desktop-chat-sidebar")!;
  const main = app.layout("id:panel-main-pane")!;
  const menu = "label:Chat tools and pages";
  const footer = app.layout(menu)!;
  const overview = "label:Dashboard navigation";
  const directory = "label:Agent directory";
  const expectSidebarNavigation = (label: string) => {
    expect(app.count(label)).toBe(1);
    const frame = app.layout(label)!;
    expect(frame.x).toBeGreaterThanOrEqual(sidebar.x);
    expect(frame.x + frame.width).toBeLessThanOrEqual(main.x);
    expect(frame.y + frame.height).toBeLessThanOrEqual(footer.y);
    expect(app.layout(menu)).toEqual(footer);
  };
  expectSidebarNavigation(overview);
  for (const label of ["Open overview home", "Open sessions", "Open Agent Trace", "Open subagents", "Open scheduled jobs", "Open Gateway logs", "Open runtimes", "Open usage"]) {
    expect(app.count(`label:${label}`)).toBe(1);
  }
  expect(app.shows(`${overview} >> text:${CONNECTED.endpoint}`)).toBe(true);
  expect(app.count("text:Connected")).toBe(1);
  await app.press("label:Open runtimes");
  await app.waitFor("Rescan runtimes");
  expect(app.accessibility("label:Open runtimes")?.selected).toBe(true);
  await app.press(menu);
  await app.press("label:More: Dashboard");
  await app.waitFor("Gateway: healthy");
  expect(app.accessibility("label:Open runtimes")?.selected).toBe(false);
  await app.press(menu);
  await app.press("label:More: Agents");
  await app.waitFor("Workspace files · 0");
  expectSidebarNavigation(directory);
  expect(app.count(overview)).toBe(0);
  expect(app.count("label:Open Agents")).toBe(0);
  expect(app.shows("New Agent")).toBe(true);
  expect(app.shows("label:Change default agent")).toBe(true);
  expect(rpcCalls(app, "agents.list")).toBe(1);
  expect(rpcCalls(app, "agents.bindings")).toBe(1);
  expect(rpcCalls(app, "agents.get")).toBe(1);
  await app.press(menu);
  await app.press("label:More: Dashboard");
  await app.waitFor("Gateway: healthy");
  expectSidebarNavigation(overview);
  expect(app.count(directory)).toBe(0);
});

test("desktop Hub filters the Core catalog from the workbench sidebar", async () => {
  const official = { id: "official", name: "Official extension", kind: "mcp", trust_tier: "official" };
  const community = { id: "community", name: "Community data extension", kind: "skill", trust_tier: "community" };
  const { handlers } = chatGateway({
    "extensions.installed": () => ({ extensions: [] }),
    "extensions.catalog": (params) => ({ extensions: (params as { category?: string }).category === "data"
      ? [community] : [community, official] }),
  });
  const app = await openPanel({ host: { handlers } });
  await app.press("Open Extensions");
  const navigation = "label:Extension catalog navigation";
  await app.waitFor(navigation);
  await app.press(`${navigation} >> label:Featured`);
  await app.waitFor("Official extension");
  const sidebar = app.layout(navigation)!;
  expect(sidebar.x + sidebar.width).toBeLessThanOrEqual(app.layout("id:panel-main-pane")!.x);
  expect(app.count(navigation)).toBe(1);
  expect(app.shows("Community data extension")).toBe(false);
  await app.press(`${navigation} >> label:Data`);
  await app.waitFor("Community data extension");
  expect(app.shows("Official extension")).toBe(false);
  expect(rpcParams(app, "extensions.catalog")).toEqual([{ query: "" }, { query: "", category: "data" }]);
  await app.press("Back to Chat");
  await app.waitFor(navigation, { state: "gone" });
  await app.waitFor("label:Aleph Hub");
});

test("desktop project directory stays in the workbench when switching projects", async () => {
  const first = { id: "first", name: "First project", status: "active", workspace_path: null, member_ids: [], owner_user_id: null, manageable: false };
  const second = { ...first, id: "second", name: "Second project" };
  const projectTab = { ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
    key: { plugin_id: "aleph", tab_id: "projects" }, label: "Projects", entry: "shell/projects" } };
  const app = await openPanel({ host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([projectTab]),
    "projects.list": () => ({ projects: [first, second] }),
    "projects.get": (params) => ({ project: (params as { id: string }).id === first.id ? first : second }),
  }) } });
  const switcher = "label:Chat tools and pages";
  await app.waitFor(switcher);
  await app.press(switcher);
  await app.press("label:More: Projects");
  await app.waitFor("id:project-directory-sidebar");
  const directory = app.layout("id:project-directory-sidebar")!;
  const main = app.layout("id:panel-main-pane")!;
  expect(directory.x + directory.width).toBeLessThanOrEqual(main.x);
  for (const project of [first, second]) {
    await app.press(`label:Open project ${project.name}`);
    await app.waitFor("Open workspace");
    expect(app.accessibility(`label:Open project ${project.name}`)?.selected).toBe(true);
    expect(app.count("id:project-directory-sidebar")).toBe(1);
  }
  expect(rpcCalls(app, "projects.list")).toBe(1);
  expect(rpcParams(app, "projects.get")).toEqual([{ id: first.id }, { id: second.id }]);
  await app.press(switcher);
  await app.press("label:More: Chat");
  await app.waitFor("id:project-directory-sidebar", { state: "gone" });
});

test("desktop Teams uses the workbench sidebar and keeps the compact page menu", async () => {
  const app = await openPanel({ host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([TEAMS_TAB]),
  }) } });
  const navigation = "id:team-navigation";
  await openModuleTab(app, "Teams");
  await app.waitFor(navigation);
  const directory = app.layout(navigation)!;
  expect(directory.x + directory.width).toBeLessThanOrEqual(app.layout("id:panel-main-pane")!.x);
  expect(app.count(navigation)).toBe(1);
  const reads = rpcCalls(app, "teams.list");
  expect(reads).toBeGreaterThan(0);
  await app.setViewport(390, 844);
  await app.waitFor(navigation, { state: "gone" });
  await app.press("id:team-pages-button");
  await app.waitFor(navigation);
  expect(rpcCalls(app, "teams.list")).toBe(reads);
  await app.setViewport(1024, 768);
  await app.waitFor("label:Chat tools and pages");
  await openModuleTab(app, "Chat");
  await app.waitFor(navigation, { state: "gone" });
});

test("text without its own colour follows the theme foreground in both schemes", async () => {
  const app = await openPanel({ colorScheme: "dark", host: { handlers: gateway({ "general_config.get": () => ({ language: "en" }) }) } });
  await openModuleTab(app, "Chat");
  await app.press("label:Chat tools and pages");
  await app.press("label:More: Settings");
  await app.waitFor("Documentation");
  // The heading sets `text-foreground` itself; the help link sets nothing.
  const color = (text: string) => app.spanStyle(text).color.toUpperCase();
  await app.waitUntil(() => color("Documentation") === color("Settings overview"));
  const dark = color("Documentation");
  await app.setColorScheme("light");
  await app.waitUntil(() => color("Documentation") !== dark);
  expect(color("Documentation")).toBe(color("Settings overview"));
});

test("settings opens the overview and mounts only the selected form", async () => {
  const app = await openPanel({ host: { handlers: gateway({
    "providers.list": () => ({ providers: [{ enabled: true, has_api_key: true }] }),
    "generation_providers.list": () => [],
    "memory_config.summary": () => { throw new Error("Permission denied"); },
    "general_config.get": () => ({ language: "en" }),
  }) } });
  await openModuleTab(app, "Chat");
  await app.press("label:Chat tools and pages");
  await app.press("label:More: Settings");
  await app.waitFor("label:Settings overview");
  await app.waitFor("label:Configure model providers");
  await app.waitFor("label:Configure generation");
  await app.waitFor("label:Configure memory");
  await app.waitFor("Configured");
  await app.waitFor("Setup needed");
  await app.waitFor("Status unavailable");
  expect(rpcCalls(app, "general_config.get")).toBe(1);
  expect(rpcCalls(app, "generation_providers.list_presets")).toBe(0);
  await app.press("label:Settings page: General");
  await app.waitFor("Reload configuration");
  expect(rpcCalls(app, "general_config.get")).toBe(1);
  expect(app.shows("label:Settings overview")).toBe(false);
  await app.press("Refresh general settings");
  await app.waitUntil(() => rpcCalls(app, "general_config.get") === 2);
});

test("General applies the Gateway language before opening Settings and confirms partial reload", async () => {
  let language: string | null = "zh-CN";
  let denied = false;
  const app = await openPanel({ locale: "en-US", host: { handlers: gateway({
    "general_config.get": () => denied ? new FixtureRefusal("Permission denied") : { language },
    "general_config.update": (params) => {
      language = (params as { language: string | null }).language;
      return { success: true };
    },
    "config.reload": () => ({ ok: false, reloaded: ["general"], failed: [{ subsystem: "providers" }] }),
  }) } });
  await app.waitFor("label:外观与设置");
  expect(rpcCalls(app, "general_config.get")).toBe(1);
  await app.press("label:外观与设置");
  await app.press("label:设置页：常规");
  await app.press("label:系统语言");
  await app.waitFor("Language saved");
  await app.waitFor("System language ✓");
  await app.press("Reload configuration");
  await app.waitFor("Subsystems that failed to reload providers");
  expect(rpcCalls(app, "general_config.get")).toBe(3);
  denied = true;
  await app.press("Refresh general settings");
  await app.waitFor("Permission denied");
  expect(app.shows("System language ✓")).toBe(true);
  expect(app.enabled("Refresh general settings")).toBe(true);
});

test("i18n_settings_isolation", async () => {
  const held = deferredReply<void>();
  let reads = 0;
  const newSubject = "new-subject";
  const handlers = {
    ...gateway({
      "search_config.get": () => ({ supports_patch_v1: true, enabled: true, default_provider: "", max_results: 5, timeout_seconds: 10, backends: [] }),
      "fetch_config.get": () => ({ supports_patch_v1: true, backends: [] }),
      "general_config.get": async () => {
        if (++reads !== 1) return { language: "zh" };
        await held.wait();
        return { language: "en" };
      },
    }),
    "aleph.updateStatus": () => desktopOffer,
    "aleph.connection": () => ({ ...CONNECTED, state: "disconnected", subject: null }),
  };
  const app = await openPanel({ locale: "en-US", storage: {
    [LAYOUT_KEY]: OVERVIEW_LAYOUT,
    [`aleph.panel.layout.v1:${ENDPOINT}:${newSubject}`]: OVERVIEW_LAYOUT,
  }, host: { handlers } });
  const first = app.host.send("aleph.connection", CONNECTED);
  const steps: Promise<unknown>[] = [first];
  const press = async (label: string, next: string) => {
    steps.push(app.press(label));
    await waitForView(next, () => app.shows(next));
  };
  try {
    await held.started;
    expect(reads).toBe(1);
    await app.host.send("aleph.connection", { ...CONNECTED, subject: newSubject });
    await waitForView("Chinese settings", () => app.shows("label:外观与设置"));
    expect(reads).toBe(2);
    await press("label:外观与设置", "label:设置页：常规");
    await press("label:设置页：常规", "简体中文 ✓");
    expect(app.shows("界面语言")).toBe(true);
    expect(app.shows("模型回复语言")).toBe(true);
    await press("label:设置页：搜索", "label:添加自定义搜索服务");
    await press("label:添加自定义搜索服务", "id:Provider type searxng");
    await press("id:Provider type searxng", "label:服务名称");
    steps.push(app.type("label:服务名称", "office"));
    await waitForView("draft", () => app.value("label:服务名称") === "office");
    await press("label:更新", "更新到 Aleph 2.0.0？");
  } finally {
    held.resolve();
    await Promise.all(steps);
  }
  expect(app.shows("更新到 Aleph 2.0.0？")).toBe(true);
  await app.press("取消");
  expect(app.shows("label:保存")).toBe(true);
  expect(app.value("label:服务名称")).toBe("office");
});

test("i18n_settings keeps confirmed language on failure and updates one preference at a time", async () => {
  let language: string | null = "zh_CN";
  let response_language = "fr-CA";
  const patches: unknown[] = [];
  const app = await openPanel({ locale: "en-US", host: { handlers: gateway({
    "general_config.get": () => ({ language, response_language }),
    "general_config.update": params => {
      const { idempotency_key, ...patch } = params as { idempotency_key: string; language?: string | null; response_language?: string };
      patches.push(patch);
      if (!idempotency_key) return new FixtureRefusal("Missing key");
      if (patches.length === 1) return new FixtureRefusal("Permission denied");
      if (patch.language !== undefined) language = patch.language;
      if (patch.response_language) response_language = patch.response_language;
      return { success: true };
    },
  }) } });
  await app.press("label:外观与设置");
  await app.press("label:设置页：常规");
  expect(app.shows("fr-CA ✓")).toBe(true);
  await app.press("label:系统语言");
  await app.waitFor("Permission denied");
  expect(app.shows("简体中文 ✓")).toBe(true);
  await app.press("label:系统语言");
  await app.waitFor("System language ✓");
  expect(app.shows("fr-CA ✓")).toBe(true);
  await app.press("label:Automatic (unspecified)");
  await app.waitFor("Automatic (unspecified) ✓");
  expect(app.shows("Reply language saved")).toBe(true);
  expect(app.shows("Restart the service for the reply language to take effect.")).toBe(true);
  expect(patches).toEqual([{ language: null }, { language: null }, { response_language: "auto" }]);
});

test("i18n_settings rejects an ignored reply language update on a legacy Gateway", async () => {
  const app = await openPanel({ locale: "en-US", host: { handlers: gateway({
    "general_config.get": () => ({ language: "en" }),
    "general_config.update": () => ({ success: true }),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: General");
  await app.press("label:Automatic (unspecified)");
  expect(rpcCalls(app, "general_config.get")).toBe(2);
  expect(app.shows("Reply language saved")).toBe(false);
  expect(app.shows("The Gateway did not apply the reply language change.")).toBe(true);
  expect(app.enabled("label:Reply language English")).toBe(false);
  expect(app.enabled("label:Automatic (unspecified)")).toBe(true);
});

test("i18n_settings displays the actual reply language when readback differs", async () => {
  let reads = 0;
  const app = await openPanel({ locale: "en-US", host: { handlers: gateway({
    "general_config.get": () => ({ language: "en", response_language: ++reads === 1 ? "auto" : "fr-CA" }),
    "general_config.update": () => ({ success: true }),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: General");
  await app.press("label:Reply language Chinese");
  await app.waitFor("fr-CA ✓");
  expect(app.shows("Reply language saved")).toBe(false);
  expect(app.shows("The Gateway did not apply the reply language change.")).toBe(true);
});

test("i18n_settings waits for confirmed readback and preserves an unknown explicit locale", async () => {
  let reads = 0;
  const app = await openPanel({ locale: "zh-CN", host: { handlers: gateway({
    "general_config.get": () => {
      if (++reads === 2) return new FixtureRefusal("Read failed");
      return { language: reads === 1 ? "fr-CA" : null, response_language: "en" };
    },
    "general_config.update": () => ({ success: true }),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: General");
  expect(app.shows("fr-CA ✓")).toBe(true);
  await app.press("label:System language");
  await app.waitFor("Read failed");
  expect(app.shows("fr-CA ✓")).toBe(true);
  expect(app.enabled("label:System language")).toBe(false);
  await app.press("Refresh general settings");
  await app.waitFor("系统语言 ✓");
  expect(rpcCalls(app, "general_config.update")).toBe(1);
});

test("i18n_settings offline and first AI wizard use the host locale", async () => {
  const app = await openPanel({ locale: "zh_TW", host: { handlers: {
    ...gateway({
      "wizard.firstAIStatus": () => ({ status: "Eligible", local: true, version: "1" }),
      "wizard.discoverLocal": () => ({ services: [] }),
    }),
    "aleph.connection": () => ({ state: "unavailable" }),
  } } });
  await app.waitFor("重新连接");
  await app.host.send("aleph.connection", { ...CONNECTED, first_ai_required: true });
  await app.waitFor("欢迎使用 Aleph");
  expect(rpcCalls(app, "general_config.get")).toBe(0);
});

const startingPolicies = {
  exec_tier: "auto", tiers: ["ask", "auto", "full"].map(id => ({ id })),
  mode: "chat", modes: ["chat", "work", "code", "design"].map(id => ({ id })),
  default: "ask", overrides: { read_file: "ask", hidden_tool: "deny" },
};

function policyGateway(answers: Answers = {}) {
  return gateway({
    "config.get_tool_permissions": () => startingPolicies,
    "agents.tools_schema": () => ({ groups: [{ name: "Files", tools: [
      { name: "read_file", description: "Read a file" },
      { name: "write_file", description: "Write a file" },
    ] }] }),
    "exec.grants.list": () => ({ grants: [] }),
    ...answers,
  });
}

async function openPolicies(handlers: ReturnType<typeof gateway>) {
  const app = await openPanel({ host: { handlers } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Policies");
  return app;
}

const policyUpdate = "config.update_tool_permissions";

test("panel ingress edits are independent", async () => {
  const desktop = { default: "allow", overrides: { hidden_tool: "ask" } };
  const web = { default: "deny", overrides: {} };
  const panel_ingress = {
    desktop_ipc: { configured: desktop, effective: { default: "deny", overrides: { read_file: "ask" } }, source: "configured", agent_id: "main" },
    gateway_panel: { configured: web, effective: web, source: "configured", agent_id: "main" },
  };
  let refuse = true;
  const app = await openPolicies(policyGateway({
    "config.get_tool_permissions": () => ({ ...startingPolicies, panel_ingress }),
    [policyUpdate]: params => {
      const { panel_ingress: patch } = params as { panel_ingress?: { desktop_ipc?: typeof desktop } };
      if (patch && refuse) return new FixtureRefusal("Ingress save refused");
      if (patch?.desktop_ipc) panel_ingress.desktop_ipc.configured = patch.desktop_ipc;
      return { ...startingPolicies, mode: "work", panel_ingress };
    },
  }));
  await app.press("label:Default deny");
  await app.press("label:Desktop IPC");
  await app.waitFor("Effective default: Deny");
  await app.waitFor("read_file: Ask");
  await app.waitFor("Default agent: main");
  await app.press("label:read_file deny");
  await app.press("label:Paired Web");
  await app.press("label:Default allow");
  await app.press("label:Mode Work");
  await app.waitFor("Policies saved.");
  await app.press("label:Desktop IPC");
  await app.waitFor("read_file: Deny (override)");
  await app.press("label:Save tool permissions");
  await app.waitFor("Ingress save refused");
  refuse = false;
  await app.press("label:Save tool permissions");
  await app.waitFor("Policies saved.");
  await app.press("label:Paired Web");
  await app.waitFor("Default tool permission: Allow");
  await app.press("label:Reset tool permissions");
  await app.waitFor("Default tool permission: Deny");
  await app.press("label:Global");
  await app.waitFor("Default tool permission: Deny");
  const patch = { panel_ingress: { desktop_ipc: { default: "allow", overrides: { hidden_tool: "ask", read_file: "deny" } } } };
  expect(rpcParams(app, policyUpdate).map(({ idempotency_key, ...rest }) => rest)).toEqual([{ mode: "work" }, patch, patch]);
});

test("compact Web clears just the selected ingress and shows the inherited Core result", async () => {
  const entry = { configured: { default: "deny", overrides: {} }, effective: { default: "deny", overrides: {} }, source: "configured", agent_id: null };
  const inherited = { configured: null, effective: { default: "ask", overrides: {} }, source: "inherited", agent_id: null };
  const handlers = policyGateway({
    "config.get_tool_permissions": () => ({ ...startingPolicies, panel_ingress: { desktop_ipc: entry, gateway_panel: entry } }),
    [policyUpdate]: () => ({ ...startingPolicies, panel_ingress: { desktop_ipc: entry, gateway_panel: inherited } }),
  });
  const app = await openPanel({ platform: "web", width: 390, height: 844, host: { handlers } });
  await app.press("label:More");
  await app.press("label:More: Settings");
  await app.press("label:Settings page: Policies");
  await app.press("label:Paired Web");
  await app.press("label:Inherit permissions");
  await app.press("label:Save tool permissions");
  await app.waitFor("Effective default: Ask");
  await app.waitFor("Source: Inherited");
  expect(rpcParams(app, policyUpdate).map(({ idempotency_key, ...rest }) => rest)).toEqual([{ panel_ingress: { gateway_panel: null } }]);
  await app.press("label:Default deny");
  await app.waitFor("Default tool permission: Deny");
  await app.press("label:Reset tool permissions");
  await app.waitFor("Default tool permission: Inherited");
});

test("Policies group editing keeps off-catalog explicit overrides", async () => {
  let refuse = true;
  const app = await openPolicies(policyGateway({
    [policyUpdate]: params => refuse ? new FixtureRefusal("Policy save refused") : { ...startingPolicies, ...(params as object) },
  }));
  await app.waitFor("read_file: Ask (override)");
  await app.press("label:Files: Allow all");
  await app.waitFor("write_file: Allow (override)");
  await app.press("label:Files: Inherit all");
  await app.waitFor("read_file: Ask (inherited)");
  await app.press("label:Files: Deny all");
  await app.waitFor("write_file: Deny (override)");
  await app.press("label:Save tool permissions");
  await app.waitFor("Policy save refused");
  expect(app.shows("write_file: Deny (override)")).toBe(true);
  refuse = false;
  await app.press("label:read_file ask");
  await app.press("label:Save tool permissions");
  await app.waitFor("Policies saved.");
  const changes = rpcParams(app, policyUpdate).map(({ idempotency_key, ...patch }) => {
    expect(idempotency_key).toMatch(/^[0-9a-f-]{36}$/);
    return patch;
  });
  expect(changes).toEqual([
    { default: "ask", overrides: { read_file: "deny", write_file: "deny", hidden_tool: "deny" } },
    { default: "ask", overrides: { read_file: "ask", write_file: "deny", hidden_tool: "deny" } },
  ]);
});

test("Policies reset restores last loaded defaults and overrides", async () => {
  const app = await openPolicies(policyGateway());
  await app.waitFor("read_file: Ask (override)");
  await app.press("label:Default deny");
  await app.waitFor("write_file: Deny (inherited)");
  await app.press("label:Files: Allow all");
  await app.press("label:Reset tool permissions");
  await app.waitFor("write_file: Ask (inherited)");
  expect(app.shows("read_file: Ask (override)")).toBe(true);
  expect(rpcCalls(app, policyUpdate)).toBe(0);
});

test("Policies Full tier requires confirmation and members cannot change presets", async () => {
  const admin = await openPolicies(policyGateway({
    [policyUpdate]: params => ({ ...startingPolicies, ...(params as object) }),
  }));
  await admin.press("label:Tier Full access");
  await admin.waitFor("Apply the Full execution tier?");
  expect(rpcCalls(admin, policyUpdate)).toBe(0);
  await admin.press("label:Cancel tier change");
  await admin.press("label:Tier Full access");
  await admin.press("label:Confirm Full tier");
  await admin.waitFor("Policies saved.");
  await admin.press("label:Mode Work");
  await admin.waitFor("Policies saved.");
  const changes = rpcParams(admin, policyUpdate).map(({ idempotency_key, ...patch }) => {
    expect(idempotency_key).toMatch(/^[0-9a-f-]{36}$/);
    return patch;
  });
  expect(changes).toEqual([{ exec_tier: "full" }, { mode: "work" }]);

  const member = await openPolicies(policyGateway({
    "config.get_tool_permissions": () => ({ ...startingPolicies, default: undefined, overrides: undefined }),
  }));
  await member.waitFor("Only administrators can change policies.");
  await member.waitFor("Chat · Current");
  expect(member.shows("label:Save tool permissions")).toBe(false);
  expect(member.shows("label:Desktop IPC")).toBe(false);
  expect(member.shows("label:Paired Web")).toBe(false);
  expect(member.shows("label:Tier Full access")).toBe(false);
  expect(rpcCalls(member, "agents.tools_schema")).toBe(0);
  expect(rpcCalls(member, policyUpdate)).toBe(0);
});

test("Terminal settings patch only the changed terminal fields and preserve a refused draft", async () => {
  let terminal = {
    enabled: true, font_family: "monospace", font_size_px: 14, max_sessions: 64,
    scrollback_lines: 1000, idle_timeout_seconds: 60,
  };
  let refused = true;
  const base = gateway({
    "config.get_tool_permissions": () => ({ exec_tier: "auto", tiers: [], mode: "chat", modes: [], default: "ask" }),
    "agents.tools_schema": () => ({ groups: [] }),
    "config.get": (params) => {
      expect(params).toEqual({ section: "policies.terminal" });
      return terminal;
    },
    "config.patch": (params) => {
      const { path, patch } = params as { path: string; patch: Partial<typeof terminal> };
      expect(path).toBe("policies.terminal");
      expect(patch).toEqual({ font_size_px: 18 });
      if (refused) return new FixtureRefusal("Terminal settings refused");
      terminal = { ...terminal, ...patch };
      return { success: true };
    },
  });
  const app = await openPanel({ host: { handlers: base } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Policies");
  const size = "label:Terminal font size (px)";
  const save = "label:Save terminal settings";
  await app.waitFor(size);
  await app.clear(size);
  await app.type(size, "5");
  await app.press(save);
  await app.waitFor("Terminal font size (px) must be a whole number from 6 to 96.");
  expect(rpcCalls(app, "config.patch")).toBe(0);
  await app.clear(size);
  await app.type(size, "18");
  await app.press(save);
  await app.waitFor("Terminal settings refused");
  refused = false;
  await app.press(save);
  await app.waitFor("Terminal settings saved.");
  expect(terminal.font_size_px).toBe(18);
  expect(terminal.scrollback_lines).toBe(1000);
  expect(rpcCalls(app, "config.patch")).toBe(2);
});

const terminalDeclaration = {
  ...COMMUNITY_TAB,
  descriptor: {
    ...COMMUNITY_TAB.descriptor,
    key: { plugin_id: "aleph", tab_id: "terminal" }, label: "Terminal", icon: "terminal",
    entry: "shell/terminal", trust: "verified",
  },
  origin: "builtin", public_base: "shell/", asset_integrity: null, source_revision: 5,
};

function terminalRow(session_id: string) {
  return { session_id, shell: `${session_id}-shell`, cwd: ".", created_at: 0, closed: false };
}

function terminalSnapshot(title: string, text: string) {
  return { seq: 3, rows: 4, cols: 30, patch: { title, rows: [{ row: 0, runs: [{ text }] }] }, scrollback_len: 0 };
}

function openTerminal(answers: Answers, width?: number) {
  return openPanel({ width, host: { handlers: gateway({
    "panel.capabilities.snapshot": () => ({ revision: 5, declarations: [terminalDeclaration] }),
    "pty.resize": () => ({}),
    ...answers,
  }) } });
}

test("Terminal sends input edits and repeated lines once", async () => {
  const writes: string[] = [];
  const app = await openTerminal({
    "pty.list": () => ({ sessions: [terminalRow("first")] }),
    "pty.attach": () => terminalSnapshot("title-first", "screen-first"),
    "pty.input": (params) => {
      writes.push(atob((params as { data: string }).data));
      return {};
    },
  });
  await openModuleTab(app, "Terminal");
  await app.waitFor("screen-first");
  const input = "label:Terminal input";
  await app.type(input, "aabb");
  expect(writes.join("")).toBe("aabb");
  expect(app.value(input)).toBe("aabb");
  await app.submit(input);
  await app.type(input, "aabb");
  await app.submit(input);
  expect(writes.join("")).toBe("aabb\raabb\r");
});

test("Terminal route remount reconciles sessions without spawning", async () => {
  let sessions = [terminalRow("first"), terminalRow("second")];
  const app = await openTerminal({
    "pty.list": () => ({ sessions }),
    "pty.attach": (params) => {
      const id = (params as { session_id: string }).session_id;
      return terminalSnapshot(`title-${id}`, `screen-${id}`);
    },
    "pty.close": (params) => {
      sessions = sessions.filter((session) => session.session_id !== (params as { session_id: string }).session_id);
      return {};
    },
  });
  await openModuleTab(app, "Terminal");
  await app.waitFor("label:Close title-first");
  await openModuleTab(app, "Dashboard");
  await app.waitFor("Gateway: healthy");
  sessions = [terminalRow("second")];
  await openModuleTab(app, "Terminal");
  await app.waitFor("label:Close title-second");
  expect(app.shows("label:Close title-first")).toBe(false);
  await app.press("label:Close title-second");
  await app.host.send("aleph.event", { topic: "pty.exit", data: { session_id: "second" } });
  await app.waitFor("No terminal sessions");
  expect(rpcCalls(app, "pty.spawn")).toBe(0);
  expect(rpcCalls(app, "pty.list")).toBeGreaterThanOrEqual(2);
});

test("Terminal keeps the selected session when a previous session emits a frame", async () => {
  const app = await openTerminal({
    "pty.list": () => ({ sessions: [terminalRow("first"), terminalRow("second")] }),
    "pty.attach": (params) => {
      const id = (params as { session_id: string }).session_id;
      return terminalSnapshot(`title-${id}`, `screen-${id}`);
    },
  });
  await openModuleTab(app, "Terminal");
  await app.waitFor("label:Close title-first");
  await app.press("second-shell");
  await app.waitFor("label:Close title-second");
  await app.host.send("aleph.event", { topic: "pty.screen", data: {
    session_id: "first", seq: 4, rows: 4, cols: 30,
    patch: { title: "old-frame", rows: [{ row: 0, runs: [{ text: "old-output" }] }] },
  } });
  expect(app.shows("label:Close title-second")).toBe(true);
  expect(app.shows("screen-second")).toBe(true);
  expect(app.shows("old-output")).toBe(false);
});

test("Terminal tab puts session controls below its sidebar row and fills the main pane", async () => {
  const app = await openTerminal({
    "pty.list": () => ({ sessions: [terminalRow("first"), terminalRow("second")] }),
    "pty.attach": (params) => {
      const { session_id } = params as { session_id: string };
      return terminalSnapshot(session_id, `screen-${session_id}`);
    },
  }, 1100);
  await openModuleTab(app, "Terminal");
  await app.waitFor("screen-first");
  const terminalRowFrame = app.layout("label:Open Terminal")!;
  const create = app.layout("label:New terminal")!;
  const session = app.layout("text:second-shell")!;
  const screen = app.layout("label:Terminal screen")!;
  const main = app.layout("id:panel-main-pane")!;
  expect(create.y).toBeGreaterThanOrEqual(terminalRowFrame.y + terminalRowFrame.height);
  expect(create.x + create.width).toBeLessThanOrEqual(main.x);
  expect(session.x + session.width).toBeLessThanOrEqual(main.x);
  expect(screen.width).toBeGreaterThan(main.width - 48);
  expect(app.shows("label:Close workspace")).toBe(false);
  expect(app.shows("Refresh browser binding")).toBe(false);
  await app.press("text:second-shell");
  await app.waitFor("screen-second");
  await openModuleTab(app, "Dashboard");
  expect(app.shows("label:New terminal")).toBe(false);
  await openModuleTab(app, "Terminal");
  await app.waitFor("label:New terminal");
  expect(rpcCalls(app, "pty.spawn")).toBe(0);
});

test("Terminal tab keeps session controls inside the main pane in a compact window", async () => {
  const app = await openTerminal({ "pty.list": () => ({ sessions: [] }) }, 390);
  await openModuleTab(app, "Terminal");
  await app.waitFor("No terminal sessions");
  const create = app.layout("label:New terminal")!;
  const main = app.layout("id:panel-main-pane")!;
  expect(create.x).toBeGreaterThanOrEqual(main.x);
  expect(app.shows("Open workspace")).toBe(false);
  expect(rpcCalls(app, "pty.spawn")).toBe(0);
});

test("Terminal retries an unchanged grid after a transient resize failure", async () => {
  const grid = (params: unknown) => {
    const { rows, cols } = params as { rows: number; cols: number };
    return { rows, cols };
  };
  let attempts = 0;
  const app = await openTerminal({
    "pty.list": () => ({ sessions: [terminalRow("first")] }),
    "pty.attach": () => terminalSnapshot("First", "screen-first"),
    "pty.resize": () => {
      if (++attempts === 1) throw new Error("Resize briefly unavailable");
      return {};
    },
  }, 1100);
  await openModuleTab(app, "Terminal");
  await app.waitUntil(() => attempts >= 2);
  const sizes = rpcParams(app, "pty.resize").map(grid);
  expect(sizes[1]).toEqual(sizes[0]);
  expect(app.shows("Retry resize")).toBe(false);
});

test("settings policies refreshes standing grants after confirmed revocation", async () => {
  let refused = true;
  let grants = [{
    fingerprint: "grant-bash-01", tool: "bash", summary: "bash: git status", scope: "always",
    granted_at_ms: 1_766_000_000_000, granted_by: "operator",
  }];
  const base = gateway({
    "config.get_tool_permissions": () => ({
      exec_tier: "standard", tiers: [{ id: "standard" }], mode: "default", modes: [{ id: "default" }],
      default: "ask", overrides: {},
    }),
    "agents.tools_schema": () => ({ groups: [] }),
    "exec.grants.list": () => ({ grants }),
    "exec.grant.revoke": () => {
      grants = [];
      return { ok: true };
    },
  });
  const app = await openPanel({ host: { handlers: {
    ...base,
    "aleph.rpc": async (call: { method: string; params: unknown }) => call.method === "exec.grant.revoke" && refused
      ? { error: { code: -32000, message: "Permission denied" } }
      : base["aleph.rpc"](call),
  } } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Policies");
  await app.waitFor("text:bash: git status");
  await app.press("label:Revoke grant for bash: git status");
  await app.press("label:Confirm grant revocation");
  await app.waitFor("Permission denied");
  expect(app.shows("text:bash: git status")).toBe(true);
  expect(rpcCalls(app, "exec.grants.list")).toBe(1);

  refused = false;
  await app.press("label:Revoke grant for bash: git status");
  await app.press("label:Confirm grant revocation");
  await app.waitFor("Standing grant revoked.");
  expect(app.shows("text:bash: git status")).toBe(false);
  expect(rpcParams(app, "exec.grant.revoke")).toEqual([{
    fingerprint: "grant-bash-01", scope: "always",
  }, {
    fingerprint: "grant-bash-01", scope: "always",
  }]);
  expect(rpcCalls(app, "exec.grants.list")).toBe(2);
});

test("Gateway Search filters its catalog and preserves the compact list", async () => {
  const app = await openPanel({ width: 1320, height: 844, host: { handlers: gateway({
    "search_config.get": () => ({ supports_patch_v1: true, enabled: true, default_provider: "", max_results: 100, timeout_seconds: 300, backends: [] }),
    "fetch_config.get": () => ({ supports_patch_v1: true, backends: [] }),
  }) } });
  await openModuleTab(app, "Chat");
  await app.press("label:Chat tools and pages");
  await app.press("label:More: Settings");
  await app.press("label:Settings page: Search");
  await app.waitFor("label:Filter search providers");
  await app.type("label:Filter search providers", "GOOG");
  expect(app.shows("label:Brave Search")).toBe(false);
  await app.setViewport(390, 844);
  await app.press("label:Google Custom Search");
  await app.waitFor("label:Search engine ID");
  expect(app.shows("label:Filter search providers")).toBe(false);
  await app.press("label:Back to list");
  await app.waitFor("label:Filter search providers");
  expect(app.shows("label:Brave Search")).toBe(false);
  expect(rpcCalls(app, "search_config.get")).toBe(1);
  expect(rpcCalls(app, "fetch_config.get")).toBe(1);
});

test("Gateway Search renders each preset and preserves extended global values during a Fetch failure", async () => {
  let fetchReads = 0;
  const app = await openPanel({ width: 1320, height: 844, host: { handlers: gateway({
    "search_config.get": () => ({ supports_patch_v1: true, enabled: false, default_provider: "",
      max_results: 100, timeout_seconds: 300, backends: [] }),
    "fetch_config.get": () => ++fetchReads === 1 ? new FixtureRefusal("Fetch unavailable")
      : ({ supports_patch_v1: true, backends: [] }),
  }) } });
  await openModuleTab(app, "Chat");
  await app.press("label:Chat tools and pages");
  await app.press("label:More: Settings");
  await app.press("label:Settings page: Search");
  await app.waitFor("label:Retry Fetch");
  await app.press("label:Search settings");
  await app.waitFor("label:Maximum search results");
  expect(app.value("label:Maximum search results")).toBe("100");
  expect(app.value("label:Search timeout (seconds)")).toBe("300");

  const presets = [
    ["Tavily", true, true, false, false],
    ["Brave Search", true, true, false, false],
    ["Google Custom Search", true, true, true, false],
    ["Bing", true, true, false, false],
    ["SearXNG", false, true, false, true],
    ["Exa", true, true, false, false],
    ["Firecrawl", true, true, false, false],
    ["DuckDuckGo", false, false, false, false],
    ["Jina", true, false, false, false],
  ] as const;
  for (const [name, key, url, engineId, engines] of presets) {
    await app.press(`label:${name}`);
    await app.waitFor("label:Test connection");
    expect(app.shows("label:API key")).toBe(key);
    expect(app.shows("label:Base URL")).toBe(url);
    expect(app.shows("label:Search engine ID")).toBe(engineId);
    expect(app.shows("label:SearXNG engines")).toBe(engines);
  }
  await app.press("label:Retry Fetch");
  await app.waitFor("label:Add Crawl4AI");
  expect(rpcCalls(app, "search_config.get")).toBe(1);
  expect(rpcCalls(app, "fetch_config.get")).toBe(2);
});

test("Gateway Search reconciles an acknowledged save without repeating it", async () => {
  const brave = { name: "brave", provider_type: "brave", has_api_key: true, verified: false };
  let reads = 0;
  let patch: Record<string, unknown> | undefined;
  const app = await openPanel({ width: 1320, height: 844, host: { handlers: gateway({
    "search_config.get": () => {
      if (++reads === 2) return new FixtureRefusal("readback unavailable");
      return { supports_patch_v1: true, enabled: true, default_provider: "", max_results: 5, timeout_seconds: 10,
        backends: [{ ...brave, ...(patch ? { base_url: "https://fixture.example.org" } : {}) }] };
    },
    "search_config.update": params => {
      patch = (params as { patch: Record<string, unknown> }).patch;
      return { success: true, reload_impact: { kind: "restart" } };
    },
    "fetch_config.get": () => ({ supports_patch_v1: true, backends: [] }),
  }) } });
  await openModuleTab(app, "Chat");
  await app.press("label:Chat tools and pages");
  await app.press("label:More: Settings");
  await app.press("label:Settings page: Search");
  await app.press("label:Brave Search · Configured");
  await app.type("label:Base URL", "https://fixture.example.org");
  await app.press("label:Save");
  await app.waitFor("label:Retry readback");
  await app.press("label:Retry readback");
  await app.waitFor("Restart Gateway to apply the saved settings.");
  expect(patch).toEqual({ backends: [{ name: "brave", base_url: "https://fixture.example.org" }] });
  expect(rpcCalls(app, "search_config.update")).toBe(1);
  expect(rpcCalls(app, "search_config.get")).toBe(3);
});

test("Gateway Search only enables the default action after saved verification", async () => {
  let verified = false;
  let defaultProvider = "";
  const probes: unknown[] = [];
  const app = await openPanel({ width: 1320, height: 844, host: { handlers: gateway({
    "search_config.get": () => ({ supports_patch_v1: true, enabled: true, default_provider: defaultProvider,
      max_results: 5, timeout_seconds: 10,
      backends: [{ name: "brave", provider_type: "brave", has_api_key: true, verified }] }),
    "search_config.test": params => {
      const { idempotency_key, ...fields } = params as Record<string, unknown>;
      expect(typeof idempotency_key).toBe("string");
      probes.push(fields);
      verified = fields.mode === "saved";
      return { success: true, verified };
    },
    "search_config.update": params => {
      defaultProvider = (params as { patch: { default_provider: string } }).patch.default_provider;
      return { success: true };
    },
    "fetch_config.get": () => ({ supports_patch_v1: true, backends: [] }),
  }) } });
  await openModuleTab(app, "Chat");
  await app.press("label:Chat tools and pages");
  await app.press("label:More: Settings");
  await app.press("label:Settings page: Search");
  await app.press("label:Brave Search · Configured");
  await app.type("label:Base URL", "https://draft.example.org");
  await app.press("label:Test connection");
  await app.waitFor("Draft connection succeeded. Save and test it to verify the provider.");
  expect(rpcCalls(app, "search_config.get")).toBe(1);
  await app.press("label:Brave Search · Configured");
  await app.press("label:Test connection");
  await app.waitFor("Saved connection verified.");
  await app.press("label:Set as default");
  await app.waitFor("label:Brave Search · Default");
  expect(probes).toEqual([
    { name: "brave", mode: "draft", base_url: "https://draft.example.org" },
    { name: "brave", mode: "saved" },
  ]);
  expect(defaultProvider).toBe("brave");
  expect(rpcCalls(app, "search_config.update")).toBe(1);
});

test("Gateway Search creates and removes a custom service in Chinese", async () => {
  let language = "en";
  let backend: { name: string; provider_type: string; base_url: string; engines: string } | undefined;
  const app = await openPanel({ width: 1320, height: 844, host: { handlers: gateway({
    "general_config.get": () => ({ language }),
    "general_config.update": params => { language = (params as { language: string }).language; return {}; },
    "search_config.get": () => ({ supports_patch_v1: true, enabled: true, default_provider: "",
      max_results: 5, timeout_seconds: 10, backends: backend ? [backend] : [] }),
    "search_config.update": params => {
      backend = (params as { patch: { backends: NonNullable<typeof backend>[] } }).patch.backends[0];
      return { success: true };
    },
    "search_config.deleteBackend": () => { backend = undefined; return { success: true }; },
    "fetch_config.get": () => ({ supports_patch_v1: true, backends: [] }),
  }) } });
  await openModuleTab(app, "Chat");
  await app.press("label:Chat tools and pages");
  await app.press("label:More: Settings");
  await app.press("label:Settings page: General");
  await app.press("label:Chinese");
  await app.press("label:设置页：搜索");
  await app.press("label:添加自定义搜索服务");
  await app.press("id:Provider type searxng");
  await app.type("label:服务名称", "office");
  await app.clear("label:Base URL");
  await app.type("label:Base URL", "https://office.example.org");
  await app.type("label:SearXNG 引擎", "bing");
  await app.press("label:保存");
  await app.waitFor("label:office · 已配置");
  expect(backend).toEqual({ name: "office", provider_type: "searxng", base_url: "https://office.example.org", engines: "bing" });
  await app.press("label:移除服务");
  await app.press("label:取消");
  expect(rpcCalls(app, "search_config.deleteBackend")).toBe(0);
  await app.press("label:移除服务");
  await app.press("label:确认移除");
  await app.waitFor("label:office · 已配置", { state: "gone" });
  expect(rpcCalls(app, "search_config.deleteBackend")).toBe(1);
});

test("Gateway Search keeps Fetch editable with a legacy Search response", async () => {
  let fetchPatch: unknown;
  const app = await openPanel({ width: 1320, height: 844, host: { handlers: gateway({
    "search_config.get": () => ({ enabled: true, default_provider: "", max_results: 5, timeout_seconds: 10, backends: [] }),
    "fetch_config.get": () => ({ supports_patch_v1: true, backends: fetchPatch
      ? [{ name: "crawl4ai", provider_type: "crawl4ai", base_url: "https://crawl.example.org", timeout_seconds: 30 }]
      : [] }),
    "fetch_config.update": params => {
      fetchPatch = (params as { patch: unknown }).patch;
      return { success: true, reload_impact: { kind: "restart" } };
    },
  }) } });
  await openModuleTab(app, "Chat");
  await app.press("label:Chat tools and pages");
  await app.press("label:More: Settings");
  await app.press("label:Settings page: Search");
  await app.waitFor("Upgrade the Gateway to edit or test these settings.");
  await app.press("label:Add Crawl4AI");
  await app.type("label:Base URL", "https://crawl.example.org");
  await app.press("label:Save");
  await app.waitFor("Restart Gateway to apply the saved settings.");
  expect(fetchPatch).toEqual({ backends: [{ name: "crawl4ai", provider_type: "crawl4ai", base_url: "https://crawl.example.org", timeout_seconds: 30 }] });
  await app.press("label:Firecrawl Fetch");
  await app.waitFor("Shared key required");
  await app.press("label:Open Firecrawl Search settings");
  await app.waitFor("label:API key");
  expect(rpcCalls(app, "search_config.update")).toBe(0);
  expect(rpcCalls(app, "fetch_config.test")).toBe(0);
});

const securityGet = "security_config.get";
const securityUpdate = "security_config.update";
const rateBucket = { max_requests: 20, window_secs: 60, burst_allow: 5 };
const initialSecurity = {
  revision: "rev-1",
  network_access: "localhost",
  ssrf_enabled: true,
  ssrf_allow_private_network: false,
  ssrf_max_redirects: 5,
  ssrf_allowed_hosts: ["internal.example"],
  ssrf_blocked_hosts: ["blocked.example"],
  shell_security: { enable_custom_patterns: true, custom_blocked: [
    { pattern: "^legacy-a" }, { pattern: "^legacy-b", reason: "Keep this row" },
  ] },
  custom_pii_rules: [],
  secrets_protection: {},
  sandbox_rate_limit: { enabled: true, read: rateBucket, write: rateBucket, dangerous: rateBucket, admin: rateBucket },
  builtin_pii: { enabled: true, email: true, phone: false, id_card: true, bank_card: false },
};

async function openSecurity(answers: Answers, options: Partial<OpenOptions> = {}) {
  const app = await openPanel({ ...options, host: { handlers: gateway({ [securityGet]: () => initialSecurity, ...answers }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Security");
  await app.waitFor("label:Save security settings");
  return app;
}

test("Security form edits rule rows, limits, and built-in PII in one save", async () => {
  const app = await openSecurity({ [securityUpdate]: () => ({ needs_restart: true }) });
  await app.press("label:Remove blocked rule 1");
  expect(app.value("label:Blocked rule 1 pattern")).toBe("^legacy-b");
  await app.press("label:Add blocked rule");
  await app.type("label:Blocked rule 2 pattern", "^sample-one");
  await app.press("label:Add dangerous rule");
  await app.type("label:Dangerous rule 1 pattern", "^sample-two");
  await app.type("label:Dangerous rule 1 reason", "Sample confirmation");
  await app.press("label:Add virtual key");
  await app.type("label:Virtual key 1 alias", "sample-alias");
  await app.type("label:Virtual key 1 secret name", "SAMPLE_KEY");
  await app.press("label:Add leak pattern");
  await app.type("label:Leak pattern 1 name", "Fixture");
  await app.type("label:Leak pattern 1 pattern", "sample_[a-z]+");
  for (const [bucket, label, value] of [
    ["Read", "max requests", "21"], ["Write", "window seconds", "61"],
    ["Dangerous", "burst allowance", "6"], ["Admin", "max requests", "11"],
  ]) {
    await app.clear(`label:${bucket} ${label}`);
    await app.type(`label:${bucket} ${label}`, value);
  }
  await app.press("label:Add custom PII rule");
  await app.type("label:Custom PII rule 1 name", "Fixture ID");
  await app.type("label:Custom PII rule 1 pattern", "SAMPLE-[0-9]+");
  await app.clear("label:Custom PII rule 1 placeholder");
  await app.type("label:Custom PII rule 1 placeholder", "[FIXTURE]");
  await app.press("label:Custom PII rule 1 severity");
  await app.press("label:High");
  await app.press("label:Custom PII rule 1 action");
  await app.press("label:Warn");
  await app.press("label:Enable phone detection");
  await app.press("label:Save security settings");
  await app.waitFor("Security settings saved. Restart the Gateway to apply all changes.");
  const [{ idempotency_key, ...request }] = rpcParams(app, securityUpdate);
  expect(idempotency_key).toMatch(/^[0-9a-f-]{36}$/);
  expect(rpcCalls(app, securityUpdate)).toBe(1);
  const { revision, ...legacy } = initialSecurity;
  expect(request).toEqual({ ...legacy, expected_revision: revision, builtin_pii: { phone: true },
    shell_security: { enable_custom_patterns: true,
      custom_blocked: [{ pattern: "^legacy-b", reason: "Keep this row" }, { pattern: "^sample-one" }],
      custom_danger: [{ pattern: "^sample-two", reason: "Sample confirmation" }] },
    secrets_protection: { virtual_keys: [{ alias: "sample-alias", secret_name: "SAMPLE_KEY" }],
      custom_leak_patterns: [{ name: "Fixture", pattern: "sample_[a-z]+" }] },
    custom_pii_rules: [{ name: "Fixture ID", pattern: "SAMPLE-[0-9]+", placeholder: "[FIXTURE]", severity: "high", action: "warn" }],
    sandbox_rate_limit: { enabled: true, read: { ...rateBucket, max_requests: 21 },
      write: { ...rateBucket, window_secs: 61 }, dangerous: { ...rateBucket, burst_allow: 6 }, admin: { ...rateBucket, max_requests: 11 } },
  });
});

test("Security invalid, conflicting, and readback failures preserve appropriate state", async () => {
  let outcome = "regex";
  const app = await openSecurity({
    [securityGet]: () => outcome === "committed" ? new FixtureRefusal("Offline during readback")
      : outcome === "reloaded" ? { ...initialSecurity, revision: "rev-2", ssrf_max_redirects: 8 } : initialSecurity,
    [securityUpdate]: () => {
      if (outcome === "regex") return new FixtureRefusal("Invalid regex pattern(s): shell blocked rule 1", -32602);
      if (outcome === "conflict") return new FixtureRefusal("Security settings changed since they were loaded", -32031);
      outcome = "committed";
      return { needs_restart: false };
    },
  });
  expect(app.enabled("label:Save security settings")).toBe(false);
  expect(rpcCalls(app, securityUpdate)).toBe(0);
  await app.clear("label:Maximum redirects");
  await app.type("label:Maximum redirects", "256");
  await app.press("label:Save security settings");
  await app.waitFor("Maximum redirects must be a whole number from 0 to 255.");
  expect(rpcCalls(app, securityUpdate)).toBe(0);
  await app.clear("label:Maximum redirects");
  await app.type("label:Maximum redirects", "7");
  await app.clear("label:Read window seconds");
  await app.type("label:Read window seconds", "9007199254740992");
  await app.press("label:Save security settings");
  await app.waitFor("Read window seconds must be a whole number from 0 to 9007199254740991.");
  expect(rpcCalls(app, securityUpdate)).toBe(0);
  await app.clear("label:Read window seconds");
  await app.type("label:Read window seconds", "60");
  await app.clear("label:Blocked rule 1 pattern");
  await app.type("label:Blocked rule 1 pattern", "[");
  await app.press("label:Save security settings");
  await app.waitFor("Invalid regex pattern(s): shell blocked rule 1");
  expect(app.value("label:Blocked rule 1 pattern")).toBe("[");
  expect(app.value("label:Maximum redirects")).toBe("7");
  await app.press("label:Save security settings");
  await app.waitFor("Invalid regex pattern(s): shell blocked rule 1");
  const [first, retry] = rpcParams(app, securityUpdate);
  expect(typeof first?.idempotency_key).toBe("string");
  expect(retry?.idempotency_key).toBe(first?.idempotency_key);
  await app.clear("label:Blocked rule 1 pattern");
  await app.type("label:Blocked rule 1 pattern", "safe-pattern");
  outcome = "conflict";
  await app.press("label:Save security settings");
  await app.waitFor("Security settings changed since they were loaded");
  expect(rpcParams(app, securityUpdate).at(-1)?.idempotency_key).not.toBe(first?.idempotency_key);
  expect(app.value("label:Blocked rule 1 pattern")).toBe("safe-pattern");
  outcome = "reloaded";
  await app.press("label:Reload security settings and discard draft");
  await app.waitUntil(() => app.value("label:Maximum redirects") === "8");
  await app.press("label:Use all networks");
  await app.press("label:Save security settings");
  await app.press("label:Cancel access changes");
  expect(rpcCalls(app, securityUpdate)).toBe(3);
  await app.press("label:Save security settings");
  await app.press("label:Confirm access changes");
  await app.waitFor("Security settings saved. Reload to read the current settings.");
  expect(rpcCalls(app, securityUpdate)).toBe(4);
  expect(rpcParams(app, securityUpdate).at(-1)?.expected_revision).toBe("rev-2");
});

const ticketCreate = "gateway.ticket.create";
const qrLabel = "label:Pairing QR code";
const ticketTime = 2_000_000_000_000;
const pairingUrl = "https://first.example/v1/panel/?ticket=fixture%2Bcode&source=test";

async function createPairingTicket(app: Awaited<ReturnType<typeof openSecurity>>) {
  await app.press("label:Create pairing ticket");
  await app.waitFor("label:Copy pairing code");
}

test("Security pairing QR uses the selected copyable URL", async () => {
  const longUrl = `https://second.example/v1/panel/?ticket=${"x".repeat(4000)}`;
  const app = await openSecurity({
    "gateway.devices.list": () => ({ devices: [] }),
    [ticketCreate]: () => ({ ticket: "fixture-code", urls: [pairingUrl, longUrl], expires_at: ticketTime + 60_000 }),
  }, { clock: { time: ticketTime } });
  await app.type("label:Pairing user ID", "fixture-user");
  await createPairingTicket(app);
  await app.waitFor(qrLabel);
  await app.press("label:Copy pairing link");
  expect(app.clipboard()).toBe(pairingUrl);
  await app.press("label:Pairing link");
  await app.press("label:second.example");
  await app.waitFor("QR code unavailable for this link.");
  expect(app.shows(qrLabel)).toBe(false);
  await app.press("label:Copy pairing link");
  expect(app.clipboard()).toBe(longUrl);
  expect(rpcCalls(app, ticketCreate)).toBe(1);
});

test("Security hides expired and replaced pairing QR material", async () => {
  let count = 0;
  const app = await openSecurity({
    "gateway.devices.list": () => ({ devices: [] }),
    "gateway.token.rotate": () => ({ rotated: true }),
    [ticketCreate]: () => {
      count++;
      return { ticket: `fixture-code-${count}`, urls: [pairingUrl], expires_at: ticketTime + (count === 1 ? 3000 : 60_000) };
    },
  }, { clock: { time: ticketTime } });
  await app.type("label:Pairing user ID", "fixture-user");
  await createPairingTicket(app);
  await app.waitFor(qrLabel);
  await app.clock!.runFor(3500);
  expect(app.shows(qrLabel)).toBe(false);
  expect(app.shows("fixture-code-1")).toBe(false);
  await createPairingTicket(app);
  await app.waitFor(qrLabel);
  await app.press("label:Hide pairing ticket");
  expect(app.shows(qrLabel)).toBe(false);
  await createPairingTicket(app);
  await app.press("label:Rotate Gateway token");
  await app.press("label:Confirm credential change");
  await app.waitFor("Gateway token rotated.");
  expect(app.shows(qrLabel)).toBe(false);
  await createPairingTicket(app);
  await app.waitFor(qrLabel);
  await app.host.send("aleph.connection", { ...CONNECTED, subject: "another-fixture-user" });
  await app.waitUntil(() => !app.shows(qrLabel));
  expect(app.shows("fixture-code-4")).toBe(false);
});

test("desktop Settings routes within its own sidebar", async () => {
  const app = await openPanel({ host: { handlers: gateway() } });
  await openModuleTab(app, "Chat");
  const switcher = "label:Chat tools and pages";
  await app.press(switcher);
  await app.press("label:More: Settings");
  await app.waitFor("label:Search settings");
  expect(app.shows("label:Open Dashboard")).toBe(false);
  expect(app.shows("id:Scheme light")).toBe(false);
  expect(rpcCalls(app, "security_config.get")).toBe(0);
  await app.press("label:Settings page: Appearance");
  await app.waitFor("id:Scheme light");
  await app.type("label:Search settings", "secur");
  expect(app.shows("label:Settings page: Appearance")).toBe(false);
  await app.press("label:Settings page: Security");
  await app.waitFor("Refresh security settings");
  expect(app.shows("id:Scheme light")).toBe(false);
  await app.press(switcher);
  await app.press("label:More: Chat");
  await app.waitFor("label:Message");
  expect(app.shows("label:Search settings")).toBe(false);
});

test("Security edits typed rules and rate limits through the Core save and readback", async () => {
  const lane = { max_requests: 0, window_secs: 60, burst_allow: 0 };
  const initial = {
    network_access: "localhost", ssrf_enabled: true, ssrf_allow_private_network: false,
    ssrf_max_redirects: 5, ssrf_allowed_hosts: [], ssrf_blocked_hosts: [],
    shell_security: { enable_custom_patterns: false }, custom_pii_rules: [],
    secrets_protection: { virtual_keys: [{ alias: "release", secret_name: "release-key" }] },
    sandbox_rate_limit: { enabled: true, read: lane, write: lane, dangerous: lane, admin: lane },
  };
  let current = initial;
  const app = await openPanel({ host: { handlers: gateway({
    "security_config.get": () => current,
    "security_config.update": (params) => {
      const { idempotency_key, ...config } = params as typeof initial & { idempotency_key: string };
      expect(idempotency_key).toBeTruthy();
      current = config;
      return { needs_restart: false };
    },
  }) } });
  await openModuleTab(app, "Chat");
  await app.press("label:Chat tools and pages");
  await app.press("label:More: Settings");
  await app.press("label:Settings page: Security");
  await app.waitFor("label:Enable custom shell rules");
  await app.press("label:Enable custom shell rules");
  await app.press("label:Add blocked rule");
  await app.type("label:Blocked rule 1 pattern", "fixture-command");
  await app.type("label:Read max requests", "5");
  await app.press("label:Save security settings");
  await app.waitFor("Security settings saved.");
  expect(rpcCalls(app, "security_config.get")).toBe(2);
  expect(current.shell_security).toEqual({ enable_custom_patterns: true, custom_blocked: [{ pattern: "fixture-command" }], custom_danger: [] });
  expect(current.sandbox_rate_limit.read).toEqual({ ...lane, max_requests: 5 });
  expect(current.secrets_protection).toEqual({ ...initial.secrets_protection, custom_leak_patterns: [] });
});

test("settings general renders native autostart receipts independently of Gateway", async () => {
  let status: unknown = { status: "disabled" };
  let finishSet!: (receipt: unknown) => void;
  let startSet!: () => void;
  const started = new Promise<void>((resolve) => { startSet = resolve; });
  const receipt = new Promise<unknown>((resolve) => { finishSet = resolve; });
  const app = await openPanel({ host: { handlers: {
    ...gateway(),
    "aleph.connection": () => ({ state: "disconnected", endpoint: ENDPOINT, subject: null, pairing: false }),
    "aleph.autostart.status": () => status,
    "aleph.autostart.set": () => { startSet(); return receipt; },
  } } });
  await app.waitFor("Disconnected from Aleph");
  await app.press("label:Settings");
  await app.press("label:Settings page: General");
  await app.waitFor("Launch at login is off.");
  const setting = app.press("Turn on launch at login");
  try {
    await started;
    expect(app.shows("Launch at login is on.")).toBe(false);
  } finally {
    finishSet({ status: "failed" });
    await setting;
  }
  await app.waitFor("Could not confirm the launch at login setting.");
  expect(app.shows("Launch at login is on.")).toBe(false);
  expect(app.host.calls().filter((call) => call.name === "aleph.autostart.set").map((call) => call.data)).toEqual([{ enabled: true }]);
  expect(rpcCalls(app, "general_config.get")).toBe(0);
  expect(rpcCalls(app, "aleph.autostart.set")).toBe(0);

  status = { status: "enabled" };
  await app.press("Read launch at login status");
  await app.waitFor("Launch at login is on.");
  status = { status: "requires_approval" };
  await app.press("label:Back to Settings");
  await app.press("label:Settings page: General");
  await app.waitFor("Approve Aleph in System Settings to launch at login.");
  status = { status: "unavailable", reason: "not_app_bundle" };
  await app.press("Read launch at login status");
  await app.waitFor("Launch at login requires an installed Aleph app.");

  const web = await openPanel({ platform: "web", width: 390, host: { handlers: gateway() } });
  await web.host.send("aleph.route.changed", { settings: "general" });
  await web.waitFor("Launch at login is available in the desktop app.");
  expect(web.host.calls().filter((call) => call.name.startsWith("aleph.autostart."))).toEqual([]);
});

test("legacy glass prefs open as Pleiades", async () => {
  const original = JSON.stringify({ version: 1, appearance: { mode: "glass", material: "aurora", accent: "rose" } });
  const app = await openPanel({ host: { handlers: gateway() }, storage: { [LAYOUT_KEY]: OVERVIEW_LAYOUT, [PREFS_KEY]: original } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Appearance");
  await app.waitFor("Pleiades ✓");
  expect(app.shows("Dark ✓")).toBe(true);
  expect(app.shows("Clear ✓")).toBe(true);
  expect(app.shows("Cloud Line ✓")).toBe(true);
  await app.press("id:Light theme sunrise");
  await app.waitFor("Sunrise ✓");
  const saved = JSON.parse((await app.storage())[PREFS_KEY]).appearance;
  expect(saved).toMatchObject({ scheme: "dark", light: "sunrise", dark: "pleiades", translucency: "clear" });
  expect(saved.mode).toBe(undefined);
  expect(saved.accent).toBe(undefined);
  expect(saved.material).toBe(undefined);

  const web = await openPanel({ platform: "web", width: 390, host: { handlers: gateway() }, storage: { [PREFS_KEY]: JSON.stringify({ version: 1, appearance: saved }) } });
  await web.host.send("aleph.route.changed", { settings: "appearance" });
  await web.waitFor("Pleiades ✓");
  await web.press("id:Scheme light");
  await web.press("id:Translucency solid");
  await web.waitFor("Solid ✓");
  expect(JSON.parse((await web.storage())[PREFS_KEY]).appearance).toMatchObject({ scheme: "light", translucency: "solid" });
  await web.waitFor("Live preview");
  await web.press("id:Chat diff layout unified");
  await web.press("Reset appearance");
  await web.waitFor("System ✓");
  const reset = JSON.parse((await web.storage())[PREFS_KEY]);
  expect(reset.appearance).toMatchObject({ scheme: "system", light: "cloudLine", dark: "andromeda", translucency: "frosted" });
  expect(reset.diffViewMode).toBe("unified");
});

test("system scheme follows the system appearance without rewriting prefs", async () => {
  const app = await openPanel({ colorScheme: "light", host: { handlers: gateway() } });
  await openModuleTab(app, "Chat");
  const pane = () => app.viewStyle("id:panel-main-pane")?.backgroundColor?.toUpperCase();
  await app.waitUntil(() => pane() === "#FFFFFFC7");
  const before = (await app.storage())[PREFS_KEY];
  await app.setColorScheme("dark");
  await app.waitUntil(() => pane() === "#050B22C7");
  expect((await app.storage())[PREFS_KEY]).toBe(before);
});

test("the sidebar lies flush on the ground and the main pane floats 6 px off it", async () => {
  const app = await openPanel({ colorScheme: "light", host: { handlers: gateway() } });
  await openModuleTab(app, "Chat");
  await app.waitFor("label:Chat tools and pages");
  const sidebar = app.layout("id:desktop-chat-sidebar")!;
  const main = app.layout("id:panel-main-pane")!;
  expect([sidebar.x, sidebar.y, sidebar.height]).toEqual([0, 0, 768]);
  expect(app.viewStyle("id:desktop-chat-sidebar")?.backgroundColor).toBeUndefined();
  expect(main.x).toBe(sidebar.x + sidebar.width);
  expect([main.y, 1024 - (main.x + main.width), 768 - (main.y + main.height)]).toEqual([6, 6, 6]);
});

test("theme quick toggle cycles system, light and dark", async () => {
  const app = await openPanel({ host: { handlers: gateway() } });
  await openModuleTab(app, "Chat");
  await app.press("label:Panel theme");
  expect(app.shows("id:Panel theme glass")).toBe(false);
  await app.press("id:Panel theme dark");
  await app.press("label:Settings");
  await app.press("label:Settings page: Appearance");
  await app.waitFor("text:Dark ✓");
  for (const [id, title] of [["system", "System"], ["light", "Light"], ["dark", "Dark"]]) {
    await app.press(`id:Scheme ${id}`);
    await app.press("label:Panel theme");
    await app.waitFor(`id:Panel theme ${id}`);
    expect(app.shows(`text:${title} ✓`)).toBe(true);
    await app.keyboard.press("Escape");
  }
});

test("Desktop opens Canvas HTML in the browser without reading the HTML asset", async () => {
  const canvas = {
    id: "cv-native", title: "HTML fixture", revision: 1, created_at_ms: 1, updated_at_ms: 1,
    shapes: [{ type: "html", id: "fixture-frame", asset_id: "fixture-asset", z: "V", x: 16, y: 16, w: 230, h: 110 }],
  };
  const app = await openPanel({ host: { handlers: {
    ...gateway({
      "canvas.list": () => ({ canvases: [{ ...canvas, shape_count: 1 }] }),
      "canvas.get": () => ({ canvas, selection: [] }),
    }),
    "aleph.connection": () => ({ ...CONNECTED, browser_origin: "https://aleph.test" }),
  } } });
  await openModuleTab(app, "Chat");
  await app.setViewport(1320, 844);
  await openCanvasWorkspace(app);
  await app.waitFor("label:Open canvas HTML fixture");
  await app.press("label:Open canvas HTML fixture");
  await app.waitFor("Open Canvas HTML in browser");
  expect(rpcParams(app, "canvas.get")).toContainEqual({ canvas_id: canvas.id });
  const canvasReads = rpcCalls(app, "canvas.get");
  await app.press("label:Close Canvas library");
  await app.waitFor("label:Open workspace");
  await app.keyboard.press("enter");
  await app.waitFor("Open Canvas HTML in browser");
  await app.setViewport(390, 844);
  await app.waitFor("Open Canvas HTML in browser");
  await app.setViewport(1320, 844);
  await app.waitFor("Open Canvas HTML in browser");
  expect(rpcCalls(app, "canvas.get")).toBe(canvasReads + 1);
  expect(rpcCalls(app, "canvas.asset.read_chunk")).toBe(0);
  expect(app.count("label:Canvas HTML frame")).toBe(0);
});

test("Chat workspace restores focus to the opener only for its own view", async () => {
  const app = await openPanel({ host: { handlers: {
    ...gateway({ "browser.workspace": () => ({ type: "tabs", tabs: [] }) }),
    "aleph.connection": () => ({ ...CONNECTED, native_browser_workspace: true }),
  } } });
  await openModuleTab(app, "Chat");
  await app.setViewport(1320, 844);
  const browser = "id:panel-main-pane >> label:Browser";
  await app.press(browser);
  await app.press("label:Back to Chat");
  await app.waitFor("label:Open workspace");
  // The first chat starter follows the Browser opener in the Tab order.
  await app.keyboard.press("tab");
  await app.keyboard.press("enter");
  expect(app.value("label:Message")).toContain("Search today's tech headlines");

  await app.press(browser);
  await app.press("label:Workspace views >> Canvas");
  await app.press("label:Close Canvas library");
  await app.waitFor("label:Open workspace");
  // The band toggle reopens the selected view. The Browser opener would reopen Browser.
  await app.keyboard.press("enter");
  await app.waitFor("label:Collapse workspace");
  expect(app.shows("label:Close Canvas library")).toBe(true);
});

test("Settings confirms Gateway reply delivery and clears the value on denied reread", async () => {
  let mode = "typewriter";
  let denied = false;
  const handlers = gateway({
    "behavior_config.get": () => ({ output_mode: mode }),
    "behavior_config.update": (params) => {
      mode = (params as { output_mode: string }).output_mode;
      return { success: true };
    },
  });
  const app = await openPanel({ host: { handlers: {
    ...handlers,
    "aleph.rpc": async (call: { method: string; params: unknown }) => {
      if (denied && call.method === "behavior_config.get") {
        return { error: { code: -32000, message: "permission denied" } };
      }
      return handlers["aleph.rpc"](call);
    },
  } } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Behavior");
  await app.press("Configure reply delivery");
  await app.waitFor("Current mode: Progressive");
  await app.press("Complete reply");
  await app.waitFor("Reply delivery saved.");
  await app.waitFor("Current mode: Complete reply");
  const updates = rpcParams(app, "behavior_config.update") as { output_mode: string; idempotency_key: string }[];
  expect(updates.map((update) => update.output_mode)).toEqual(["instant"]);
  expect(updates[0].idempotency_key.length > 0).toBe(true);
  expect(rpcCalls(app, "behavior_config.get")).toBe(2);
  denied = true;
  await app.press("Refresh reply delivery");
  await app.waitFor("Reply delivery requires administrator permission.");
  expect(app.shows("Current mode: Complete reply")).toBe(false);
});

test("Settings confirms the default provider against the Gateway directory and selected row", async () => {
  let current = "Primary provider";
  const row = (name: string) => ({
    name, enabled: true, verified: true, models: ["test-model"], has_api_key: true,
    is_default: current === name,
  });
  const app = await openPanel({ host: { handlers: gateway({
    "providers.list": () => ({ providers: [row("Primary provider"), row("Secondary provider")] }),
    "providers.get": (params) => ({ provider: row((params as { name: string }).name) }),
    "providers.setDefault": (params) => {
      current = (params as { name: string }).name;
      return { ok: true };
    },
  }) } });
  await app.press("label:Settings");
  const overviewReads = rpcCalls(app, "providers.list");
  await app.press("label:Settings page: Model providers");
  await app.waitFor("label:Primary provider · Default · Verified");
  await app.press("label:Secondary provider · Verified");
  await app.waitFor("A key is on file.");
  await app.press("Set Default");
  await app.waitFor("Default provider saved.");
  expect(rpcParams(app, "providers.setDefault")).toEqual([{ name: "Secondary provider" }]);
  expect(rpcCalls(app, "providers.list") - overviewReads).toBe(2);
  expect(rpcCalls(app, "providers.get")).toBe(2);
  await app.press("Back to model providers");
  await app.waitFor("label:Secondary provider · Default · Verified");
});

test("settings providers confirms CRUD and preserves a masked secret", async () => {
  const current = new Map<string, { name: string; provider_type: string; base_url?: string; enabled: boolean; verified: boolean;
    models: string[]; has_api_key: boolean; is_default: boolean; color: string; timeout_seconds: number; max_tokens: number;
    top_p: number; top_k?: number; model_defs: { id: string; max_output_tokens?: number; compat: { vendor_behavior_profile: string } }[] }>();
  const calls: { method: string; params: unknown }[] = [];
  const app = await openPanel({ host: { handlers: gateway({
    "providers.list": () => ({ providers: [...current.values()] }),
    "providers.get": (params) => ({ provider: current.get((params as { name: string }).name) }),
    "providers.catalog": () => ({ items: [{ id: "custom", display_name: "Fixture preset", default_model: "model-v1",
      protocol: current.get("custom")?.provider_type ?? "openai", base_url: "https://models.invalid/v1", aliases: ["source-alias"],
      roster: [{ id: "model-v1", cost: { basis: "configured", input_per_mtok: 2, output_per_mtok: 4 },
        cost_tiers: [{ min_input_tokens: 100, rates: { basis: "configured", output_per_mtok: current.size ? 9 : 8 } }] }] }] }),
    "providers.create": (params) => {
      calls.push({ method: "providers.create", params });
      const { name, config } = params as { name: string; config: { protocol: string; base_url?: string; models: string[]; enabled: boolean; api_key?: string } };
      current.set(name, { name, provider_type: config.protocol, base_url: config.base_url, enabled: config.enabled,
        verified: false, models: config.models, has_api_key: Boolean(config.api_key), is_default: false,
        color: "#123456", timeout_seconds: 42, max_tokens: 400, top_p: 0.75, top_k: 20,
        model_defs: [{ id: "model-v1", compat: { vendor_behavior_profile: "vendor-fixture" } }] });
      return { ok: true };
    },
    "providers.update": (params) => {
      calls.push({ method: "providers.update", params });
      const { name, config } = params as { name: string; config: { models: string[]; enabled: boolean; api_key?: string;
        top_p: number; clear_sampling?: string[]; model_defs?: NonNullable<ReturnType<typeof current.get>>["model_defs"] } };
      const prior = current.get(name)!;
      current.set(name, { ...prior, enabled: config.enabled, models: config.models, top_p: config.top_p,
        top_k: config.clear_sampling?.includes("top_k") ? undefined : prior.top_k,
        model_defs: config.model_defs ?? prior.model_defs, has_api_key: Boolean(config.api_key) || prior.has_api_key, verified: false });
      return { ok: true };
    },
    "providers.delete": (params) => {
      calls.push({ method: "providers.delete", params });
      current.delete((params as { name: string }).name);
      return { ok: true };
    },
    "providers.test": (params) => {
      const row = current.get((params as { name: string }).name)!;
      row.verified = true;
      return { success: true, latency_ms: 12 };
    },
    "providers.modelsRefresh": () => ({ providers: [{ provider: "custom", models: [{ id: "model-v3" }], ok: true }] }),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Model providers");
  await app.waitFor("No configured providers.");
  await app.type("label:Filter provider presets", "source-alias");
  await app.keyboard.press("Enter");
  await app.waitFor("Setup Fixture preset");
  await app.waitFor("From 100 prompt tokens · Configured tariff · input $2 · output $8");
  expect(rpcCalls(app, "providers.create")).toBe(0);
  expect(rpcParams(app, "providers.catalog")).toEqual([{ view: "all" }]);
  await app.press("label:Choose provider protocol");
  await app.press("label:Use OpenAI Responses protocol");
  await app.type("label:Provider API key", "secret-one");
  await app.press("Save model provider");
  await app.waitFor("Model provider saved.");
  await app.waitFor("From 100 prompt tokens · Configured tariff · input $2 · output $9");
  expect(current.get("custom")?.has_api_key).toBe(true);
  expect(current.get("custom")?.provider_type).toBe("openai-responses");
  expect(app.value("label:Provider API key")).toBe("");
  await app.press("label:Remove model-v1");
  await app.type("label:Provider models", "model-v2");
  await app.press("Add model");
  await app.type("label:Provider models", "model-v1");
  await app.press("Add model");
  await app.press("label:Move model-v1 up");
  await app.press("label:Move model-v1 down");
  await app.type("label:Provider models", "uncommitted-model");
  await app.press("label:Back to model providers");
  await app.waitFor("Discard unsaved changes?");
  await app.press("Keep editing");
  expect(app.value("label:Provider models")).toBe("uncommitted-model");
  await app.clear("label:Provider models");
  expect(app.value("label:Top P")).toBe("0.75");
  await app.clear("label:Top P");
  await app.type("label:Top P", "0.8");
  await app.clear("label:Top K");
  await app.type("label:Max Output Tokens", "0");
  await app.press("Save model provider");
  await app.waitFor("Invalid Max Output Tokens in model override.");
  expect(rpcCalls(app, "providers.update")).toBe(0);
  await app.clear("label:Max Output Tokens");
  await app.type("label:Max Output Tokens", "16000");
  await app.press("Save model provider");
  await app.waitFor("Model provider saved.");
  const update = calls.find((call) => call.method === "providers.update")!.params as { config: Record<string, unknown> };
  expect(update.config.api_key).toBeUndefined();
  expect(update.config.color).toBe("#123456");
  expect(update.config.timeout_seconds).toBe(42);
  expect(update.config.max_tokens).toBe(400);
  expect(update.config.top_p).toBe(0.8);
  expect(update.config.top_k).toBeUndefined();
  expect(update.config.clear_sampling).toEqual(["top_k"]);
  expect(current.get("custom")?.top_k).toBeUndefined();
  expect(update.config.models).toEqual(["model-v2", "model-v1"]);
  expect(current.get("custom")?.model_defs[0]).toEqual({
    id: "model-v1", max_output_tokens: 16000, compat: { vendor_behavior_profile: "vendor-fixture" },
  });
  expect(current.get("custom")?.has_api_key).toBe(true);
  await app.press("Test Connection");
  await app.waitFor("Connection successful");
  await app.press("Refresh provider model catalog");
  await app.waitFor("Provider model catalog refreshed.");
  expect(app.shows("model-v3")).toBe(true);
  await app.press("Delete");
  await app.press("Confirm provider deletion");
  await app.waitFor("Model provider deleted.");
  expect(current.has("custom")).toBe(false);
});

test("settings providers reloads subscription state and keeps the saved model order", async () => {
  let connected = false;
  let models = ["codex-a", "codex-b"];
  const account = () => ({ name: "openai-codex", provider_type: "codex", models, timeout_seconds: 42,
    enabled: true, verified: connected, has_api_key: false, is_default: false });
  const app = await openPanel({ host: { handlers: gateway({
    "providers.catalog": () => ({ items: [{ id: "codex", display_name: "Codex subscription", protocol: "codex",
      auth_kind: "oauth", aliases: ["openai-codex"], default_model: "codex-a", base_url: "", discoverable: false }] }),
    "providers.list": () => ({ providers: connected ? [account()] : [] }),
    "providers.get": () => ({ provider: account() }),
    "providers.oauthStatus": () => ({ connected, expires_in_seconds: connected ? 3900 : undefined }),
    "providers.oauthLogin": () => { connected = true; return { ok: true }; },
    "providers.oauthLogout": () => { connected = false; return { ok: true }; },
    "providers.update": (params) => {
      models = (params as { config: { models: string[] } }).config.models;
      return { ok: true };
    },
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Model providers");
  await app.waitFor("label:Codex subscription");
  await app.press("label:Codex subscription");
  await app.waitFor("Not connected");
  await app.press("Login with ChatGPT");
  await app.waitFor("Expires in 1h 5m");
  expect(rpcParams(app, "providers.oauthLogin")).toEqual([{ provider: "codex" }]);
  expect(app.shows("label:Provider API key")).toBe(false);
  expect(app.shows("Refresh provider model catalog")).toBe(false);
  await app.press("label:Move codex-b up");
  await app.press("Save model provider");
  await app.waitFor("Model provider saved.");
  expect(models).toEqual(["codex-b", "codex-a"]);
  await app.press("Logout");
  await app.waitFor("Not connected");
  expect(rpcParams(app, "providers.oauthLogout")).toEqual([{ provider: "codex" }]);
});

test("generation directory routes presets and saved providers across modalities", async () => {
  const presets = [
    { id: "multi-fixture", display_name: "Multi fixture", provider_type: "openai", default_model: "multi-v1", modalities: ["image", "video"] },
    { id: "setup-fixture", display_name: "Setup fixture", provider_type: "openai", default_model: "setup-v1",
      modalities: ["image", "video"], notes: "Request a credential before setup.", homepage: "https://example.test/home",
      signup_url: "https://example.test/signup" },
    { id: "speech-fixture", display_name: "Speech fixture", provider_type: "speech", default_model: "voice-v1", modalities: ["speech"] },
    { id: "music-fixture", display_name: "Music fixture", provider_type: "openai_compat", default_model: "music-v1", modalities: ["music"] },
  ];
  const saved = [
    { name: "multi-fixture", generation_type: "video", is_default_for: ["video"], has_api_key: true,
      config: { provider_type: "openai", models: ["multi-v1"], enabled: true, verified: true } },
    { name: "Custom audio", generation_type: "audio", is_default_for: [], has_api_key: false,
      config: { provider_type: "custom", models: ["audio-v1"], enabled: false, verified: false } },
  ];
  const app = await openPanel({ width: 390, host: { handlers: gateway({
    "generation_providers.list": () => saved,
    "generation_providers.list_presets": () => presets,
    "generation_providers.get": (params) => saved.find((row) => row.name === (params as { name: string }).name),
    "generation_config.get": () => ({ output_dir: null, auto_paste_threshold_mb: 10, background_task_threshold_seconds: 30 }),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Generation");
  for (const name of ["Image", "Video", "Audio", "Speech", "Transcription"]) {
    await app.press(`label:${name}`);
    await app.press("Browse generation provider presets");
    await app.waitFor("label:Search generation presets");
    expect(app.shows("Music fixture")).toBe(name === "Audio");
    await app.press("Back to generation providers");
    await app.waitFor("Browse generation provider presets");
  }
  await app.press("label:Image");
  await app.press("Browse generation provider presets");
  await app.waitFor("label:Multi fixture · Configured");
  await app.press("label:Multi fixture · Configured");
  await app.waitFor("label:Generation API key");
  expect(app.value("label:Generation provider name")).toBe("multi-fixture");
  await app.press("Back to generation providers");
  await app.waitFor("CONFIGURED PRESETS");
  await app.waitFor("label:multi-fixture · Default");
  await app.waitFor("multi-v1 · Verified");
  await app.press("Browse generation provider presets");
  await app.press("label:Setup fixture");
  await app.waitFor("Request a credential before setup.");
  await app.waitFor("Open signup page");
  expect(app.value("label:Generation models")).toBe("setup-v1");
  await app.press("Back to generation providers");
  await app.press("label:Audio");
  await app.waitFor("CUSTOM PROVIDERS");
  await app.press("label:Custom audio · Disabled");
  await app.waitFor("Generation API key");
  await app.press("Back to generation providers");
  await app.press("Add custom generation provider");
  await app.waitFor("New generation provider");
  await app.press("Back to generation providers");
  await app.press("Generated media settings");
  await app.waitFor("Generation output directory");
  await app.press("Back to generation providers");
});


test("generation on a new installation opens the compact modality directory first", async () => {
  const app = await openPanel({ width: 390, host: { handlers: gateway({
    "generation_providers.list": () => [],
    "generation_providers.list_presets": () => [],
    "generation_config.get": () => ({ output_dir: null, auto_paste_threshold_mb: 10, background_task_threshold_seconds: 30 }),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Generation");
  await app.waitFor("No providers for this modality.");
  for (const modality of ["Image", "Video", "Audio", "Speech", "Transcription"]) {
    await app.press(`label:${modality}`);
  }
  await app.press("label:Browse generation provider presets");
  await app.waitFor("label:Search generation presets");
  await app.press("Back to generation providers");
  await app.waitFor("label:Transcription");
});

test("generation settings keep modality defaults and stored fields", async () => {
  const speech = { name: "Studio voice", generation_type: "speech", has_api_key: true, is_default_for: [],
    config: { provider_type: "openai_tts", base_url: "https://speech.test/v1", models: ["voice-1"], enabled: true,
      capabilities: ["speech", "audio"], verified: true, timeout_seconds: 700,
      defaults: { voice: "alloy", speed: 1, language: "en", format: "wav", quality: "high" } } };
  let active = "Cloud transcription";
  const transcribers = ["Cloud transcription", "Local transcription"];
  const rows = () => [speech, ...transcribers.map((name) => ({ name, generation_type: "transcription",
    has_api_key: false, is_default_for: name === active ? ["transcription"] : [],
    config: { provider_type: "whisper", models: ["whisper-1"], enabled: true, verified: true } }))];
  let options = { output_dir: null, auto_paste_threshold_mb: 15, background_task_threshold_seconds: 30 };
  let savedSpeech: unknown;
  const app = await openPanel({ host: { handlers: gateway({
    "generation_providers.list": rows,
    "generation_providers.list_presets": () => [{ id: "image-fixture", display_name: "Image fixture preset", provider_type: "openai",
      default_model: "photo-v2", modalities: ["image"] }],
    "generation_providers.get": (params) => rows().find((row) => row.name === (params as { name: string }).name),
    "generation_providers.setDefault": (params) => {
      const { name, generation_type } = params as { name: string; generation_type: string };
      expect(generation_type).toBe("transcription");
      active = name;
      return { success: true };
    },
    "generation_providers.voices": () => [{ id: "new-voice", name: "New voice" }],
    "generation_providers.update": (params) => {
      savedSpeech = (params as { config: unknown }).config;
      Object.assign(speech.config, savedSpeech);
      return { success: true };
    },
    "generation_config.get": () => options,
    "generation_config.update": (params) => {
      options = { ...options, ...(params as typeof options) };
      return { success: true };
    },
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Generation");
  for (const modality of ["Image", "Video", "Audio", "Speech", "Transcription"]) await app.waitFor(modality);
  expect(app.shows("Image fixture preset")).toBe(false);
  await app.press("Browse generation provider presets");
  await app.waitFor("Image fixture preset");
  await app.type("label:Search generation presets", "other-model");
  expect(app.shows("Image fixture preset")).toBe(false);
  await app.clear("label:Search generation presets");
  await app.type("label:Search generation presets", "photo-v2");
  await app.waitFor("Image fixture preset");
  await app.press("Hide generation provider catalogue");
  await app.press("Transcription");
  await app.waitFor("label:Cloud transcription · Default");
  await app.press("Local transcription");
  await app.press("Set default generation provider");
  await app.waitFor("label:Local transcription · Default");
  await app.press("Generated media settings");
  await app.clear("label:Generation attachment threshold");
  await app.type("label:Generation attachment threshold", "25");
  await app.press("Save generated media settings");
  await app.waitFor("Generated media settings saved.");
  expect(options.auto_paste_threshold_mb).toBe(25);
  expect(active).toBe("Local transcription");
  await app.press("Speech");
  await app.press("Studio voice");
  expect(app.value("label:Generation API key")).toBe("");
  await app.waitFor("label:Available voices");
  await app.press("label:Available voices");
  await app.press("New voice");
  await app.waitFor("text:https://speech.test/v1/audio/speech");
  expect(app.value("label:Generation timeout")).toBe("700");
  await app.press("Save generation provider");
  await app.waitFor("Generation provider saved.");
  expect((savedSpeech as { capabilities: string[] }).capabilities).toEqual(["speech", "audio"]);
  expect((savedSpeech as { timeout_seconds: number }).timeout_seconds).toBe(700);
  expect((savedSpeech as { defaults: unknown }).defaults).toEqual({ voice: "new-voice", speed: 1, language: "en", format: "wav", quality: "high" });
  expect(Object.hasOwn(savedSpeech as object, "api_key")).toBe(false);
  await app.press("Automatic generation timeout");
  await app.press("label:Speech output format");
  await app.press("FLAC");
  await app.press("Save generation provider");
  await app.waitFor("Generation provider saved.");
  expect((savedSpeech as { timeout_seconds: null }).timeout_seconds).toBe(null);
  expect((savedSpeech as { defaults: { format: string } }).defaults.format).toBe("flac");
  await app.press("Add custom generation provider");
  await app.clear("label:Generation provider type");
  await app.type("label:Generation provider type", "local");
  await app.waitFor("text:http://127.0.0.1:8000/v1/audio/speech");
  await app.type("label:Generation API base URL", "http://localhost:8080/custom/");
  await app.waitFor("text:http://localhost:8080/custom/audio/speech");
});

test("generation probes isolate draft credentials and update failed saved verification", async () => {
  const saved = { name: "Fixture", generation_type: "image", is_default_for: [], has_api_key: true,
    config: { provider_type: "openai", base_url: "https://saved.test/v1", models: ["model"], enabled: true, verified: true } };
  const probes: unknown[] = [];
  const app = await openPanel({ host: { handlers: gateway({
    "generation_providers.list": () => [saved],
    "generation_providers.list_presets": () => [],
    "generation_providers.get": () => saved,
    "generation_providers.test": (params) => {
      probes.push(params);
      if ((params as { name?: string }).name) {
        saved.config.verified = false;
        return { success: false, message: "Saved probe refused" };
      }
      return { success: true };
    },
    "generation_config.get": () => ({ output_dir: null, auto_paste_threshold_mb: 15, background_task_threshold_seconds: 30 }),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Generation");
  await app.press("label:Fixture");
  await app.press("Test generation connection");
  await app.waitFor("Saved probe refused");
  expect(app.shows("Verified")).toBe(false);
  await app.press("label:Video");
  expect(app.shows("Discard unsaved changes?")).toBe(false);
  await app.press("label:Image");
  await app.press("label:Fixture");
  saved.config.verified = true;
  await app.clear("label:Generation models");
  await app.type("label:Generation models", "different-model");
  await app.press("Test generation connection");
  await app.waitFor("Enter an API key to test this draft connection.");
  expect(probes.length).toBe(1);
  await app.type("label:Generation API key", "fixture-draft-key");
  await app.press("Test generation connection");
  await app.waitFor("Generation connection test succeeded.");
  expect(probes[1]).toEqual({ provider_type: "openai", base_url: "https://saved.test/v1", api_key: "fixture-draft-key" });
  expect(saved.config.verified).toBe(true);
  await app.clear("label:Generation API key");
  await app.clear("label:Generation API base URL");
  await app.type("label:Generation API base URL", "https://draft.test/v1");
  await app.press("Test generation connection");
  await app.waitFor("Enter an API key to test this draft connection.");
  expect(probes.length).toBe(2);
  await app.type("label:Generation API key", "fixture-draft-key");
  await app.press("Test generation connection");
  await app.waitFor("Generation connection test succeeded.");
  expect(probes[2]).toEqual({ provider_type: "openai", base_url: "https://draft.test/v1", api_key: "fixture-draft-key" });
  expect(saved.config.verified).toBe(true);
  await app.press("label:Video");
  await app.waitFor("Discard unsaved changes?");
});

test("generation ignores a voice lookup that finishes after changing provider", async () => {
  const providers = ["First voice", "Second voice"].map((name) => ({ name, generation_type: "speech",
    is_default_for: [], has_api_key: false, config: { provider_type: "openai_tts", models: ["voice"], enabled: true } }));
  const firstVoices = deferredReply<Array<{ id: string; name: string }>>();
  const app = await openPanel({ host: { handlers: gateway({
    "generation_providers.list": () => providers,
    "generation_providers.list_presets": () => [],
    "generation_providers.get": (params) => providers.find((row) => row.name === (params as { name: string }).name),
    "generation_providers.voices": (params) => (params as { provider_id: string }).provider_id === "First voice"
      ? firstVoices.wait() : new FixtureRefusal("Catalogue unavailable"),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Generation");
  await app.press("label:Speech");
  const firstSelection = app.press("label:First voice");
  try {
    await firstVoices.started;
    expect(rpcCalls(app, "generation_providers.voices")).toBe(1);
    await app.press("label:Second voice");
    await app.waitUntil(() => rpcCalls(app, "generation_providers.voices") === 2);
  } finally {
    firstVoices.resolve([{ id: "stale", name: "Stale voice" }]);
    await firstSelection;
  }
  await app.waitFor("The voice catalogue is unavailable. Enter a voice ID manually.");
  await app.type("label:Default voice", "custom-id");
  expect(app.shows("label:Available voices")).toBe(false);
  expect(app.value("label:Default voice")).toBe("custom-id");
});

test("generation saves retry the readback without repeating an acknowledged write", async () => {
  const saved = { name: "Fixture", generation_type: "image", is_default_for: [], has_api_key: true,
    config: { provider_type: "openai", models: ["original"], enabled: true, edit_url: null as string | null } };
  let submittedEditUrl: string | null = null;
  let writes = 0;
  const app = await openPanel({ host: { handlers: gateway({
    "generation_providers.list": () => [saved],
    "generation_providers.list_presets": () => [],
    "generation_providers.get": () => saved,
    "generation_providers.update": (params) => {
      writes++;
      submittedEditUrl = (params as { config: { edit_url: string | null } }).config.edit_url;
      return { success: true };
    },
    "generation_config.get": () => ({ output_dir: null, auto_paste_threshold_mb: 15, background_task_threshold_seconds: 30 }),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Generation");
  await app.press("label:Fixture");
  await app.type("label:Image edit URL", "https://images.test/edits");
  await app.press("Save generation provider");
  await app.waitFor("Could not confirm the saved generation provider.");
  expect(app.value("label:Image edit URL")).toBe("https://images.test/edits");
  saved.config.edit_url = submittedEditUrl;
  await app.press("Save generation provider");
  await app.waitFor("Generation provider saved.");
  expect(writes).toBe(1);
});

test("generation recovers changed non-secret fields in the chosen legacy modality", async () => {
  const saved = { name: "Fixture", generation_type: "speech", is_default_for: [] as string[], has_api_key: true,
    config: { provider_type: "openai", models: ["original"], enabled: true,
      capabilities: ["speech", "audio"], verified: true, base_url: null as string | null } };
  const app = await openPanel({ host: { handlers: gateway({
    "generation_providers.list": () => [saved, { ...saved, generation_type: "audio" }],
    "generation_providers.list_presets": () => [],
    "generation_providers.get": () => saved,
    "generation_providers.setDefault": (raw) => {
      saved.is_default_for = [(raw as { generation_type: string }).generation_type];
      return { success: true };
    },
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Generation");
  await app.press("label:Audio");
  await app.press("label:Fixture");
  await app.press("Set default generation provider");
  await app.waitFor("Default generation provider saved.");
  expect(saved.is_default_for).toEqual(["audio"]);
  await app.type("label:Generation API base URL", "https://audio.test/v1");
  await app.type("label:Generation API key", "unsaved-draft-key");
  await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
  saved.config.models = ["updated-elsewhere"];
  await app.host.send("aleph.connection", CONNECTED);
  await app.waitFor("Connected");
  await app.press("label:Settings");
  await app.press("label:Settings page: Generation");
  await app.waitFor("Recovered unsaved generation settings.");
  expect(app.value("label:Generation API base URL")).toBe("https://audio.test/v1");
  expect(app.value("label:Generation models")).toBe("updated-elsewhere");
  expect(app.value("label:Generation API key")).toBe("");
  await app.host.send("aleph.connection", { ...CONNECTED, subject: "different" });
  await app.waitFor("Connected");
  await app.press("label:Settings");
  await app.press("label:Settings page: Generation");
  await app.press("label:Audio");
  await app.press("label:Fixture · Default");
  expect(app.value("label:Generation API base URL")).toBe("");
});

test("rerank settings distinguishes a draft probe from verification and reads the target key", async () => {
  let saved = { provider: "vllm", api_base: "https://rank.test/v1", models: ["rank-v1", "rank-v2"],
    timeout_ms: 5000, rerank_weight: 0.6, enabled: true, verified: true };
  const app = await openPanel({ host: { handlers: gateway({
    "rerank_config.get": (raw) => ({ ...saved,
      has_api_key: ((raw as { provider?: string } | null)?.provider ?? saved.provider) === "vllm" }),
    "rerank_config.test": (raw) => {
      if ((raw as typeof saved).timeout_ms === saved.timeout_ms) saved = { ...saved, verified: true };
      return { success: true, results_count: 3, top_score: 0.875 };
    },
    "rerank_config.update": (raw) => {
      saved = { ...(raw as typeof saved), verified: false };
      return { success: true, reload_impact: { kind: "restart" } };
    },
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Reranking");
  await app.waitFor("Verified");
  expect(app.value("label:Reranking API key")).toBe("");
  await app.clear("label:Reranking timeout");
  await app.type("label:Reranking timeout", "7000");
  await app.waitFor("Unverified");
  await app.press("Test reranking connection");
  await app.waitFor("Reranking connection test succeeded. Save and retest to verify the stored configuration.");
  await app.waitFor("Results: 3 · Top score: 0.875");
  expect(saved.timeout_ms).toBe(5000);
  expect(rpcCalls(app, "rerank_config.update")).toBe(0);
  await app.press("Save reranking settings");
  await app.waitFor("Reranking settings saved.");
  await app.waitFor("Restart aleph-server to apply changes to memory retrieval.");
  expect(rpcParams(app, "rerank_config.update")).toEqual([{
    provider: "vllm", api_base: "https://rank.test/v1", models: ["rank-v1", "rank-v2"],
    timeout_ms: 7000, rerank_weight: 0.6, enabled: true, custom_name: null,
  }]);
  await app.press("Test reranking connection");
  await app.waitFor("Reranking connection verified.");
  await app.type("label:Reranking API key", "unsaved-draft-key");
  await app.press("label:Show key");
  await app.press("label:Hide key");
  await app.press("Cohere");
  await app.press("Discard changes");
  await app.waitFor("Unverified");
  expect(rpcParams(app, "rerank_config.get").at(-1)).toEqual({ provider: "cohere" });
  expect(app.value("label:Reranking API key")).toBe("");
  expect(app.shows("API key stored in Gateway. Leave blank to keep it.")).toBe(false);
});

test("rerank restores compact custom creation, cancel and a persistent named entry", async () => {
  let saved = { provider: "vllm", api_base: "https://old.test/v1", models: ["preexisting"],
    timeout_ms: 5000, rerank_weight: 0.6, enabled: true, verified: true, custom_name: null as string | null };
  const app = await openPanel({ width: 1320, host: { handlers: gateway({
    "rerank_config.get": () => ({ ...saved, has_api_key: false }),
    "rerank_config.update": raw => {
      saved = { ...(raw as typeof saved), verified: false };
      return { success: true };
    },
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Reranking");
  await app.setViewport(620, 844);
  await app.press("label:Add Custom Provider");
  await app.waitFor("PROVIDER INFORMATION");
  await app.waitFor("PARAMETERS");
  expect(app.value("label:Reranking endpoint")).toBe("");
  await app.type("label:Provider name", "Office ranker");
  await app.press("label:Cancel");
  await app.press("label:Keep editing");
  expect(app.value("label:Provider name")).toBe("Office ranker");
  await app.press("label:Cancel");
  await app.press("label:Discard changes");
  await app.press("label:Add Custom Provider");
  expect(app.value("label:Provider name")).toBe("");
  await app.type("label:Reranking models", "first, second");
  await app.press("label:Add Provider");
  await app.waitFor("API Base URL is required for custom providers.");
  expect(rpcCalls(app, "rerank_config.update")).toBe(0);
  await app.type("label:Provider name", "Office ranker");
  await app.type("label:Reranking endpoint", "http://localhost:8000/v1");
  await app.press("label:Add Provider");
  await app.waitFor("Reranking settings saved.");
  expect(saved.custom_name).toBe("Office ranker");
  expect(saved.models).toEqual(["first", "second"]);
  await app.press("label:Back to reranking providers");
  await app.press("label:Refresh reranking settings");
  await app.press("label:Office ranker · Active");
  expect(app.value("label:Provider name")).toBe("Office ranker");
  await app.press("label:Back to reranking providers");
  await app.press("label:vLLM");
  expect(app.value("label:Reranking models")).toBe("BAAI/bge-reranker-v2-m3");
  await app.press("label:Save reranking settings");
  await app.waitFor("Reranking settings saved.");
  expect(saved.custom_name).toBe(null);
});

test("settings embedding distinguishes a started job from completion", async () => {
  let providers = [{ id: "fixture", name: "Fixture", preset: "open_ai", api_base: "https://embedding.test/v1",
    models: ["embed-v1", "fallback"], dimensions: 3, enabled: false, verified: true, is_active: true, has_api_key: true,
    batch_size: 12, timeout_ms: 9000, max_input_chars: 300 }];
  let started = false;
  let disconnected = false;
  const app = await openPanel({ host: { handlers: gateway({
    "embedding_providers.presets": () => [{ preset: "open_ai", id: "openai", name: "OpenAI",
      api_base: "https://api.openai.com/v1", model: "text-embedding-3-small", dimensions: 1536 }],
    "embedding_providers.list": () => providers,
    "embedding_providers.add": (params) => { providers = [...providers, (params as { config: typeof providers[number] }).config]; return { success: true }; },
    "embedding_providers.update": (params) => {
      const { id, config } = params as { id: string; config: Partial<typeof providers[number]> };
      providers = providers.map((row) => row.id === id ? { ...row, ...config, verified: false } : row);
      return { success: true };
    },
    "embedding_providers.remove": (params) => { providers = providers.filter((row) => row.id !== (params as { id: string }).id); return { success: true }; },
    "embedding_providers.test": () => ({ success: true, message: "Connection successful" }),
    "embedding_providers.runtimeStatus": () => ({ saved_selector: "fixture", desired_provider_id: "fixture", live_provider_id: "fixture", state: "ready" }),
    "memory.reembed": () => { started = true; return { status: "started", task_id: "job-1" }; },
    "memory.reembed.status": () => disconnected ? new FixtureRefusal("Disconnected status fixture") : { status: "idle" },
    "memory.reembed.cancel": () => ({ status: "cancelled" }),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Embedding");
  await app.press("label:Fixture · Active · Verified");
  await app.waitFor("label:Embedding provider name");
  await app.clear("label:Embedding provider name");
  await app.type("label:Embedding provider name", "Renamed fixture");
  await app.press("Save embedding provider");
  await app.waitFor("Embedding provider saved.");
  expect(rpcParams(app, "embedding_providers.update")).toEqual([{ id: "fixture", config: {
    id: "fixture", name: "Renamed fixture", preset: "open_ai", api_base: "https://embedding.test/v1",
    models: ["embed-v1", "fallback"], dimensions: 3, enabled: false, batch_size: 12, timeout_ms: 9000, max_input_chars: 300,
  } }]);
  await app.press("Re-embed memories");
  await app.waitFor("Re-embedding started.");
  expect(started).toBe(true);
  expect(rpcParams(app, "memory.reembed")).toEqual([{ expected_provider_id: "fixture" }]);
  expect(app.shows("Re-embedding completed. 4 memories updated.")).toBe(false);
  await app.press("label:Settings page: Model providers");
  await app.press("label:Settings page: Embedding");
  await app.waitFor("Re-embedding in progress · starting");
  await app.press("Cancel memory re-embedding");
  await app.waitFor("Cancellation requested; waiting for the job to finish.");
  expect(rpcParams(app, "memory.reembed.cancel")).toEqual([{ task_id: "job-1" }]);
  await app.host.send("aleph.event", { topic: "memory.reembed.completed", data: {
    task_id: "job-other", facts_updated: 99, facts_total: 99, errors: [],
  } });
  expect(app.shows("Re-embedding completed. 99 memories updated.")).toBe(false);
  disconnected = true;
  await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
  await app.host.send("aleph.connection", CONNECTED);
  await app.waitFor("Connected");
  await app.press("label:Settings");
  await app.press("label:Settings page: Embedding");
  await app.waitFor("Re-embedding live status unknown after disconnect.");
  await app.host.send("aleph.event", { topic: "memory.reembed.completed", data: {
    task_id: "job-1", facts_updated: 4, facts_total: 4, errors: [], cancelled: true,
  } });
  await app.waitFor("Re-embedding cancelled.");
  await app.host.send("aleph.connection", { ...CONNECTED, subject: "different" });
  await app.waitFor("Connected");
  await app.press("label:Settings");
  await app.press("label:Settings page: Embedding");
  expect(app.shows("Re-embedding cancelled.")).toBe(false);
});


test("settings embedding confirms the saved and live provider separately", async () => {
  let current = "primary";
  let live = current;
  const provider = (id: string, name: string, verified = true, enabled = true) => ({
    id, name, models: ["fixture-embedding"], dimensions: 4, enabled,
    verified, is_active: current === id, has_api_key: id === "secondary",
  });
  const app = await openPanel({ host: { handlers: gateway({
    "embedding_providers.list": () => [provider("primary", "Primary embedder"),
      provider("secondary", "Secondary embedder"), provider("unverified", "Unverified embedder", false),
      provider("disabled", "Disabled embedder", true, false)],
    "embedding_providers.setActive": (params) => {
      current = (params as { id: string }).id;
      return { success: true };
    },
    "embedding_providers.runtimeStatus": () => ({ saved_selector: current, desired_provider_id: current,
      live_provider_id: live, state: current === live ? "ready" : "restart_required" }),
    "memory.reembed": () => new FixtureRefusal("Fixture migration start failed"),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Embedding");
  await app.waitFor("label:Primary embedder · Active · Verified");
  await app.press("label:Unverified embedder");
  expect(app.enabled("label:Set Unverified embedder as active embedding provider")).toBe(false);
  await app.press("label:Disabled embedder · Verified");
  expect(app.enabled("label:Set Disabled embedder as active embedding provider")).toBe(false);
  await app.press("label:Secondary embedder · Verified");
  await app.waitFor("An API key is stored. Leave blank to keep it.");
  await app.press("label:Set Secondary embedder as active embedding provider");
  await app.waitFor("Active embedding provider saved.");
  expect(rpcParams(app, "embedding_providers.setActive")).toEqual([{ id: "secondary" }]);
  expect(rpcCalls(app, "embedding_providers.list")).toBe(2);
  await app.waitFor("Restart the Gateway to apply the saved embedding settings.");
  expect(rpcCalls(app, "memory.reembed")).toBe(0);
  live = current;
  await app.host.send("aleph.event", { topic: "config.embedding.providers.changed", data: { action: "activated", provider_id: current } });
  await app.waitFor("Running: Secondary embedder");
  await app.press("Re-embed memories");
  await app.waitFor("Could not start memory re-embedding.");
  await app.press("Retry re-embedding");
  expect(rpcCalls(app, "memory.reembed")).toBe(2);
  expect(rpcCalls(app, "embedding_providers.setActive")).toBe(1);
});

test("settings embedding merges configured presets and protects a draft", async () => {
  let verified = false;
  const preset = { preset: "ollama", id: "ollama", name: "Ollama",
    api_base: "http://localhost:11434/v1", model: "embed-v1", dimensions: 3 };
  const app = await openPanel({ host: { handlers: gateway({
    "embedding_providers.presets": () => [preset],
    "embedding_providers.list": () => [{ ...preset, models: [preset.model], enabled: true,
      verified, is_active: true, has_api_key: true }],
    "embedding_providers.test": (params) => {
      if ((params as { id?: string }).id) verified = true;
      return { success: true };
    },
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Embedding");
  await app.press("label:Ollama · Active");
  expect(app.shows("label:Ollama")).toBe(false);
  await app.waitFor("An API key is stored. Leave blank to keep it.");
  await app.press("Test embedding provider connection");
  await app.waitFor("label:Ollama · Active · Verified");
  await app.type("label:Embedding provider models", ", embed-draft");
  await app.press("Test embedding provider connection");
  await app.waitFor("Draft connection test succeeded.");
  expect(rpcParams(app, "embedding_providers.test")).toEqual([{ id: "ollama" }, { config: {
    id: "ollama", name: "Ollama", preset: "ollama", api_base: "http://localhost:11434/v1",
    models: ["embed-v1", "embed-draft"], dimensions: 3, enabled: true,
  } }]);
  await app.press("label:Settings page: Model providers");
  await app.waitFor("Discard unsaved changes?");
  await app.press("Keep editing");
  await app.press("label:Settings page: Model providers");
  await app.press("Discard changes");
  await app.press("label:Settings page: Embedding");
  await app.press("label:Ollama · Active · Verified");
  await app.press("Test embedding provider connection");
  expect(rpcParams(app, "embedding_providers.test").at(-1)).toEqual({ id: "ollama" });
});

test("settings embedding keeps an automatically selected draft across resize and Web history", async () => {
  const provider = { id: "ollama", name: "Ollama", preset: "ollama", models: ["saved"],
    api_base: "http://localhost:11434/v1", dimensions: 3, enabled: true,
    verified: true, is_active: true, has_api_key: false };
  const navigations: unknown[] = [];
  const app = await openPanel({ platform: "web", width: 1320, height: 844, host: { handlers: {
    ...gateway({ "embedding_providers.list": () => [provider] }),
    "aleph.initialRoute": () => ({ settings: "embedding-providers" }),
    "aleph.navigate": (route: unknown) => { navigations.push(route); return { result: null }; },
  } } });
  const field = "label:Embedding provider models";
  await app.waitFor(field);
  await app.type(field, ", draft");
  await app.setViewport(390, 844);
  await app.waitFor("Back to embedding providers");
  expect(app.value(field)).toBe("saved, draft");
  await app.host.send("aleph.route.changed", { settings: "appearance" });
  await app.waitFor("Discard unsaved changes?");
  await app.press("Keep editing");
  expect(app.value(field)).toBe("saved, draft");
  expect(navigations).toEqual([{ settings: "embedding-providers" }]);
  await app.host.send("aleph.route.changed", { settings: "appearance" });
  await app.press("Discard changes");
  await app.waitFor("Appearance");
  expect(app.shows(field)).toBe(false);
});

test("Embedding tests saved settings by id and keeps draft verification separate", async () => {
  const row = { id: "fixture", name: "Fixture", preset: "custom", api_base: "https://embedding.test/v1",
    models: ["fixture-embedding", "fallback"], dimensions: 4, enabled: true, verified: false, is_active: false,
    has_api_key: true, batch_size: 12, timeout_ms: 9000, max_input_chars: 300 };
  let verified = false;
  const app = await openPanel({ host: { handlers: gateway({
    "embedding_providers.list": () => [{ ...row, verified }],
    "embedding_providers.presets": () => [],
    "embedding_providers.test": (params) => {
      const { id, config } = params as { id?: string; config?: { api_base: string } };
      if (id) {
        verified = true;
        return { success: true };
      }
      if (config?.api_base === "https://denied.test/v1") return new FixtureRefusal("Fixture refusal");
      if (config?.api_base === "https://error.test/v1") return { success: false, message: "The provider refused the request" };
      return { success: true };
    },
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Embedding");
  await app.press("label:Fixture");
  expect(app.value("label:Embedding API key")).toBe("");
  expect(app.value("label:Embedding provider models")).toBe("fixture-embedding, fallback");
  await app.press("Test embedding provider connection");
  await app.waitFor("Connection test succeeded.");
  await app.waitFor("label:Fixture · Verified");
  const setActive = "label:Set Fixture as active embedding provider";
  expect(app.enabled(setActive)).toBe(true);
  await app.clear("label:Embedding API base URL");
  await app.type("label:Embedding API base URL", "https://embedding.test/draft");
  expect(app.enabled(setActive)).toBe(false);
  await app.press("Test embedding provider connection");
  await app.waitFor("Draft connection test succeeded.");
  expect(rpcParams(app, "embedding_providers.test")).toEqual([{ id: "fixture" }, { config: {
    id: "fixture", name: "Fixture", preset: "custom", api_base: "https://embedding.test/draft",
    models: ["fixture-embedding", "fallback"], dimensions: 4, enabled: true, batch_size: 12, timeout_ms: 9000, max_input_chars: 300,
  } }]);
  await app.clear("label:Embedding API base URL");
  await app.type("label:Embedding API base URL", "https://denied.test/v1");
  await app.press("Test embedding provider connection");
  await app.waitFor("Embedding provider settings require administrator permission.");
  expect(app.shows("Fixture refusal")).toBe(false);
  await app.clear("label:Embedding API base URL");
  await app.type("label:Embedding API base URL", "https://error.test/v1");
  await app.press("Test embedding provider connection");
  await app.waitFor("Connection test failed. The provider refused the request");
  expect(rpcCalls(app, "embedding_providers.update")).toBe(0);
});

test("Embedding protects an inline edit when switching providers and going Back", async () => {
  const row = { id: "first", name: "First", preset: "unavailable", api_base: "https://saved.test/v1",
    models: ["fixture-embedding"], dimensions: 4, enabled: true, verified: true, is_active: true, has_api_key: false };
  const app = await openPanel({ platform: "web", width: 1320, height: 844, host: { handlers: {
    ...gateway({
      "embedding_providers.list": () => [row, { ...row, id: "second", name: "Second", is_active: false }],
      "embedding_providers.presets": () => new FixtureRefusal("Preset directory unavailable", -32601),
    }),
    "aleph.initialRoute": () => ({ settings: "embedding-providers" }),
  } } });
  const first = "label:First · Active · Verified";
  const second = "label:Second · Verified";
  await app.waitFor("Could not load provider presets.");
  await app.press(first);
  await app.clear("label:Embedding API base URL");
  await app.type("label:Embedding API base URL", "https://draft.test/v1");
  await app.press(second);
  await app.press("Keep editing");
  expect(app.value("label:Embedding API base URL")).toBe("https://draft.test/v1");
  expect(app.accessibility(first)?.selected).toBe(true);
  await app.setViewport(390, 844);
  await app.press("Back to embedding providers");
  await app.press("Discard changes");
  await app.waitFor(first);
  expect(app.accessibility(first)?.selected).toBe(true);
  expect(app.shows("label:Embedding API base URL")).toBe(false);
  expect(app.shows("Re-embed memories")).toBe(true);
  await app.press(first);
  expect(app.value("label:Embedding API base URL")).toBe("https://saved.test/v1");
  expect(rpcCalls(app, "embedding_providers.update")).toBe(0);
});

test("Embedding recovers a missed terminal receipt by task id after reconnect", async () => {
  let disconnected = false;
  const app = await openPanel({ host: { handlers: gateway({
    "embedding_providers.list": () => [{ id: "primary", name: "Primary", preset: "custom", api_base: "https://embedding.test/v1",
      models: ["embedding"], dimensions: 4, enabled: true, verified: true, is_active: true, has_api_key: false }],
    "embedding_providers.presets": () => [],
    "embedding_providers.runtimeStatus": () => ({ saved_selector: "primary", desired_provider_id: "primary", live_provider_id: "primary", state: "ready" }),
    "memory.reembed": () => ({ status: "started", task_id: "migration-1" }),
    "memory.reembed.status": (params) => disconnected && (params as { task_id?: string }).task_id === "migration-1"
      ? { status: "finished", task_id: "migration-1", outcome: { facts_updated: 2, facts_total: 5, cancelled: true, errors: [] } }
      : { status: "idle" },
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Embedding");
  await app.waitFor("Running: Primary");
  await app.press("Re-embed memories");
  await app.waitFor("Re-embedding started.");
  await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
  disconnected = true;
  await app.host.send("aleph.connection", CONNECTED);
  await app.waitFor("Connected");
  await app.press("label:Settings");
  await app.press("label:Settings page: Embedding");
  await app.waitFor("Re-embedding cancelled.");
  expect(rpcParams(app, "memory.reembed.status").at(-1)).toEqual({ task_id: "migration-1" });
  await app.host.send("aleph.event", { topic: "memory.reembed.progress", data: {
    task_id: "migration-1", phase: "notes", total: 5, completed: 1, failed: 0,
  } });
  expect(app.shows("Re-embedding cancelled.")).toBe(true);
});

test("Settings sends only the changed execution limit and shows the Core restart verdict", async () => {
  let timeout = 90;
  const app = await openPanel({ host: { handlers: gateway({
    "execution_config.get": () => ({ default_timeout_secs: timeout, max_iterations: 40 }),
    "execution_config.update": (params) => {
      timeout = (params as { default_timeout_secs: number }).default_timeout_secs;
      return { success: true, reload_impact: { kind: "restart" } };
    },
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Execution");
  await app.waitFor("label:Timeout in seconds");
  await app.waitFor("1 min 30 sec");
  await app.type("label:Timeout in seconds", "5");
  await app.press("Save execution limits");
  await app.waitFor("Execution limits saved. The Gateway requires a restart.");
  expect(rpcParams(app, "execution_config.update")).toEqual([{ default_timeout_secs: 905 }]);
  expect(rpcCalls(app, "execution_config.get")).toBe(2);
});

test("Settings execution validates both ranges and can retry failed readback", async () => {
  let limits = { default_timeout_secs: 90, max_iterations: 40 };
  let failRead = false;
  const app = await openPanel({ host: { handlers: gateway({
    "execution_config.get": () => failRead ? null : limits,
    "execution_config.update": (params) => {
      limits = { ...limits, ...(params as Partial<typeof limits>) };
      return { success: true, reload_impact: { kind: "hot" } };
    },
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Execution");
  const timeout = "label:Timeout in seconds";
  const iterations = "label:Maximum iterations";
  await app.waitFor(timeout);
  const enter = async (field: string, value: string) => {
    await app.clear(field);
    await app.type(field, value);
  };
  await app.press("Save execution limits");
  for (const [field, values, original, error] of [
    [timeout, ["59", "604801", "90.5"], "90", "Enter a whole number from 60 to 604800 seconds."],
    [iterations, ["4", "10001"], "40", "Enter a whole number from 5 to 10000."],
  ] as const) {
    for (const value of values) {
      await enter(field, value);
      await app.press("Save execution limits");
      await app.waitFor(error);
    }
    await enter(field, original);
  }
  expect(rpcCalls(app, "execution_config.update")).toBe(0);
  await enter(timeout, "60");
  await enter(iterations, "5");
  await app.press("Save execution limits");
  await app.waitFor("Execution limits saved.");
  await enter(timeout, "604800");
  await enter(iterations, "10000");
  failRead = true;
  await app.press("Save execution limits");
  await app.waitFor("The Gateway acknowledged the change. Reload to confirm the execution limits.");
  expect(rpcParams(app, "execution_config.update")).toEqual([
    { default_timeout_secs: 60, max_iterations: 5 },
    { default_timeout_secs: 604800, max_iterations: 10000 },
  ]);
  failRead = false;
  await app.press("Reload execution limits");
  await app.waitFor("7 days");
  expect(rpcCalls(app, "execution_config.update")).toBe(2);
});

test("Session history uses scoped summaries, pages, and submitted filters", async () => {
  const app = await openPanel({ width: 1280, host: { handlers: gateway({
    "memory.sessions.preview": (params) => {
      const { session_id, section } = params as { session_id: string; section?: string };
      return section === "attachments"
        ? { session_id, attachments: [{ attachment_id: "diagram", filename: "architecture.png", mime_type: "image/png", size_bytes: 3824 }] }
        : { session_id, text: "Scoped archived transcript contents", truncated: true };
    },
    "memory.sessions.summary": (params) => {
      const query = params as { offset: number; compression_status?: string };
      const row = {
        session_id: query.offset ? "agent:main:archive:second" : "agent:main:archive:first",
        agent_id: "main", workspace_id: "qa-workspace", started_at: 1_700_000_000,
        compression_status: "pending", message_count: 2, tool_call_count: 1,
      };
      return query.compression_status ? { sessions: [], total: 0, has_more: false }
        : { sessions: [row], total: 21, has_more: !query.offset };
    },
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Session history");
  await app.waitFor("text:agent:main:archive:first");
  expect(rpcParams(app, "memory.sessions.summary")).toEqual([{ limit: 20, offset: 0 }]);
  await app.press("label:Preview archived session agent:main:archive:first");
  await app.waitFor("Scoped archived transcript contents");
  await app.waitFor("Showing the first 64 KiB of this transcript.");
  expect(rpcParams(app, "memory.sessions.preview")).toEqual([{ session_id: "agent:main:archive:first" }]);
  await app.press("Archived attachments");
  await app.waitFor("architecture.png");
  expect(rpcParams(app, "memory.sessions.preview")).toEqual([
    { session_id: "agent:main:archive:first" },
    { session_id: "agent:main:archive:first", section: "attachments" },
  ]);
  expect(app.shows("label:Preview archived session agent:main:archive:first")).toBe(true);
  expect(app.shows("Back to session history")).toBe(false);
  await app.press("Next session history page");
  await app.waitFor("text:agent:main:archive:second");
  expect(app.shows("label:Preview archived session agent:main:archive:first")).toBe(false);
  await app.press("Archived");
  await app.type("label:Session history end date", "2023-02-29");
  await app.press("Filter session history");
  await app.waitFor("Enter valid dates in YYYY-MM-DD order.");
  expect(rpcParams(app, "memory.sessions.summary")).toHaveLength(2);
  await app.press("Clear session history filters");
  await app.waitFor("text:agent:main:archive:first");
  await app.press("Archived");
  await app.type("label:Session history start date", "2023-11-14");
  await app.type("label:Session history end date", "2023-11-14");
  await app.press("Filter session history");
  await app.waitFor("No sessions match these filters.");
  expect(rpcParams(app, "memory.sessions.summary")).toEqual([
    { limit: 20, offset: 0 },
    { limit: 20, offset: 20 },
    { limit: 20, offset: 0 },
    { compression_status: "archived", start_date: 1699920000, end_date: 1700006399, limit: 20, offset: 0 },
  ]);
  await app.press("Clear session history filters");
  await app.waitFor("text:agent:main:archive:first");
  await app.press("label:Preview archived session agent:main:archive:first");
  await app.press("Transcript");
  await app.waitFor("Scoped archived transcript contents");
  await app.press("Open in Chat");
  await app.waitUntil(() => rpcParams(app, "chat.history").some((params) => params.session_key === "agent:main:archive:first"));
  expect(app.shows("Scoped archived transcript contents")).toBe(false);
});

test("Session history keeps the compact page and filters on Back and retries summaries", async () => {
  let fail = true;
  const app = await openPanel({ width: 390, host: { handlers: gateway({
    "memory.sessions.summary": (params) => {
      if (fail) {
        fail = false;
        return new FixtureRefusal("Archive unavailable");
      }
      const { offset } = params as { offset: number };
      return { sessions: [{
        session_id: offset ? "compact-second" : "compact-first", agent_id: "main",
        started_at: 1_700_000_000, compression_status: "pending", message_count: 2, tool_call_count: 0,
      }], total: 21, has_more: offset === 0 };
    },
    "memory.sessions.preview": () => ({ session_id: "compact-second", text: "Compact transcript", truncated: false }),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Session history");
  await app.waitFor("Session history is unavailable.");
  await app.press("Retry session history");
  await app.waitFor("compact-first");
  await app.type("label:Session history agent", "main");
  await app.press("Filter session history");
  await app.press("Next session history page");
  await app.waitFor("compact-second");
  await app.press("label:Preview archived session compact-second");
  await app.waitFor("Compact transcript");
  expect(app.shows("label:Preview archived session compact-second")).toBe(false);
  await app.press("Back to session history");
  await app.waitFor("label:Preview archived session compact-second");
  expect(rpcParams(app, "memory.sessions.summary")).toEqual([
    { limit: 20, offset: 0 }, { limit: 20, offset: 0 },
    { agent_id: "main", limit: 20, offset: 0 }, { agent_id: "main", limit: 20, offset: 20 },
  ]);
  await app.press("Previous session history page");
  await app.waitFor("compact-first");
  expect(rpcParams(app, "memory.sessions.summary").at(-1)).toEqual({ agent_id: "main", limit: 20, offset: 0 });
  await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
  await app.waitUntil(() => !app.shows("compact-first"));
  await app.host.send("aleph.connection", CONNECTED);
  await app.press("label:Settings");
  await app.press("label:Settings page: Session history");
  await app.waitFor("compact-first");
  expect(rpcParams(app, "memory.sessions.summary").at(-1)).toEqual({ limit: 20, offset: 0 });
});

test("Session history renders roles, tools and authorized image previews and discards late details", async () => {
  const oldPreview = deferredReply<unknown>();
  let toolReads = 0;
  const png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAAAAAA6fptVAAAACklEQVR4nGNgAAAAAgABSK+kcQAAAABJRU5ErkJggg==";
  const app = await openPanel({ platform: "web", width: 1280, host: { handlers: gateway({
    "memory.sessions.summary": () => ({ sessions: ["late-session", "visible-session"].map((session_id) => ({
      session_id, agent_id: "main", started_at: 1_700_000_000, compression_status: "pending", message_count: 2, tool_call_count: 1,
    })), total: 2, has_more: false }),
    "memory.sessions.search_summary": () => ({ results: [{
      session_id: "visible-session", agent_id: "main", started_at: 1_700_000_000, excerpt: "Matching archived text",
    }] }),
    "memory.sessions.preview": (params) => {
      const { session_id, section, attachment_id } = params as { session_id: string; section?: string; attachment_id?: string };
      if (session_id === "late-session") return oldPreview.wait();
      if (section === "attachments") return { session_id, attachments: [
        { attachment_id: "allowed", filename: "allowed.png", mime_type: "image/png", size_bytes: 67 },
        { attachment_id: "refused", filename: "refused.png", mime_type: "image/png", size_bytes: 67 },
        { attachment_id: "large", filename: "large.png", mime_type: "image/png", size_bytes: 900_000 },
      ] };
      if (section === "attachment_chunk") return attachment_id === "allowed"
        ? { filename: "allowed.png", size: 67, offset: 0, data: png }
        : new FixtureRefusal("Archived attachment refused");
      if (section === "tool_outputs") return { session_id, truncated: false, text: toolReads++ === 0
        ? "## bash - 00:00:00\n\n**Args**: pwd\n\n**Stdout**:\n```\n/tmp\n```"
        : "Unrecognized tool preview" };
      return { session_id, truncated: false, text: "## USER - 2023-11-14T00:00:00Z\n\nFixture question\n\n## ASSISTANT - 2023-11-14T00:00:01Z\n\nFixture answer" };
    },
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Session history");
  const oldSelection = app.press("label:Preview archived session late-session");
  try {
    await oldPreview.started;
    expect(rpcCalls(app, "memory.sessions.preview")).toBe(1);
    await app.press("label:Preview archived session visible-session");
    await app.waitUntil(() => rpcCalls(app, "memory.sessions.preview") === 2);
  } finally {
    oldPreview.resolve({ session_id: "late-session", text: "Stale archive preview", truncated: false });
    await oldSelection;
  }
  await app.waitFor("Fixture answer");
  await app.press("Tool outputs");
  await app.waitFor("Stdout");
  expect(app.shows("Stale archive preview")).toBe(false);
  await app.press("Archived attachments");
  await app.waitFor("Inline preview unavailable.");
  expect(rpcParams(app, "memory.sessions.preview").filter((params) => params.section === "attachment_chunk")).toHaveLength(0);
  await app.press("label:Preview allowed.png");
  await app.waitFor("label:allowed.png");
  await app.press("label:Preview refused.png");
  await app.waitFor("Could not read this archived image.");
  expect(rpcParams(app, "memory.sessions.preview").filter((params) => params.section === "attachment_chunk")).toEqual([
    { session_id: "visible-session", section: "attachment_chunk", attachment_id: "allowed", offset: 0 },
    { session_id: "visible-session", section: "attachment_chunk", attachment_id: "refused", offset: 0 },
  ]);
  await app.press("Tool outputs");
  await app.waitFor("Unrecognized tool preview");
  await app.press("Search session history");
  await app.type("label:Archive search query", "matching");
  await app.press("Search transcripts");
  await app.waitFor("Matching archived text");
  expect(rpcParams(app, "memory.sessions.search_summary")).toEqual([{ query: "matching", limit: 20 }]);
});

test("Gateway ACP shows test refusal without changing the saved harness", async () => {
  const harness = { id: "fixture-acp", display_name: "Fixture ACP", available: true, enabled: true,
    config: { executable: "fixture-acp", args: [], timeout_seconds: 30 } };
  const app = await openPanel({ host: { handlers: gateway({
    "capabilities.settings.list": () => ({ items: [] }),
    "config.get": () => ({ enabled: true }),
    "acp.list": () => [harness],
    "acp.get": () => harness,
    "acp.test": () => new FixtureRefusal("Fixture ACP test refused"),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: ACP");
  await app.waitFor("Fixture ACP");
  await app.press("Check Availability");
  await app.waitFor("Fixture ACP test refused");
  expect(rpcParams(app, "acp.test")).toHaveLength(1);
  expect(app.shows("fixture-acp · Available")).toBe(true);
});

test("Gateway ACP narrow directory keeps live adapters while a restart is pending", async () => {
  const enabled = {
    id: "acp:native", kind: "acp", category: "ACP", label: "ACP", origin: "Aleph", aliases: [],
    configured_enabled: false, effective_enabled: true, runtime_state: "restart_required", editable: true, revision: "1",
  };
  const harness = { id: "fixture-acp", display_name: "Fixture ACP", executable: "fixture-acp", available: true,
    enabled: true, config: { executable: "fixture-acp", args: [], timeout_seconds: 30, enabled: true } };
  const app = await openPanel({ platform: "web", width: 390, height: 844, host: { handlers: {
    ...gateway({
      "capabilities.settings.list": () => ({ items: [enabled] }),
      "acp.presets_meta": () => [{ id: "fixture-preset", display_name: "Fixture preset", executable: "preset", default_mode: "native_acp" }],
      "acp.list": () => [harness],
      "acp.get": () => harness,
      "acp.set_enabled": (params) => {
        const { enabled } = params as { enabled: boolean };
        harness.enabled = enabled;
        harness.config.enabled = enabled;
        return { success: true };
      },
    }),
    "aleph.initialRoute": () => ({ settings: "acp" }),
  } } });
  await app.waitFor("ACP is still running. Restart the Gateway to disable it.");
  await app.waitFor("Fixture preset");
  await app.waitFor("Fixture ACP");
  expect(app.shows("Check Availability")).toBe(false);
  await app.press("label:Fixture ACP · Enabled");
  await app.waitFor("Check Availability");
  await app.press("label:Enable harness");
  await app.waitUntil(() => rpcCalls(app, "acp.list") === 2);
  await app.press("Back to list");
  await app.waitFor("Fixture preset");
  const [{ idempotency_key, ...params }] = rpcParams(app, "acp.set_enabled");
  expect(params).toEqual({ id: harness.id, enabled: false });
  expect(typeof idempotency_key).toBe("string");
  expect(rpcCalls(app, "config.get")).toBe(0);
});

test("Gateway ACP edits canonical preset values and blocks a changed draft", async () => {
  const config = { display_name: "Fixture ACP", args: [], default_mode: "oneshot", enabled: true,
    trust_level: "disabled", cwd: "/work/fixture ", env: { " KEY ": " value " } };
  const row = { id: "fixture-acp", display_name: "Fixture ACP", preset: "fixture-acp", available: true, enabled: true };
  let canonical = { ...row, config };
  const app = await openPanel({ host: { handlers: gateway({
    "config.get": () => ({ enabled: true }),
    "acp.list": () => [{ ...row, config: { ...config, trust_level: "full", args: ["--preset"] } }],
    "acp.get": () => canonical,
    "acp.update": (params) => {
      canonical = { ...row, config: (params as { config: typeof config }).config };
      return canonical;
    },
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: ACP");
  await app.waitFor("Save ACP harness");
  await app.type("label:Display name", " edited");
  await app.press("Save ACP harness");
  await app.waitFor("Harness saved.");
  const [save] = rpcParams(app, "acp.update");
  expect((save.config as typeof config).trust_level).toBe("disabled");
  expect((save.config as typeof config).args).toEqual([]);
  expect((save.config as typeof config).cwd).toBe(config.cwd);
  expect((save.config as typeof config).env).toEqual(config.env);
  expect((save.config as Record<string, unknown>).executable).toBe(undefined);

  await app.type("label:Display name", " local draft");
  canonical = { ...canonical, config: { ...canonical.config, display_name: "Changed elsewhere" } };
  await app.host.send("aleph.event", { topic: "config.changed", data: { section: "acp" } });
  await app.waitFor("This harness changed in Gateway. Review the current configuration before saving.");
  expect(rpcCalls(app, "acp.update")).toBe(1);
  await app.press("Discard draft and load current configuration");
  await app.waitFor("Save ACP harness");
  expect(app.shows("This harness changed in Gateway. Review the current configuration before saving.")).toBe(false);
});

const browserSettings = {
  default_driver: "managed", headless: true, devtools_profile: "managed",
  block_private: true, blocked_domains: [], allowed_domains: [], nav_timeout_secs: 30, action_timeout_secs: 15,
  block_secrets_in_url: true, block_secrets_in_input: true, redact_secrets_in_content: true,
};

async function openBrowserSettings(answers: Answers) {
  const app = await openPanel({ host: { handlers: gateway({
    "capabilities.settings.list": () => ({ items: [] }),
    "browser_config.get": () => browserSettings,
    "runtimes.list": () => ({ runtimes: [] }),
    ...answers,
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Browser");
  await app.waitFor("label:Navigation timeout");
  return app;
}

test("Gateway Browser reads on entry and opens the shared runtime workspace", async () => {
  const app = await openBrowserSettings({
    "runtimes.list": () => ({ runtimes: [
      { name: "fnm", status: "missing", supported_on_current_os: false },
      { name: "node", status: "ready", supported_on_current_os: true },
      { name: "playwright-cli", status: "ready", supported_on_current_os: true },
    ] }),
  });
  await app.waitFor("text:Browser runtimes unsupported on this Gateway: fnm");
  expect(rpcCalls(app, "browser_config.get")).toBe(1);
  expect(rpcCalls(app, "runtimes.list")).toBe(1);
  await app.press("Open Runtimes");
  await app.waitFor("label:Navigation timeout", { state: "gone" });
  await app.waitUntil(() => rpcCalls(app, "runtimes.list") === 2);
});

test("Gateway Browser validates and saves independent field drafts", async () => {
  let acceptDriver!: (value: unknown) => void;
  let startDriver!: () => void;
  const driverReceipt = new Promise((resolve) => { acceptDriver = resolve; });
  const driverStarted = new Promise<void>((resolve) => { startDriver = resolve; });
  const app = await openBrowserSettings({
    "browser_config.get": () => ({ ...browserSettings, action_timeout_secs: 4 }),
    "browser_config.update": (raw) => {
      const { patch } = raw as { patch: Record<string, unknown> };
      if (patch.default_driver === "cdp") {
        startDriver();
        return driverReceipt;
      }
      if (patch.devtools_profile === "user") return new FixtureRefusal("Fixture profile refused");
      return { success: true, reload_impact: { kind: "live" } };
    },
  });
  const timeout = "label:Navigation timeout";
  await app.clear(timeout);
  await app.type(timeout, "0");
  await app.submit(timeout);
  await app.waitFor("Enter a whole number of seconds between 5 and 300.");
  expect(rpcCalls(app, "browser_config.update")).toBe(0);
  const pressDriver = app.press("label:Aleph CDP (obscura)");
  try {
    await driverStarted;
    const action = "label:Action timeout";
    await app.type(action, "3");
    await app.submit(action);
    await app.waitFor("Saved.");
    await app.press("label:Your Chrome");
    await app.waitFor("Save refused. Fixture profile refused");
    expect(app.accessibility("label:Your Chrome")?.checked).toBe("false");
    expect(app.accessibility("label:Isolated Instance")?.checked).toBe("true");
  } finally {
    acceptDriver({ success: true, reload_impact: { kind: "restart" }, provider: { error: "Fixture runtime application unconfirmed" } });
    await pressDriver;
  }
  await app.waitFor("Saved. Browser provider: Fixture runtime application unconfirmed");
  const writes = rpcParams(app, "browser_config.update");
  expect(writes.map(({ patch }) => patch)).toEqual([
    { default_driver: "cdp" }, { action_timeout_secs: 43 }, { devtools_profile: "user" },
  ]);
  expect(writes.every(({ idempotency_key }) => typeof idempotency_key === "string" && idempotency_key.length > 0)).toBe(true);
  expect(rpcCalls(app, "browser_config.get")).toBe(1);
});

test("Gateway Browser reads before retrying an unconfirmed write with the original key", async () => {
  let attempts = 0;
  let reads = 0;
  let currentTimeout = 15;
  const app = await openBrowserSettings({
    "browser_config.get": () => ++reads === 3 ? new FixtureRefusal("Post-retry fixture read failed")
      : { ...browserSettings, action_timeout_secs: currentTimeout },
    "browser_config.update": () => ++attempts === 1 ? null : { success: true, reload_impact: { kind: "live" } },
  });
  const timeout = "label:Action timeout";
  await app.clear(timeout);
  await app.type(timeout, "32");
  await app.submit(timeout);
  await app.waitFor("The Gateway still reports a different value.");
  expect(rpcCalls(app, "browser_config.update")).toBe(1);
  expect(rpcCalls(app, "browser_config.get")).toBe(2);
  currentTimeout = 32;
  await app.press("Retry save");
  await app.waitFor("The save outcome is unknown.");
  expect(app.shows("text:Saved.")).toBe(false);
  await app.press("Check again");
  await app.waitFor("Readback confirmed the change was saved.");
  expect(app.value(timeout)).toBe("32");
  const writes = rpcParams(app, "browser_config.update");
  expect(writes).toHaveLength(2);
  expect(writes[0]?.patch).toEqual({ action_timeout_secs: 32 });
  expect(writes[1]).toEqual(writes[0]);
  expect(rpcCalls(app, "browser_config.get")).toBe(4);
});

test("Gateway Browser reports live driver runtime availability", async () => {
  const app = await openBrowserSettings({});
  await app.waitFor("text:Browser runtimes unavailable: fnm, node, playwright-cli");
  expect(rpcParams(app, "runtimes.list")).toHaveLength(1);
  expect(app.shows("Browser runtimes are ready.")).toBe(false);
});

test("Channels routes and catalog show the right platform", async () => {
  const handlers = gateway({
    "channels.list": () => ({ channels: [{ id: "discord-1", name: "Test Discord", channel_type: "discord", status: "stopped" }] }),
    "config.get": () => ({ "discord-1": { enabled: false } }),
    "channel.pairing.list": () => ({ requests: [] }),
    "channel.pairing.approved": () => ({ senders: [] }),
    "capabilities.settings.list": () => ({ items: [] }),
  });
  const app = await openPanel({ host: { handlers } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Channels");
  await app.waitFor("label:Discord");
  expect(rpcParams(app, "config.get").filter((params) => params.section === "channels")).toHaveLength(0);
  await app.press("label:Discord");
  await app.waitFor("Back to channels");
  await app.waitFor("discord-1 · Stopped");
  await app.press("Back to channels");
  await app.waitFor("label:Discord");

  const unknown = await openPanel({ platform: "web", host: { handlers: {
    ...handlers, "aleph.initialRoute": () => ({ settings: "channels/unknown" }),
  } } });
  await unknown.waitFor("Channel platform unavailable");
  await unknown.press("Back to channels");
  await unknown.waitFor("label:Discord");
});

test("Channels editor keeps secret and selection scope", async () => {
  const fixture = { "team.alpha": { has_bot_token: true, groups_allowed: true }, team: { bot_username: "sibling_bot" } };
  const app = await openPanel({ host: { handlers: gateway({
    "channels.list": () => ({ channels: [
      { id: "team.alpha", name: "Legacy instance", channel_type: "telegram", status: "stopped" },
      { id: "team", name: "Sibling", channel_type: "telegram", status: "stopped" },
    ] }),
    "config.get": () => fixture,
    "channel.pairing.list": () => new FixtureRefusal("Pairing unavailable"),
    "channel.pairing.approved": () => ({ senders: [] }),
    "capabilities.settings.list": () => ({ items: [] }),
    "config.patch": (params) => {
      expect(params).toMatchObject({ path: "channels", channel_id: "team.alpha", patch: { bot_username: "legacy_bot", groups_allowed: false } });
      expect(Object.keys((params as { patch: object }).patch).sort()).toEqual(["bot_username", "groups_allowed"]);
      Object.assign(fixture["team.alpha"], { bot_username: "legacy_bot", groups_allowed: false });
      return { success: true };
    },
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Channels");
  await app.press("label:Telegram");
  await app.waitFor("Credential stored. Leave blank to keep it.");
  await app.waitFor("text:Error: Pairing unavailable");
  await app.type("label:Bot Username", "legacy_bot");
  await app.press("role:switch[Allow Groups]");
  await app.press("label:team · Stopped");
  await app.waitFor("Sibling");
  await app.press("label:team.alpha · Stopped");
  await app.press("Refresh channels");
  await app.press("Save channel settings");
  await app.waitFor("Channel change read back from Core.");
  expect(rpcParams(app, "config.patch")).toHaveLength(1);
  expect(fixture.team.bot_username).toBe("sibling_bot");
});

test("Channels lifecycle shows its actual result", async () => {
  const rows: { id: string; name: string; channel_type: string; status: string }[] = [];
  const config: Record<string, unknown> = {};
  const availability = {
    id: "channel:fixture", kind: "channel", category: "Channels", label: "Enable fixture", origin: "Local", aliases: [],
    configured_enabled: false, effective_enabled: false, runtime_state: "disabled", editable: true, revision: "fixture-1",
  };
  const app = await openPanel({ host: { handlers: gateway({
    "channels.list": () => ({ channels: rows }),
    "config.get": () => config,
    "channel.create": (params) => {
      expect(params).toMatchObject({ id: "fixture", type: "webhook", config: { enabled: false } });
      rows.push({ id: "fixture", name: "Fixture", channel_type: "webhook", status: "disabled" });
      config.fixture = { enabled: false };
      return { status: "disabled" };
    },
    "capabilities.settings.set": (params) => {
      const { idempotency_key, ...edit } = params as Record<string, unknown>;
      expect(typeof idempotency_key).toBe("string");
      expect(edit).toEqual({ id: availability.id, enabled: true, revision: "fixture-1" });
      Object.assign(availability, { configured_enabled: true, effective_enabled: true, runtime_state: "available", revision: "fixture-2" });
      config.fixture = { enabled: true };
      rows[0].status = "stopped";
      return { item: availability, outcome: "applied" };
    },
    "channel.start": () => { rows[0].status = "connected"; return { status: "started" }; },
    "channel.stop": () => { rows[0].status = "stopped"; return { status: "stopped" }; },
    "channel.pairing.list": () => ({ requests: [] }),
    "channel.pairing.approved": () => ({ senders: [] }),
    "capabilities.settings.list": () => ({ items: rows.length > 0 ? [availability] : [] }),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Channels");
  await app.press("label:Webhook");
  await app.waitFor("No configured instances.");
  await app.press("Add instance");
  await app.type("label:Channel ID", "fixture");
  await app.press("Create channel");
  await app.waitFor("Channel created. Configure and enable it to start.");
  await app.waitFor("label:fixture · Disabled");
  await app.press("Enable fixture");
  await app.waitFor("label:fixture · Stopped");
  await app.press("Start channel");
  await app.waitFor("Channel started.");
  await app.waitFor("label:fixture · Connected");
  await app.press("Stop channel");
  await app.waitFor("Channel stopped.");
  expect(rpcParams(app, "config.get").filter(params => params.section === "channels")).toHaveLength(3);
});

test("Channels pairing reads back pending and approved senders", async () => {
  let pending = [{ code: "one", sender_id: "Sender waiting" }];
  const senders: { sender_id: string }[] = [];
  const app = await openPanel({ host: { handlers: gateway({
    "channels.list": () => ({ channels: [{ id: "telegram", name: "Telegram", channel_type: "telegram", status: "stopped" }] }),
    "config.get": () => ({ telegram: {} }),
    "channel.pairing.list": () => ({ requests: pending }),
    "channel.pairing.approved": () => ({ senders }),
    "channel.pairing.approve": (params) => {
      expect(params).toMatchObject({ channel: "telegram", code: "one" });
      pending = [];
      senders.push({ sender_id: "Authorized sender" });
      return { success: true };
    },
    "capabilities.settings.list": () => ({ items: [] }),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Channels");
  await app.press("label:Telegram");
  await app.waitFor("Sender waiting");
  await app.press("Use pairing code");
  await app.press("Approve pairing");
  await app.waitFor("Authorized sender");
  await app.waitFor("No pending requests.");
  expect(rpcParams(app, "config.get").filter(params => params.section === "channels")).toHaveLength(1);
});

test("Channels Discord drilldown and agent binding use the selected instance", async () => {
  const snowflake = "9007199254740993";
  const guild = "9007199254740995";
  const id = "discord.legacy";
  const fixture = { [id]: { has_bot_token: true, allowed_channels: [] as string[] } };
  let bindings: Record<string, string[]> = {};
  const app = await openPanel({ host: { handlers: gateway({
    "channels.list": () => ({ channels: [{ id, name: "Discord fixture", channel_type: "discord", status: "stopped" }] }),
    "config.get": () => fixture,
    "channel.pairing.list": () => ({ requests: [] }),
    "channel.pairing.approved": () => ({ senders: [] }),
    "capabilities.settings.list": () => ({ items: [] }),
    "agents.list": () => ({ agents: [{ id: "trader", name: "Trader" }] }),
    "agents.bindings": () => ({ bindings }),
    "channels.set_agent": (params) => {
      expect(params).toMatchObject({ channel_id: id });
      bindings = (params as { agent_id?: string }).agent_id ? { trader: [id] } : {};
      return { success: true };
    },
    "discord.validate_token": () => ({ valid: true, bot_name: "QA bot", bot_id_text: snowflake }),
    "discord.list_guilds": (params) => {
      expect(params).toMatchObject({ channel_id: id });
      return { guilds: [{ guild_id_text: guild, name: "QA guild" }] };
    },
    "discord.list_channels": (params) => {
      expect(params).toMatchObject({ channel_id: id, guild_id: guild });
      return { channels: [{ channel_id_text: snowflake, name: "General room" }] };
    },
    "discord.audit_permissions": () => ({ permissions: [{ name: "Send Messages", has: false, required: true }], fix_suggestions: [] }),
    "config.patch": (params) => {
      expect(params).toMatchObject({ path: "channels", channel_id: id, patch: { allowed_channels: [snowflake] } });
      fixture[id].allowed_channels = [snowflake];
      return { success: true };
    },
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Channels");
  await app.press("label:Discord");
  await app.type("label:Bot Token", "qa-token");
  await app.press("Validate Discord bot");
  await app.waitFor("Verified bot: QA bot");
  await app.waitFor(snowflake);
  await app.press("Load Discord servers");
  await app.waitFor("role:combobox[Discord server]");
  await app.press("role:combobox[Discord server]");
  await app.press("role:option[QA guild]");
  await app.waitFor("General room");
  await app.press("role:checkbox[General room]");
  await app.press("Audit Discord permissions");
  await app.waitFor("Send Messages · Required");
  await app.press("Save channel settings");
  await app.waitFor("Channel change read back from Core.");
  await app.press("Load channel agents");
  await app.waitFor("role:combobox[Channel agent]");
  await app.press("role:combobox[Channel agent]");
  await app.press("role:option[Trader]");
  await app.waitFor("Channel agent confirmed.");
  expect(bindings).toEqual({ trader: [id] });
  await app.press("role:combobox[Channel agent]");
  await app.press("role:option[Use default agent]");
  await app.waitFor("Channel agent confirmed.");
  expect(bindings).toEqual({});
});

test("Gateway channels surface a refused pairing rejection", async () => {
  const app = await openPanel({ host: { handlers: gateway({
    "channels.list": () => ({ channels: [{ id: "telegram", name: "Telegram", channel_type: "telegram", status: "stopped" }] }),
    "config.get": () => ({ telegram: { enabled: false } }),
    "channel.pairing.list": () => ({ requests: [{ code: "pair-code", sender_id: "sender-1" }] }),
    "channel.pairing.approved": () => ({ senders: [] }),
    "channel.pairing.reject": () => new FixtureRefusal("Fixture pairing refusal"),
    "capabilities.settings.list": () => ({ items: [] }),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Channels");
  await app.press("label:Telegram");
  await app.waitFor("sender-1");
  await app.press("Reject");
  await app.waitFor("text:Error: Fixture pairing refusal");
  expect(rpcParams(app, "channel.pairing.reject").map(({ idempotency_key, ...params }) => params)).toEqual([
    { channel: "telegram", code: "pair-code" },
  ]);
  expect(app.shows("sender-1")).toBe(true);
});

test("Skills renders catalog, readiness, and sources in English and Chinese", async () => {
  const ready = { id: "ready-fixture", name: "Ready fixture", description: "Ready", source_label: "Official", scope: "system", disabled: false, eligible: true };
  const setup = { ...ready, id: "setup-fixture", name: "Setup fixture", source_label: "Aleph", missing: { os: ["linux"] } };
  const disabled = { ...ready, id: "disabled-fixture", name: "Disabled fixture", source_label: "Workspace", disabled: true, missing: { env: ["FIXTURE_KEY"] } };
  let language = "en";
  const app = await openPanel({ host: { handlers: gateway({
    "skills.status": () => ({ skills: [disabled, setup, ready] }),
    "capabilities.settings.list": () => ({ items: [] }),
    "general_config.get": () => ({ language }),
    "general_config.update": (params) => { language = (params as { language: string }).language; return {}; },
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Skills");
  await app.waitFor("All (3)");
  await app.waitFor("Ready (1)");
  await app.waitFor("Needs Setup (1)");
  await app.waitFor("Disabled (1)");
  expect(app.texts().indexOf("Official")).toBeLessThan(app.texts().indexOf("Workspace"));
  await app.press("Ready (1)");
  expect(app.shows("Ready fixture")).toBe(true);
  expect(app.shows("Setup fixture")).toBe(false);
  expect(app.shows("Disabled fixture")).toBe(false);
  await app.press("label:Settings page: General");
  await app.press("label:Chinese");
  await app.press("label:设置页：技能");
  await app.waitFor("全部 (3)");
  await app.waitFor("待设置 (1)");
});

test("Skills manages requirements and credentials using Core receipts", async () => {
  let skill = {
    id: "fixture-skill", name: "Fixture skill", description: "Synthetic skill", source_label: "Official",
    source: { type: "bundled" }, scope: "tool", disabled: false, eligible: false,
    homepage: "javascript:alert(1)", primary_env: "FIXTURE_API_KEY", api_key_set: false,
    missing: { bins: ["fixture"], env: ["FIXTURE_API_KEY"], config: ["fixture.config"], os: ["linux"] },
    install_options: [{ id: "fixture-bin", label: "Fixture dependency", bins: ["fixture"] }],
  };
  const local = { ...skill, id: "local-fixture", name: "Local fixture", source_label: "Aleph", source: { type: "global" } };
  const key = "synthetic-key-not-a-secret";
  const app = await openPanel({ host: { handlers: gateway({
    "skills.status": () => ({ skills: [skill, local] }),
    "skills.update": (params) => {
      expect(params).toMatchObject({ skill_id: skill.id, api_key: key });
      skill = { ...skill, api_key_set: true };
      return { skill };
    },
    "skills.install_dep": () => ({ result: { success: false, message: "Fixture dependency refused" } }),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Skills");
  await app.press("label:Open skill fixture-skill");
  for (const requirement of ["Missing commands: fixture", "Missing environment variables: FIXTURE_API_KEY",
    "Missing configuration: fixture.config", "Supported operating systems: linux"]) await app.waitFor(requirement);
  expect(app.shows("Remove skill")).toBe(false);
  expect(app.shows("Open homepage")).toBe(false);
  await app.press("Install dependency: Fixture dependency");
  await app.waitFor("Fixture dependency refused");
  await app.type("label:Skill API key", key);
  await app.press("Back to skills");
  await app.press("label:Open skill fixture-skill");
  expect(rpcCalls(app, "skills.update")).toBe(0);
  await app.type("label:Skill API key", key);
  await app.press("Save API key");
  await app.waitFor("Key saved in Vault.");
  expect(app.shows(key)).toBe(false);
  expect(rpcCalls(app, "skills.update")).toBe(1);
  expect(rpcCalls(app, "skills.status")).toBe(1);
  await app.press("Back to skills");
  await app.press("label:Open skill local-fixture");
  await app.press("Remove skill");
  await app.press("Cancel skill removal");
  expect(rpcCalls(app, "skills.remove")).toBe(0);
  expect(app.shows("Confirm skill removal")).toBe(false);
});

test("Skills opens passively before loading Capability settings", async () => {
  let catalog = "dormant";
  const app = await openPanel({ host: { handlers: gateway({
    "skills.status": () => ({ skills: [], catalog }),
    "skills.refresh": () => { catalog = "ready"; return { skills: [{ id: "fixture-skill", name: "Fixture skill", description: "Fixture", source_label: "Aleph", scope: "system", disabled: false, eligible: true }] }; },
    "capabilities.settings.list": () => ({ items: [] }),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Skills");
  expect(rpcCalls(app, "skills.status")).toBe(1);
  expect(rpcCalls(app, "capabilities.settings.list")).toBe(0);
  await app.host.send("aleph.event", { topic: "config.changed", data: {} });
  await app.host.send("aleph.event", { topic: "tools.changed", data: { scope: "skills" } });
  expect(rpcCalls(app, "skills.status")).toBe(1);
  expect(rpcCalls(app, "skills.refresh")).toBe(0);
  expect(rpcCalls(app, "capabilities.settings.list")).toBe(0);
  await app.press("label:Refresh skill status");
  await app.waitFor("Fixture skill");
  expect(rpcCalls(app, "capabilities.settings.list")).toBe(1);
});

test("Skills activates with the observed Capability revision", async () => {
  const skill = {
    id: "fixture-skill", name: "Fixture skill", description: "Fixture", source_label: "Aleph",
    scope: "system", disabled: false, eligible: true,
  };
  const item = {
    id: "skill:fixture-skill", kind: "skill", category: "skills", label: "Fixture activation",
    origin: "Aleph", aliases: [], configured_enabled: true, effective_enabled: true,
    runtime_state: "available", editable: true, revision: "fixture-revision",
  };
  let current = { ...item };
  let writes = 0;
  const base = gateway({
    "skills.status": () => ({ skills: [{ ...skill }], catalog: "ready" }),
    "capabilities.settings.list": () => ({ items: [{ ...current }] }),
    "skills.update": () => { throw new Error("modern activation must not use skills.update"); },
  });
  const app = await openPanel({ host: { handlers: {
    ...base,
    "aleph.rpc": (call: { method: string; params: unknown }) => {
      if (call.method !== "capabilities.settings.set") return base["aleph.rpc"](call);
      writes += 1;
      if (writes === 2) {
        current = { ...current, configured_enabled: true, effective_enabled: true, runtime_state: "enabled", revision: "fixture-current" };
        return { error: { code: -32602, message: "Conflict", data: { kind: "revision_conflict" } } };
      }
      current = { ...current, configured_enabled: false, effective_enabled: false, revision: "fixture-next" };
      return { result: { item: current, outcome: "applied" } };
    },
  } } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Skills");
  await app.press("label:Open skill fixture-skill");
  await app.waitFor("Disable skill");
  await app.press("Disable skill");
  await app.waitFor("Enable skill");
  expect(rpcParams(app, "capabilities.settings.set").map(({ idempotency_key, ...params }) => params)).toEqual([
    { id: "skill:fixture-skill", enabled: false, revision: "fixture-revision" },
  ]);
  expect(rpcCalls(app, "skills.status")).toBe(1);
  expect(rpcCalls(app, "skills.update")).toBe(0);
  await app.press("Enable skill");
  await app.waitFor("This setting changed. Review its current value and try again.");
  await app.waitFor("Disable skill");
  expect(rpcParams(app, "capabilities.settings.set").map(({ idempotency_key, ...params }) => params)).toEqual([
    { id: "skill:fixture-skill", enabled: false, revision: "fixture-revision" },
    { id: "skill:fixture-skill", enabled: true, revision: "fixture-next" },
  ]);
  expect(rpcCalls(app, "skills.update")).toBe(0);

  const missing = await openPanel({ host: { handlers: gateway({
    "skills.status": () => ({ skills: [{ ...skill }], catalog: "ready" }),
    "capabilities.settings.list": () => ({ items: [] }),
  }) } });
  await missing.press("label:Settings");
  await missing.press("label:Settings page: Skills");
  await missing.press("label:Open skill fixture-skill");
  await missing.waitFor("This skill has no editable activation setting.");
  expect(missing.shows("Disable skill")).toBe(false);
  expect(rpcCalls(missing, "skills.update")).toBe(0);

  const legacy = await openPanel({ host: { handlers: gateway({
    "skills.status": () => ({ skills: [{ ...skill }], catalog: "ready" }),
    "skills.update": (params) => ({ skill: { ...skill, disabled: !(params as { enabled: boolean }).enabled } }),
  }) } });
  await legacy.press("label:Settings");
  await legacy.press("label:Settings page: Skills");
  await legacy.press("label:Open skill fixture-skill");
  await legacy.waitFor("Disable skill");
  await legacy.press("Disable skill");
  await legacy.waitFor("Enable skill");
  expect(rpcParams(legacy, "skills.update").map(({ idempotency_key, ...params }) => params)).toEqual([
    { skill_id: "fixture-skill", enabled: false },
  ]);

  const setUnsupportedBase = gateway({
    "skills.status": () => ({ skills: [{ ...skill }], catalog: "ready" }),
    "capabilities.settings.list": () => ({ items: [item] }),
    "skills.update": () => { throw new Error("write-side method absence must not use legacy activation"); },
  });
  const setUnsupported = await openPanel({ host: { handlers: {
    ...setUnsupportedBase,
    "aleph.rpc": (call: { method: string; params: unknown }) => call.method === "capabilities.settings.set"
      ? { error: { code: -32601, message: "method unavailable" } }
      : setUnsupportedBase["aleph.rpc"](call),
  } } });
  await setUnsupported.press("label:Settings");
  await setUnsupported.press("label:Settings page: Skills");
  await setUnsupported.press("label:Open skill fixture-skill");
  await setUnsupported.waitFor("Disable skill");
  await setUnsupported.press("Disable skill");
  await setUnsupported.waitFor("method unavailable");
  expect(rpcCalls(setUnsupported, "skills.update")).toBe(0);
  expect(setUnsupported.shows("Enable skill")).toBe(false);

  for (const receipt of [
    { item: null, outcome: "applied" },
    { item: { ...item, configured_enabled: false, revision: "fixture-next" }, outcome: "invalid" },
    { item: { ...item, configured_enabled: undefined, revision: "fixture-next" }, outcome: "applied" },
  ]) {
    let lists = 0;
    const malformedBase = gateway({
      "skills.status": () => ({ skills: [{ ...skill }], catalog: "ready" }),
      "capabilities.settings.list": () => { lists += 1; return { items: [item] }; },
      "skills.update": () => { throw new Error("malformed modern receipts must not use legacy activation"); },
    });
    const malformed = await openPanel({ host: { handlers: {
      ...malformedBase,
      "aleph.rpc": (call: { method: string; params: unknown }) => call.method === "capabilities.settings.set"
        ? { result: receipt }
        : malformedBase["aleph.rpc"](call),
    } } });
    await malformed.press("label:Settings");
    await malformed.press("label:Settings page: Skills");
    await malformed.press("label:Open skill fixture-skill");
    await malformed.press("Disable skill");
    await malformed.waitFor("Gateway returned an unreadable capability receipt.");
    await malformed.waitUntil(() => lists === 2);
    expect(rpcCalls(malformed, "skills.update")).toBe(0);
    expect(malformed.shows("Disabled")).toBe(false);
  }
});

test("Skills reconciles changes on the current connection", async () => {
  const skill = {
    id: "fixture-skill", name: "Fixture skill", description: "Fixture", source_label: "Aleph",
    scope: "system", disabled: false, eligible: true,
  };
  const writing = deferredReply<unknown>();
  let finishRead!: (value: unknown) => void;
  const reading = new Promise((resolve) => { finishRead = resolve; });
  let statuses = 0;
  const app = await openPanel({ host: { handlers: gateway({
    "skills.status": () => {
      statuses += 1;
      if (statuses === 2) return reading;
      return { skills: [{ ...skill, scope: statuses > 2 ? "tool" : "system" }], catalog: "ready" };
    },
    "skills.update": (params) => {
      const change = params as { scope: string };
      if (change.scope === "standalone") return writing.wait();
      return { skill: { ...skill, scope: change.scope } };
    },
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Skills");
  await app.press("label:Open skill fixture-skill");
  await app.waitFor("Disable skill");
  const change = app.press("label:Set skill scope standalone");
  await writing.started;
  expect(rpcCalls(app, "skills.update")).toBe(1);
  await app.host.send("aleph.event", { topic: "tools.changed", data: { scope: "skills" } });
  await app.host.send("aleph.event", { topic: "tools.changed", data: { scope: "skills" } });
  writing.resolve({ skill: { ...skill, scope: "standalone" } });
  await change;
  await new Promise((resolve) => setTimeout(resolve, 20));
  expect(rpcCalls(app, "skills.status")).toBe(2);
  expect(app.shows("Scope: standalone")).toBe(true);
  finishRead({ skills: [{ ...skill, scope: "tool" }], catalog: "ready" });
  await app.waitFor("Scope: tool");
  await app.waitFor("Loading skill status…", { state: "gone" });
  expect(rpcCalls(app, "skills.status")).toBe(2);
  await app.press("label:Set skill scope system");
  await app.waitFor("Scope: system");
  expect(rpcCalls(app, "skills.status")).toBe(2);
  expect(rpcCalls(app, "skills.update")).toBe(2);

});

test("Gateway skills confirm each administrator change from the current status", async () => {
  const skill = {
    id: "fixture-skill", name: "Fixture skill", description: "Synthetic skill",
    source_label: "Aleph", scope: "system", disabled: false, eligible: true,
    install_options: [{ id: "fixture-dependency", label: "Fixture binary" }],
  };
  const app = await openPanel({ host: { handlers: gateway({
    "skills.refresh": () => ({ skills: [{ ...skill }] }),
    "skills.status": () => ({ skills: [{ ...skill }] }),
    "skills.install_dep": (params) => {
      expect(params).toMatchObject({ skill_id: "fixture-skill", spec_id: "fixture-dependency" });
      return { result: { success: true, message: "Successfully installed" }, skill: { ...skill } };
    },
    "skills.update": (params) => {
      const change = params as { enabled?: boolean; scope?: string };
      if (change.enabled !== undefined) skill.disabled = !change.enabled;
      if (change.scope !== undefined) skill.scope = change.scope;
      return { skill: { ...skill } };
    },
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Skills");
  await app.press("label:Refresh skill status");
  await app.press("label:Open skill fixture-skill");
  await app.press("Disable skill");
  await app.waitFor("Enable skill");
  await app.press("label:Set skill scope standalone");
  await app.waitFor("Scope: standalone");
  expect(app.shows("Skill settings confirmed.")).toBe(true);
  const writes = rpcParams(app, "skills.update") as Record<string, unknown>[];
  expect(writes.map(({ idempotency_key, ...fields }) => fields)).toEqual([
    { skill_id: "fixture-skill", enabled: false },
    { skill_id: "fixture-skill", scope: "standalone" },
  ]);
  const keys = writes.map((write) => write.idempotency_key);
  expect(keys.every((key) => typeof key === "string" && key.length > 0)).toBe(true);
  expect(new Set(keys).size).toBe(2);
  expect(rpcParams(app, "skills.refresh")).toHaveLength(1);
  await app.press("text:Install dependency: Fixture binary");
  await app.waitFor("Skill dependency installed and status refreshed.");
  expect(rpcParams(app, "skills.status")).toHaveLength(1);
});

test("Gateway plugins keep inventory after install and uninstall refusals", async () => {
  const plugin = { name: "fixture-plugin", selector: "fixture/fixture-plugin", version: "1.0.0", enabled: true,
    origin: "marketplace", status: "ready" };
  const installed = { ...plugin, name: "direct-plugin", selector: "global/direct-plugin" };
  let inventory = [plugin];
  const app = await openPanel({ host: { handlers: gateway({
    "capabilities.settings.list": () => ({ items: [] }),
    "plugin.marketplace.list": () => ({ marketplaces: [{ name: "fixture", source: "fixture://market", removable: true }] }),
    "plugins.list": () => ({ plugins: inventory }),
    "plugin.install": (params) => {
      expect(params).toMatchObject({ source: "https://plugins.invalid/direct.git" });
      inventory = [plugin, installed];
      return { plugin: installed };
    },
    "plugin.marketplace.browse": () => ({ plugins: [{ marketplace: "fixture", name: plugin.name, version: "1.0.0",
      description: "Fixture plugin", installable: true }], problems: [] }),
    "plugin.marketplace.install": () => new FixtureRefusal("Fixture installation refused"),
    "plugins.uninstall": () => new FixtureRefusal("Fixture uninstall refused"),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Plugins");
  await app.waitFor("fixture-plugin 1.0.0");
  await app.press("Install Plugin");
  await app.press("Search marketplaces");
  await app.press("label:Install plugin fixture-plugin from fixture");
  await app.press("Confirm plugin change");
  await app.waitFor("Fixture installation refused");
  await app.press("Cancel");
  expect(app.shows("fixture-plugin 1.0.0")).toBe(true);
  await app.press("label:Remove plugin fixture-plugin");
  await app.press("Confirm plugin change");
  await app.waitFor("Fixture uninstall refused");
  expect(app.shows("fixture-plugin 1.0.0")).toBe(true);
  await app.press("Install Plugin");
  await app.type("label:Plugin install source", "https://plugins.invalid/direct.git");
  await app.press("Install from source");
  await app.press("Confirm plugin change");
  await app.waitFor("Plugin installed.");
  expect(app.shows("direct-plugin 1.0.0")).toBe(true);
});

const settingsPlugin = {
  name: "manifest-id", selector: "g:manifest-id", scope_kind: "global", version: "1.0.0",
  enabled: true, origin: "marketplace", status: "ready",
};
const settingsOffer = {
  marketplace: "second-market", name: "catalog-name", version: "1.0.0",
  description: "Fixture offer", installable: true,
};

async function openPluginSettings(answers: Answers, rpc?: ReturnType<typeof gateway>["aleph.rpc"]) {
  const handlers = gateway(answers);
  const app = await openPanel({ host: { handlers: { ...handlers, ...(rpc && { "aleph.rpc": rpc }) } } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Plugins");
  return app;
}

test("Plugin Settings opens the catalog on demand and cancels without writing", async () => {
  const app = await openPluginSettings({
    "plugins.list": () => ({ plugins: [] }),
    "plugin.marketplace.list": () => ({ marketplaces: [] }),
    "plugin.marketplace.browse": () => ({ plugins: [settingsOffer], problems: [] }),
  });
  expect(app.shows("Install from source")).toBe(false);
  expect(rpcCalls(app, "plugin.marketplace.browse")).toBe(0);
  await app.press("Install Plugin");
  await app.waitFor("catalog-name 1.0.0");
  await app.type("label:Plugin install source", "catalog-name");
  await app.press("Cancel");
  expect(app.shows("Install from source")).toBe(false);
  expect(rpcCalls(app, "plugin.install")).toBe(0);
  await app.press("Install Plugin");
  await app.waitFor("catalog-name 1.0.0");
  expect(rpcCalls(app, "plugin.marketplace.browse")).toBe(1);
});

test("Plugin Settings uses the Gateway language for marketplace actions", async () => {
  const app = await openPanel({ platform: "web", host: { handlers: {
    ...gateway({
      "general_config.get": () => ({ language: "zh-CN" }),
      "plugins.list": () => ({ plugins: [] }),
      "plugin.marketplace.list": () => ({ marketplaces: [] }),
      "plugin.marketplace.browse": () => ({ plugins: [settingsOffer], problems: [] }),
    }),
    "aleph.initialRoute": () => ({ settings: "plugins" }),
  } } });
  await app.press("安装插件");
  await app.press("label:从 second-market 安装插件 catalog-name");
  expect(app.shows("从 second-market 安装 catalog-name？")).toBe(true);
  await app.press("取消");
  await app.press("取消");
  expect(rpcCalls(app, "plugin.marketplace.install")).toBe(0);
});

test("Plugin Settings retains the install source until Core confirms the exact row", async () => {
  let reads = 0;
  const app = await openPluginSettings({
    "plugins.list": () => ++reads === 1 ? { plugins: [settingsPlugin] } : new FixtureRefusal("Fixture inventory unreadable"),
    "plugin.marketplace.browse": () => ({ plugins: [], problems: [] }),
    "plugin.install": () => ({ ok: true, plugin: { selector: settingsPlugin.selector } }),
  });
  await app.waitFor("manifest-id 1.0.0");
  await app.press("Install Plugin");
  await app.type("label:Plugin install source", "catalog-name");
  await app.press("Install from source");
  await app.press("Confirm plugin change");
  await app.waitFor("Core confirmed the install request. The installed instance is not yet visible. Refresh to check its state.");
  expect(app.shows("Plugin installed.")).toBe(false);
  expect(app.shows("Install from source")).toBe(true);
  expect(rpcCalls(app, "plugin.install")).toBe(1);
});

test("Plugin Settings renders protected marketplaces without a removal action", async () => {
  const app = await openPluginSettings({
    "plugins.list": () => ({ plugins: [] }),
    "plugin.marketplace.list": () => ({ marketplaces: [{
      name: "official", type: "git", source: "fixture://official", removable: false,
      unremovable_reason: "Fixture protected marketplace",
    }] }),
  });
  await app.waitFor("Fixture protected marketplace");
  expect(app.shows("Remove marketplace")).toBe(false);
});

test("Plugin Settings inventories settle independently", async () => {
  const app = await openPluginSettings({
    "plugins.list": () => ({ plugins: [settingsPlugin] }),
    "plugin.marketplace.list": () => new FixtureRefusal("Fixture market read failed"),
  });
  await app.waitFor("Fixture market read failed");
  expect(app.shows("manifest-id 1.0.0")).toBe(true);
});

test("Plugin Settings offer installs reconcile the exact receipt", async () => {
  const project = { ...settingsPlugin, selector: "p:fixture:manifest-id", scope_kind: "project" };
  const app = await openPluginSettings({
    "plugins.list": () => ({ plugins: [project] }),
    "plugin.marketplace.list": () => ({ marketplaces: [] }),
    "plugin.marketplace.browse": () => ({ plugins: [{ ...settingsOffer, marketplace: "first-market" }, settingsOffer], problems: [] }),
    "plugin.marketplace.install": (params) => {
      expect(params).toMatchObject({ name: "catalog-name", marketplace: "second-market" });
      return { ok: true, selector: settingsPlugin.selector };
    },
  });
  await app.press("Install Plugin");
  await app.press("Search marketplaces");
  await app.press("label:Install plugin catalog-name from second-market");
  await app.press("Confirm plugin change");
  await app.waitFor("Core confirmed the install request. The installed instance is not yet visible. Refresh to check its state.");
  expect(app.shows("Plugin installed.")).toBe(false);
  expect(rpcCalls(app, "plugin.marketplace.install")).toBe(1);
});

test("Plugin Settings registration survives sync and a temporarily incomplete list", async () => {
  let marketReads = 0;
  const app = await openPluginSettings({
    "plugins.list": () => ({ plugins: [] }),
    "plugin.marketplace.list": () => ++marketReads === 2 ? new FixtureRefusal("Fixture refresh failed") : { marketplaces: [] },
    "plugin.marketplace.add": () => ({ ok: true, name: "canonical-market", source: "fixture://market" }),
    "plugin.marketplace.update": (params) => {
      expect(params).toMatchObject({ name: "canonical-market" });
      return new FixtureRefusal("Fixture sync failed");
    },
  });
  await app.type("label:Marketplace source", "fixture://market");
  await app.press("Add marketplace");
  await app.waitFor("Marketplace added. Initial sync failed: Fixture sync failed");
  expect(app.shows("canonical-market")).toBe(true);
  expect(rpcCalls(app, "plugin.marketplace.update")).toBe(1);
  await app.press("Refresh plugins");
  expect(marketReads).toBe(3);
  expect(app.shows("canonical-market")).toBe(true);
});

test("Plugin Settings unknown writes require the affected inventory", async () => {
  let installs = 0;
  const handlers = gateway({
    "plugins.list": () => ({ plugins: [] }),
    "plugin.marketplace.list": () => installs ? new FixtureRefusal("Unrelated market outage") : { marketplaces: [] },
  });
  const app = await openPluginSettings({}, (call) => {
    if (call.method !== "plugin.install") return handlers["aleph.rpc"](call);
    installs++;
    return Promise.resolve({ error: { code: -32090, message: "Fixture receipt lost" } });
  });
  await app.press("Install Plugin");
  await app.type("label:Plugin install source", "catalog-name");
  await app.press("Install from source");
  await app.press("Confirm plugin change");
  await app.waitFor("The outcome is unknown. Refresh plugins before repeating the change.");
  expect(installs).toBe(1);
  await app.press("id:plugin-install-dialog >> Refresh plugins");
  await app.waitFor("The outcome is unknown. Refresh plugins before repeating the change.");
  await app.press("Install from source");
  await app.press("Confirm plugin change");
  expect(installs).toBe(2);
});

test("Plugin Settings capability uses exact selectors and Core revisions", async () => {
  const project = { ...settingsPlugin, selector: "p:fixture:manifest-id", scope_kind: "project", status_detail: "Fixture runtime diagnostic" };
  const globalItem = {
    id: `plugin:${settingsPlugin.selector}`, kind: "plugin", category: "plugins", label: "Fixture global plugin",
    origin: "test", aliases: [], configured_enabled: true, effective_enabled: true,
    runtime_state: "available", editable: false, blocked_reason: "Fixture protected capability", revision: "global-1",
  };
  const item = { ...globalItem, id: `plugin:${project.selector}`, label: "Fixture project plugin", editable: true, blocked_reason: undefined, revision: "project-1" };
  const current = { ...item, configured_enabled: false, effective_enabled: false, revision: "project-2" };
  let writes = 0;
  const host = gateway({
    "plugins.list": () => ({ plugins: [settingsPlugin, project] }),
    "capabilities.settings.list": () => ({ items: [globalItem, writes ? current : item] }),
  });
  const app = await openPluginSettings({}, async (call) => {
    if (call.method !== "capabilities.settings.set") return host["aleph.rpc"](call);
    writes++;
    return writes === 1
      ? { error: { code: -32602, message: "Conflict", data: { kind: "revision_conflict" } } }
      : { result: { item: { ...item, revision: "project-3" }, outcome: "applied" } };
  });
  await app.waitFor("Fixture protected capability");
  expect(app.shows("Runtime · Fixture runtime diagnostic")).toBe(true);
  await app.press("label:Fixture project plugin");
  await app.waitFor("This setting changed. Review its current value and try again.");
  await app.press("label:Fixture project plugin");
  await app.waitFor("Saved.");
  expect(rpcParams(app, "capabilities.settings.set").map(({ idempotency_key, ...params }) => params)).toEqual([
    { id: item.id, enabled: false, revision: "project-1" },
    { id: item.id, enabled: true, revision: "project-2" },
  ]);
  expect(rpcCalls(app, "plugins.list")).toBe(3);
});

test("a capability switch shows its new value at once and rolls back when the write is refused", async () => {
  const project = { ...settingsPlugin, selector: "p:fixture:manifest-id", scope_kind: "project" };
  const item = {
    id: `plugin:${project.selector}`, kind: "plugin", category: "plugins", label: "Fixture optimistic plugin",
    origin: "test", aliases: [], configured_enabled: true, effective_enabled: true,
    runtime_state: "available", editable: true, revision: "optimistic-1",
  };
  const refusal = deferredReply<void>();
  const host = gateway({
    "plugins.list": () => ({ plugins: [settingsPlugin, project] }),
    "capabilities.settings.list": () => ({ items: [item] }),
  });
  const app = await openPluginSettings({}, async (call) => {
    if (call.method !== "capabilities.settings.set") return host["aleph.rpc"](call);
    await refusal.wait();
    return { error: { code: -32000, message: "Fixture write refused" } };
  });
  const control = "label:Fixture optimistic plugin";
  await app.waitFor(control);
  expect(app.accessibility(control)?.checked).toBe("true");
  // The press settles only once the write answers, so it is not awaited here.
  const pressing = app.press(control);
  await refusal.started;
  expect(app.accessibility(control)?.checked).toBe("false");
  refusal.resolve();
  await pressing;
  await app.waitFor("Fixture write refused");
  // The refusal is reported first; the switch returns once the owner has re-read.
  await app.waitUntil(() => app.accessibility(control)?.checked === "true");
});

test("a settings page keeps its scroll offset across a module switch", async () => {
  const app = await openPanel({ host: { handlers: gateway() }, storage: { [LAYOUT_KEY]: OVERVIEW_LAYOUT } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Settings");
  const row = "label:Settings page: Policies";
  await app.waitFor(row);
  expect(app.layout("id:settings-page-scroll")!.y).toBeLessThan(app.layout("id:panel-main-pane")!.y + 2);
  const before = app.layout(row)!.y;
  await app.scroll(row, 240);
  const scrolled = app.layout(row)!.y;
  expect(scrolled).toBeLessThan(before);
  await openModuleTab(app, "Dashboard");
  await app.waitFor("Gateway: healthy");
  await app.press("label:Settings");
  await app.waitFor(row);
  expect(Math.abs(app.layout(row)!.y - scrolled)).toBeLessThan(2);
});

test("Plugin Settings capability read failure is shared and never enables legacy writes", async () => {
  const app = await openPluginSettings({
    "plugins.list": () => ({ plugins: [settingsPlugin, { ...settingsPlugin, name: "another", selector: "g:another" }] }),
    "capabilities.settings.list": () => new FixtureRefusal("Fixture capability outage"),
  });
  await app.waitFor("Fixture capability outage");
  expect(app.texts().filter((text) => text === "Fixture capability outage").length).toBe(1);
  expect(app.shows("Disable")).toBe(false);
  expect(rpcCalls(app, "plugins.disable")).toBe(0);
});

test("Plugin Settings uses legacy activation only when Capability is absent", async () => {
  let enabled = true;
  const app = await openPluginSettings({
    "plugins.list": () => ({ plugins: [{ ...settingsPlugin, enabled }] }),
    "plugins.disable": (params) => {
      expect(params).toMatchObject({ selector: settingsPlugin.selector });
      enabled = false;
      return { ok: true };
    },
  });
  await app.waitFor("Disable");
  await app.press("Disable");
  await app.waitFor("Plugin state saved.");
  expect(app.shows("Enable")).toBe(true);
  expect(rpcCalls(app, "plugins.disable")).toBe(1);
  expect(rpcCalls(app, "capabilities.settings.set")).toBe(0);
});

test("Gateway Skills keeps inventory after install and removal refusals", async () => {
  const skill = {
    id: "fixture-skill", name: "Fixture skill", description: "Synthetic skill",
    source_label: "Fixture", source: { type: "global" }, scope: "system", disabled: false, eligible: true,
  };
  const app = await openPanel({ host: { handlers: gateway({
    "skills.status": () => ({ skills: [{ ...skill }], catalog: "ready" }),
    "skills.refresh": () => ({ skills: [{ ...skill }] }),
    "skills.install": () => new FixtureRefusal("Fixture install refused"),
    "skills.remove": () => new FixtureRefusal("Fixture removal refused"),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Skills");
  await app.waitFor("Fixture skill");
  await app.press("Add Skill");
  await app.type("label:Skill source URL or path", "https://skills.invalid/repository.git");
  await app.press("Install skills");
  await app.waitFor("Fixture install refused");
  await app.press("Cancel");
  expect(app.shows("Fixture skill")).toBe(true);
  await app.press("label:Open skill fixture-skill");
  await app.press("Remove skill");
  await app.press("Confirm skill removal");
  await app.waitFor("Fixture removal refused");
  expect(app.shows("Fixture skill")).toBe(true);
  expect(rpcParams(app, "skills.install").map(({ idempotency_key, ...params }) => params)).toEqual([
    { url: "https://skills.invalid/repository.git" },
  ]);
  expect(rpcParams(app, "skills.remove").map(({ idempotency_key, ...params }) => params)).toEqual([
    { skill_id: "fixture-skill" },
  ]);
});

test("Gateway Skills refreshes the provider and rereads a scoped invalidation", async () => {
  const skill = { id: "fixture-skill", name: "Fixture skill", description: "Synthetic skill",
    source_label: "Aleph", scope: "system", disabled: false, eligible: true };
  const app = await openPanel({ host: { handlers: gateway({
    "skills.refresh": () => ({ skills: [skill], catalog: "ready" }),
    "skills.status": () => ({ skills: [], catalog: "unavailable" }),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Skills");
  await app.press("label:Refresh skill status");
  await app.waitFor("Fixture skill");
  await app.host.send("aleph.event", { topic: "tools.changed", data: { scope: "other" } });
  expect(rpcCalls(app, "skills.status")).toBe(1);
  await app.host.send("aleph.event", { topic: "tools.changed", data: { scope: "skills" } });
  await app.waitFor("The Skills provider is unavailable. Check the selected provider revision and try refreshing.");
  expect(app.shows("Fixture skill")).toBe(false);
  expect(rpcCalls(app, "skills.refresh")).toBe(1);
  expect(rpcCalls(app, "skills.status")).toBe(2);
});

function memorySettingsFixture() {
  return {
    enabled: true,
    compression: { turn_threshold: 20, background_interval_seconds: 3600 },
    rrf_k: 60, bm25_bonus_weight: 0.15,
    retrieval_scoring: { recency_enabled: true, recency_half_life_days: 90, recency_weight: 0.3,
      reinforcement_enabled: true, reinforcement_weight: 0.3, mmr_enabled: false, mmr_lambda: 0.7 },
    memory_decay: { half_life_days: 45, min_strength: 0.1, protected_types: ["preference"] },
    dreaming: { enabled: true, window_start_local: "02:00", window_end_local: "05:00", max_duration_seconds: 600 },
    reflection: { enabled: false, min_turns: 5, min_user_chars: 200, cooldown_minutes: 30,
      open_loop_tracking: true, open_loop_inject_prompt: true },
    curated: { open_loops_max_age_days: 14, open_loops_char_limit: 2000, memory_char_limit: 2200,
      user_char_limit: 1375, legacy_warn_threshold: 0.95 },
    embedding: { providers: [{ name: "preserve-me" }] },
  };
}

test("Gateway memory fields parse and read back all supported settings", () => {
  const memory = memorySettingsFixture();
  const fields = memorySections.flatMap((section) => section.fields);
  expect(fields).toHaveLength(29);
  expect(fields.some(({ path }) => path === "memory_decay.access_boost" || path === "memory.vector_db")).toBe(false);
  const values = readMemoryValues(memory);
  expect(values).not.toBeNull();
  const draft: Record<string, boolean | string> = {};
  for (const field of fields) {
    const value = values![field.path];
    draft[field.path] = typeof value === "boolean" ? !value : field.kind === "clock" ? "06:15" :
      field.kind === "list" ? "project, preference" :
        field.kind === "fraction" ? "0.42" : String(Number(value) + 1);
    expect(formatMemoryValue(field, value)).toBe(typeof value === "boolean" ? value :
      Array.isArray(value) ? value.join(", ") : String(value));
  }
  const { changed, params } = memoryPatch(values!, draft, false);
  expect(Object.keys(changed)).toHaveLength(fields.length);
  const updated: Record<string, unknown> = { ...memory };
  for (const [key, patch] of Object.entries(params)) {
    updated[key] = typeof patch === "object" && !Array.isArray(patch)
      ? { ...(updated[key] as object), ...patch } : patch;
  }
  const readback = readMemoryValues(updated);
  expect(readback).not.toBeNull();
  expect(matchesMemoryValues(readback!, changed)).toBe(true);
  expect(memoryPatch(readback!, draft, false).params).toEqual({});
  expect(updated.embedding).toEqual(memory.embedding);
});

test("Gateway memory uses one activation contract and shows capability group blocking", async () => {
  const memory = { ...memorySettingsFixture(), enabled: false };
  const item = { id: "memory:memory", kind: "memory", category: "memory", label: "Memory and Nebula",
    origin: "Aleph", aliases: [], configured_enabled: false, effective_enabled: false,
    runtime_state: "disabled", editable: true, revision: "memory-1" };
  const app = await openPanel({ host: { handlers: gateway({
    "memory_config.get": () => memory,
    "memory_config.summary": () => ({ enabled: false }),
    "capabilities.settings.list": () => ({ items: [item] }),
    "capabilities.settings.set": () => ({ item: { ...item, configured_enabled: true,
      blocked_reason: "The memory capability group is disabled", revision: "memory-2" }, outcome: "applied" }),
  }) } });
  await app.press("label:Settings");
  const overviewReads = rpcCalls(app, "memory_config.summary");
  await app.press("label:Settings page: Memory");
  await app.waitFor("sqlite-vec");
  await app.waitFor("Aleph · disabled");
  const toggle = "label:Memory and Nebula";
  expect(app.accessibility(toggle)?.checked).toBe("false");
  await app.press(toggle);
  await app.waitFor("Aleph · disabled · The memory capability group is disabled");
  expect(app.accessibility(toggle)?.checked).toBe("true");
  const writes = rpcParams(app, "capabilities.settings.set");
  expect(writes).toHaveLength(1);
  const { idempotency_key, ...edit } = writes[0];
  expect(idempotency_key).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
  expect(edit).toEqual({ id: "memory:memory", enabled: true, revision: "memory-1" });
  expect(rpcCalls(app, "memory_config.update")).toBe(0);
  expect(rpcCalls(app, "memory_config.get")).toBe(1);
  expect(rpcCalls(app, "memory_config.summary") - overviewReads).toBe(0);
});

test("Gateway memory saves current compression and decay settings without replacing other memory fields", async () => {
  const memory = memorySettingsFixture();
  memory.dreaming.enabled = false;
  const updates: unknown[] = [];

  const app = await openPanel({ host: { handlers: gateway({
    "memory_config.get": () => JSON.parse(JSON.stringify(memory)),
    "memory_config.update": (params) => {
      updates.push(params);
      const patch = params as {
        compression: Partial<typeof memory.compression>; memory_decay: Partial<typeof memory.memory_decay>;
        dreaming: Partial<typeof memory.dreaming>; retrieval_scoring: Partial<typeof memory.retrieval_scoring>;
      };
      Object.assign(memory.compression, patch.compression);
      Object.assign(memory.memory_decay, patch.memory_decay);
      Object.assign(memory.dreaming, patch.dreaming);
      Object.assign(memory.retrieval_scoring, patch.retrieval_scoring);
      return { success: true };
    },
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Memory");
  await app.waitFor("Compression turn threshold");
  await app.clear("label:Compression turn threshold");
  await app.type("label:Compression turn threshold", "25");
  await app.clear("label:Memory decay half-life (days)");
  await app.type("label:Memory decay half-life (days)", "60");
  await app.clear("label:Protected fact types (comma-separated)");
  await app.type("label:Protected fact types (comma-separated)", "project, preference, project");
  await app.press("label:Enable dreaming");
  await app.clear("label:Dream window start (HH:MM)");
  await app.type("label:Dream window start (HH:MM)", "03:30");
  await app.press("label:Boost recent memories");
  await app.press("Save memory settings");
  await app.waitFor("Memory settings saved.");
  expect(updates).toEqual([{
    compression: { turn_threshold: 25 },
    memory_decay: { half_life_days: 60, protected_types: ["project", "preference"] },
    dreaming: { enabled: true, window_start_local: "03:30" },
    retrieval_scoring: { recency_enabled: false },
  }]);
  expect(memory.dreaming.window_end_local).toBe("05:00");
  expect(memory.retrieval_scoring.mmr_lambda).toBe(0.7);
  expect(memory.embedding).toEqual({ providers: [{ name: "preserve-me" }] });
  expect(rpcCalls(app, "memory_config.get")).toBeGreaterThan(1);
});

test("Gateway memory validates edited values and saves a sparse patch at Core precision", async () => {
  const memory = memorySettingsFixture();
  memory.retrieval_scoring.recency_weight = 1.5;
  const app = await openPanel({ host: { handlers: gateway({
    "memory_config.get": () => JSON.parse(JSON.stringify(memory)),
    "memory_config.update": (params) => {
      const patch = params as { compression: { turn_threshold: number }; retrieval_scoring: { mmr_lambda: number } };
      memory.compression.turn_threshold = patch.compression.turn_threshold;
      memory.retrieval_scoring.mmr_lambda = Math.fround(patch.retrieval_scoring.mmr_lambda);
      return { success: true };
    },
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Memory");
  await app.waitFor("Compression turn threshold");
  expect(rpcCalls(app, "memory_config.update")).toBe(0);
  await app.clear("label:Compression turn threshold");
  await app.type("label:Compression turn threshold", "020");
  await app.press("Save memory settings");
  expect(rpcCalls(app, "memory_config.update")).toBe(0);
  await app.clear("label:Compression turn threshold");
  await app.type("label:Compression turn threshold", "-1");
  await app.press("Save memory settings");
  await app.waitFor("Compression turn threshold: enter a whole number from 0 to 4294967295.");
  expect(rpcCalls(app, "memory_config.update")).toBe(0);
  await app.clear("label:Compression turn threshold");
  await app.type("label:Compression turn threshold", "0");
  await app.clear("label:MMR diversity weight");
  await app.type("label:MMR diversity weight", "0.35");
  await app.press("Save memory settings");
  await app.waitFor("Memory settings saved.");
  expect(rpcParams(app, "memory_config.update")).toEqual([
    { compression: { turn_threshold: 0 }, retrieval_scoring: { mmr_lambda: Math.fround(0.35) } },
  ]);
  expect(app.value("label:Recency weight")).toBe("1.5");
  expect(app.value("label:MMR diversity weight")).toBe("0.35");
  expect(memory.embedding).toEqual({ providers: [{ name: "preserve-me" }] });
  expect(rpcCalls(app, "memory_config.get")).toBe(2);
});

test("Gateway memory retries readback without repeating an acknowledged write", async () => {
  const memory = memorySettingsFixture();
  let reads = 0;
  const write = deferredReply<{ success: boolean }>();
  const app = await openPanel({ host: { handlers: gateway({
    "memory_config.get": () => {
      reads += 1;
      return reads === 2 ? new FixtureRefusal("Readback unavailable") : JSON.parse(JSON.stringify(memory));
    },
    "memory_config.update": () => write.wait(),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Memory");
  await app.waitFor("Compression turn threshold");
  await app.clear("label:Compression turn threshold");
  await app.type("label:Compression turn threshold", "25");
  const saving = app.press("Save memory settings");
  try {
    await write.started;
    expect(rpcCalls(app, "memory_config.update")).toBe(1);
    await waitForView("Save memory settings to be disabled", () => !app.enabled("Save memory settings"));
    await expect(app.press("Save memory settings")).rejects.toMatchObject({ code: "ERR_NSH_TEST_DISABLED" });
    expect(rpcCalls(app, "memory_config.update")).toBe(1);
  } finally {
    write.resolve({ success: true });
    await saving;
  }
  await app.waitFor("The Gateway accepted the save, but its values could not be read back.");
  expect(app.value("label:Compression turn threshold")).toBe("25");
  memory.compression.background_interval_seconds = 1800;
  await app.press("Retry saved settings readback");
  await app.waitFor("Saved values changed on the Gateway. Review your edits and save again.");
  expect(app.value("label:Compression turn threshold")).toBe("25");
  expect(app.value("label:Compression interval in seconds")).toBe("1800");
  expect(rpcCalls(app, "memory_config.update")).toBe(1);
});

test("Gateway memory refreshes after lost events and coalesces changes during a read", async () => {
  const memory = memorySettingsFixture();
  const delayedRead = deferredReply<{ result: typeof memory }>();
  let delayRead = false;
  const base = gateway({ "memory_config.get": () => JSON.parse(JSON.stringify(memory)) });
  const app = await openPanel({ host: { handlers: { ...base,
    "aleph.rpc": (call: { method: string; params: unknown }) => {
      if (call.method !== "memory_config.get" || !delayRead) return base["aleph.rpc"](call);
      delayRead = false;
      return delayedRead.wait();
    },
  } } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Memory");
  await app.waitFor("Compression turn threshold");
  delayRead = true;
  const stale = app.host.send("aleph.event", { topic: "connection.stale", data: { dropped: 2 } });
  try {
    await delayedRead.started;
    await app.host.send("aleph.event", { topic: "config.changed", data: {} });
    await app.host.send("aleph.event", { topic: "config.changed", data: {} });
    expect(rpcCalls(app, "memory_config.get")).toBe(2);
  } finally {
    const earlier = JSON.parse(JSON.stringify(memory));
    memory.compression.turn_threshold = 47;
    delayedRead.resolve({ result: earlier });
    await stale;
  }
  await app.waitUntil(() => app.value("label:Compression turn threshold") === "47");
  expect(rpcCalls(app, "memory_config.get")).toBe(3);

  await app.clear("label:Compression turn threshold");
  await app.type("label:Compression turn threshold", "48");
  memory.compression.turn_threshold = 49;
  await app.host.send("aleph.event", { topic: "connection.stale", data: { dropped: 1 } });
  expect(app.value("label:Compression turn threshold")).toBe("48");
  expect(rpcCalls(app, "memory_config.get")).toBe(3);
});

test("Gateway memory diagnostics stay available to members and keep their own scoped results", async () => {
  const memberCorpus = "main__u-qa-member";
  const slowCorpus = "another-visible-corpus";
  const dreamReport = (corpus: string) => ({
    agent_id: corpus,
    daily: [{ date: "2026-12-01", content: "Daily memory digest" }],
    synthesis: corpus === memberCorpus ? [{ path: "memory/weekly.md", title: "Scoped weekly synthesis", tags: [] }] : [],
    runs: corpus === memberCorpus ? [{ id: "legacy-run", namespace: corpus, pipeline_type: "weekly", duration_ms: 17 }] : [],
    namespaces: [{ namespace: memberCorpus, runs: 1 }, { namespace: slowCorpus, runs: 1 }],
  });
  const slowDream = deferredReply<void>();
  const base = gateway({
    "memory_config.get": () => new FixtureRefusal("Administrator required"),
    "memory.retrieve_with_trace": () => ({
      trace: { stages: [{ name: "keyword", duration_ms: 3, input_count: 8, output_count: 1 }] },
      results: [{ id: "fact-1", content: "Scoped retrieval evidence", score: 0.6 }],
    }),
    "dreaming.list_insights": (params) => dreamReport((params as { agent_id: string }).agent_id),
    "memory.list_corrections": (params) => ({ corrections: [
      { id: "c1", content: "Use the project name", severity: "high", status: "pending", suggested_rule: "Keep project names" },
      ...((params as { include_distilled: boolean }).include_distilled
        ? [{ id: "c2", content: "Already distilled evidence", severity: "low", status: "distilled" }] : []),
    ] }),
  });
  const app = await openPanel({ host: { handlers: { ...base,
    "aleph.rpc": async (call: { method: string; params: unknown }) => {
      if (call.method !== "dreaming.list_insights" || (call.params as { agent_id: string }).agent_id !== slowCorpus) {
        return base["aleph.rpc"](call);
      }
      await slowDream.wait();
      return { result: dreamReport(slowCorpus) };
    },
  } } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Memory");
  await app.waitFor("Memory settings require administrator permission.");
  expect(rpcCalls(app, "dreaming.list_insights")).toBe(0);
  expect(rpcCalls(app, "memory.list_corrections")).toBe(0);
  await app.press("label:Retrieval Debug");
  await app.type("label:Memory retrieval query", "  example  ");
  await app.press("label:Run retrieval trace");
  await app.waitFor("Scoped retrieval evidence");
  expect(rpcParams(app, "memory.retrieve_with_trace")).toEqual([{ query: "example", limit: 10 }]);
  await app.press("label:Dream Insights");
  await app.waitFor("Scoped weekly synthesis");
  expect(rpcParams(app, "dreaming.list_insights").map((params) => (params as { agent_id: string }).agent_id)).toEqual(["main", memberCorpus]);
  await app.press("label:Corrections");
  await app.waitFor("Already distilled evidence");
  await app.press("label:Include distilled corrections");
  await app.waitFor("Already distilled evidence", { state: "gone" });
  await app.waitFor("Use the project name");
  expect(rpcParams(app, "memory.list_corrections")).toEqual([
    { limit: 25, include_distilled: true }, { limit: 25, include_distilled: false },
  ]);
  expect(app.shows("Scoped retrieval evidence")).toBe(true);
  expect(app.shows("Scoped weekly synthesis")).toBe(true);
  expect(app.shows("Daily memory digest")).toBe(true);
  const switching = app.press(`label:${slowCorpus}`);
  try {
    await slowDream.started;
    await app.press(`label:${memberCorpus}`);
    await app.waitFor("Scoped weekly synthesis");
  } finally {
    slowDream.resolve();
    await switching;
  }
  expect(app.shows("Scoped weekly synthesis")).toBe(true);
  expect(rpcCalls(app, "memory_config.update")).toBe(0);
});

test("a hidden module releases its subscriptions", async () => {
  const app = await openPanel({ host: { handlers: gateway() } });
  await app.waitFor("Gateway: healthy");
  const mounted = rpcCalls(app, "health");
  await app.host.send("aleph.connection", CONNECTED);
  await app.waitUntil(() => rpcCalls(app, "health") === mounted + 1);

  await app.press("label:Settings");
  await app.press("label:Settings page: Tab layout");
  await app.press("label:Hide Dashboard");
  await app.press("label:Settings");
  await app.waitFor("Appearance", { state: "gone" });
  expect(app.shows("Gateway: healthy")).toBe(false);
  await app.host.send("aleph.connection", CONNECTED);
  await app.wait(200);
  expect(rpcCalls(app, "health")).toBe(mounted + 1);
});

const PREFS_KEY = "aleph.panel.prefs.v1";

test("open appearance settings keep working after the gateway disconnects", async () => {
  const app = await openPanel({ host: { handlers: gateway() } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Settings");
  await app.waitFor("label:Settings page: Appearance");
  await app.host.send("aleph.connection", {
    state: "disconnected", endpoint: ENDPOINT, subject: SUBJECT, pairing: false,
  });
  await app.waitFor("Gateway disconnected");
  await app.press("label:Settings page: Appearance");
  await app.press("id:Scheme light");
  await app.waitFor("Light ✓");
  expect(JSON.parse((await app.storage())[PREFS_KEY]).appearance.scheme).toBe("light");
});

test("settings open while disconnected", async () => {
  const handlers = {
    ...gateway(),
    "aleph.connection": () => ({ state: "disconnected", endpoint: ENDPOINT, subject: SUBJECT, pairing: false }),
  };
  const app = await openPanel({ host: { handlers } });
  await app.waitFor("Disconnected from Aleph");
  await app.press("label:Settings");
  await app.press("label:Settings page: Appearance");
  await app.press("id:Dark theme orionNebula");
  await app.waitFor("Orion Nebula ✓");
  await app.press("id:Corners sharp");
  await app.waitFor("Sharp ✓");
  const stored = JSON.parse((await app.storage())[PREFS_KEY]);
  expect([stored.appearance.dark, stored.appearance.roundness]).toEqual(["orionNebula", "sharp"]);
  await app.press("label:Back to Settings");
  await app.press("label:Settings page: Tab layout");
  await app.waitFor("Connect to Aleph to arrange the menu.");
});

test("Settings changes and restores the typing speed while disconnected", async () => {
  const handlers = {
    ...gateway(),
    "aleph.connection": () => ({ state: "disconnected", endpoint: ENDPOINT, subject: SUBJECT, pairing: false }),
  };
  const app = await openPanel({ host: { handlers }, storage: {
    [LAYOUT_KEY]: OVERVIEW_LAYOUT,
    [PREFS_KEY]: JSON.stringify({ version: 1, appearance: { dark: "karmanLine" } }),
  } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Behavior");
  await app.waitFor("100 characters/s");
  await app.drag("label:Typing speed", { x: -1000 });
  await app.waitFor("50 characters/s");
  await app.drag("label:Typing speed", { x: 1000 });
  await app.waitFor("400 characters/s");
  await app.waitUntil(() => JSON.parse(app.storage()[PREFS_KEY]).typingSpeed === 400);
  const stored = app.storage()[PREFS_KEY];
  expect(JSON.parse(stored).appearance.dark).toBe("karmanLine");
  expect(rpcCalls(app, "behavior_config.update")).toBe(0);

  const restarted = await openPanel({ host: { handlers }, storage: {
    [LAYOUT_KEY]: OVERVIEW_LAYOUT,
    [PREFS_KEY]: stored,
  } });
  await restarted.press("label:Settings");
  await restarted.press("label:Settings page: Behavior");
  await restarted.waitFor("400 characters/s");
});

test("appearance survives a restart", async () => {
  const stored = JSON.stringify({ version: 1, appearance: { scheme: "dark", dark: "lowOrbit", translucency: "clear" } });
  const app = await openPanel({ host: { handlers: gateway() }, storage: { [LAYOUT_KEY]: OVERVIEW_LAYOUT, [PREFS_KEY]: stored } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Settings");
  await app.press("label:Settings page: Appearance");
  await app.waitFor("Low Orbit ✓");
  await app.waitFor("Dark ✓");
  await app.waitFor("Clear ✓");
  expect(app.shows("Andromeda ✓")).toBe(false);
});

test("appearance offers three light and seven dark altitude cards and persists the chosen dark theme", async () => {
  const stored = JSON.stringify({ version: 1, appearance: { scheme: "dark" } });
  const app = await openPanel({ host: { handlers: gateway() }, storage: { [LAYOUT_KEY]: OVERVIEW_LAYOUT, [PREFS_KEY]: stored } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Appearance");
  await app.waitFor("Andromeda ✓");
  for (const id of ["sunrise", "cloudLine", "cruising"]) expect(app.shows(`id:Light theme ${id}`)).toBe(true);
  for (const id of ["stratosphere", "karmanLine", "lowOrbit", "pleiades", "orionNebula", "andromeda", "edgeOfLight"]) {
    expect(app.shows(`id:Dark theme ${id}`)).toBe(true);
  }
  expect(app.shows("id:Light theme stratosphere")).toBe(false);
  expect(app.shows("1,344 ly")).toBe(true);
  await app.press("id:Dark theme orionNebula");
  await app.waitFor("Orion Nebula ✓");
  expect(JSON.parse((await app.storage())[PREFS_KEY]).appearance.dark).toBe("orionNebula");
});

test("appearance exposes a live preview and resets every appearance axis together", async () => {
  const initial = { version: 1, appearance: {
    scheme: "dark", light: "sunrise", dark: "edgeOfLight", translucency: "clear", fontScale: "large", roundness: "round",
    density: "spacious", pixelCompanion: "off",
  }, typingSpeed: 400, diffViewMode: "split", keybindings: { "shell.quickOpen": "cleared" } };
  const options = { host: { handlers: gateway() }, storage: { [LAYOUT_KEY]: OVERVIEW_LAYOUT, [PREFS_KEY]: JSON.stringify(initial) } };
  const app = await openPanel(options);
  await app.press("label:Settings");
  await app.press("label:Settings page: Appearance");
  await app.waitFor("id:swatch-sunrise");
  await app.waitFor("id:swatch-edgeOfLight");
  await app.waitFor("Edge of Light ✓");
  await app.type("label:Sample input", "Hello");
  await app.press("label:Sample primary action");
  await app.waitFor("Sample saved");
  await app.press("label:Reset appearance");
  await app.waitFor("Andromeda ✓");
  const stored = (await app.storage())[PREFS_KEY];
  const result = JSON.parse(stored);
  expect(result.appearance).toEqual({
    scheme: "system", light: "cloudLine", dark: "andromeda", translucency: "frosted",
    fontScale: "default", roundness: "default", density: "compact", pixelCompanion: "off",
  });
  expect(result.typingSpeed).toBe(400);
  expect(result.diffViewMode).toBe("split");
  expect(result.keybindings).toEqual(initial.keybindings);
  const restarted = await openPanel({ ...options, storage: { ...options.storage, [PREFS_KEY]: stored } });
  await restarted.press("label:Settings");
  await restarted.press("label:Settings page: Appearance");
  await restarted.waitFor("Andromeda ✓");
  await restarted.waitFor("Hide ✓");
  await restarted.waitFor("Split ✓");
});

test("corrupt prefs are repaired on open", async () => {
  const app = await openPanel({ host: { handlers: gateway() }, storage: { [LAYOUT_KEY]: OVERVIEW_LAYOUT, [PREFS_KEY]: "{" } });
  await app.waitFor("Gateway: healthy");
  const repaired = JSON.parse((await app.storage())[PREFS_KEY]);
  expect(repaired.version).toBe(1);
  expect(repaired.appearance).toMatchObject({ scheme: "system", light: "cloudLine", dark: "andromeda", translucency: "frosted" });
});

test("font size reaches the host", async () => {
  const handlers = { ...gateway(), "aleph.fontScale": () => null };
  const app = await openPanel({ host: { handlers } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Settings");
  await app.press("label:Settings page: Appearance");
  await app.press("id:Text size large");
  const fontCalls = () => app.host.calls().filter((call) => call.name === "aleph.fontScale");
  await app.waitUntil(() => fontCalls().at(-1)?.data === 1.25);
  expect(app.shows("Not supported here")).toBe(false);
});

test("a host without text size says so", async () => {
  const app = await openPanel({ host: { handlers: gateway() } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Settings");
  await app.press("label:Settings page: Appearance");
  await app.waitFor("Not supported here");
});

test("a compact window reaches Sessions through the Dashboard menu", async () => {
  const app = await openPanel({ host: { handlers: gateway() }, width: 390 });
  await openModuleTab(app, "Sessions");
  await app.waitFor("Release notes");
  expect(app.shows("label:Open Sessions")).toBe(false);
  await app.press("Back to Dashboard menu");
  await app.waitFor("label:Open sessions");
});

// A late result after its module went away: covered where the rule lives,
// `shell/sdk.test.ts` (a handler held open would stall every app step here).

test("Desktop loopback reconnects without the Remote TokenWall", async () => {
  const connections: unknown[] = [];
  const app = await openPanel({ host: { handlers: {
    "aleph.connection": () => ({ state: "disconnected", endpoint: "ws://127.0.0.1:18790/ws", subject: null, pairing: false, token_authorization: false }),
    "aleph.connect": (params: unknown) => { connections.push(params); },
  } } });
  await app.waitFor("Disconnected from Aleph");
  expect(app.shows("Authorize this device")).toBe(false);
  await app.press("Reconnect");
  expect(connections).toEqual([null]);
});

test("Network settings reconnect through the host bridge", async () => {
  const connections: unknown[] = [];
  const app = await openPanel({ host: { handlers: {
    ...gateway(),
    "aleph.connect": (params: unknown) => { connections.push(params); },
  } } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Settings");
  await app.press("label:Settings page: Network & Cluster");
  await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
  await app.waitFor("Gateway connection: disconnected");
  expect(app.shows("label:Refresh nodes")).toBe(false);
  await app.press("Reconnect to Aleph");
  expect(connections).toEqual([null]);
  await app.host.send("aleph.connection", CONNECTED);
  await app.waitFor("Gateway connection: connected");
});

test("Network settings show live nodes and enrollment on a narrow viewport", async () => {
  const canonical = "GPU '研发'";
  let node = { id: "node-1", name: canonical, status: "offline", last_seen_at: null as number | null };
  let enrolled = false;
  let denied = false;
  const app = await openPanel({ width: 1280, host: { handlers: gateway({
    "environments.list": () => denied ? new FixtureRefusal("Fleet access denied") : { environments: enrolled ? [node] : [] },
    "cluster.enroll": () => { enrolled = true; return { node_id: node.id, reused: true }; },
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Network & Cluster");
  await app.setViewport(390, 844);
  await app.waitFor("No cluster nodes");
  expect(rpcCalls(app, "environments.list")).toBe(1);
  await app.type("label:Node name", "gpu alias");
  await app.press("label:Enroll node");
  await app.waitFor("Never connected");
  expect(app.enabled("label:Copy join command")).toBe(false);
  await app.type("label:Cluster center address", "wss://worker.example.test/cluster");
  await app.waitFor("aleph-server node --center='wss://worker.example.test/cluster' --name='GPU '\\''研发'\\'''" );
  await app.press("id:Command format powershell");
  await app.waitFor("aleph-server node --center='wss://worker.example.test/cluster' --name='GPU ''研发'''" );
  node = { ...node, status: "online", last_seen_at: Math.floor(Date.now() / 1000) };
  await app.host.send("aleph.event", { topic: "node.connected", data: {} });
  await app.waitFor(`${canonical} · online`);
  denied = true;
  await app.host.send("aleph.event", { topic: "node.disconnected", data: {} });
  await app.waitFor("Fleet access denied");
  expect(app.shows("label:Enroll node")).toBe(false);
  expect(app.shows(`label:Deregister ${canonical}`)).toBe(false);
  expect(app.shows("label:Copy join command")).toBe(false);
});

test("Network settings show saved intent and keep enrollment gated by the actual listener", async () => {
  const initial = {
    id: "gateway:network", kind: "resource", category: "network", label: "Gateway network access",
    origin: "Core", aliases: ["aleph/gateway/network"], configured_enabled: false,
    effective_enabled: false, runtime_state: "disabled", editable: true, revision: "net-1",
  };
  let item = initial;
  const app = await openPanel({ host: { handlers: gateway({
    "environments.list": () => ({ environments: [] }),
    "capabilities.settings.list": () => ({ items: [item] }),
    "capabilities.settings.set": () => {
      item = { ...initial, configured_enabled: true, runtime_state: "restart_required", revision: "net-2" };
      return { item, outcome: "restart_required" };
    },
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Network & Cluster");
  await app.waitFor("No cluster nodes");
  await app.waitFor("label:Gateway network access");
  await app.type("label:Node name", "Gateway QA");
  expect(app.enabled("label:Enroll node")).toBe(false);
  await app.press("label:Gateway network access");
  await app.waitFor("Saved. Restart the Gateway to apply this change.");
  expect(app.accessibility("label:Gateway network access")?.checked).toBe("true");
  expect(app.shows("Core · aleph/gateway/network · restart required · Currently disabled")).toBe(true);
  expect(app.enabled("label:Enroll node")).toBe(false);
  expect(rpcParams(app, "capabilities.settings.set").map(({ idempotency_key, ...params }) => params)).toEqual([
    { id: item.id, revision: "net-1", enabled: true },
  ]);
});

test("Workspace settings safely reconcile live changes to an open draft", async () => {
  const timestamp = "2026-12-06T00:00:00Z";
  let workspace = { id: "design", name: "Design", description: "Original", icon: null as string | null,
    profile: "default", created_at: timestamp, last_active_at: timestamp, is_archived: false };
  const writes: unknown[] = [];
  const app = await openPanel({ width: 1280, host: { handlers: gateway({
    "workspace.list": () => ({ workspaces: workspace.is_archived ? [] : [workspace] }),
    "workspace.get": () => ({ workspace }),
    "workspace.update": (params) => {
      writes.push(params);
      workspace = { ...workspace, name: (params as { name: string }).name };
      return { workspace };
    },
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Workspaces");
  await app.press("label:Open workspace design");
  await app.type("label:Workspace name", " draft");
  const changed = () => app.host.send("aleph.event", { topic: "workspace.changed", data: { workspace_id: "design" } });
  workspace = { ...workspace, description: "Remote description" };
  await changed();
  expect(app.value("label:Workspace name")).toBe("Design draft");
  expect(app.value("label:Workspace description")).toBe("Remote description");
  await app.setViewport(390, 844);
  expect(app.value("label:Workspace name")).toBe("Design draft");
  expect(app.shows("label:Open workspace design")).toBe(false);
  workspace = { ...workspace, name: "Remote name" };
  await changed();
  await app.waitFor("Current value: Remote name");
  expect(app.enabled("label:Save workspace")).toBe(false);
  await app.press("label:Keep draft for Workspace name");
  await app.press("label:Save workspace");
  expect(writes).toHaveLength(1);
  expect(writes[0]).toMatchObject({ id: "design", name: "Design draft" });
  expect(Object.keys(writes[0] as Record<string, unknown>)).not.toContain("description");
  await app.type("label:Workspace name", " unsaved");
  workspace = { ...workspace, is_archived: true };
  await changed();
  await app.waitFor("label:Restore workspace");
  expect(app.value("label:Workspace name")).toBe("Design draft unsaved");
  expect(app.shows("label:Save workspace")).toBe(false);
});

test("Workspace settings keep a draft when another change wins post-save readback", async () => {
  const timestamp = "2026-12-06T00:00:00Z";
  let workspace = { id: "design", name: " Design ", description: "Original", icon: null,
    profile: "default", created_at: timestamp, last_active_at: timestamp, is_archived: false };
  const writes: unknown[] = [];
  const app = await openPanel({ host: { handlers: gateway({
    "workspace.list": () => ({ workspaces: workspace.is_archived ? [] : [workspace] }),
    "workspace.get": () => ({ workspace }),
    "workspace.update": (params) => {
      writes.push(params);
      workspace = { ...workspace, name: "Remote name", description: "Remote description", is_archived: true };
      return {};
    },
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Workspaces");
  await app.press("label:Open workspace design");
  await app.type("label:Workspace description", " draft");
  await app.press("label:Save workspace");
  await app.waitFor("label:Restore workspace");
  expect(writes[0]).toMatchObject({ id: "design", description: "Original draft" });
  expect(Object.keys(writes[0] as Record<string, unknown>)).not.toContain("name");
  expect(app.value("label:Workspace description")).toBe("Original draft");
  expect(app.value("label:Workspace name")).toBe("Remote name");
  expect(app.shows("label:Save workspace")).toBe(false);
});

for (const outcome of ["committed", "uncommitted", "new identity"] as const) {
  test(`Workspace settings recover a lost write receipt: ${outcome}`, async () => {
    const timestamp = "2026-12-06T00:00:00Z";
    let workspace = { id: "design", name: "Design", description: "Original", icon: null,
      profile: "default", created_at: timestamp, last_active_at: timestamp, is_archived: false };
    let finish!: (result: unknown) => void;
    let start!: () => void;
    const receipt = new Promise(resolve => { finish = resolve; });
    const dispatched = new Promise<void>(resolve => { start = resolve; });
    const app = await openPanel({ host: { handlers: gateway({
      "workspace.list": () => ({ workspaces: workspace.is_archived ? [] : [workspace] }),
      "workspace.get": () => ({ workspace }),
      "workspace.update": () => { start(); return receipt; },
    }) } });
    await app.press("label:Settings");
    await app.press("label:Settings page: Workspaces");
    await app.press("label:Open workspace design");
    await app.type("label:Workspace description", " draft");
    const submit = app.press("label:Save workspace");
    try {
      await dispatched;
      await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
      if (outcome === "committed") workspace = { ...workspace, description: "Original draft", is_archived: true };
      await app.host.send("aleph.connection", outcome === "new identity" ? { ...CONNECTED, subject: "another-member" } : CONNECTED);
    } finally {
      finish({});
      await submit;
    }
    if (outcome === "new identity") {
      await app.press("label:Settings");
      await app.press("label:Settings page: Workspaces");
      await app.waitFor("label:Open workspace design");
      expect(app.shows("label:Workspace description")).toBe(false);
    } else {
      await app.waitFor("Workspace reloaded after an interrupted change.");
      expect(app.value("label:Workspace description")).toBe("Original draft");
      expect(rpcCalls(app, "workspace.get")).toBe(2);
      if (outcome === "committed") await app.waitFor("label:Restore workspace");
      else expect(app.enabled("label:Save workspace")).toBe(true);
      expect(rpcCalls(app, "workspace.update")).toBe(1);
    }
  });
}

for (const occupied of [true, false]) {
  test(`Workspace settings retain an interrupted create draft: ${occupied ? "occupied ID" : "available ID"}`, async () => {
    const timestamp = "2026-12-06T00:00:00Z";
    const existing = { id: "design", name: "Another client's workspace", description: "External", icon: null,
      profile: "default", created_at: timestamp, last_active_at: timestamp, is_archived: false };
    let finish!: (result: unknown) => void;
    let start!: () => void;
    const receipt = new Promise(resolve => { finish = resolve; });
    const dispatched = new Promise<void>(resolve => { start = resolve; });
    let reconnecting = false;
    const handlers = gateway({
      "workspace.list": () => ({ workspaces: occupied && reconnecting ? [existing] : [] }),
      "workspace.get": () => ({ workspace: existing }),
      "workspace.create": () => { start(); return receipt; },
    });
    const app = await openPanel({ host: { handlers: { ...handlers,
      "aleph.rpc": (call: { method: string; params: unknown }) => call.method === "workspace.get" && !occupied
        ? { error: { code: -32009, message: "Workspace not found" } } : handlers["aleph.rpc"](call),
    } } });
    await app.press("label:Settings");
    await app.press("label:Settings page: Workspaces");
    await app.press("label:New workspace");
    await app.type("label:Workspace ID", "design");
    await app.type("label:Workspace name", "My draft");
    const submit = app.press("label:Save workspace");
    try {
      await dispatched;
      await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
      reconnecting = true;
      await app.host.send("aleph.connection", CONNECTED);
    } finally {
      finish({});
      await submit;
    }
    await app.waitFor(occupied ? "This workspace ID is already in use. Choose another ID to save this draft."
      : "No saved workspace was found for the interrupted create. You can save the draft.");
    expect(app.value("label:Workspace ID")).toBe("design");
    expect(app.value("label:Workspace name")).toBe("My draft");
    expect(rpcCalls(app, "workspace.get")).toBe(1);
    expect(rpcCalls(app, "workspace.create")).toBe(1);
    expect(app.enabled("label:Save workspace")).toBe(!occupied);
    if (occupied) {
      await app.type("label:Workspace ID", "-retry");
      expect(app.enabled("label:Save workspace")).toBe(true);
    }
  });
}

test("Desktop Remote presents token entry on first run", async () => {
  const connections: unknown[] = [];
  const app = await openPanel({ host: { handlers: {
    "aleph.connection": () => ({ state: "unavailable", endpoint: ENDPOINT, subject: null, pairing: true, token_authorization: true }),
    "aleph.connect": (params: unknown) => { connections.push(params); },
  } } });
  await app.waitFor("Authorize this device");
  expect(app.shows("Enter a pairing code or Gateway token to connect to this Aleph core. Get a pairing code from the core's Settings → Security, or run `aleph-server pair` on the core machine. Once authorized, this device has the same access as the local app.")).toBe(true);
  expect(connections).toEqual([]);
});

test("Desktop Remote validates and stores the paired token", async () => {
  const connections: unknown[] = [];
  const pairs: unknown[] = [];
  const handlers = {
    "aleph.connection": () => ({ state: "unavailable", endpoint: ENDPOINT, subject: null, pairing: true, token_authorization: true }),
    "aleph.connect": (params: unknown) => {
      connections.push(params);
      return { error: { code: -32000, message: "Expired device token" } };
    },
    "aleph.pair": (params: unknown) => {
      pairs.push(params);
      return { result: { device_id: "server-device", device_token: "aleph-dt-issued" } };
    },
  };
  const app = await openPanel({ host: { handlers }, storage: {
    [DEVICE_TOKEN_KEY]: "aleph-dt-stored",
    [GATEWAY_TOKEN_KEY]: "legacy-stored",
  } });
  await app.waitFor("Authorize this device");
  await app.waitUntil(() => connections.length === 1);
  expect(connections).toEqual([{ device_token: "aleph-dt-stored" }]);
  await app.waitFor("This device's credential was revoked, rotated, or has expired. Enter a new pairing code or Gateway token to reconnect.");
  expect((await app.storage())[GATEWAY_TOKEN_KEY]).toBe(undefined);

  await app.type("text:aleph-bt-… or aleph-…", "legacy-secret");
  await app.press("Authorize");
  expect(pairs[0]).toEqual({ token: "legacy-secret" });
  expect((await app.storage())[GATEWAY_TOKEN_KEY]).toBe("legacy-secret");

  await app.type("text:aleph-bt-… or aleph-…", "aleph-bt-one-time");
  await app.press("Authorize");
  expect(pairs[1]).toEqual({ bootstrap_ticket: "aleph-bt-one-time" });
  expect((await app.storage())[DEVICE_TOKEN_KEY]).toBe("aleph-dt-issued");
  expect((await app.storage())[GATEWAY_TOKEN_KEY]).toBe("legacy-secret");

  await app.type("text:aleph-bt-… or aleph-…", "aleph-dt-direct");
  await app.press("Authorize");
  expect(pairs[2]).toEqual({ device_token: "aleph-dt-direct" });
  expect((await app.storage())[DEVICE_TOKEN_KEY]).toBe("aleph-dt-direct");
});

test("Desktop Remote preserves stored tokens on a transport failure", async () => {
  const app = await openPanel({ host: { handlers: {
    "aleph.connection": () => ({ state: "unavailable", endpoint: ENDPOINT, subject: null, pairing: true, token_authorization: true }),
    "aleph.connect": () => ({ error: { code: -32090, message: "Gateway is offline" } }),
  } }, storage: { [DEVICE_TOKEN_KEY]: "aleph-dt-stored" } });
  await app.waitFor("Gateway is offline");
  expect((await app.storage())[DEVICE_TOKEN_KEY]).toBe("aleph-dt-stored");
});

test("a refused session shows the pairing form and pairs", async () => {
  const handlers = {
    ...gateway(),
    "aleph.connection": () => ({ state: "unavailable", endpoint: ENDPOINT, subject: null, pairing: true }),
  };
  const app = await openPanel({ host: { handlers } });
  await app.waitFor("Pair this browser with Aleph");
  await app.type("text:Pairing ticket or device token", "ticket-123");
  await app.press("Pair with ticket");
  await app.waitUntil(() => app.host.calls().some((call) => call.name === "aleph.pair"));
  const pair = app.host.calls().find((call) => call.name === "aleph.pair");
  expect(pair?.data).toEqual({ bootstrap_ticket: "ticket-123" });
});

const NEBULA_TAB = {
  ...COMMUNITY_TAB,
  descriptor: {
    ...COMMUNITY_TAB.descriptor,
    key: { plugin_id: "aleph", tab_id: "memory-nebula" },
    label: "Memory Nebula",
    entry: "shell/memory-nebula",
    trust: "verified",
  },
  origin: "builtin",
  asset_integrity: null,
  public_base: "shell/",
};

const TEAMS_TAB = {
  ...NEBULA_TAB,
  descriptor: {
    ...NEBULA_TAB.descriptor,
    key: { plugin_id: "aleph", tab_id: "teams" },
    label: "Teams",
    entry: "shell/teams",
  },
};

test("Phone More opens secondary modules and closes after navigation", async () => {
  const projectTab = { ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
    key: { plugin_id: "aleph", tab_id: "projects" }, label: "Projects", entry: "shell/projects" } };
  const app = await openPanel({ width: 390, height: 844, host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([NEBULA_TAB, projectTab]),
    "graph.query": () => ({ nodes: [], edges: [] }),
    "projects.list": () => ({ projects: [] }),
  }) } });
  await app.press("label:More");
  await app.waitFor("text:More modules");
  await app.press("label:More: Memory Nebula");
  await app.waitFor("Browse notes");
  expect(app.shows("text:More modules")).toBe(false);
  await app.press("label:More");
  await app.press("label:More: Projects");
  await app.waitFor("No visible projects.");
  expect(app.shows("text:More modules")).toBe(false);
});

test("compact More uses localized rows and returns keyboard focus", async () => {
  const app = await openPanel({ platform: "web", width: 390, height: 844, locale: "zh-CN",
    host: { handlers: gateway() } });
  await app.waitFor("label:更多");
  await app.press("label:更多");
  await app.waitFor("label:更多：提醒");
  expect(app.shows("label:关闭更多")).toBe(true);
  await app.keyboard.press("escape");
  await app.waitFor("label:更多：提醒", { state: "gone" });
  await app.keyboard.press("enter");
  await app.waitFor("label:更多：提醒");
  await app.press("label:关闭更多");
  expect(app.shows("label:更多：提醒")).toBe(false);

  await app.host.send("aleph.route.changed", { settings: "appearance" });
  await app.waitFor("label:返回设置");
  const routeCalls = () => app.host.calls().filter(({ name }) => name === "aleph.navigate").length;
  const before = routeCalls();
  await app.press("label:更多");
  await app.waitFor("label:更多：设置");
  expect(app.accessibility("label:更多：设置")?.selected).toBe(true);
  await app.keyboard.press("escape");
  await app.waitFor("label:更多：设置", { state: "gone" });
  expect(app.shows("label:返回设置")).toBe(true);
  expect(routeCalls()).toBe(before);
});

test("Web Settings bookmarks render only their matching shared section", async () => {
  const app = await openPanel({ platform: "web", width: 390, height: 844, host: { handlers: {
    ...gateway({
      "channels.list": () => ({ channels: [] }),
      "config.get": () => ({}),
      "providers.list": () => ({ providers: [] }),
      "generation_providers.list": () => [],
      "generation_providers.list_presets": () => [],
      "generation_config.get": () => ({ auto_paste_threshold_mb: 10, background_task_threshold_seconds: 30 }),
      "rerank_config.get": () => ({ provider: "custom", model: "fixture", top_n: 10, timeout_secs: 30 }),
      "embedding_providers.list": () => [],
    }),
    "aleph.initialRoute": () => ({ settings: "appearance" }),
  } } });
  await app.waitFor("Appearance");
  expect(app.shows("Shortcuts")).toBe(false);
  await app.host.send("aleph.route.changed", { settings: "channels/telegram" });
  await app.waitFor("No configured instances.");
  await app.press("Add instance");
  await app.waitFor("label:Channel ID");
  expect(app.shows("label:Mode light")).toBe(false);
  expect(rpcParams(app, "config.get")).toContainEqual({ section: "channels", snowflake_ids: "string" });
  await app.host.send("aleph.route.changed", { settings: "providers" });
  await app.waitFor("No configured providers.");
  expect(rpcCalls(app, "providers.list")).toBe(1);
  expect(rpcCalls(app, "generation_providers.list")).toBe(0);
  await app.host.send("aleph.route.changed", { settings: "generation-providers" });
  await app.waitFor("CONFIGURED PROVIDERS");
  expect(app.shows("No configured providers.")).toBe(false);
  expect(rpcCalls(app, "generation_providers.list")).toBe(1);
  expect(rpcCalls(app, "rerank_config.get")).toBe(0);
  await app.host.send("aleph.route.changed", { settings: "reranking-providers" });
  await app.waitFor("Refresh reranking settings");
  expect(app.shows("CONFIGURED PROVIDERS")).toBe(false);
  expect(rpcCalls(app, "rerank_config.get")).toBe(1);
  expect(rpcCalls(app, "embedding_providers.list")).toBe(0);
  await app.host.send("aleph.route.changed", { settings: "embedding-providers" });
  await app.waitFor("Add custom embedding provider");
  expect(app.shows("Refresh reranking settings")).toBe(false);
  expect(rpcCalls(app, "embedding_providers.list")).toBe(1);
  await app.host.send("aleph.route.changed", { settings: "all" });
  await app.waitFor("label:Settings overview");
  expect(app.shows("label:Mode light")).toBe(false);
  await app.press("label:Settings page: General");
  await app.waitFor("label:Back to Settings");
  expect(app.shows("label:Settings overview")).toBe(false);
  await app.host.send("aleph.route.changed", { settings: "all" });
  await app.waitFor("label:Settings overview");
  await app.host.send("aleph.route.changed", null);
  await app.waitFor("Dashboard menu");
  expect(app.shows("Appearance")).toBe(false);
});

test("model settings narrow detail preserves its route and dirty input", async () => {
  const provider = { name: "fixture", provider_type: "openai", models: ["test-model"],
    base_url: "https://saved.test/v1", enabled: true, verified: true, has_api_key: true, is_default: true };
  const navigations: unknown[] = [];
  const app = await openPanel({ platform: "web", width: 390, height: 844, host: { handlers: {
    ...gateway({
      "providers.list": () => ({ providers: [provider] }),
      "providers.get": () => ({ provider }),
    }),
    "aleph.initialRoute": () => ({ settings: "providers" }),
    "aleph.navigate": (route: unknown) => { navigations.push(route); return { result: null }; },
  } } });
  await app.press("label:fixture · Default · Verified");
  await app.clear("label:Provider base URL");
  await app.type("label:Provider base URL", "https://draft.test/v1");
  await app.press("Back to model providers");
  await app.press("Keep editing");
  expect(app.value("label:Provider base URL")).toBe("https://draft.test/v1");
  await app.setViewport(1320, 844);
  await app.waitFor("Refresh model providers");
  expect(app.value("label:Provider base URL")).toBe("https://draft.test/v1");
  await app.setViewport(390, 844);
  expect(app.shows("Refresh model providers")).toBe(false);
  await app.press("Back to model providers");
  await app.press("Discard changes");
  await app.waitFor("label:fixture · Default · Verified");
  expect(app.shows("label:Provider base URL")).toBe(false);
  expect(navigations).toEqual([]);
  await app.host.send("aleph.route.changed", { settings: "appearance" });
  await app.waitFor("Appearance");
  expect(app.shows("label:fixture · Default · Verified")).toBe(false);
});

test("Web built-in commands show metadata and save a revision-bound switch", async () => {
  const cron = {
    id: "builtin:cron_manage", kind: "builtin", category: "built-in commands", label: "Scheduled jobs",
    origin: "Aleph", aliases: ["/cron"], configured_enabled: true, effective_enabled: true,
    runtime_state: "available", editable: true, revision: "cron-1",
    group: "cron", description: "Manage scheduled jobs", param_hint: "<action> [id]",
  };
  const help = { ...cron, id: "builtin:help", label: "Help", aliases: ["/help"], editable: false,
    group: undefined, description: "Show available commands", param_hint: undefined };
  const mcp = {
    ...cron, id: "mcp:fixture", kind: "mcp", category: "MCP", label: "MCP fixture",
    origin: "Local", aliases: ["/mcp:fixture"], revision: "mcp-1",
  };
  const changed = {
    ...cron, configured_enabled: false, runtime_state: "restart_required", revision: "cron-2",
  };
  const app = await openPanel({ platform: "web", width: 390, height: 844, host: { handlers: {
    ...gateway({
      "capabilities.settings.list": () => ({ items: [cron, help, mcp] }),
      "capabilities.settings.set": () => ({ item: changed, outcome: "restart_required" }),
    }),
    "aleph.initialRoute": () => ({ settings: "commands" }),
  } } });
  await app.waitFor("Scheduled jobs");
  expect(app.shows("MCP fixture")).toBe(false);
  expect(app.shows("2 commands · 0 disabled")).toBe(true);
  expect(app.shows("cron (1)")).toBe(true);
  expect(app.shows("Manage scheduled jobs")).toBe(true);
  expect(app.shows("<action> [id]")).toBe(true);
  expect(app.shows("/cron")).toBe(true);
  expect(app.shows("A recovery command is always available and cannot be switched off.")).toBe(true);
  await app.type("label:Search built-in commands", "absent");
  await app.waitFor("No commands match your search.");
  await app.clear("label:Search built-in commands");
  await app.type("label:Search built-in commands", "/cron");
  await app.waitFor("Scheduled jobs");
  expect(app.shows("Show available commands")).toBe(false);
  await app.press("label:Scheduled jobs");
  await app.waitFor("Saved. Restart the Gateway to apply this change.");
  expect(app.shows("Restart required")).toBe(true);
  expect(app.shows("2 commands · 1 disabled")).toBe(true);
  const [write] = rpcParams(app, "capabilities.settings.set");
  expect(write.idempotency_key).toMatch(/^[0-9a-f-]{36}$/);
  const { id, enabled, revision } = write;
  expect({ id, enabled, revision }).toEqual({ id: "builtin:cron_manage", enabled: false, revision: "cron-1" });
  expect(rpcCalls(app, "capabilities.settings.set")).toBe(1);
  await app.host.send("aleph.route.changed", { settings: "mcp" });
  await app.waitFor("MCP fixture");
  expect(app.shows("Scheduled jobs")).toBe(false);
});

test("MCP settings join the saved definition and availability and preserve exact arguments", async () => {
  const server = { id: "fixture", name: "Fixture MCP", command: "fixture", args: ["two words", ""], env: { API_TOKEN: "" }, enabled: false, usage: { calls: 3, idle_days: 1 } };
  const capability = {
    id: "mcp:fixture", kind: "mcp", category: "MCP", label: "Fixture capability", origin: "Local",
    aliases: [], configured_enabled: true, effective_enabled: true, runtime_state: "available",
    editable: true, revision: "mcp-1",
  };
  const app = await openPanel({ platform: "web", width: 390, height: 844, host: { handlers: {
    ...gateway({
      "mcp_config.list": () => ({ servers: [server] }),
      "mcp_config.get": () => ({ server }),
      "mcp_config.update": () => ({ server }),
      "capabilities.settings.list": () => ({ items: [capability] }),
      "capabilities.settings.set": () => ({ item: { ...capability, configured_enabled: false }, outcome: "applied" }),
    }),
    "aleph.initialRoute": () => ({ settings: "mcp" }),
  } } });
  await app.waitFor("3 calls · 1 idle day");
  await app.press("label:Available to agents: Fixture capability");
  expect(rpcParams(app, "capabilities.settings.set").map(({ idempotency_key, ...params }) => params)).toEqual([
    { id: "mcp:fixture", enabled: false, revision: "mcp-1" },
  ]);
  await app.press("label:Open MCP server fixture");
  await app.waitFor("Edit Fixture MCP");
  await app.press("Remove MCP server");
  await app.waitFor("Remove Fixture MCP?");
  await app.press("Cancel removal");
  await app.press("Save MCP server");
  await app.waitUntil(() => rpcCalls(app, "mcp_config.update") === 1);
  expect(rpcParams(app, "mcp_config.update").map(({ idempotency_key, ...params }) => params)).toEqual([{
    id: "fixture", config: { command: "fixture", args: ["two words", ""], env: { API_TOKEN: "" }, enabled: false },
  }]);
  expect(rpcCalls(app, "mcp_config.delete")).toBe(0);
});

test("MCP settings retain each successful source when the other read fails", async () => {
  const server = { id: "fixture", name: "Fixture MCP", command: "fixture", enabled: false, usage: { calls: 0 } };
  const item = {
    id: "mcp:fixture", kind: "mcp", category: "MCP", label: "Fixture capability", origin: "Local",
    aliases: [], configured_enabled: true, effective_enabled: true, runtime_state: "available",
    editable: true, revision: "mcp-1",
  };
  let definitionsFail = true;
  let capabilitiesFail = false;
  const app = await openPanel({ platform: "web", width: 390, host: { handlers: {
    ...gateway({
      "general_config.get": () => ({ language: "zh-CN" }),
      "mcp_config.list": () => definitionsFail ? new FixtureRefusal("Fixture definition read failed") : { servers: [server] },
      "mcp_config.get": () => ({ server }),
      "capabilities.settings.list": () => capabilitiesFail ? new FixtureRefusal("Fixture Capability read failed") : { items: [item] },
      "capabilities.settings.set": () => ({ item: { ...item, configured_enabled: false }, outcome: "applied" }),
    }),
    "aleph.initialRoute": () => ({ settings: "mcp" }),
  } } });
  await app.waitFor("Fixture definition read failed");
  await app.waitFor("其他 MCP 服务");
  await app.press("label:Fixture capability");
  expect(rpcCalls(app, "capabilities.settings.set")).toBe(1);

  definitionsFail = false;
  capabilitiesFail = true;
  await app.host.send("aleph.event", { topic: "config.changed", data: {} });
  await app.waitFor("Fixture Capability read failed");
  await app.waitFor("0 次调用");
  expect(app.shows("其他 MCP 服务")).toBe(false);
  await app.press("label:打开 MCP 服务 fixture");
  await app.waitFor("编辑 Fixture MCP");
});

test("MCP settings keep rejected edits and reconcile an uncertain save", async () => {
  let server = { id: "fixture", name: "Fixture MCP", command: "fixture", args: ["a b", ""], enabled: false };
  let completeStaleRead: (value: { servers: Array<typeof server> }) => void = () => {};
  const staleRead = new Promise<{ servers: Array<typeof server> }>(resolve => { completeStaleRead = resolve; });
  let holdNextRead: (() => void) | undefined;
  let observeCapabilityRefresh: (() => void) | undefined;
  let writes = 0;
  const base = gateway({
    "mcp_config.list": () => {
      if (!holdNextRead) return { servers: [server] };
      holdNextRead();
      holdNextRead = undefined;
      return staleRead;
    },
    "mcp_config.get": () => ({ server }),
  });
  const app = await openPanel({ platform: "web", width: 390, height: 844, clock: {}, host: { handlers: {
    ...base,
    "aleph.rpc": (call: { method: string; params: unknown }) => {
      if (call.method === "capabilities.settings.list") observeCapabilityRefresh?.();
      if (call.method !== "mcp_config.update") return base["aleph.rpc"](call);
      if (++writes === 1) return { error: { code: -32602, message: "Fixture rejected the definition" } };
      server = { ...server, name: "Committed fixture", command: "committed-fixture" };
      return { error: { code: -32603, message: "The write needs reconciliation", data: { reason: "mcp_config_outcome_unknown" } } };
    },
    "aleph.initialRoute": () => ({ settings: "mcp" }),
  } } });
  await app.waitFor("Usage unavailable");
  await app.press("label:Open MCP server fixture");
  await app.press("Save MCP server");
  await app.waitFor("Fixture rejected the definition");
  expect(app.shows("Edit Fixture MCP")).toBe(true);
  await app.press("Save MCP server");
  await app.waitFor("The MCP change may have reached the Gateway. Refresh to check the saved state.");
  const nextCapabilityRefresh = () => new Promise<void>(resolve => { observeCapabilityRefresh = resolve; });
  const staleReadStarted = new Promise<void>(resolve => { holdNextRead = resolve; });
  const staleEventDelivered = Promise.all([staleReadStarted, nextCapabilityRefresh()]);
  const staleEvent = app.host.send("aleph.event", { topic: "connection.stale", data: { dropped: 1 } });
  let newestEvent: Promise<void> | undefined;
  try {
    expect(await Promise.race([staleEventDelivered.then(() => true), staleEvent.then(() => false)])).toBe(true);
    // Both settings models receive config.changed. The capability request witnesses delivery
    // while the MCP list is still held and its refresh is queued behind that read.
    const newestEventDelivered = nextCapabilityRefresh();
    newestEvent = app.host.send("aleph.event", { topic: "config.changed", data: {} });
    expect(await Promise.race([newestEventDelivered.then(() => true), newestEvent.then(() => false)])).toBe(true);
    expect(rpcCalls(app, "mcp_config.list")).toBe(2);
  } finally {
    completeStaleRead({ servers: [{ ...server, name: "Stale fixture" }] });
    await Promise.all([staleEvent, newestEvent]);
  }
  await app.waitFor("Committed fixture");
  expect(rpcCalls(app, "mcp_config.list")).toBe(3);
  expect(app.shows("Stale fixture")).toBe(false);
  expect(app.shows("Edit Fixture MCP")).toBe(false);
  const writesReceived = rpcParams(app, "mcp_config.update");
  const expected = { id: "fixture", config: { command: "fixture", args: ["a b", ""], env: {}, enabled: false } };
  expect(writesReceived.map(({ idempotency_key, ...params }) => params)).toEqual([expected, expected]);
  expect(new Set(writesReceived.map(({ idempotency_key }) => idempotency_key)).size).toBe(2);
});

test("Desktop capability settings refresh a conflict and ignore a late older list", async () => {
  const item = {
    id: "builtin:cron_manage", kind: "builtin", category: "built-in commands", label: "Scheduled jobs",
    origin: "Aleph", aliases: ["/cron"], configured_enabled: true, effective_enabled: true,
    runtime_state: "available", editable: true, revision: "cron-1",
  };
  const current = { ...item, configured_enabled: false, effective_enabled: false, runtime_state: "disabled", revision: "cron-2" };
  const oldRead = deferredReply<{ items: Array<typeof item> }>();
  let lists = 0;
  let writes = 0;
  const base = gateway({
    "capabilities.settings.list": () => {
      lists += 1;
      if (lists === 2) return oldRead.wait();
      return { items: [lists === 1 ? item : current] };
    },
  });
  const app = await openPanel({ host: { handlers: {
    ...base,
    "aleph.rpc": (call: { method: string; params: unknown }) => {
      if (call.method !== "capabilities.settings.set") return base["aleph.rpc"](call);
      writes += 1;
      return writes === 1
        ? { error: { code: -32602, message: "Conflict", data: { kind: "revision_conflict" } } }
        : { result: { item: current, outcome: "apply_failed", message: "Fixture provider unavailable" } };
    },
  } } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Settings");
  await app.press("label:Settings page: Built-in commands");
  await app.waitFor("Scheduled jobs");
  const pendingEvent = app.host.send("aleph.event", { topic: "config.changed", data: {} });
  await oldRead.started;
  expect(rpcCalls(app, "capabilities.settings.list")).toBe(2);
  await app.press("label:Scheduled jobs");
  await app.waitFor("This setting changed. Review its current value and try again.");
  await app.waitFor("1 command · 1 disabled");
  oldRead.resolve({ items: [item] });
  await pendingEvent;
  await app.press("label:Scheduled jobs");
  await app.waitFor("Fixture provider unavailable");
  const writesSent = rpcParams(app, "capabilities.settings.set");
  expect(writesSent.map(({ id, enabled, revision }) => ({ id, enabled, revision }))).toEqual([
    { id: item.id, enabled: false, revision: "cron-1" },
    { id: item.id, enabled: true, revision: "cron-2" },
  ]);
  expect(writesSent[0].idempotency_key === writesSent[1].idempotency_key).toBe(false);
});

test("Capability groups show member states and refresh when effects complete", async () => {
  const terminal = { id: "terminal", native_enabled: true, effective_enabled: true, provider: "terminal", status: "ready", outcome: "applied" };
  const memory = { id: "memory", native_enabled: false, effective_enabled: false, provider: "memory", status: "off", outcome: "failed", error: "Memory provider refused" };
  const group = {
    id: "group:local", kind: "group", category: "capability groups", label: "local", origin: "Aleph", aliases: [],
    configured_enabled: true, effective_enabled: true, runtime_state: "enabled", editable: true, revision: "g-1", members: [terminal],
  };
  const failed = { ...group, id: "group:storage", label: "storage", runtime_state: "failed", effective_enabled: false,
    blocked_reason: "Storage could not apply", members: [memory] };
  const starting = { ...group, configured_enabled: false, effective_enabled: false, runtime_state: "pending", revision: "g-2",
    members: [{ ...terminal, effective_enabled: false, status: "stopping", outcome: "pending" }] };
  const stopped = { ...starting, runtime_state: "disabled", members: [{ ...starting.members[0], status: "stopped", outcome: "applied" }] };
  let current = group;
  const app = await openPanel({ platform: "web", width: 390, height: 844, host: { handlers: {
    ...gateway({
      "capabilities.settings.list": () => ({ items: [current, failed] }),
      "capabilities.settings.set": () => {
        current = starting;
        return { item: current, outcome: "applied", message: "Saved; member transitions are in progress" };
      },
    }),
    "aleph.initialRoute": () => ({ settings: "capability-groups" }),
  } } });
  await app.waitFor("terminal · ready");
  expect(app.shows("Member on")).toBe(true);
  expect(app.shows("Effective: on")).toBe(true);
  expect(app.shows("Member off")).toBe(true);
  expect(app.shows("Effective: off")).toBe(true);
  expect(app.shows("Storage could not apply")).toBe(true);
  expect(app.shows("Memory provider refused")).toBe(true);
  await app.press("label:local");
  await app.waitFor("Saved; member transitions are in progress");
  await app.waitFor("terminal · stopping");
  current = stopped;
  await app.host.send("aleph.event", { topic: "capability.group.changed", data: { id: "local" } });
  await app.waitFor("terminal · stopped");
  const writes = rpcParams(app, "capabilities.settings.set");
  expect(writes.map(({ id, enabled, revision }) => ({ id, enabled, revision }))).toEqual([
    { id: "group:local", enabled: false, revision: "g-1" },
  ]);
  expect(writes[0].idempotency_key).toMatch(/^[0-9a-f-]{36}$/);
});

test("Capability groups show an empty state in the Gateway language", async () => {
  const app = await openPanel({ platform: "web", host: { handlers: {
    ...gateway({
      "general_config.get": () => ({ language: "zh-CN" }),
      "capabilities.settings.list": () => ({ items: [] }),
    }),
    "aleph.initialRoute": () => ({ settings: "capability-groups" }),
  } } });
  await app.waitFor("尚未配置能力组。");
});

test("Phone Alerts reuses approved execution actions across visible conversations", async () => {
  let pending = [
    { record: { id: "approval-one", session_key: "s-1", command: "First fixture action", allowed_decisions: ["allow-once"] }, remaining_ms: 60_000 },
    { record: { id: "approval-two", session_key: "s-2", command: "Second fixture action", allowed_decisions: ["deny"] }, remaining_ms: 60_000 },
    { record: { id: "approval-fleet", session_key: "", command: "Authorized fleet action", allowed_decisions: ["deny"] }, remaining_ms: 60_000 },
  ];
  const app = await openPanel({ platform: "web", width: 390, height: 844, host: { handlers: {
    ...gateway({
      "exec.approvals.pending": () => ({ pending }),
      "exec.approval.resolve": () => { pending = pending.slice(1); return { ok: true }; },
    }),
    "aleph.initialRoute": () => ({ overlay: "more" }),
  } } });
  await app.waitFor("3 pending");
  expect(rpcCalls(app, "exec.approvals.pending")).toBe(1);
  await app.press("label:More: Alerts");
  await app.waitFor("Second fixture action");
  expect(app.shows("Authorized fleet action")).toBe(true);
  expect(rpcCalls(app, "exec.approvals.pending")).toBe(1);
  expect(app.shows("First fixture action")).toBe(true);
  expect(app.host.calls().filter((call) => call.name === "aleph.navigate").at(-1)?.data)
    .toEqual({ overlay: "alerts" });
  await app.press("Allow once");
  const decisions = rpcParams(app, "exec.approval.resolve");
  expect(decisions).toEqual([{ id: "approval-one", decision: "allow-once", idempotency_key: decisions[0]?.idempotency_key }]);
  expect(typeof decisions[0]?.idempotency_key).toBe("string");
  expect(app.shows("First fixture action")).toBe(false);
  expect(app.shows("Second fixture action")).toBe(true);
  await app.host.send("aleph.route.changed", { overlay: "more" });
  await app.waitFor("2 pending");
  expect(app.shows("Second fixture action")).toBe(false);
  pending = [];
  await app.host.send("aleph.event", { topic: "approval.resolved", data: { session_key: "s-2" } });
  await app.waitUntil(() => !app.shows("2 pending"));
});

test("Phone Telecom approvals resolve only the fully reviewed request", async () => {
  const request = {
    id: "telecom-fixture", stage: "disclosure", channel: "sms", preview: "Preview only",
    binding_ref: "fixture-binding", connection_generation: 1, caller_digest: "fixture-caller",
    turn_id: "fixture-turn", session_epoch: 2, expires_at_ms: Date.now() + 60000, truncated: true,
  };
  const body = "Full fixture request\nSecond line";
  let pending = [request];
  const app = await openPanel({ platform: "web", width: 390, height: 844, host: { handlers: {
    ...gateway({
      "telecom.approval.pending": () => ({ pending }),
      "telecom.approval.review": () => ({ ...request, body, complete: true }),
      "telecom.approval.resolve": () => { pending = []; return { ok: true, stage: request.stage }; },
    }),
    "aleph.initialRoute": () => ({ overlay: "more" }),
  } } });
  await app.waitFor("More modules");
  expect(rpcCalls(app, "telecom.approval.pending")).toBe(0);
  await app.press("label:More: Alerts");
  await app.waitFor("Telecom approval");
  expect(app.shows("Preview only…")).toBe(true);
  expect(rpcCalls(app, "telecom.approval.resolve")).toBe(0);
  await app.press("Review full request");
  await app.waitFor(body);
  expect(app.shows("Binding fixture-binding")).toBe(true);
  await app.press("Deny");
  expect(rpcParams(app, "telecom.approval.resolve")).toEqual([{ id: request.id, stage: request.stage, body, approve: false }]);
  await app.waitUntil(() => !app.shows("Telecom approval"));
  await app.host.send("aleph.route.changed", { overlay: "more" });
  await app.waitFor("More modules");
  expect(app.shows(body)).toBe(false);
});

test("Web More uses a restorable route without replacing the active module", async () => {
  const app = await openPanel({ platform: "web", width: 390, height: 844, host: { handlers: {
    ...gateway({}),
    "aleph.initialRoute": () => ({ overlay: "more" }),
  } } });
  await app.waitFor("More modules");
  await app.host.send("aleph.route.changed", null);
  expect(app.shows("More modules")).toBe(false);
  await app.press("label:More");
  await app.waitFor("More modules");
  expect(app.host.calls().filter((call) => call.name === "aleph.navigate").at(-1)?.data)
    .toEqual({ overlay: "more" });
  expect(app.shows("label:More: Sessions")).toBe(false);
  await app.press("label:More: Dashboard");
  await app.waitFor("Gateway: healthy");
  expect(app.shows("More modules")).toBe(false);
  expect(app.host.calls().filter((call) => call.name === "aleph.navigate").at(-1)?.data)
    .toEqual({ section: "overview", replace: true });
});

test("Web Chat History bookmark opens the scoped conversation and follows browser history", async () => {
  const fixture = chatGateway();
  const handlers = {
    ...fixture.handlers,
    "aleph.initialRoute": () => ({ module: "aleph:sessions" }),
  };
  const app = await openPanel({ platform: "web", width: 390, host: { handlers } });
  await app.waitFor("label:Open chat Release notes");
  await app.press("label:Open chat Release notes");
  await app.waitFor("Earlier answer");
  expect(app.host.calls().filter((call) => call.name === "aleph.navigate").at(-1)?.data)
    .toEqual({ module: "aleph:chat" });
  await app.host.send("aleph.route.changed", { section: "sessions" });
  await app.waitFor("label:Open chat Release notes");
  await app.host.send("aleph.route.changed", { module: "aleph:chat" });
  await app.waitFor("Earlier answer");
  expect(rpcParams(app, "chat.history").map((params) => params.session_key)).toEqual(["s-1", "s-1"]);
});

test("Web Memory and Project routes reuse modules and clear stale fragments", async () => {
  const project = { id: "p-qa", name: "Release project", status: "active", workspace_path: null, member_ids: ["u-owner"] };
  const projectTab = { ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
    key: { plugin_id: "aleph", tab_id: "projects" }, label: "Projects", entry: "shell/projects" } };
  const app = await openPanel({ platform: "web", host: { handlers: {
    ...gateway({
      "panel.capabilities.snapshot": () => nebulaSnapshot([NEBULA_TAB, projectTab]),
      "agents.list": () => ({ agents: [{ id: "main", name: "Primary Agent", is_default: true }] }),
      "memory.listFacts": () => ({ facts: [{ id: "reference/note", agent_id: "main__u-owner", content: "Vault note", category: "reference" }], total: 1 }),
      "projects.list": () => ({ projects: [project] }),
    }),
    "aleph.initialRoute": () => ({ module: "aleph:memory-nebula", view: "table" }),
  } } });
  await app.waitFor("Vault note");
  expect(rpcCalls(app, "graph.query")).toBe(0);
  await app.press("Galaxy");
  await app.waitUntil(() => rpcCalls(app, "graph.query") === 1);
  await app.host.send("aleph.route.changed", { module: "aleph:projects" });
  await app.waitFor("label:Open project Release project");
  await openModuleTab(app, "Sessions");
  await app.waitFor("Release notes");
  expect(app.host.calls().filter((call) => call.name === "aleph.navigate").at(-1)?.data).toEqual({ section: "sessions" });
});

test("Projects clears workspace and overview content when Core revokes access", async () => {
  const project = { id: "p-qa", name: "Release project", status: "active", workspace_path: "/fixture/workspace", member_ids: ["u-owner"] };
  const tab = { ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
    key: { plugin_id: "aleph", tab_id: "projects" }, label: "Projects", entry: "shell/projects" } };
  let visible = true;
  let readable = true;
  const handlers = gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([tab]),
    "projects.list": () => ({ projects: visible ? [project] : [] }),
    "projects.get": (params) => {
      expect(params).toEqual({ id: project.id });
      return { project };
    },
    "projects.workspace.list": (params) => {
      expect(params).toEqual({ project_id: project.id });
      return { root_bound: true, entries: [{ name: "notes.txt", is_dir: false, size: 13 }] };
    },
    "projects.workspace.read": (params) => {
      expect(params).toEqual({ project_id: project.id, rel_path: "notes.txt" });
      return { content: "Project notes", truncated: false };
    },
  });
  const rpc = handlers["aleph.rpc"];
  handlers["aleph.rpc"] = async (call) => {
    if ((!visible && call.method === "projects.get") || (!readable && call.method === "projects.workspace.read")) {
      return { error: { code: -32009, message: "Unavailable" } };
    }
    return rpc(call);
  };
  const app = await openPanel({ width: 390, host: { handlers } });
  await openModuleTab(app, "Projects");
  await app.waitFor("label:Open project Release project");
  await app.press("label:Open project Release project");
  await app.waitFor(project.workspace_path);
  await app.press("Open workspace");
  await app.waitFor("label:Open file notes.txt");
  await app.press("label:Open file notes.txt");
  await app.waitFor("Project notes");
  readable = false;
  await app.press("Refresh workspace");
  await app.waitFor("This workspace item is unavailable.");
  expect(app.shows("Project notes")).toBe(false);
  visible = false;
  await app.press("Refresh projects");
  await app.waitFor("This project is unavailable.");
  expect(app.shows(project.workspace_path)).toBe(false);
  await app.press("All projects");
  await app.waitFor("No visible projects.");
});

test("Project board reads scoped goals, loops and team tasks and clears them on denial", async () => {
  const project = { id: "p-qa", name: "Release project", status: "active", workspace_path: null, member_ids: ["u-owner"] };
  const tab = { ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
    key: { plugin_id: "aleph", tab_id: "projects" }, label: "Projects", entry: "shell/projects" } };
  const scope = { scope_id: "project:p-qa" };
  let visible = true;
  const handlers = gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([tab]),
    "projects.list": () => ({ projects: [project] }),
    "projects.get": () => ({ project }),
    "goal.list": (params) => {
      expect(params).toEqual(scope);
      return { goals: [{ session_id: "g", objective: "Publish release", status: "active" }] };
    },
    "loop.list": (params) => {
      expect(params).toEqual(scope);
      return { loops: [{ session_id: "l", prompt: "Check progress", status: "waiting" }] };
    },
    "teams.list": (params) => {
      expect(params).toEqual(scope);
      return { teams: [{ id: "release", name: "Release team" }] };
    },
    "teams.list_tasks": (params) => {
      expect(params).toEqual({ team_id: "release", observation: {} });
      return { observation: { status: "snapshot", tasks: [{ id: "t", subject: "Draft notes", status: "pending" }] } };
    },
  });
  const rpc = handlers["aleph.rpc"];
  handlers["aleph.rpc"] = async (call) => {
    if (!visible && call.method === "teams.list") return { error: { code: -32009, message: "Unavailable" } };
    return rpc(call);
  };
  const app = await openPanel({ width: 390, host: { handlers } });
  await openModuleTab(app, "Projects");
  await app.waitFor("label:Open project Release project");
  await app.press("label:Open project Release project");
  await app.press("Open project board");
  await app.waitFor("Publish release");
  await app.waitFor("Check progress");
  await app.press("label:Open project team Release team");
  await app.waitFor("Draft notes");
  visible = false;
  await app.press("Refresh project board");
  await app.waitFor("This project is unavailable.");
  expect(app.shows("Draft notes")).toBe(false);
  expect(app.shows("Publish release")).toBe(false);
});

test("Projects follows Core management access and confirms a rename", async () => {
  let project = { id: "p-qa", name: "Release project", status: "active", workspace_path: null,
    member_ids: ["u-owner"], manageable: false };
  const tab = { ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
    key: { plugin_id: "aleph", tab_id: "projects" }, label: "Projects", entry: "shell/projects" } };
  const handlers = gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([tab]),
    "projects.list": () => ({ projects: [project] }),
    "projects.get": () => ({ project }),
    "projects.rename": (params) => {
      expect(params).toEqual({ id: project.id, name: "Release project updated" });
      project = { ...project, name: "Release project updated" };
      return { project };
    },
  });
  const app = await openPanel({ width: 390, host: { handlers } });
  await openModuleTab(app, "Projects");
  await app.waitFor("label:Open project Release project");
  await app.press("label:Open project Release project");
  await app.waitFor("Open workspace");
  expect(app.shows("Rename project")).toBe(false);
  const reads = rpcCalls(app, "projects.get");
  project = { ...project, manageable: true };
  await app.host.send("aleph.event", { topic: "projects.changed", data: { project_id: project.id } });
  await app.waitFor("Rename project");
  expect(rpcCalls(app, "projects.get")).toBe(reads + 1);
  await app.press("Rename project");
  await app.type("label:Project name", " updated  ");
  await app.press("Save project name");
  await app.waitFor("Project name saved.");
  await app.waitFor("Release project updated");
  expect(rpcCalls(app, "projects.rename")).toBe(1);
});

test("Project membership uses the Core roster and clears it after revocation", async () => {
  const project = { id: "p-qa", name: "Release project", status: "active", workspace_path: null,
    member_ids: ["u-owner"], owner_user_id: "u-owner", manageable: true };
  const tab = { ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
    key: { plugin_id: "aleph", tab_id: "projects" }, label: "Projects", entry: "shell/projects" } };
  let memberIds = project.member_ids;
  let visible = true;
  const handlers = gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([tab]),
    "projects.list": () => ({ projects: [project] }),
    "projects.get": () => ({ project }),
    "projects.member.list": () => ({ id: project.id, member_ids: memberIds }),
    "users.list": () => ({ users: [
      { user_id: "u-owner", display_name: "Project owner", status: "active" },
      { user_id: "u-new", display_name: "New colleague", status: "active" },
      { user_id: "u-inactive", display_name: "Inactive colleague", status: "deactivated" },
    ] }),
    "projects.member.add": (params) => {
      expect(params).toEqual({ id: project.id, user_id: "u-new" });
      memberIds = [...memberIds, "u-new"];
      return { id: project.id, member_ids: memberIds };
    },
  });
  const rpc = handlers["aleph.rpc"];
  handlers["aleph.rpc"] = async (call) => !visible && call.method === "projects.member.list"
    ? { error: { code: -32009, message: "Unavailable" } } : rpc(call);
  const app = await openPanel({ width: 390, host: { handlers } });
  await openModuleTab(app, "Projects");
  await app.waitFor("label:Open project Release project");
  await app.press("label:Open project Release project");
  await app.waitFor("Open project members");
  await app.press("Open project members");
  await app.waitFor("Add New colleague");
  expect(app.shows("Add Inactive colleague")).toBe(false);
  expect(app.shows("Remove Project owner")).toBe(false);
  await app.press("Add New colleague");
  await app.press("Cancel membership change");
  expect(rpcCalls(app, "projects.member.add")).toBe(0);
  await app.press("Add New colleague");
  await app.press("Confirm membership change");
  await app.waitFor("Remove New colleague");
  expect(rpcCalls(app, "projects.member.add")).toBe(1);
  visible = false;
  await app.press("Refresh members");
  await app.waitFor("This project is unavailable.");
  expect(app.shows("Project owner")).toBe(false);
  expect(app.shows("Open workspace")).toBe(false);
});

test("Project workspace settings keep Core authority and show the canonical path", async () => {
  let project = { id: "p-qa", name: "Release project", status: "active", workspace_path: null as string | null,
    member_ids: ["u-owner"], owner_user_id: "u-owner", manageable: true };
  const tab = { ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
    key: { plugin_id: "aleph", tab_id: "projects" }, label: "Projects", entry: "shell/projects" } };
  let allowed = false;
  const handlers = gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([tab]),
    "projects.list": () => ({ projects: [project] }),
    "projects.get": () => ({ project }),
    "projects.bind_workspace": (params) => {
      expect(params).toEqual({ id: project.id, path: "/fixture/workspace/." });
      project = { ...project, workspace_path: "/fixture/workspace" };
      return { project };
    },
  });
  const rpc = handlers["aleph.rpc"];
  handlers["aleph.rpc"] = async (call) => !allowed && call.method === "projects.bind_workspace"
    ? { error: { code: -32008, message: "Folder choice refused" } } : rpc(call);
  const app = await openPanel({ width: 390, host: { handlers } });
  await openModuleTab(app, "Projects");
  await app.waitFor("label:Open project Release project");
  await app.press("label:Open project Release project");
  await app.waitFor("Workspace settings");
  await app.press("Workspace settings");
  await app.type("label:Gateway folder path", "/fixture/workspace/.");
  await app.press("Save workspace folder");
  await app.waitFor("The Gateway refused the workspace change for this connection.");
  expect(app.shows("Workspace folder saved.")).toBe(false);
  allowed = true;
  await app.press("Save workspace folder");
  await app.waitFor("Workspace folder saved.");
  await app.waitFor("/fixture/workspace");
  expect(rpcCalls(app, "projects.bind_workspace")).toBe(2);
});

test("Project channels show Core bindings and clear the overview when access is revoked", async () => {
  const project = { id: "p-qa", name: "Release project", status: "active", workspace_path: null,
    member_ids: ["u-owner"], owner_user_id: "u-owner", manageable: true };
  const tab = { ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
    key: { plugin_id: "aleph", tab_id: "projects" }, label: "Projects", entry: "shell/projects" } };
  let allowed = true;
  const handlers = gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([tab]),
    "projects.list": () => ({ projects: allowed ? [project] : [] }),
    "projects.get": () => ({ project }),
    "projects.channel.list": (params) => {
      expect(params).toEqual({ project_id: project.id });
      return { bindings: [{ channel_id: "slack-fixture", peer_kind: "group", peer_id: "C123", label: "Release room" }] };
    },
  });
  const rpc = handlers["aleph.rpc"];
  handlers["aleph.rpc"] = async (call) => !allowed && call.method === "projects.channel.list"
    ? { error: { code: -32009, message: "Project unavailable" } } : rpc(call);
  const app = await openPanel({ width: 390, host: { handlers } });
  await openModuleTab(app, "Projects");
  await app.waitFor("label:Open project Release project");
  await app.press("label:Open project Release project");
  await app.waitFor("Open project channels");
  await app.press("Open project channels");
  await app.waitFor("Release room");
  await app.waitFor("slack-fixture · Group · C123");
  allowed = false;
  await app.press("Refresh project channels");
  await app.waitFor("This project is unavailable.");
  expect(app.shows("Release room")).toBe(false);
  expect(app.shows("Open project channels")).toBe(false);
  expect(rpcCalls(app, "projects.channel.list")).toBe(2);
});

test("Projects and its workspace controls follow the Gateway language", async () => {
  const project = { id: "p-locale", name: "Release project", status: "active", workspace_path: "/fixture",
    member_ids: ["u-owner"], owner_user_id: "u-owner", manageable: true };
  const tab = { ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
    key: { plugin_id: "aleph", tab_id: "projects" }, label: "Projects", entry: "shell/projects" } };
  const app = await openPanel({ locale: "zh-CN", width: 390, host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([tab]),
    "general_config.get": () => ({ language: "zh-CN" }),
    "projects.list": () => ({ projects: [project] }),
    "projects.get": () => ({ project }),
    "projects.workspace.list": () => ({ root_bound: true, entries: [{ name: "README.md", is_dir: false, size: 12 }] }),
    "projects.workspace.read": () => ({ content: "Fixture text", truncated: false }),
  }) } });
  await app.press("label:更多");
  await app.press("label:更多：项目");
  await app.press("label:打开项目 Release project");
  await app.waitFor("打开项目对话");
  await app.press("打开工作区");
  await app.press("label:打开文件 README.md");
  await app.waitFor("Fixture text");
  await app.press("返回文件夹");
  await app.waitFor("label:打开文件 README.md");
});

test("Terminal controls follow the Gateway language", async () => {
  const tab = { ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
    key: { plugin_id: "aleph", tab_id: "terminal" }, label: "Terminal", entry: "shell/terminal" } };
  const app = await openPanel({ locale: "zh-CN", width: 390, host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([tab]),
    "general_config.get": () => ({ language: "zh-CN" }),
    "pty.list": () => ({ sessions: [] }),
  }) } });
  await app.press("label:更多");
  await app.press("label:更多：终端");
  await app.waitFor("新建终端");
  await app.waitFor("没有终端会话");
  expect(rpcCalls(app, "pty.list")).toBe(1);
  expect(rpcCalls(app, "pty.spawn")).toBe(0);
});

test("An inline project conversation retains the project and sends to the claimed room", async () => {
  const project = { id: "p-room", name: "Release project", status: "active", workspace_path: null,
    member_ids: ["u-owner"], owner_user_id: "u-owner", manageable: true };
  const key = "agent:main:main:p-room";
  const tab = { ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
    key: { plugin_id: "aleph", tab_id: "projects" }, label: "Projects", entry: "shell/projects" } };
  let persistedMode: string | null = null;
  let visible = true;
  const { handlers } = chatGateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([tab]),
    "projects.list": () => ({ projects: [project] }),
    "projects.get": () => visible ? { project } : new FixtureRefusal("Project unavailable", -32009),
    "projects.room_session": () => ({ id: project.id, session_key: key }),
    "config.get_tool_permissions": () => ({ mode: "chat", modes: [{ id: "chat" }, { id: "work" }, { id: "code" }] }),
    "commands.list": () => ({ commands: coreModeCommands("chat", "work", "code", "design") }),
    "chat.history": () => ({ session_key: key, messages: [], active_run: null,
      session: persistedMode ? { mode: persistedMode, project_id: project.id } : undefined }),
    "chat.send": () => ({ session_key: key, run_id: "r-1", streaming: true }),
  });
  const app = await openPanel({ width: 390, host: { handlers } });
  await openModuleTab(app, "Projects");
  await app.waitFor("label:Open project Release project");
  await app.press("label:Open project Release project");
  await app.waitFor("Open project chat");
  const snapshots = rpcCalls(app, "panel.capabilities.snapshot");
  await app.press("Open project chat");
  await app.waitFor("label:Message");
  expect(rpcCalls(app, "panel.capabilities.snapshot")).toBe(snapshots + 1);
  await app.waitFor("Release project");
  expect(app.count("label:Voice conversation")).toBe(1);
  await app.press("label:Voice conversation");
  const hint = "Turn on Voice in Settings → Execution.";
  await app.waitFor(hint);
  const hintFrame = app.layout(hint)!;
  expect(hintFrame.x).toBeGreaterThanOrEqual(0);
  expect(hintFrame.x + hintFrame.width).toBeLessThanOrEqual(390);
  await app.keyboard.press("escape");
  expect(app.shows("All projects")).toBe(true);
  expect(app.shows("New conversation")).toBe(false);
  await app.type("label:Message", "Draft in the room");
  await app.press("Back to project");
  await app.waitFor("Open project chat");
  expect(rpcCalls(app, "panel.capabilities.snapshot")).toBe(snapshots + 2);
  expect(rpcParams(app, "projects.get")).toEqual([{ id: project.id }]);
  await app.press("Open project chat");
  await app.waitFor("label:Message");
  expect(app.value("label:Message")).toBe("Draft in the room");
  await app.clear("label:Message");
  await app.type("label:Message", "/work");
  await app.submit("label:Message");
  await app.waitFor("Mode · Work");
  expect(rpcCalls(app, "sessions.patch")).toBe(0);
  expect(rpcCalls(app, "chat.send")).toBe(0);
  await app.type("label:Message", "First project turn");
  await app.press("Send");
  expect(rpcParams(app, "projects.room_session")).toEqual([{ id: project.id }, { id: project.id }]);
  expect(rpcParams(app, "chat.history")[0]).toMatchObject({ session_key: key, room_project_id: project.id });
  expect(rpcParams(app, "chat.send")[0]).toMatchObject({ session_key: key, project_id: project.id, message: "First project turn", mode: "work" });

  persistedMode = "code";
  await app.host.send("aleph.event", { topic: "stream.session_updated", data: { type: "session_updated", session_key: key } });
  await app.waitFor("Mode · Code");
  expect(rpcParams(app, "chat.history").at(-1)).toMatchObject({ session_key: key, limit: 1, room_project_id: project.id });
  visible = false;
  await app.host.send("aleph.event", { topic: "projects.changed", data: { project_id: project.id } });
  await app.waitFor("This project is unavailable.");
  expect(app.shows("label:Message")).toBe(false);
});

test("Leaving an inline project room fences a pending send acknowledgement", async () => {
  const project = { id: "p-room", name: "Release project", status: "active", workspace_path: null,
    member_ids: ["u-owner"], owner_user_id: "u-owner", manageable: true };
  const key = "agent:main:main:p-room";
  const tab = { ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
    key: { plugin_id: "aleph", tab_id: "projects" }, label: "Projects", entry: "shell/projects" } };
  const held = deferredReply<unknown>();
  const { handlers } = chatGateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([tab]),
    "projects.list": () => ({ projects: [project] }),
    "projects.get": () => ({ project }),
    "projects.room_session": () => ({ id: project.id, session_key: key }),
    "chat.history": () => ({ session_key: key, messages: [], active_run: null }),
    "chat.send": () => held.wait(),
  });
  const app = await openPanel({ width: 390, host: { handlers } });
  await openModuleTab(app, "Projects");
  const enterRoom = async () => {
    await app.press("label:Open project Release project");
    await app.press("Open project chat");
    await waitForView("the project room composer", () => app.shows("label:Message"));
  };
  await enterRoom();
  expect(app.shows("label:Choose working directory")).toBe(false);
  await app.type("label:Message", "Pending project message");
  const submitted = app.press("Send");
  try {
    await held.started;
    expect(rpcParams(app, "chat.send").length).toBe(1);
    expect(rpcParams(app, "chat.send")[0]).toMatchObject({ session_key: key, project_id: project.id });
    expect(rpcParams(app, "chat.send")[0].project_root).toBe(undefined);
    await app.press("All projects");
    await enterRoom();
    await app.type("label:Message", "New room draft");
    expect(app.enabled("Send")).toBe(false);
    expect(rpcParams(app, "chat.send")).toHaveLength(1);
  } finally {
    held.resolve({ run_id: "late-room", session_key: key, streaming: true });
    await submitted;
  }
  expect(app.shows("A send may have reached Aleph. Check Sessions before sending again.")).toBe(false);
  expect(app.shows("Pending project message")).toBe(false);
  expect(app.value("label:Message")).toBe("New room draft");
  expect(rpcParams(app, "chat.send")).toHaveLength(1);
  expect(rpcParams(app, "chat.history").every(({ session_key, room_project_id }) =>
    session_key === key && room_project_id === project.id)).toBe(true);
});

test("An unverified project room cannot inherit a global selection", async () => {
  const project = { id: "b", name: "Room B", status: "active", workspace_path: null,
    member_ids: ["u-owner"], manageable: true };
  const tab = { ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
    key: { plugin_id: "aleph", tab_id: "projects" }, label: "Projects", entry: "shell/projects" } };
  let denied = false;
  const { handlers } = chatGateway({
    "panel.capabilities.snapshot": () => ({ ...nebulaSnapshot([tab]), project_context: { project_id: "a", generation: 47 } }),
    "projects.list": () => ({ projects: [project] }),
    "projects.get": () => ({ project }),
    "projects.room_session": () => denied ? new FixtureRefusal("Project unavailable", -32009) : { id: "a", session_key: "session-a" },
  });
  const app = await openPanel({ width: 390, host: { handlers } });
  await openModuleTab(app, "Projects");
  await app.waitFor("label:Open project Room B");
  await app.press("label:Open project Room B");
  await app.waitFor("Open project chat");
  await app.press("Open project chat");
  await app.waitFor("Unable to open the project conversation.");
  denied = true;
  await app.press("Open project chat");
  await app.waitFor("This project is unavailable.");
  expect(rpcCalls(app, "chat.history")).toBe(0);
  expect(rpcCalls(app, "panel.project.select")).toBe(0);
});

test("An earlier project claim cannot replace the active inline room", async () => {
  const project = { id: "p-a", name: "First project", status: "active", workspace_path: null,
    member_ids: ["u-owner"], manageable: true };
  const other = { ...project, id: "p-b", name: "Second project" };
  const tab = { ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
    key: { plugin_id: "aleph", tab_id: "projects" }, label: "Projects", entry: "shell/projects" } };
  const claim = (id: string) => ({ id, session_key: `agent:main:main:${id}` });
  const held = deferredReply<ReturnType<typeof claim>>();
  const { handlers } = chatGateway({
    "panel.capabilities.snapshot": () => ({ ...nebulaSnapshot([tab]), project_context: { project_id: project.id, generation: 47 } }),
    "projects.list": () => ({ projects: [project, other] }),
    "projects.get": (params) => ({ project: (params as { id: string }).id === project.id ? project : other }),
    "projects.room_session": (params) => (params as { id: string }).id === project.id ? held.wait() : claim(other.id),
    "chat.history": () => ({ session_key: claim(other.id).session_key, messages: [], active_run: null }),
  });
  const app = await openPanel({ width: 390, host: { handlers } });
  await openModuleTab(app, "Projects");
  await app.waitFor("label:Open project First project");
  await app.press("label:Open project First project");
  await app.waitFor("Open project chat");
  const firstClaim = app.press("Open project chat");
  try {
    await held.started;
    expect(rpcCalls(app, "projects.room_session")).toBe(1);
    await app.press("All projects");
    await app.waitFor("label:Open project Second project");
    await app.press("label:Open project Second project");
    await app.waitFor("Second project");
    await app.press("Open project chat");
    await app.waitFor("label:Message");
  } finally {
    held.resolve(claim(project.id));
    await firstClaim;
  }
  await app.waitFor("Second project");
  const histories = rpcParams(app, "chat.history");
  expect(histories.length).toBe(1);
  expect(histories[0]).toMatchObject({ room_project_id: other.id, session_key: claim(other.id).session_key });
  expect(app.shows("First project")).toBe(false);
  await app.press("Back to project");
  await app.waitFor("Open project chat");
  expect(rpcParams(app, "panel.capabilities.snapshot").every(params => JSON.stringify(params) === "{}")).toBe(true);
  expect(rpcCalls(app, "panel.project.select")).toBe(0);
});

test("Creating a project waits for Core and refreshes the returned project", async () => {
  const project = { id: "p-created", name: "Release project", status: "active", workspace_path: null,
    member_ids: ["u-owner"], owner_user_id: "u-owner", manageable: true };
  const tab = { ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
    key: { plugin_id: "aleph", tab_id: "projects" }, label: "Projects", entry: "shell/projects" } };
  const app = await openPanel({ width: 390, host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([tab]),
    "projects.list": () => ({ projects: [] }),
    "projects.create": (params) => {
      expect(params).toEqual({ name: project.name });
      return { project };
    },
    "projects.get": (params) => {
      expect(params).toEqual({ id: project.id });
      return { project };
    },
  }) } });
  await openModuleTab(app, "Projects");
  await app.waitFor("No visible projects.");
  await app.press("New project");
  await app.press("Cancel creation");
  expect(rpcCalls(app, "projects.create")).toBe(0);
  await app.press("New project");
  await app.type("label:New project name", " Release project ");
  await app.press("Create project");
  await app.waitFor("Project created.");
  await app.waitFor("Release project");
  expect(rpcCalls(app, "projects.create")).toBe(1);
  expect(rpcCalls(app, "projects.get")).toBe(1);
});

test("Web agent bookmarks use the authorized roster and follow browser history", async () => {
  const id = "release/reviewer";
  const route = { module: "aleph:agents", agent: id, tab: "files" };
  const app = await openPanel({ width: 390, platform: "web", host: { handlers: {
    ...gateway({
      "panel.capabilities.snapshot": () => nebulaSnapshot([{
        ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
          key: { plugin_id: "aleph", tab_id: "agents" }, label: "Agents", entry: "shell/agents" },
      }]),
      "agents.list": () => ({ agents: [{ id, name: "Release reviewer" }] }),
      "agents.get": () => ({ definition: { id, name: "Release reviewer" }, file_count: 0 }),
    }),
    "aleph.initialRoute": () => route,
  } } });
  await app.waitFor("All agents");
  await app.waitUntil(() => rpcCalls(app, "agents.get") === 1);
  expect(rpcParams(app, "agents.get")).toEqual([{ id }]);
  await app.host.send("aleph.route.changed", { ...route, tab: "overview" });
  await app.waitFor("Workspace files · 0");
  expect(rpcCalls(app, "agents.get")).toBe(1);
  await app.host.send("aleph.route.changed", { ...route, agent: "missing" });
  await app.waitFor("The linked agent is unavailable.");
  expect(rpcCalls(app, "agents.get")).toBe(1);
  await app.setViewport(1100, 768);
  const directory = app.layout("label:Agent directory")!;
  const main = app.layout("id:panel-main-pane")!;
  expect(directory.x).toBeGreaterThanOrEqual(main.x);
  expect(app.shows("id:desktop-chat-sidebar")).toBe(false);
  expect(app.count("label:Agent directory")).toBe(1);

  const disabled = await openPanel({ platform: "web", host: { handlers: {
    ...gateway(), "aleph.initialRoute": () => route,
  } } });
  await disabled.waitFor("Gateway: healthy");
  expect(rpcCalls(disabled, "agents.list")).toBe(0);
  expect(rpcCalls(disabled, "agents.get")).toBe(0);
});

test("Agent directory filters authorized channel bindings and keeps the roster on denial", async () => {
  let allowed = true;
  const app = await openPanel({ host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([{
      ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
        key: { plugin_id: "aleph", tab_id: "agents" }, label: "Agents", entry: "shell/agents" },
    }]),
    "agents.list": () => ({ agents: [
      { id: "main", name: "Main Agent" }, { id: "quality", name: "Release reviewer", emoji: "🔍" },
    ] }),
    "agents.bindings": () => allowed
      ? { bindings: { quality: ["release-channel"], external: ["hidden-channel"] } }
      : new FixtureRefusal("This method requires administrator permission."),
  }) } });
  await openModuleTab(app, "Agents");
  await app.waitFor("release-channel");
  expect(app.shows("hidden-channel")).toBe(false);
  expect(app.shows("🔍")).toBe(true);
  await app.press("label:Agent category");
  await app.press("label:Channel");
  expect(app.shows("label:Open agent Main Agent")).toBe(false);
  expect(app.shows("label:Open agent Release reviewer")).toBe(true);
  await app.press("label:Agent category");
  await app.press("label:Standalone");
  expect(app.shows("label:Open agent Main Agent")).toBe(true);
  expect(app.shows("label:Open agent Release reviewer")).toBe(false);
  allowed = false;
  await app.press("label:Refresh agents");
  await app.waitFor("label:Open agent Release reviewer");
  expect(app.shows("label:Agent category")).toBe(false);
  expect(app.shows("release-channel")).toBe(false);
  await app.press("label:Open agent Release reviewer");
  await app.press("label:Agent channels");
  await app.waitFor("This Agent page requires administrator permission.");
  expect(app.accessibility("label:Agent channels")?.selected).toBe(true);
  await app.press("label:Refresh agents");
  await app.waitFor("This Agent page requires administrator permission.");
  expect(app.shows("label:Open agent Main Agent")).toBe(true);
  expect(app.accessibility("label:Agent channels")?.selected).toBe(true);
  allowed = true;
  await app.press("Retry");
  await app.waitFor("BOUND");
  expect(app.shows("hidden-channel")).toBe(false);
  expect(rpcParams(app, "agents.bindings")).toEqual([{}, {}, {}, {}]);
});

test("Agent directory keeps selection across resize and updates default controls", async () => {
  let roster = [
    { id: "main", name: "Main Agent", is_default: true },
    { id: "quality", name: "Release reviewer", is_default: false },
  ];
  let savedName = "";
  const app = await openPanel({ width: 1200, host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([{
      ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
        key: { plugin_id: "aleph", tab_id: "agents" }, label: "Agents", entry: "shell/agents" },
    }]),
    "agents.list": () => ({ agents: roster }),
    "agents.get": (params) => ({ definition: { id: (params as { id: string }).id, name: savedName || roster.find((row) => row.id === (params as { id: string }).id)?.name, model: "review-model" }, file_count: 0 }),
    "agents.update": (params) => { savedName = (params as { patch: { name: string } }).patch.name; roster = roster.map((row) => row.id === "quality" ? { ...row, name: savedName } : row); return { success: true }; },
    "agents.bindings": () => ({ bindings: {} }),
    "agents.teams": () => ({ teams: [] }),
    "agents.set_default": (params) => {
      roster = roster.map((agent) => ({ ...agent, is_default: agent.id === (params as { id: string }).id }));
      return { success: true };
    },
    "agents.create": (params) => {
      const id = (params as { id: string }).id;
      roster = [...roster, { id, name: id, is_default: false }];
      return { success: true, id };
    },
    "agents.delete": (params) => {
      roster = roster.filter((agent) => agent.id !== (params as { id: string }).id);
      return { success: true };
    },
  }) } });
  await openModuleTab(app, "Agents");
  await app.waitFor("Workspace files · 0");
  await app.press("label:Open agent Release reviewer");
  await app.waitFor("Workspace files · 0");
  await app.waitFor("review-model");
  expect(app.shows("label:Open agent Main Agent")).toBe(true);
  const directory = app.layout("label:Agent directory")!;
  const sidebar = app.layout("id:desktop-chat-sidebar")!;
  const detail = app.layout("id:agent-detail-pane")!;
  expect(app.count("label:Agent directory")).toBe(1);
  expect(directory.width).toBeLessThan(230);
  expect(directory.x + directory.width).toBeLessThanOrEqual(sidebar.x + sidebar.width);
  expect(detail.x).toBeGreaterThanOrEqual(sidebar.x + sidebar.width);
  const switcher = "label:Chat tools and pages";
  await app.press(switcher);
  await app.press("label:More: Dashboard");
  await app.waitFor("label:Agent directory", { state: "gone" });
  await app.press(switcher);
  await app.press("label:More: Agents");
  await app.waitFor("label:Agent directory");
  await app.press("label:Open agent Release reviewer");
  await app.press("label:Agent overview");
  await app.type("label:Agent name", " Updated");
  await app.press("Save Agent settings");
  await app.waitFor("Release reviewer Updated");
  await app.press("label:Agent teams");
  await app.waitFor("No team memberships");
  const rosterReadsBeforeResize = rpcCalls(app, "agents.list");
  await app.setViewport(390, 844);
  await app.waitFor("All agents");
  expect(app.shows("label:Agent directory")).toBe(false);
  expect(app.shows("No team memberships")).toBe(true);
  await app.press("All agents");
  await app.waitFor("label:Open agent Release reviewer Updated");
  await app.setViewport(1200, 844);
  await app.waitFor("No team memberships");
  expect(app.accessibility("label:Open agent Release reviewer Updated")?.selected).toBe(true);
  expect(app.count("label:Agent directory")).toBe(1);
  expect(rpcCalls(app, "agents.list")).toBe(rosterReadsBeforeResize);
  await app.press("label:Change default agent");
  await app.press("label:Release reviewer Updated");
  await app.waitFor("label:Change default agent");
  expect(app.shows("Delete Agent")).toBe(false);
  expect(app.accessibility("label:Open agent Release reviewer Updated")?.selected).toBe(true);
  expect(app.shows("No team memberships")).toBe(true);
  await app.press("label:Open agent Main Agent");
  await app.waitFor("Workspace files · 0");
  await app.press("label:New Agent");
  await app.press("label:Agent template");
  for (const archetype of ["assistant", "expert", "companion", "maker"]) expect(app.shows(`label:${archetype}`)).toBe(true);
  await app.keyboard.press("escape");
  await app.type("label:New Agent ID", "created");
  await app.press("Create Agent");
  await app.waitFor("label:Open agent created");
  expect(app.accessibility("label:Open agent created")?.selected).toBe(true);
  await app.press("Delete Agent");
  await app.press("Confirm deletion");
  await app.waitFor("label:Open agent Main Agent");
  expect(app.shows("label:Open agent created")).toBe(false);
  expect(rpcParams(app, "agents.set_default")).toEqual([{ id: "quality" }]);
});

test("Agent directory rejects late details and unverified management receipts", async () => {
  const lateDetail = deferredReply<unknown>();
  const roster = [
    { id: "main", name: "Main Agent", is_default: true },
    { id: "quality", name: "Release reviewer", is_default: false },
  ];
  const app = await openPanel({ width: 1200, host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([{
      ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
        key: { plugin_id: "aleph", tab_id: "agents" }, label: "Agents", entry: "shell/agents" },
    }]),
    "agents.list": () => ({ agents: roster }),
    "agents.bindings": () => ({ bindings: {} }),
    "agents.get": (params) => (params as { id: string }).id === "quality" ? lateDetail.wait()
      : { definition: { id: "main" }, file_count: 0 },
    "agents.delete": () => ({ success: true }),
    "agents.set_default": () => ({ success: true }),
  }) } });
  await openModuleTab(app, "Agents");
  await app.waitFor("Workspace files · 0");
  expect(app.shows("Delete Agent")).toBe(false);
  const pendingSelection = app.press("label:Open agent Release reviewer");
  await lateDetail.started;
  expect(rpcParams(app, "agents.get").some((params) => params.id === "quality")).toBe(true);
  expect(app.shows("Loading agent details…")).toBe(true);
  await app.press("label:Open agent Main Agent");
  await app.waitFor("Workspace files · 0");
  lateDetail.resolve({ definition: { id: "quality", name: "Stale detail" }, file_count: 99 });
  await pendingSelection;
  await app.setViewport(1200, 845);
  expect(app.shows("Stale detail")).toBe(false);
  expect(app.shows("Workspace files · 99")).toBe(false);
  await app.press("label:Change default agent");
  await app.press("label:Release reviewer");
  await app.waitFor("Default update unconfirmed. Refresh the directory before retrying.");
  expect(app.shows("Delete Agent")).toBe(false);
  await app.press("label:Open agent Release reviewer");
  await app.waitFor("Workspace files · 99");
  await app.press("Delete Agent");
  await app.press("Confirm deletion");
  await app.waitFor("Could not confirm the Agent change. Refresh the directory before retrying.");
  expect(app.shows("label:Open agent Release reviewer")).toBe(true);
  expect(app.accessibility("label:Open agent Release reviewer")?.selected).toBe(true);
});

function agentReconciliationFixture(overrides: Answers = {}, width = 1200) {
  let roster = [
    { id: "main", name: "Main Agent", is_default: true },
    { id: "quality", name: "Release reviewer", is_default: false },
  ];
  const handlers = gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([{
      ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
        key: { plugin_id: "aleph", tab_id: "agents" }, label: "Agents", entry: "shell/agents" },
    }]),
    "agents.list": () => ({ agents: roster }),
    "agents.bindings": () => ({ bindings: {} }),
    "agents.get": (params) => ({ definition: { id: (params as { id: string }).id }, file_count: 0 }),
    "agents.teams": () => ({ teams: [] }),
    ...overrides,
  });
  return { open: async () => {
    const app = await openPanel({ width, host: { handlers } });
    await openModuleTab(app, "Agents");
    await app.waitFor("label:Open agent Release reviewer");
    return app;
  }, rows: () => roster, setRows: (next: typeof roster) => { roster = next; } };
}

test("Agent directory serializes writes through acknowledged roster reconciliation", async () => {
  let hold = false;
  const held = deferredReply<unknown>();
  const fixture = agentReconciliationFixture({
    "agents.list": () => hold ? held.wait() : { agents: fixture.rows() },
    "agents.create": () => {
      fixture.setRows([...fixture.rows(), { id: "created", name: "created", is_default: false }]);
      hold = true;
      return { success: true, id: "created" };
    },
    "agents.delete": () => {
      fixture.setRows(fixture.rows().filter((row) => row.id !== "quality"));
      return { success: true };
    },
  });
  const app = await fixture.open();
  await app.press("label:Open agent Release reviewer");
  await app.press("label:New Agent");
  await app.type("label:New Agent ID", "created");
  const creation = app.press("Create Agent");
  try {
    await held.started;
    expect(rpcCalls(app, "agents.list")).toBe(2);
    expect(app.enabled("Delete Agent")).toBe(false);
    expect(app.enabled("Save Agent settings")).toBe(false);
    expect(app.enabled("label:Change default agent")).toBe(false);
    await app.press("label:Open agent Main Agent");
    await app.waitUntil(() => app.shows("main") && app.accessibility("label:Open agent Main Agent")?.selected === true);
    await app.press("label:Agent teams");
    await app.waitFor("No team memberships");
    hold = false;
    held.resolve({ agents: fixture.rows() });
    await creation;
    expect(app.accessibility("label:Open agent Main Agent")?.selected).toBe(true);
    expect(app.accessibility("label:Agent teams")?.selected).toBe(true);
  } finally {
    hold = false;
    held.resolve({ agents: fixture.rows() });
    await creation;
  }
  await app.press("label:Open agent Release reviewer");
  await app.press("Delete Agent");
  await app.press("Confirm deletion");
  expect(app.shows("label:Open agent Release reviewer")).toBe(false);
  expect(rpcCalls(app, "agents.delete")).toBe(1);
});

test("Agent directory reconciles acknowledged delete after detail unmount and preserves newer page", async () => {
  const held = deferredReply<void>();
  const fixture = agentReconciliationFixture({
    "agents.delete": async () => {
      await held.wait();
      fixture.setRows(fixture.rows().filter((row) => row.id !== "quality"));
      return { success: true };
    },
  });
  const app = await fixture.open();
  await app.press("label:Open agent Release reviewer");
  await app.press("Delete Agent");
  const deletion = app.press("Confirm deletion");
  try {
    await held.started;
    expect(rpcCalls(app, "agents.delete")).toBe(1);
    await app.press("label:Open agent Main Agent");
    await app.waitUntil(() => app.shows("main") && app.accessibility("label:Open agent Main Agent")?.selected === true);
    await app.press("label:Agent teams");
    await app.waitFor("No team memberships");
    held.resolve();
    await deletion;
    await app.waitFor("label:Open agent Release reviewer", { state: "gone" });
    expect(app.shows("label:Open agent Release reviewer")).toBe(false);
    expect(app.accessibility("label:Open agent Main Agent")?.selected).toBe(true);
    expect(app.accessibility("label:Agent teams")?.selected).toBe(true);
  } finally { held.resolve(); await deletion; }
});

test("Agent directory reconciles default acknowledgement after manual refresh", async () => {
  const held = deferredReply<void>();
  const fixture = agentReconciliationFixture({
    "agents.set_default": async () => {
      await held.wait();
      fixture.setRows(fixture.rows().map((row) => ({ ...row, is_default: row.id === "quality" })));
      return { success: true };
    },
  });
  const app = await fixture.open();
  await app.press("label:Open agent Release reviewer");
  await app.press("label:Agent teams");
  await app.waitFor("No team memberships");
  await app.press("label:Change default agent");
  const change = app.press("label:Release reviewer");
  try {
    await held.started;
    expect(rpcCalls(app, "agents.set_default")).toBe(1);
    if (app.enabled("label:Refresh agents")) {
      await app.press("label:Refresh agents");
      await app.waitUntil(() => rpcCalls(app, "agents.list") === 2);
    }
    held.resolve();
    await change;
    await app.waitFor("Delete Agent", { state: "gone" });
    expect(app.shows("Delete Agent")).toBe(false);
    expect(app.accessibility("label:Agent teams")?.selected).toBe(true);
    expect(rpcCalls(app, "agents.list")).toBeGreaterThanOrEqual(2);
  } finally { held.resolve(); await change; }
});

test("Agent directory selects visible wide fallback and disables empty default picker", async () => {
  const fixture = agentReconciliationFixture({}, 390);
  const app = await fixture.open();
  expect(app.shows("id:agent-detail-pane")).toBe(false);
  await app.setViewport(1200, 844);
  await app.waitFor("Workspace files · 0");
  expect(app.accessibility("label:Open agent Main Agent")?.selected).toBe(true);
  await app.press("label:Open agent Release reviewer");
  await app.press("label:Agent teams");
  await app.waitFor("No team memberships");
  await app.press("label:Refresh agents");
  expect(app.accessibility("label:Agent teams")?.selected).toBe(true);
  fixture.setRows(fixture.rows().filter((row) => row.id === "main"));
  await app.press("label:Refresh agents");
  await app.waitFor("Workspace files · 0");
  expect(app.accessibility("label:Open agent Main Agent")?.selected).toBe(true);
  fixture.setRows([]);
  await app.press("label:Refresh agents");
  await app.waitFor("No agents");
  expect(app.shows("id:agent-detail-pane")).toBe(false);
  expect(app.enabled("label:Change default agent")).toBe(false);
});

test("Agent directory retires a manual read admitted before a write", async () => {
  const held = deferredReply<unknown>();
  let reads = 0;
  const fixture = agentReconciliationFixture({
    "agents.list": () => ++reads === 2 ? held.wait() : { agents: fixture.rows() },
    "agents.create": () => {
      fixture.setRows([...fixture.rows(), { id: "created", name: "created", is_default: false }]);
      return { success: true, id: "created" };
    },
  });
  const app = await fixture.open();
  const oldRows = fixture.rows();
  const refresh = app.press("label:Refresh agents");
  try {
    await held.started;
    expect(reads).toBe(2);
    await app.press("New Agent");
    await app.waitFor("label:New Agent ID");
    await app.type("label:New Agent ID", "created");
    await app.waitUntil(() => app.value("label:New Agent ID") === "created");
    await app.press("Create Agent");
    await app.waitFor("label:Open agent created");
    held.resolve({ agents: oldRows });
    await refresh;
    expect(app.shows("label:Open agent created")).toBe(true);
    expect(app.accessibility("label:Open agent created")?.selected).toBe(true);
  } finally { held.resolve({ agents: oldRows }); await refresh; }
});

test("Agent directory finishes compact delete after Back unmounts its form", async () => {
  const held = deferredReply<void>();
  const fixture = agentReconciliationFixture({
    "agents.delete": async () => {
      await held.wait();
      fixture.setRows(fixture.rows().filter((row) => row.id !== "quality"));
      return { success: true };
    },
  }, 390);
  const app = await fixture.open();
  await app.press("label:Open agent Release reviewer");
  await app.press("Delete Agent");
  const deletion = app.press("Confirm deletion");
  try {
    await held.started;
    expect(rpcCalls(app, "agents.delete")).toBe(1);
    await app.press("All agents");
    await app.waitFor("label:Open agent Main Agent");
    held.resolve();
    await deletion;
    await app.waitFor("label:Open agent Release reviewer", { state: "gone" });
    expect(app.shows("id:agent-detail-pane")).toBe(false);
  } finally { held.resolve(); await deletion; }
});

test("Agent directory never reconciles a write from a withdrawn SDK", async () => {
  const held = deferredReply<void>();
  const fixture = agentReconciliationFixture({
    "agents.delete": async () => { await held.wait(); return { success: true }; },
  });
  const app = await fixture.open();
  await app.press("label:Open agent Release reviewer");
  await app.press("Delete Agent");
  const deletion = app.press("Confirm deletion");
  try {
    await held.started;
    expect(rpcCalls(app, "agents.delete")).toBe(1);
    await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
    await app.waitFor("Disconnected from Aleph");
    const before = rpcCalls(app, "agents.list");
    held.resolve();
    await deletion;
    expect(rpcCalls(app, "agents.list")).toBe(before);
    expect(app.shows("Could not confirm the Agent change. Refresh the directory before retrying.")).toBe(false);
  } finally { held.resolve(); await deletion; }
});

for (const operation of ["rename", "create", "delete", "default"] as const) {
  for (const readFailure of [false, true]) test(`Agent directory preserves verified state on ${operation} ${readFailure ? "read failure" : "postcondition mismatch"}`, async () => {
    let acknowledged = false;
    const fixture = agentReconciliationFixture({
      "agents.list": () => acknowledged ? readFailure ? null : { agents: [
        { id: "main", name: "Unverified main", is_default: true },
        { id: "quality", name: "Unverified other name", is_default: false },
      ] } : { agents: fixture.rows() },
      "agents.update": () => { acknowledged = true; return { success: true }; },
      "agents.create": () => { acknowledged = true; return { success: true, id: "created" }; },
      "agents.delete": () => { acknowledged = true; return { success: true }; },
      "agents.set_default": () => { acknowledged = true; return { success: true }; },
    });
    const app = await fixture.open();
    await app.press("label:Open agent Release reviewer");
    if (operation === "rename") {
      await app.press("label:Agent overview");
      await app.type("label:Agent name", " revised");
      await app.press("Save Agent settings");
    } else if (operation === "create") {
      await app.press("label:New Agent");
      await app.type("label:New Agent ID", "created");
      await app.press("Create Agent");
    } else if (operation === "delete") {
      await app.press("Delete Agent");
      await app.press("Confirm deletion");
    } else {
      await app.press("label:Change default agent");
      await app.press("label:Release reviewer");
    }
    await app.waitFor(operation === "rename" ? "Agent settings saved. Could not confirm the current values." : operation === "default" ? "Default update unconfirmed. Refresh the directory before retrying."
      : "Could not confirm the Agent change. Refresh the directory before retrying.");
    expect(app.shows("label:Open agent Main Agent")).toBe(true);
    expect(app.shows("label:Open agent Release reviewer")).toBe(true);
    expect(app.shows("label:Open agent Unverified other name")).toBe(false);
    expect(app.accessibility("label:Open agent Release reviewer")?.selected).toBe(true);
    expect(app.shows("Delete Agent")).toBe(true);
  });
}

for (const filter of ["Channel", "All", "Denied"] as const) test(`Agent directory waits for matching bindings only for ${filter} fallback`, async () => {
  const held = deferredReply<unknown>();
  let bindingReads = 0;
  const fixture = agentReconciliationFixture({
    "agents.bindings": () => ++bindingReads === 1
      ? { bindings: { quality: ["quality-channel"], other: ["other-channel"] } } : held.wait(),
  });
  fixture.setRows([...fixture.rows(), { id: "other", name: "Other Agent", is_default: false }]);
  const app = await fixture.open();
  await app.waitFor("quality-channel");
  await app.press("label:Open agent Release reviewer");
  if (filter !== "All") {
    await app.press("label:Agent category");
    await app.press("label:Channel");
  }
  fixture.setRows(fixture.rows().filter((row) => row.id !== "quality"));
  const readsBefore = rpcParams(app, "agents.get").filter((params) => params.id === "main").length;
  const refreshing = app.press("label:Refresh agents");
  try {
    await held.started;
    await app.waitUntil(() => bindingReads === 2 && rpcCalls(app, "agents.list") === 2);
    await app.waitFor("label:Open agent Release reviewer", { state: "gone" });
    if (filter !== "All") {
      expect(rpcParams(app, "agents.get").filter((params) => params.id === "main")).toHaveLength(readsBefore);
    } else {
      await app.waitFor("Workspace files · 0");
      expect(app.accessibility("label:Open agent Main Agent")?.selected).toBe(true);
    }
    held.resolve(filter === "Denied" ? new FixtureRefusal("Permission denied") : { bindings: { other: ["other-channel"] } });
    await refreshing;
    await app.waitFor("Workspace files · 0");
    await app.waitUntil(() => app.accessibility(`label:Open agent ${filter === "Channel" ? "Other Agent" : "Main Agent"}`)?.selected === true);
    if (filter === "Channel") {
      expect(app.shows("label:Open agent Main Agent")).toBe(false);
      await app.press("label:Agent category");
      await app.press("label:All");
      expect(app.accessibility("label:Open agent Other Agent")?.selected).toBe(true);
    } else if (filter === "Denied") expect(app.shows("label:Agent category")).toBe(false);
  } finally { held.resolve({ bindings: { other: ["other-channel"] } }); await refreshing; }
});

test("Agent directory pending create preserves later settings navigation", async () => {
  const held = deferredReply<unknown>();
  let reads = 0;
  const fixture = agentReconciliationFixture({
    "agents.list": () => ++reads === 2 ? held.wait() : { agents: fixture.rows() },
    "agents.create": () => {
      fixture.setRows([...fixture.rows(), { id: "created", name: "created", is_default: false }]);
      return { success: true, id: "created" };
    },
  });
  const app = await fixture.open();
  await app.waitFor("Save Agent settings");
  await app.press("label:New Agent");
  await app.type("label:New Agent ID", "created");
  const creation = app.press("Create Agent");
  try {
    await held.started;
    expect(reads).toBe(2);
    await app.press("label:Agent overview");
    await app.waitFor("Save Agent settings");
    await app.type("label:Agent description", "Main draft");
    await app.waitUntil(() => app.value("label:Agent description") === "Main draft");
    expect(app.enabled("Save Agent settings")).toBe(false);
    held.resolve({ agents: fixture.rows() });
    await creation;
    await app.waitFor("label:Open agent created");
    expect(app.accessibility("label:Open agent Main Agent")?.selected).toBe(true);
    expect(app.shows("Save Agent settings")).toBe(true);
    expect(app.value("label:Agent description")).toBe("Main draft");
    expect(app.enabled("Save Agent settings")).toBe(true);
  } finally { held.resolve({ agents: fixture.rows() }); await creation; }
});

test("Agent workflow links scope Sessions and consume Dashboard landing", async () => {
  const sessionQueries: unknown[] = [];
  const historyKeys: string[] = [];
  let roster = [{ id: "quality", name: "Release reviewer" }];
  const handlers = gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([{
      ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
        key: { plugin_id: "aleph", tab_id: "agents" }, label: "Agents", entry: "shell/agents" },
    }]),
    "agents.list": () => ({ agents: roster }),
    "agents.get": (params) => ({
      definition: { id: (params as { id: string }).id, name: "Release reviewer" }, file_count: 0,
    }),
    "sessions.list": (params) => {
      sessionQueries.push(params);
      return { sessions: [{ key: "s-1", label: "Release notes", message_count: 3 }], count: 1 };
    },
    "chat.history": (params) => {
      const key = (params as { session_key?: string }).session_key ?? "";
      historyKeys.push(key);
      return { session_key: key, messages: [] };
    },
    "cron.list": () => ({ jobs: [] }),
  });
  const scoped = () => sessionQueries.some(
    (params) => (params as { agent_id?: string } | undefined)?.agent_id === "quality",
  );
  const scopedSince = (from: number) => sessionQueries.slice(from).some(
    (params) => (params as { agent_id?: string } | undefined)?.agent_id === "quality",
  );
  async function openReviewer(app: Awaited<ReturnType<typeof openPanel>>) {
    await openModuleTab(app, "Agents");
    await app.press("label:Open agent Release reviewer");
  }

  // A compact screen hands the filter to the Dashboard session directory.
  const compact = await openPanel({ width: 390, host: { handlers } });
  await openReviewer(compact);
  await compact.press("Agent sessions");
  await compact.waitFor("Back to Dashboard menu");
  await compact.waitUntil(scoped);

  // A wide screen keeps the open Chat conversation, its composer and filters its session list.
  const wide = await openPanel({ width: 1320, host: { handlers } });
  await openModuleTab(wide, "Sessions");
  await wide.press("label:Open chat Release notes");
  await wide.waitFor("label:Open chat Release notes");
  await wide.waitFor("label:Message");
  await wide.type("label:Message", "Unsent release note");
  wide.onPick(() => [{ name: "session-draft.txt", type: "text/plain", data: new Uint8Array([65]) }]);
  await wide.press("label:Attach files");
  await wide.waitFor("session-draft.txt");
  const historyBefore = historyKeys.length;
  const queriesBeforeWide = sessionQueries.length;
  await openReviewer(wide);
  await wide.press("Agent sessions");
  await wide.waitFor("label:Open chat Release notes");
  // Only the RPCs issued after the wide click may satisfy the scoped assertion.
  expect(scopedSince(queriesBeforeWide)).toBe(true);
  expect(historyKeys.slice(historyBefore).every((key) => key === "s-1")).toBe(true);
  expect(historyKeys.slice(historyBefore).length).toBeGreaterThan(0);
  // The composer survives the Chat -> Agents -> Chat round trip.
  expect(wide.value("label:Message")).toBe("Unsent release note");
  expect(wide.shows("session-draft.txt")).toBe(true);
  await wide.press("label:Start new conversation");
  expect(wide.shows("session-draft.txt")).toBe(false);
  expect(wide.value("label:Message")).toBe("");

  // The Cron action lands in the new editor with the verified Agent ID from the landing intent.
  const native = await openPanel({ host: { handlers } });
  await openReviewer(native);
  await native.press("Agent scheduled jobs");
  await native.waitFor("label:Scheduled job Agent ID");
  expect(native.value("label:Scheduled job Agent ID")).toBe("quality");
  expect(rpcCalls(native, "agents.list")).toBeGreaterThan(1);
  await native.press("Return to scheduled jobs");
  // A Cron subtab switch remounts the list; the landing agent is already consumed.
  await native.press("Session wakeups");
  await native.press("Cron");
  await native.waitFor("New scheduled job");
  await native.press("New scheduled job");
  await native.waitFor("label:Scheduled job Agent ID");
  expect(native.value("label:Scheduled job Agent ID")).toBe("main");

  // A removed agent is never prefilled; the field stays blank with an explanation.
  const removed = await openPanel({ host: { handlers } });
  await openReviewer(removed);
  roster = [];
  await removed.press("Agent scheduled jobs");
  await removed.waitFor("label:Scheduled job Agent ID");
  expect(removed.value("label:Scheduled job Agent ID")).toBe("");
  expect(removed.texts().some((text) => text.includes("no longer in the Core roster"))).toBe(true);

  // A plain Dashboard revisit opens Overview without the previous landing.
  await openModuleTab(removed, "Agents");
  await openModuleTab(removed, "Dashboard");
  await removed.waitFor("Open runtimes");
  expect(removed.shows("New scheduled job")).toBe(false);

  // The Trace action lands on the agent context while a Web route stays non-null:
  // Agents is entered through a route change, so the route is never cleared first.
  // The Trace scenario needs the agent back in the Core roster.
  roster = [{ id: "quality", name: "Release reviewer" }];
  const webHandlers = {
    ...handlers,
    "aleph.initialRoute": () => ({ section: "overview" }),
  };
  const web = await openPanel({ platform: "web", width: 1320, host: { handlers: webHandlers } });
  await web.host.send("aleph.route.changed", { module: "aleph:agents" });
  await web.waitFor("label:Open agent Release reviewer");
  await web.press("label:Open agent Release reviewer");
  await web.press("Agent trace");
  await web.waitFor("Live trace shows every agent event visible to this connection.");
  expect(web.shows("Agent · quality")).toBe(true);
  expect(web.shows("label:Trace task ID")).toBe(true);
  // A browser history change to Jobs is an exit: the agent must not reach Cron.
  await web.host.send("aleph.route.changed", { section: "jobs" });
  await web.waitFor("New scheduled job");
  await web.press("New scheduled job");
  await web.waitFor("label:Scheduled job Agent ID");
  expect(web.value("label:Scheduled job Agent ID")).toBe("main");
});

test("the shared Agent directory refreshes the Core roster and clears it on failure", async () => {
  let available = true;
  let detailAvailable = false;
  let reviewName = "Release reviewer";
  let created: { id: string; name: string; is_default: boolean } | null = null;
  let fileContent = "Synthetic persona file";
  let skillBlacklist = ["unlisted-skill"];
  const app = await openPanel({ width: 390, host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([{
      ...NEBULA_TAB,
      descriptor: {
        ...NEBULA_TAB.descriptor,
        key: { plugin_id: "aleph", tab_id: "agents" },
        label: "Agents",
        entry: "shell/agents",
      },
    }]),
    "agents.list": () => available ? { agents: [
      { id: "review", name: reviewName, description: "Checks release notes", model: null, is_default: !created?.is_default },
      ...(created ? [created] : []),
    ] } : null,
    "agents.create": (params) => {
      const { id, name } = params as { id: string; name: string };
      created = { id, name, is_default: false };
      return { id, success: true };
    },
    "agents.set_default": (params) => {
      if (created) created = { ...created, is_default: (params as { id: string }).id === created.id };
      return { success: true };
    },
    "agents.delete": () => { created = null; return { success: true }; },
    "agents.get": (params) => detailAvailable ? {
      definition: { id: (params as { id: string }).id, name: (params as { id: string }).id === "review" ? reviewName : created?.name, model: { provider: "provider", model: "review-model" }, skills_blacklist: skillBlacklist },
      file_count: 3,
    } : null,
    "agents.update": (params) => {
      const { patch } = params as { patch: { skills_blacklist?: string[]; name?: string } };
      if (patch.skills_blacklist) skillBlacklist = patch.skills_blacklist;
      if (patch.name && (params as { id: string }).id === "review") reviewName = patch.name;
      else if (patch.name && created) created = { ...created, name: patch.name };
      return { success: true };
    },
    "skills.status": () => ({ skills: [], catalog: "dormant" }),
    "skills.refresh": () => ({ catalog: "ready", skills: [{ id: "release-check", name: "Release check", description: "Checks release notes" }] }),
    "agents.files.list": () => ({ files: [
      { filename: "SOUL.md", size_bytes: 42 }, { filename: "memory.md", size_bytes: 11 }, { filename: "NOTES.md", size_bytes: 8 },
    ] }),
    "agents.files.get": () => ({ filename: "SOUL.md", content: fileContent }),
    "agents.files.set": (params) => {
      fileContent = (params as { content: string }).content;
      return { success: true };
    },
    "agents.bindings": () => ({ bindings: { review: ["release-channel"], other: ["another-channel"] } }),
    "agents.teams": () => ({ teams: [
      { id: "release", name: "Release team", status: "active", leader_id: "review", member_count: 2 },
      { id: "archived", name: "Archived team", status: "disbanded", leader_id: "review", member_count: 1 },
    ] }),
  }) } });
  await openModuleTab(app, "Agents");
  await app.waitFor("Release reviewer");
  expect(app.texts()).toContain("Default agent");
  await app.press("label:Open agent Release reviewer");
  await app.waitFor("Agent details are unavailable.");
  detailAvailable = true;
  await app.press("Retry details");
  await app.waitFor("provider / review-model");
  await app.press("label:Agent workspace files");
  await app.waitFor("label:Open file SOUL.md");
  await app.waitFor("label:Open file NOTES.md");
  expect(app.shows("label:Open file memory.md")).toBe(false);
  await app.press("label:Open file SOUL.md");
  await app.waitFor("label:Workspace file contents");
  expect(app.value("label:Workspace file contents")).toBe("Synthetic persona file");
  expect(rpcParams(app, "agents.files.list")).toEqual([{ agent_id: "review", include_missing_identity_files: true }]);
  expect(rpcParams(app, "agents.files.get")).toEqual([{ agent_id: "review", filename: "SOUL.md" }]);
  await app.type("label:Workspace file contents", " revised");
  await app.press("Save");
  await app.waitFor("File saved.");
  expect(app.value("label:Workspace file contents")).toBe("Synthetic persona file revised");
  expect(rpcParams(app, "agents.files.set")).toEqual([{
    agent_id: "review", filename: "SOUL.md", content: "Synthetic persona file revised",
  }]);
  expect(rpcParams(app, "agents.files.get")).toHaveLength(2);
  await app.press("label:Agent overview");
  await app.type("label:Agent name", " Updated");
  await app.press("Save Agent settings");
  await app.waitFor("Release reviewer Updated");
  await app.press("label:Agent channels");
  await app.waitFor("release-channel");
  expect(app.texts()).not.toContain("another-channel");
  expect(rpcParams(app, "agents.bindings")).toEqual([{}]);
  await app.press("label:Agent teams");
  await app.waitFor("Release team");
  expect(app.texts()).toContain("Active");
  expect(app.texts()).toContain("Leader review · 2 members");
  expect(app.texts()).toContain("Disbanded");
  expect(app.texts()).not.toContain("release-channel");
  expect(rpcParams(app, "agents.teams")).toEqual([{ agent_id: "review" }]);
  await app.press("label:Agent skills");
  await app.waitFor("The Skills provider is dormant. Refresh to start it.");
  expect(rpcCalls(app, "skills.refresh")).toBe(0);
  await app.press("Refresh skills");
  await app.waitFor("label:Disable Release check");
  const refreshes = rpcParams(app, "skills.refresh");
  expect(refreshes).toHaveLength(1);
  expect(refreshes[0].idempotency_key).toMatch(/^[0-9a-f-]{36}$/);
  await app.press("label:Disable Release check");
  await app.press("Save skills");
  await app.waitFor("Agent skill configuration saved.");
  await app.waitFor("label:Allow Release check");
  expect(rpcParams(app, "agents.update")).toEqual([{ id: "review", patch: { name: "Release reviewer Updated" } }, {
    id: "review", patch: { skills_blacklist: ["unlisted-skill", "release-check"] },
  }]);
  await app.press("All agents");
  await app.press("label:New Agent");
  await app.type("label:New Agent ID", "qa-created");
  await app.type("label:Agent name", "QA agent");
  await app.press("Create Agent");
  await app.waitFor("Save Agent settings");
  await app.type("label:Agent name", " revised");
  await app.press("Save Agent settings");
  await app.waitFor("QA agent revised");
  await app.press("All agents");
  await app.press("label:Change default agent");
  await app.press("label:QA agent revised");
  await app.waitFor("label:Open agent QA agent revised");
  await app.press("label:Change default agent");
  await app.press("label:Release reviewer Updated");
  await app.waitFor("label:Open agent Release reviewer Updated");
  await app.press("label:Open agent QA agent revised");
  await app.press("Delete Agent");
  expect(rpcParams(app, "agents.delete")).toEqual([]);
  await app.press("Confirm deletion");
  if (app.shows("All agents")) await app.press("All agents");
  await app.waitFor("label:Open agent Release reviewer Updated");
  expect(app.texts()).not.toContain("QA agent revised");
  expect(rpcParams(app, "agents.delete")).toEqual([{ id: "qa-created" }]);
  expect(rpcParams(app, "agents.create")).toEqual([{ id: "qa-created", name: "QA agent", archetype: "assistant" }]);
  available = false;
  await app.press("label:Refresh agents");
  await app.waitFor("Agent directory is unavailable.");
  expect(app.texts()).not.toContain("Release reviewer");
  available = true;
  await app.press("label:Refresh agents");
  await app.waitFor("Release reviewer Updated");
  expect(rpcCalls(app, "agents.list")).toBe(7);
});

test("Agent detail pages follow the Gateway language", async () => {
  const tab = { ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
    key: { plugin_id: "aleph", tab_id: "agents" }, label: "Agents", entry: "shell/agents" } };
  const app = await openPanel({ locale: "zh-CN", width: 390, host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([tab]),
    "general_config.get": () => ({ language: "zh-CN" }),
    "agents.list": () => ({ agents: [{ id: "main", name: "Main Agent", is_default: true }] }),
    "agents.get": () => ({ definition: { id: "main", name: "Main Agent" }, file_count: 0 }),
    "agents.files.list": () => ({ files: [] }),
    "skills.status": () => ({ catalog: "disabled", skills: [] }),
    "agents.bindings": () => ({ bindings: {} }),
    "agents.teams": () => ({ teams: [{ id: "closed", name: "Closed team", status: "disbanded", leader_id: "main", member_count: 1 }] }),
  }) } });
  await app.press("label:更多");
  await app.press("label:更多：智能体");
  await app.press("label:打开智能体 Main Agent");
  await app.waitFor("保存智能体设置");
  await app.waitFor("工作区文件 · 0");
  await app.press("label:智能体工作区文件");
  await app.waitFor("label:创建 HEARTBEAT.md");
  await app.press("label:智能体技能");
  await app.waitFor("技能服务已禁用。");
  await app.press("label:智能体通道");
  await app.waitFor("未绑定");
  await app.press("label:智能体团队");
  await app.waitFor("已解散");
});

test("Agent workspace files create without overwrite and can retry confirmation without a second write", async () => {
  let exists = false;
  let failReadBack = false;
  const fixture = agentReconciliationFixture({
    "agents.files.list": () => ({ files: exists ? [{ filename: "HEARTBEAT.md", size_bytes: 0 }] : [] }),
    "agents.files.set": () => {
      if (exists) return new FixtureRefusal("File already exists");
      exists = true;
      failReadBack = true;
      return { success: true };
    },
    "agents.files.get": () => {
      if (failReadBack) { failReadBack = false; return new FixtureRefusal("Read failed", -32090); }
      return { filename: "HEARTBEAT.md", content: "" };
    },
  });
  const app = await fixture.open();
  await app.press("label:Agent workspace files");
  await app.press("label:Create HEARTBEAT.md");
  await app.waitFor("Retry reading file");
  await app.press("Retry reading file");
  await app.waitFor("label:Workspace file contents");
  expect(app.value("label:Workspace file contents")).toBe("");
  expect(app.shows("label:Open file HEARTBEAT.md")).toBe(true);
  expect(rpcParams(app, "agents.files.set")).toEqual([
    { agent_id: "main", filename: "HEARTBEAT.md", content: "", create_only: true },
  ]);
  expect(rpcCalls(app, "agents.files.list")).toBe(2);
  expect(rpcCalls(app, "agents.files.get")).toBe(2);
  await app.setViewport(390, 844);
  await app.press("All files");
  await app.waitFor("label:Open file HEARTBEAT.md");
  expect(rpcCalls(app, "agents.files.list")).toBe(2);
});

test("Agent detail pages reuse workspace options and leave Files with only the selected detail read", async () => {
  const fixture = agentReconciliationFixture({
    "providers.catalog": () => ({ items: [{ id: "fixture", display_name: "Fixture", roster: [{ id: "model" }] }] }),
    "users.list": () => ({ users: [] }),
    "agents.files.list": () => ({ files: [] }),
  });
  const app = await fixture.open();
  await app.waitFor("label:Primary model");
  for (const tab of ["Agent overview", "Agent workspace files", "Agent skills", "Agent channels", "Agent teams"]) {
    expect(app.shows(`label:${tab}`)).toBe(true);
  }
  await app.press("label:Open agent Release reviewer");
  await app.waitFor("label:Primary model");
  const texts = app.texts();
  expect(texts.slice(texts.indexOf("Delete Agent") + 1, texts.indexOf("Agent sessions"))).toEqual(["Overview", "Files", "Skills", "Channels", "Teams"]);
  await app.press("label:Agent workspace files");
  await app.waitFor("label:Create HEARTBEAT.md");
  const before = ["agents.get", "providers.catalog", "users.list", "agents.files.list", "agents.files.get"]
    .map((method) => rpcCalls(app, method));
  await app.press("label:Open agent Main Agent");
  await app.waitFor("label:Primary model");
  expect(["agents.get", "providers.catalog", "users.list", "agents.files.list", "agents.files.get"]
    .map((method, index) => rpcCalls(app, method) - before[index])).toEqual([1, 0, 0, 0, 0]);
  expect(rpcParams(app, "agents.get").slice(-1)).toEqual([{ id: "main" }]);
});

test("Agent detail pages cold opens defer options until the selected detail is loaded", async () => {
  const held = deferredReply<unknown>();
  const fixture = agentReconciliationFixture({
    "agents.get": (params) => (params as { id: string }).id === "quality" ? held.wait()
      : { definition: { id: "main", name: "Current main" }, file_count: 0 },
    "providers.catalog": () => ({ items: [] }),
    "users.list": () => ({ users: [] }),
  }, 390);
  const app = await fixture.open();
  expect(rpcCalls(app, "providers.catalog")).toBe(0);
  const selection = app.press("label:Open agent Release reviewer");
  try {
    await held.started;
    expect(rpcParams(app, "agents.get").some((params) => params.id === "quality")).toBe(true);
    expect(rpcCalls(app, "providers.catalog")).toBe(0);
    expect(rpcCalls(app, "users.list")).toBe(0);
    held.resolve({ definition: { id: "quality", name: "Loaded quality" }, file_count: 0 });
    await selection;
    await app.waitFor("Loaded quality");
    expect(rpcCalls(app, "providers.catalog")).toBe(1);
    expect(rpcCalls(app, "users.list")).toBe(1);
  } finally { held.resolve(null); await selection; }
});

test("Agent settings confirms an acknowledged write after leaving Overview without a second update", async () => {
  const held = deferredReply<void>();
  let name = "Release reviewer";
  const fixture = agentReconciliationFixture({
    "agents.get": (params) => ({ definition: { id: (params as { id: string }).id, name }, file_count: 0 }),
    "agents.update": async (params) => {
      await held.wait();
      name = (params as { patch: { name: string } }).patch.name;
      return { success: true };
    },
    "providers.catalog": () => ({ items: [] }),
    "users.list": () => ({ users: [] }),
    "agents.files.list": () => ({ files: [] }),
  });
  const app = await fixture.open();
  await app.press("label:Open agent Release reviewer");
  await app.type("label:Agent name", " confirmed");
  const save = app.press("Save Agent settings");
  try {
    await held.started;
    expect(rpcCalls(app, "agents.update")).toBe(1);
    await app.press("label:Agent workspace files");
    await app.waitFor("label:Create HEARTBEAT.md");
    held.resolve();
    await save;
    await app.press("label:Agent overview");
    await app.waitFor("Agent settings saved. Restart the Gateway to apply identity and model changes.");
    expect(app.value("label:Agent name")).toBe("Release reviewer confirmed");
    expect(app.shows("label:Open agent Release reviewer confirmed")).toBe(true);
    expect(rpcCalls(app, "agents.update")).toBe(1);
  } finally { held.resolve(); await save; }
});

test("Agent settings keeps the workspace lease through origin confirmation after switching Agents", async () => {
  const held = deferredReply<void>();
  const fixture = agentReconciliationFixture({
    "agents.update": async () => { await held.wait(); return { success: true }; },
    "providers.catalog": () => ({ items: [] }),
    "users.list": () => ({ users: [] }),
  });
  const app = await fixture.open();
  await app.press("label:Open agent Release reviewer");
  await app.type("label:Agent name", "Retired draft");
  const save = app.press("Save Agent settings");
  try {
    await held.started;
    expect(rpcCalls(app, "agents.update")).toBe(1);
    await app.press("label:Open agent Main Agent");
    await app.waitUntil(() => app.accessibility("label:Open agent Main Agent")?.selected === true);
    expect(app.enabled("label:Change default agent")).toBe(false);
    held.resolve();
    await save;
    await app.type("label:Agent name", "New draft");
    expect(app.enabled("Save Agent settings")).toBe(true);
    expect(app.shows("Retired draft")).toBe(false);
    expect(rpcCalls(app, "agents.update")).toBe(1);
  } finally { held.resolve(); await save; }
});

for (const compact of [false, true]) test(`Agent settings workspace confirms origin after ${compact ? "compact Back" : "Agent switch"} and preserves retry`, async () => {
  const held = deferredReply<void>();
  let saved = false;
  let failed = false;
  let savedName = "Release reviewer";
  const fixture = agentReconciliationFixture({
    "agents.get": (params) => {
      const id = (params as { id: string }).id;
      if (saved && id === "quality" && !failed) { failed = true; return new FixtureRefusal("read back unavailable"); }
      return { definition: { id, name: id === "quality" ? saved ? savedName : "Release reviewer" : "Main Agent" }, file_count: 0 };
    },
    "agents.update": async (params) => { await held.wait(); savedName = (params as { patch: { name: string } }).patch.name; saved = true; return { success: true }; },
    "providers.catalog": () => ({ items: [] }), "users.list": () => ({ users: [] }),
  }, compact ? 390 : 1200);
  const app = await fixture.open();
  await app.press("label:Open agent Release reviewer");
  await app.type("label:Agent name", " draft");
  const save = app.press("Save Agent settings");
  try {
    await held.started;
    expect(rpcCalls(app, "agents.update")).toBe(1);
    await app.press(compact ? "All agents" : "label:Open agent Main Agent");
    await app.waitFor(compact ? "label:Agent directory" : "Workspace files · 0");
    await app.press("label:Open agent Release reviewer");
    await app.waitFor("label:Agent name");
    expect(app.enabled("Save Agent settings")).toBe(false);
    held.resolve(); await save;
    await app.waitFor("Agent settings saved. Could not confirm the current values.");
    await app.waitUntil(() => app.enabled("Retry Agent settings confirmation"));
    await app.press("Retry Agent settings confirmation");
    await app.waitFor("Agent settings saved. Restart the Gateway to apply identity and model changes.");
    if (compact) await app.press("All agents");
    expect(app.shows("label:Open agent Release reviewer draft")).toBe(true);
    if (compact) await app.press("label:Open agent Release reviewer draft");
    expect(app.value("label:Agent name")).toBe("Release reviewer draft");
    expect(rpcCalls(app, "agents.update")).toBe(1);
  } finally { held.resolve(); await save; }
});

for (const first of ["retry", "directory"] as const) test(`Agent settings and directory admit only one operation with ${first} first`, async () => {
  let fail = false;
  let hold = false;
  const held = deferredReply<void>();
  let savedName = "Release reviewer";
  const fixture = agentReconciliationFixture({
    "agents.get": async (params) => {
      if (fail) { fail = false; return new FixtureRefusal("read unavailable"); }
      if (hold) await held.wait();
      return { definition: { id: (params as { id: string }).id, name: savedName }, file_count: 0 };
    },
    "agents.update": (params) => { savedName = (params as { patch: { name: string } }).patch.name; fail = true; return { success: true }; },
    "agents.set_default": async () => { await held.wait(); fixture.setRows(fixture.rows().map((row) => ({ ...row, is_default: row.id === "quality" }))); return { success: true }; },
    "providers.catalog": () => ({ items: [] }), "users.list": () => ({ users: [] }),
  });
  const app = await fixture.open();
  await app.press("label:Open agent Release reviewer");
  await app.type("label:Agent name", " updated"); await app.press("Save Agent settings");
  await app.waitFor("Retry Agent settings confirmation");
  let operation: Promise<void> | undefined;
  try {
    if (first === "retry") {
      hold = true;
      operation = app.press("Retry Agent settings confirmation");
      await held.started;
      expect(rpcCalls(app, "agents.get") >= 4).toBe(true);
      expect(app.enabled("label:Change default agent")).toBe(false);
      expect(rpcCalls(app, "agents.set_default")).toBe(0);
    } else {
      await app.press("label:Change default agent");
      operation = app.press("label:Release reviewer");
      await held.started;
      expect(rpcCalls(app, "agents.set_default")).toBe(1);
      expect(app.enabled("Retry Agent settings confirmation")).toBe(false);
    }
    held.resolve(); await operation;
    expect(app.shows("Default update unconfirmed. Refresh the directory before retrying.")).toBe(false);
    expect(rpcCalls(app, "agents.update")).toBe(1);
  } finally { held.resolve(); await operation; }
});

test("Agent detail pages recover Files after deterministic four slot admission failure", async () => {
  // Model Desktop's admission ledger independently of headless host dispatch.
  // Accepted option/skill slots remain occupied until the fixture releases them.
  let occupied = 0;
  let detailHold = false;
  function slot(value: unknown) { occupied++; expect(occupied <= 4).toBe(true); return value; }
  const fixture = agentReconciliationFixture({
    "agents.get": (params) => {
      const result = { definition: { id: (params as { id: string }).id }, file_count: 0 };
      return detailHold ? slot(result) : result;
    },
    "providers.catalog": () => slot({ items: [] }), "users.list": () => slot({ users: [] }),
    "skills.status": () => slot({ catalog: "ready", skills: [] }),
    "agents.files.list": () => occupied >= 4 ? new FixtureRefusal("the ordinary RPC queue is full", -32090) : { files: [{ filename: "SOUL.md", size_bytes: 7 }] },
  });
  const app = await fixture.open();
  await app.waitFor("Inherit system default");
  await app.waitUntil(() => occupied === 2);
  expect(occupied).toBe(2);
  detailHold = true;
  await app.press("label:Agent skills");
  expect(occupied).toBe(4);
  await app.press("label:Agent workspace files");
  await app.waitFor("Retry workspace files");
  expect(app.shows("Could not list workspace files.")).toBe(true);
  expect(rpcCalls(app, "agents.files.list")).toBe(1);
  occupied = 0;
  await app.press("Retry workspace files");
  await app.waitFor("label:Open file SOUL.md");
  expect(rpcCalls(app, "agents.files.list")).toBe(2);
});

test("Agent settings discards a removed owner's receipt before recreating its ID", async () => {
  let failRead = false;
  const fixture = agentReconciliationFixture({
    "agents.get": (params) => {
      if (failRead) { failRead = false; return new FixtureRefusal("confirmation unavailable"); }
      const id = (params as { id: string }).id;
      return { definition: { id, name: fixture.rows().find((row) => row.id === id)?.name }, file_count: 0 };
    },
    "agents.update": () => { failRead = true; return { success: true }; },
    "agents.delete": () => { fixture.setRows(fixture.rows().filter((row) => row.id !== "quality")); return { success: true }; },
    "agents.create": () => { fixture.setRows([...fixture.rows(), { id: "quality", name: "Fresh quality", is_default: false }]); return { success: true, id: "quality" }; },
    "providers.catalog": () => ({ items: [] }), "users.list": () => ({ users: [] }),
  });
  const app = await fixture.open();
  await app.press("label:Open agent Release reviewer");
  await app.type("label:Agent name", " stale draft"); await app.press("Save Agent settings");
  await app.waitFor("Retry Agent settings confirmation");
  await app.press("Delete Agent"); await app.press("Confirm deletion");
  await app.waitFor("label:Open agent Release reviewer", { state: "gone" });
  await app.press("label:New Agent"); await app.type("label:New Agent ID", "quality"); await app.press("Create Agent");
  await app.waitFor("label:Open agent Fresh quality");
  expect(app.value("label:Agent name")).toBe("Fresh quality");
  expect(app.shows("Retry Agent settings confirmation")).toBe(false);
});

test("Agent detail pages discard delayed Teams data from a withdrawn connection", async () => {
  const held = deferredReply<unknown>();
  let reads = 0;
  const fixture = agentReconciliationFixture({
    "agents.teams": () => ++reads === 1 ? held.wait() : { teams: [] },
  });
  const app = await fixture.open();
  const teams = app.press("label:Agent teams");
  try {
    await held.started;
    expect(rpcCalls(app, "agents.teams")).toBe(1);
    await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
    await app.waitFor("Disconnected from Aleph");
    held.resolve({ teams: [{ id: "stale", name: "Withdrawn team", status: "active", leader_id: "main", member_count: 2 }] });
    await teams;
    await app.host.send("aleph.connection", CONNECTED);
    await app.waitFor("Save Agent settings");
    await app.press("label:Agent teams");
    await app.waitFor("No team memberships");
    expect(app.shows("Withdrawn team")).toBe(false);
  } finally { held.resolve({ teams: [] }); await teams; }
});

test("Agent settings derives unknown principals from the current confirmed definition", async () => {
  let name = "Main Agent";
  let users: string[] = [];
  const fixture = agentReconciliationFixture({
    "agents.get": (params) => ({ definition: { id: (params as { id: string }).id, name,
      ...(users.length ? { allowed_users: users } : {}) }, file_count: 0 }),
    "agents.update": (params) => {
      const patch = (params as { patch: { name?: string; allowed_users?: string[] } }).patch;
      if (patch.name) { name = patch.name; users = ["new-unknown"]; }
      if (patch.allowed_users) users = patch.allowed_users;
      return { success: true };
    },
    "providers.catalog": () => ({ items: [] }), "users.list": () => ({ users: [] }),
  });
  const app = await fixture.open();
  await app.type("label:Agent name", " updated"); await app.press("Save Agent settings");
  await app.waitFor("label:new-unknown");
  await app.press("label:new-unknown"); await app.press("Save Agent settings");
  await app.waitFor("All authenticated users");
  expect(app.shows("label:new-unknown")).toBe(false);
  expect(rpcCalls(app, "users.list")).toBe(1);
});

test("Agent settings retry preserves unrelated roster reads and fences only changed identity", async () => {
  let fail = false;
  let hold = false;
  const held = deferredReply<unknown>();
  let name = "Release reviewer";
  const fixture = agentReconciliationFixture({
    "agents.list": () => hold ? held.wait() : { agents: fixture.rows() },
    "agents.get": (params) => {
      if (fail) { fail = false; return new FixtureRefusal("retry required"); }
      return { definition: { id: (params as { id: string }).id, name }, file_count: 0 };
    },
    "agents.update": (params) => { name = (params as { patch: { name: string } }).patch.name; fail = true; return { success: true }; },
    "providers.catalog": () => ({ items: [] }), "users.list": () => ({ users: [] }),
  });
  const app = await fixture.open();
  await app.press("label:Open agent Release reviewer");
  await app.waitFor("The user roster is empty. Use al users create <name> to create a user.");
  await app.type("label:Agent name", " confirmed"); await app.press("Save Agent settings");
  await app.waitFor("Retry Agent settings confirmation");
  hold = true;
  const refresh = app.press("label:Refresh agents");
  try {
    await held.started;
    expect(rpcCalls(app, "agents.list")).toBe(2);
    await app.press("Retry Agent settings confirmation");
    await app.waitFor("Agent settings saved. Restart the Gateway to apply identity and model changes.");
    held.resolve({ agents: fixture.rows().map((row) => row.id === "main" ? { ...row, name: "Unrelated refreshed main" } : row) });
    await refresh;
    await app.waitFor("label:Open agent Unrelated refreshed main");
    expect(app.shows("label:Open agent Release reviewer confirmed")).toBe(true);
  } finally { held.resolve({ agents: fixture.rows() }); await refresh; }
});

test("Agent detail retry clears the previous failure after a successful read", async () => {
  let reads = 0;
  const fixture = agentReconciliationFixture({
    "agents.get": (params) => {
      const id = (params as { id: string }).id;
      if (id === "quality" && ++reads === 1) return new FixtureRefusal("temporary detail failure", -32090);
      return { definition: { id, name: "Release reviewer" }, file_count: 0 };
    },
  });
  const app = await fixture.open();
  await app.press("label:Open agent Release reviewer");
  await app.waitFor("Retry details");
  await app.press("Retry details");
  await app.waitFor("label:Agent name");
  expect(app.shows("Retry details")).toBe(false);
  expect(app.shows("Agent details are unavailable.")).toBe(false);
});

test("Agent settings ordinary delayed detail rebases baseline without replacing dirty fields", async () => {
  const state = createAgentSettingsState({
    sdk: { active: () => true, invoke: async () => null },
    active: () => true,
    definition: { id: "quality", name: "Release reviewer", identity: { emoji: "A", description: "Old description" }, model: { provider: "old", model: "old" }, allowed_users: ["old"] },
    options: { catalog: async () => [], principals: async () => [] }, chinese: () => false,
    beginWrite: () => true, endWrite: () => {}, onConfirmed: () => {},
  });
  let release!: (value: ReturnType<typeof state.baseline>) => void;
  const pending = new Promise<ReturnType<typeof state.baseline>>((resolve) => { release = resolve; });
  const read = pending.then((definition) => state.acceptDefinition(definition, state.patch()));
  state.name.set("Release reviewer draft");
  state.emoji.set("Draft emoji");
  state.selectedModel.set(null);
  state.users.set([]);
  release({ id: "quality", name: "Fresh name", identity: { emoji: "Fresh emoji", description: "Fresh description" }, model: { provider: "new", model: "new" }, allowed_users: ["new"] });
  await read;
  expect(state.name()).toBe("Release reviewer draft");
  expect(state.emoji()).toBe("Draft emoji");
  expect(state.description()).toBe("Fresh description");
  expect(state.users()).toEqual([]);
  expect(state.patch().model).toBe(null);
  expect(state.baseline().name).toBe("Fresh name");
  // Confirmed writes retain full replacement semantics, including omissions.
  state.acceptDefinition({ id: "quality" });
  expect(state.name()).toBe("");
  expect(state.users()).toEqual([]);
  expect(state.baseline().model).toBeUndefined();
  expect(state.patch().model).toBeUndefined();
});

for (const denialCode of [null, -32000, -32008]) test(`Agent directory ${denialCode !== null ? `honors authorization denial ${denialCode}` : "preserves settings"} when a pre-write roster read fails`, async () => {
  let hold = false;
  const list = deferredReply<unknown>();
  const write = deferredReply<void>();
  let name = "Release reviewer";
  const fixture = agentReconciliationFixture({
    "agents.list": () => hold ? list.wait() : { agents: fixture.rows() },
    "agents.get": (params) => ({ definition: { id: (params as { id: string }).id, name }, file_count: 0 }),
    "providers.catalog": () => ({ items: [] }), "users.list": () => ({ users: [] }),
    "agents.update": async (params) => {
      await write.wait();
      if (denialCode !== null) return new FixtureRefusal("write denied", denialCode);
      name = (params as { patch: { name: string } }).patch.name;
      return { success: true };
    },
  });
  const app = await fixture.open();
  await app.press("label:Open agent Release reviewer");
  await app.waitFor("The user roster is empty. Use al users create <name> to create a user.");
  await app.type("label:Agent name", " confirmed");
  hold = true;
  const refresh = app.press("label:Refresh agents");
  let save: Promise<void> | undefined;
  try {
    await list.started;
    expect(rpcCalls(app, "agents.list")).toBe(2);
    save = app.press("Save Agent settings");
    await write.started;
    expect(rpcCalls(app, "agents.update")).toBe(1);
    list.resolve(new FixtureRefusal("roster failed", denialCode ?? -32090));
    await refresh;
    if (denialCode !== null) await app.waitFor("Agent directory is unavailable.");
    else expect(app.shows("label:Open agent Release reviewer")).toBe(true);
    const detailReads = rpcCalls(app, "agents.get");
    write.resolve(); await save;
    if (denialCode !== null) {
      expect(app.shows("label:Agent name")).toBe(false);
      expect(app.shows("Agent settings saved.")).toBe(false);
      expect(rpcCalls(app, "agents.get")).toBe(detailReads);
    }
    if (denialCode === null) {
      await app.waitFor("Agent settings saved. Restart the Gateway to apply identity and model changes.");
      expect(app.value("label:Agent name")).toBe("Release reviewer confirmed");
      // A newer independent failed read retains the established clearing contract.
      await app.press("label:Refresh agents");
      await app.waitFor("Agent directory is unavailable.");
    }
  } finally { list.resolve(null); write.resolve(); await Promise.all([refresh, save]); }
});

test("Agent settings clears model and users from the complete Core definition", async () => {
  let cleared = false;
  const fixture = agentReconciliationFixture({
    "agents.get": (params) => ({ definition: { id: (params as { id: string }).id,
      ...(cleared ? {} : { model: { provider: "fixture", model: "model" }, allowed_users: ["owner"] }) }, file_count: 0 }),
    "providers.catalog": () => ({ items: [{ id: "fixture", display_name: "Fixture", roster: [{ id: "model" }] }] }),
    "users.list": () => ({ users: [{ user_id: "owner", display_name: "Owner", status: "active" }] }),
    "agents.update": () => { cleared = true; return { success: true }; },
  });
  const app = await fixture.open();
  await app.waitFor("Fixture / model");
  await app.press("label:Primary model");
  expect(app.accessibility("label:Fixture / model")?.selected).toBe(true);
  await app.press("label:Inherit system default");
  await app.press("label:Owner");
  await app.press("Save Agent settings");
  await app.waitFor("All authenticated users");
  expect(app.texts()).toContain("Inherit system default");
  expect(app.accessibility("label:Owner")?.selected).toBe(false);
  expect(rpcParams(app, "agents.update")).toEqual([{ id: "main", patch: { model: null, allowed_users: [] } }]);
});

test("Agent settings update only edited fields and confirm them through Core", async () => {
  let failReadBack = false;
  let rejectWrite = false;
  let writes = 0;
  let model: string | { provider: string; model: string } = "legacy-model";
  let definition: {
    id: string; name: string; identity: { description: string; avatar: string };
    model: string | { provider: string; model: string } | null;
    allowed_users: string[];
  } = {
    id: "review", name: "Reviewer", identity: { description: "Reviews", avatar: "existing.png" },
    model: "legacy-model", allowed_users: ["u-retired"],
  };
  const app = await openPanel({ host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([{
      ...NEBULA_TAB,
      descriptor: {
        ...NEBULA_TAB.descriptor,
        key: { plugin_id: "aleph", tab_id: "agents" },
        label: "Agents",
        entry: "shell/agents",
      },
    }]),
    "agents.list": () => ({ agents: [{ id: "review", name: "Reviewer" }] }),
    "agents.get": () => { if (failReadBack) { failReadBack = false; throw new FixtureRefusal("read failed"); } return { definition: { ...definition, model }, file_count: 0 }; },
    "agents.update": (params) => {
      writes++;
      if (rejectWrite) return new FixtureRefusal("Permission denied");
      const { patch } = params as { patch: { name?: string; identity?: { description?: string }; model?: { provider: string; model: string } | null } };
      definition = { ...definition, ...(patch.name !== undefined ? { name: patch.name } : {}), identity: { ...definition.identity, ...patch.identity }, ...(patch.model !== undefined ? { model: patch.model } : {}) };
      return { success: true };
    },
    "providers.catalog": () => ({ items: [{ id: "fixture", display_name: "Fixture", roster: [{ id: "model" }] }] }),
    "users.list": () => ({ users: [{ user_id: "u-owner", display_name: "Owner", status: "active" }] }),
  }) } });
  await openModuleTab(app, "Agents");
  await app.waitFor("label:Open agent Reviewer");
  await app.press("label:Open agent Reviewer");
  await app.waitFor("label:Agent name");
  await app.waitUntil(() => rpcCalls(app, "providers.catalog") === 1);
  await app.waitFor("label:u-retired");
  expect(rpcParams(app, "providers.catalog")).toEqual([{ view: "configured" }]);
  expect(rpcParams(app, "agents.update")).toEqual([]);
  failReadBack = true;
  await app.type("label:Agent name", " Release lead");
  await app.press("Save Agent settings");
  await app.waitFor("Agent settings saved. Could not confirm the current values.");
  expect(writes).toBe(1);
  expect(rpcParams(app, "agents.update")).toEqual([{ id: "review", patch: { name: "Reviewer Release lead" } }]);
  await app.press("Retry Agent settings confirmation");
  expect(app.enabled("label:Primary model")).toBe(true);
  await app.press("label:Primary model");
  expect(app.accessibility("label:Fixture / model")?.selected).toBe(false);
  await app.keyboard.press("Escape");
  await app.waitFor("Agent settings saved. Restart the Gateway to apply identity and model changes.");
  expect(writes).toBe(1);
  expect(app.texts()).toContain("Reviewer Release lead");
  expect(app.texts()).toContain("Reviewer Release lead");
  await app.type("label:Agent description", " releases");
  await app.press("Save Agent settings");
  await app.waitFor("Agent settings saved. Restart the Gateway to apply identity and model changes.");
  expect(rpcParams(app, "agents.update")).toEqual([
    { id: "review", patch: { name: "Reviewer Release lead" } },
    { id: "review", patch: { identity: { description: "Reviews releases" } } },
  ]);
  expect(app.texts()).toContain("Unavailable model: legacy-model");
  rejectWrite = true;
  await app.type("label:Agent emoji", " 📦");
  await app.press("Save Agent settings");
  await app.waitFor("Agent settings require administrator permission.");
  expect(writes).toBe(3);
  expect(app.texts()).not.toContain("Agent settings saved");
});

async function openTeamsPage(app: Awaited<ReturnType<typeof openPanel>>, page: string) {
  if (app.shows("id:team-pages-button")) await app.press("id:team-pages-button");
  await app.press(`label:${page}`);
}

test("Teams overview shows member counts and pages through task owners and statuses", async () => {
  const team = { id: "team-1", name: "Release", status: "active", member_count: 0 };
  const tasks = Array.from({ length: 26 }, (_, index) => ({
    id: `task-${index}`, team_id: team.id, subject: `Release task ${index}`,
    status: index === 25 ? "completed" : "pending", owner: index === 25 ? "reviewer" : null,
  }));
  const app = await openPanel({ width: 1100, host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([TEAMS_TAB]),
    "teams.list": () => ({ teams: [team, { id: "old", name: "Archived", status: "disbanded", member_count: 2 }] }),
    "teams.get": () => ({ team, members: [] }),
    "teams.list_tasks": () => ({ tasks }),
  }) } });
  await openModuleTab(app, "Teams");
  await app.waitFor("0 members");
  await app.waitFor("2 members");
  await app.waitFor("Disbanded");
  await app.press("label:Details for Release");
  await app.waitFor("Release task 0");
  await app.waitFor("Unassigned");
  expect(app.texts()).not.toContain("Release task 25");
  await app.press("Next tasks");
  await app.waitFor("Release task 25");
  await app.waitFor("reviewer");
  await app.waitFor("Completed");
  await app.press("Previous tasks");
  await app.waitFor("Release task 0");
  expect(rpcParams(app, "teams.list_tasks")).toEqual([{ team_id: team.id }]);
});

test("Teams plan reads past the board limit and shows dependency layers and faults", async () => {
  const tasks = [
    { id: "publish", team_id: "team-1", subject: "Publish release", status: "blocked", dependencies: ["review", "fixture-251", "fixture-252"], created_at: 2, owner: null },
    { id: "review", team_id: "team-1", subject: "Review release", status: "completed", created_at: 1, owner: "reviewer" },
    ...Array.from({ length: 253 }, (_, index) => ({
      id: `fixture-${index}`, team_id: "team-1", subject: `Fixture task ${index}`, status: "completed", dependencies: [], created_at: index + 3,
    })),
    { id: "orphan", team_id: "team-1", subject: "Orphan", status: "blocked", dependencies: ["missing"], created_at: 256 },
    { id: "cycle", team_id: "team-1", subject: "Cycle", status: "blocked", dependencies: ["cycle"], created_at: 257 },
  ];
  const app = await openPanel({ host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([TEAMS_TAB]),
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release" }] }),
    "teams.list_tasks": (params) => (params as { observation?: unknown }).observation
      ? { observation: { status: "snapshot", cursor: "cut", truncated: true, tasks: tasks.slice(0, 256) } } : { tasks },
    "teams.list_task_runs": () => ({ runs: [] }),
    "teams.list_task_comments": () => ({ comments: [] }),
    "teams.list_task_events": () => ({ events: [] }),
  }) } });
  await openModuleTab(app, "Teams");
  await openTeamsPage(app, "Plan");
  await app.waitFor("Layer 1");
  const dependencyLabel = "Review release → Publish release · Fixture task 251 → Publish release · Fixture task 252 → Publish release";
  await app.waitFor(dependencyLabel);
  await app.waitFor("Missing task missing → Orphan");
  await app.waitFor("Dependency cycle or blocked by a cycle");
  await app.waitFor("label:Open plan task Cycle");
  expect(rpcParams(app, "teams.list_tasks")).toContainEqual({ team_id: "team-1" });
  await app.press("label:Open plan task Publish release");
  await app.waitFor("Prerequisites");
  await app.waitFor("Review release");
  await app.waitFor("Fixture task 252");
  await app.waitFor("No runs.");
  expect(rpcParams(app, "teams.task.get")).toEqual([{ task_id: "publish" }]);
  await app.press("Back to plan");
  await app.waitFor("Layer 2");
  await app.waitFor(dependencyLabel);
});

test("Teams work pages show an empty directory without requesting a team", async () => {
  const app = await openPanel({ host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([TEAMS_TAB]),
    "teams.list": () => ({ teams: [] }),
  }) } });
  await openModuleTab(app, "Teams");
  await app.waitFor("No teams");
  await openTeamsPage(app, "Plan");
  await app.waitFor("There are no teams to open.");
  expect(rpcParams(app, "teams.list_tasks")).toEqual([]);
});

test("Teams shows restored Replay navigation in Chinese", async () => {
  const app = await openPanel({ width: 1100, host: { handlers: gateway({
    "general_config.get": () => ({ language: "zh-CN" }),
    "panel.capabilities.snapshot": () => nebulaSnapshot([TEAMS_TAB]),
    "teams.list": () => ({ teams: [{ id: "release", name: "发布组" }] }),
    "teams.list_tasks": () => ({ tasks: [{ id: "task-1", team_id: "release", subject: "发布说明", status: "completed" }] }),
    "teams.task.journal.list": () => ({ journals: [] }),
  }) } });
  const tab = "label:打开团队";
  const switcher = "label:聊天工具与页面";
  const more = "label:更多";
  await app.waitUntil(() => app.shows(tab) || app.shows(switcher) || app.shows(more));
  if (app.shows(tab)) await app.press(tab);
  else {
    await app.press(app.shows(switcher) ? switcher : more);
    await app.press("label:更多：团队");
  }
  await openTeamsPage(app, "回放");
  await app.waitFor("当前团队");
  await app.waitFor("审计轨迹");
  await app.waitFor("选择任务以查看回放。");
  expect(rpcParams(app, "teams.list_tasks")).toEqual([{ team_id: "release" }]);
});

test("Teams replay marks journals and refreshes the selected activity only for its team", async () => {
  let summary = "Initial audit";
  let reads = 0;
  let holdTasks = false;
  const taskRefresh = deferredReply<void>();
  let tasks = [{ id: "task-1", team_id: "team-1", subject: "Ship notes", status: "completed", dependencies: [], created_at: 1, owner: "reviewer" }];
  const journal = () => ({ task_id: "task-1", agent_id: "journal-agent", summary, decisions: [], artifacts_ref: [], next_steps: [], confidence: 0, created_at: 0 });
  const app = await openPanel({ width: 390, host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([TEAMS_TAB]),
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release" }] }),
    "teams.list_tasks": async (params) => {
      if ((params as { observation?: unknown }).observation) {
        return { observation: { status: "snapshot", cursor: "cut", truncated: false, tasks } };
      }
      if (holdTasks) await taskRefresh.wait();
      return { tasks };
    },
    "teams.task.journal.list": () => { reads++; return { journals: [{ ...journal(), summary: "Stale roster copy" }] }; },
    "teams.task.trace": () => ({
      task: tasks[0], journal: journal(),
      runs: [{ id: "run-1", agent_id: "main", status: "completed", summary: "Run finished", started_at: 3 }],
      comments: [{ id: "comment-1", author: "panel", body: "First comment", created_at: 1 }],
      events: [{ id: "event-1", agent_id: "main", event_type: "task_completed", timestamp: "1970-01-01T00:00:02Z" }],
      artifacts: [{ id: "artifact-1", agent_id: "publisher", artifact_type: "document", title: "release.md", content: "Published artifact", created_at: "1970-01-01T00:00:04Z" }],
    }),
  }) } });
  await openModuleTab(app, "Teams");
  await app.press("label:Open team Release");
  await openTeamsPage(app, "Replay");
  await app.waitFor("Journal recorded");
  await app.waitFor("Completed · reviewer");
  expect(rpcParams(app, "teams.task.journal.list")).toEqual([{ team_id: "team-1" }]);
  await app.press("label:Replay task Ship notes");
  await app.waitFor("Back to replay tasks");
  await app.waitFor("Completed · reviewer");
  await app.waitFor("Initial audit");
  await app.waitFor("journal-agent");
  await app.waitFor("Confidence 0%");
  await app.waitFor("main · completed");
  await app.waitFor("publisher · document · release.md");
  await app.waitFor("Published artifact");
  const rows = app.texts();
  expect(rows.some((row) => row.startsWith("Recorded · "))).toBe(true);
  expect(rows).not.toContain("Stale roster copy");
  expect(rows.indexOf("First comment") < rows.indexOf("Run finished")).toBe(true);
  expect(rows.indexOf("Run finished") < rows.indexOf("Published artifact")).toBe(true);
  const before = reads;
  summary = "Updated audit";
  await app.host.send("aleph.event", { topic: "team.other.task.completed", data: {} });
  expect(reads).toBe(before);
  const listed = rpcParams(app, "teams.list_tasks").length;
  holdTasks = true;
  const refreshing = app.host.send("aleph.event", { topic: "team.team-1.task.completed", data: {} });
  try {
    await taskRefresh.started;
    expect(rpcParams(app, "teams.list_tasks").length > listed).toBe(true);
    expect(app.texts()).toContain("Back to replay tasks");
    expect(app.texts()).toContain("Initial audit");
  } finally {
    taskRefresh.resolve();
    await refreshing;
  }
  await app.waitFor("Updated audit");
  expect(reads).toBe(before + 1);
  expect(rpcParams(app, "teams.task.trace")).toEqual([{ task_id: "task-1" }, { task_id: "task-1" }]);
  tasks = [];
  await app.host.send("aleph.event", { topic: "team.team-1.task.deleted", data: {} });
  await app.waitFor("No tasks");
  expect(app.texts()).not.toContain("Updated audit");
  expect(app.texts()).not.toContain("Back to replay tasks");
  expect(rpcParams(app, "teams.task.trace")).toHaveLength(2);
});

test("Teams replay discards a late trace after switching tasks", async () => {
  const oldReply = deferredReply<unknown>();
  const tasks = [{ id: "old", subject: "Old task", status: "pending" }, { id: "new", subject: "New task", status: "completed" }];
  const trace = (body: string) => ({ runs: [], comments: [{ id: body, author: "qa", body, created_at: 0 }], events: [], artifacts: [] });
  const app = await openPanel({ width: 1100, host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([TEAMS_TAB]),
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release" }] }),
    "teams.list_tasks": (params) => (params as { observation?: unknown }).observation
      ? { observation: { status: "snapshot", cursor: "cut", truncated: false, tasks } } : { tasks },
    "teams.task.journal.list": () => ({ journals: [] }),
    "teams.task.trace": (params) => (params as { task_id: string }).task_id === "old" ? oldReply.wait() : trace("Current trace"),
  }) } });
  await openModuleTab(app, "Teams");
  await app.press("label:Open team Release");
  await openTeamsPage(app, "Replay");
  const opening = app.press("label:Replay task Old task");
  try {
    await oldReply.started;
    expect(rpcParams(app, "teams.task.trace").some((params) => (params as { task_id: string }).task_id === "old")).toBe(true);
    await app.waitFor("Loading task replay…");
    await app.press("label:Replay task New task");
    await app.waitFor("Current trace");
    oldReply.resolve(trace("Late trace"));
  } finally {
    oldReply.resolve(trace("Late trace"));
    await opening;
  }
  expect(app.texts()).toContain("Current trace");
  expect(app.texts()).not.toContain("Late trace");
});

test("Teams plan discards late team reads and clears denied content before retry", async () => {
  const oldTasks = deferredReply<unknown>();
  let held = true;
  let denied = false;
  const tasks = [{ id: "task-1", team_id: "team-1", subject: "Private plan", status: "pending", dependencies: [], created_at: 1, owner: null }];
  const handlers = gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([TEAMS_TAB]),
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release" }, { id: "team-2", name: "Other" }] }),
    "teams.list_tasks": (params) => {
      const { team_id, observation } = params as { team_id: string; observation?: unknown };
      if (observation) return { observation: { status: "snapshot", cursor: "cut", truncated: false, tasks: [] } };
      if (team_id === "team-1" && held) return oldTasks.wait();
      return { tasks: team_id === "team-1" ? tasks : [] };
    },
  });
  const rpc = handlers["aleph.rpc"];
  handlers["aleph.rpc"] = async (call) => denied && call.method === "teams.list_tasks" && !(call.params as { observation?: unknown }).observation
    ? { error: { code: -32009, message: "Unavailable" } } : rpc(call);
  const app = await openPanel({ host: { handlers } });
  await openModuleTab(app, "Teams");
  await app.press("label:Open team Release");
  const opening = openTeamsPage(app, "Plan");
  try {
    await oldTasks.started;
    await app.waitFor("Loading plan…");
    const other = openTeamsPage(app, "Select team Other");
    await app.waitFor("No tasks");
    held = false;
    oldTasks.resolve({ tasks });
    await other;
  } finally {
    held = false;
    oldTasks.resolve({ tasks });
    await opening;
  }
  expect(app.shows("Private plan")).toBe(false);
  await app.press("Refresh plan");
  await app.waitFor("No tasks");
  expect(app.shows("Private plan")).toBe(false);
  await openTeamsPage(app, "Select team Release");
  await app.waitFor("Private plan");
  denied = true;
  await app.press("Refresh plan");
  await app.waitFor("This team is no longer available.");
  expect(app.shows("Private plan")).toBe(false);
  denied = false;
  await app.press("Refresh teams");
  await app.press("label:Open team Release");
  await openTeamsPage(app, "Plan");
  await app.waitFor("Private plan");
});

for (const view of ["Plan", "Replay"]) test(`Teams ${view} drops withdrawn connection replies and reloads on reentry`, async () => {
  let declarations: unknown[] = [TEAMS_TAB];
  const oldTasks = deferredReply<unknown>();
  let hold = false;
  const tasks = [{ id: "private", team_id: "team-1", subject: "Private audit", status: "completed", dependencies: [], created_at: 1, owner: null }];
  const app = await openPanel({ host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot(declarations),
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release" }] }),
    "teams.task.journal.list": () => ({ journals: [] }),
    "teams.list_tasks": (params) => (params as { observation?: unknown }).observation
      ? { observation: { status: "snapshot", cursor: "cut", truncated: false, tasks: [] } }
      : hold ? oldTasks.wait() : { tasks },
  }) } });
  await openModuleTab(app, "Teams");
  await app.press("label:Open team Release");
  await openTeamsPage(app, view);
  await app.waitFor("Private audit");
  hold = true;
  const refreshing = app.press(view === "Replay" ? "Refresh replay" : "Refresh plan");
  try {
    await oldTasks.started;
    await app.waitFor(view === "Replay" ? "Refreshing replay…" : "Refreshing plan…");
    expect(app.shows("Private audit")).toBe(true);
    declarations = [];
    await app.host.send("aleph.connection", { ...CONNECTED, subject: "fedcba9876543210fedcba9876543210" });
    await app.waitFor("label:Open Teams", { state: "gone" });
    oldTasks.resolve({ tasks });
  } finally {
    oldTasks.resolve({ tasks });
    await refreshing;
  }
  expect(app.shows("Private audit")).toBe(false);
  declarations = [TEAMS_TAB];
  hold = false;
  await app.host.send("aleph.connection", CONNECTED);
  await openModuleTab(app, "Teams");
  await app.press("label:Open team Release");
  await openTeamsPage(app, view);
  await app.waitFor("Private audit");
});

test("Teams refreshes a scoped board on live invalidation and renews a cursor at reconnect", async () => {
  let reads = 0;
  const app = await openPanel({ host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([TEAMS_TAB]),
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release" }] }),
    "teams.list_tasks": () => {
      ++reads;
      return { observation: reads === 3 ? { status: "resync_required" } : {
        status: "snapshot", cursor: `cut-${reads}`, truncated: false,
        tasks: [{ id: "task-1", subject: "Ship notes", status: reads === 1 ? "pending" : "completed" }],
      } };
    },
  }) } });
  await openModuleTab(app, "Teams");
  await app.waitFor("label:Open team Release");
  await app.press("label:Open team Release");
  await app.waitFor("Pending · 1");
  await app.host.send("aleph.event", { topic: "team.other.task.completed", data: {} });
  expect(rpcParams(app, "teams.list_tasks").length).toBe(1);
  await app.host.send("aleph.event", { topic: "team.team-1.task.completed", data: {} });
  await app.waitFor("Completed · 1");
  await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
  await app.host.send("aleph.connection", CONNECTED);
  await app.waitFor("Ship notes");
  expect(rpcParams(app, "teams.list_tasks").map((params) => params.observation)).toEqual([
    {}, { cursor: "cut-1" }, { cursor: "cut-2" }, {},
  ]);
});

test("Teams template creation uses the default goal for blank input", async () => {
  let created = false;
  const app = await openPanel({ width: 390, host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([TEAMS_TAB]),
    "teams.list": () => ({ teams: created ? [{ id: "release", name: "Release" }] : [] }),
    "teams.list_templates": () => ({ templates: [{ name: "Release review", description: "Check the release",
      default_goal: "Publish approved notes", leader_id: "reviewer", member_count: 2, task_count: 3 }] }),
    "teams.create_from_template": () => { created = true; return { team_id: "release" }; },
    "teams.list_tasks": () => ({ tasks: [] }),
  }) } });
  await openModuleTab(app, "Teams");
  await app.press("Create from template");
  await app.press("label:Team template");
  await app.press("role:option[Release review]");
  await app.waitFor("Default goal · Publish approved notes");
  await app.type("label:New team name", "   ");
  await app.press("Create team").catch((error: Error) => expect(error.message).toContain("disabled"));
  expect(rpcParams(app, "teams.create_from_template")).toEqual([]);
  await app.type("label:New team name", "Release");
  await app.type("label:Team goal", "   ");
  await app.press("Create team");
  await app.waitFor("label:Open team Release");
  const writes = rpcParams(app, "teams.create_from_template");
  expect(writes).toHaveLength(1);
  const { idempotency_key, ...input } = writes[0];
  expect(idempotency_key).toMatch(/^[0-9a-f-]{36}$/);
  expect(input).toEqual({ template: "Release review", team_name: "Release" });
});

test("Teams creates an assigned task with a stable submission key", async () => {
  let submitted = 0;
  let tasks: { id: string; subject: string; status: string }[] = [];
  const handlers = gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([TEAMS_TAB]),
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release" }] }),
    "teams.list_tasks": () => ({ observation: { status: "snapshot", cursor: `cut-${submitted}`, truncated: false, tasks } }),
    "teams.create_task": (params) => {
      expect(params).toMatchObject({ team_id: "team-1", subject: "Ship notes", description: "Review before release", priority: "high", owner: "reviewer" });
      tasks = [{ id: "task-1", subject: "Ship notes", status: "pending" }];
      return { task: { ...tasks[0], team_id: "team-1" } };
    },
  });
  const rpc = handlers["aleph.rpc"];
  handlers["aleph.rpc"] = async (call) => {
    if (call.method === "teams.create_task" && submitted++ === 0) {
      await rpc(call);
      throw new Error("Connection lost before reply");
    }
    return rpc(call);
  };
  const app = await openPanel({ width: 390, host: { handlers } });
  await openModuleTab(app, "Teams");
  await app.press("label:Open team Release");
  await app.waitFor("No tasks");
  await app.press("New task");
  await app.type("label:Task title", "   ");
  await app.press("Create task").catch((error: Error) => expect(error.message).toContain("disabled"));
  expect(rpcParams(app, "teams.create_task")).toEqual([]);
  await app.type("label:Task title", "  Ship notes  ");
  await app.type("label:Task description", "Review before release");
  await app.type("label:Task owner", "  reviewer  ");
  await app.press("High");
  await app.press("Create task");
  await app.waitFor("Task creation could not be confirmed.");
  await app.press("Retry task creation");
  await app.waitFor("label:Open task Ship notes");
  const writes = rpcParams(app, "teams.create_task");
  expect(writes).toHaveLength(2);
  expect(writes[1]).toEqual(writes[0]);
  expect(writes[0].idempotency_key).toMatch(/^[a-f0-9-]{36}$/);
});

test("Teams writes a rejection reason only after confirmation and retains it on retry", async () => {
  const task = { id: "task-1", subject: "Ship notes", status: "waiting_review" };
  let attempts = 0;
  const handlers = gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([TEAMS_TAB]),
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release" }] }),
    "teams.list_tasks": () => ({ observation: { status: "snapshot", cursor: "cut", truncated: false, tasks: [task] } }),
    "teams.workflow.reject_step": () => {
      if (++attempts === 1) return new FixtureRefusal("Reply lost");
      task.status = "failed";
      return { status: task.status };
    },
  });
  const app = await openPanel({ width: 390, host: { handlers } });
  await openModuleTab(app, "Teams");
  await app.press("label:Open team Release");
  await app.waitFor("label:Open task Ship notes");
  await app.press("label:Open task Ship notes");
  await app.press("Reject task");
  await app.type("label:Review comment", "Cancelled edit");
  await app.press("Keep task status");
  expect(rpcCalls(app, "teams.workflow.reject_step")).toBe(0);
  await app.press("Reject task");
  await app.type("label:Review comment", "  Missing revision  ");
  await app.press("id:confirm-task-action");
  await app.waitFor("Task status change could not be confirmed.");
  await app.press("Retry task change");
  await app.waitFor("Retry task");
  const calls = rpcParams(app, "teams.workflow.reject_step");
  expect(calls[0]).toMatchObject({ task_id: task.id, comment: "Missing revision" });
  expect(calls[1]).toEqual(calls[0]);
});

test("dialog footer: Escape cancels, Enter confirms once, and Enter in a comment types a newline", async () => {
  const tasks = [
    { id: "task-1", subject: "Ship notes", status: "pending" },
    { id: "task-2", subject: "Review notes", status: "waiting_review" },
  ];
  const handlers = gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([TEAMS_TAB]),
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release" }] }),
    "teams.list_tasks": () => ({ observation: { status: "snapshot", cursor: "cut", truncated: false, tasks } }),
    "teams.update_task": (params) => {
      tasks[0].status = String((params as { status: string }).status);
      return { status: tasks[0].status };
    },
    "teams.workflow.reject_step": () => ({ status: "failed" }),
  });
  const app = await openPanel({ width: 390, host: { handlers } });
  await openModuleTab(app, "Teams");
  await app.press("label:Open team Release");
  await app.waitFor("label:Open task Ship notes");
  await app.press("label:Open task Ship notes");

  await app.press("Cancel task");
  await app.waitFor("Keep task status");
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("Keep task status"));
  expect(rpcCalls(app, "teams.update_task")).toBe(0);

  await app.press("Cancel task");
  await app.waitFor("Keep task status");
  await app.keyboard.press("enter");
  await app.keyboard.press("enter");
  await app.waitUntil(() => rpcCalls(app, "teams.update_task") > 0);
  await app.waitUntil(() => !app.shows("Keep task status"));
  const updates = rpcParams(app, "teams.update_task");
  expect(updates).toHaveLength(1);
  expect(updates[0]).toMatchObject({ task_id: "task-1", status: "cancelled" });

  await app.press("Back to tasks");
  await app.press("label:Open task Review notes");
  await app.press("Reject task");
  await app.type("label:Review comment", "Missing revision");
  await app.keyboard.press("enter");
  expect(app.shows("Keep task status")).toBe(true);
  expect(rpcCalls(app, "teams.workflow.reject_step")).toBe(0);
});

test("a danger dialog focuses Cancel, so Enter keeps the current state", async () => {
  const tasks = [{ id: "task-2", subject: "Review notes", status: "waiting_review" }];
  const handlers = gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([TEAMS_TAB]),
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release" }] }),
    "teams.list_tasks": () => ({ observation: { status: "snapshot", cursor: "cut", truncated: false, tasks } }),
    "teams.workflow.reject_step": () => ({ status: "failed" }),
  });
  const app = await openPanel({ width: 390, host: { handlers } });
  await openModuleTab(app, "Teams");
  await app.press("label:Open team Release");
  await app.press("label:Open task Review notes");
  await app.press("Reject task");
  await app.waitFor("Keep task status");
  await app.keyboard.press("enter");
  await app.waitUntil(() => !app.shows("Keep task status"));
  expect(rpcCalls(app, "teams.workflow.reject_step")).toBe(0);
});

test("Teams renames the selected team and reads back the canonical name", async () => {
  let name = "Release";
  let loseReply = true;
  const handlers = gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([TEAMS_TAB]),
    "teams.list": () => ({ teams: [{ id: "team-1", name }] }),
    "teams.list_tasks": () => ({ observation: { status: "snapshot", cursor: "cut", truncated: false, tasks: [] } }),
    "teams.get": () => ({ team: { id: "team-1", name, status: "active", leader_id: "main" }, members: [] }),
    "teams.rename": (params) => {
      expect(params).toMatchObject({ team_id: "team-1", name: "Release readiness" });
      name = "Release readiness";
      return { ok: true };
    },
  });
  const rpc = handlers["aleph.rpc"];
  handlers["aleph.rpc"] = async (call) => {
    if (call.method === "teams.rename" && loseReply) {
      loseReply = false;
      await rpc(call);
      return { error: { code: -32603, message: "Reply lost" } };
    }
    return rpc(call);
  };
  const app = await openPanel({ width: 390, host: { handlers } });
  await openModuleTab(app, "Teams");
  await app.press("label:Open team Release");
  await app.press("Team details");
  await app.press("Rename team");
  await app.clear("label:Team name");
  await app.type("label:Team name", "  Release readiness  ");
  await app.press("Save team name");
  await app.waitFor("Team rename could not be confirmed.");
  await app.press("Retry team rename");
  await app.waitFor("Release readiness");
  expect(rpcParams(app, "teams.get")).toHaveLength(2);
  const writes = rpcParams(app, "teams.rename");
  expect(writes).toHaveLength(2);
  expect(writes[0].idempotency_key).toMatch(/^[a-f0-9-]{36}$/);
  expect(writes[1]).toEqual(writes[0]);
  await app.waitFor("label:Open team Release readiness");
});

test("Teams filters an observed board and confirms a task transition from Core", async () => {
  let status = "pending";
  const app = await openPanel({ width: 390, host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([TEAMS_TAB]),
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release" }] }),
    "teams.list_tasks": () => ({ observation: {
      status: "snapshot", cursor: status, truncated: false, tasks: [
        { id: "task-1", subject: "Ship notes", owner: "Reviewer", status },
        { id: "task-2", subject: "Publish website", owner: "Editor", status: "completed" },
      ],
    } }),
    "teams.update_task": (params) => {
      const change = params as { task_id: string; status: string };
      expect(change.task_id).toBe("task-1");
      status = change.status;
      return { task: { id: "task-1", status } };
    },
  }) } });
  await openModuleTab(app, "Teams");
  await app.press("label:Open team Release");
  await app.type("label:Search tasks", "REVIEWER");
  await app.waitFor("label:Open task Ship notes");
  expect(app.shows("label:Open task Publish website")).toBe(false);
  await app.press("label:Open task Ship notes");
  await app.press("Start task");
  await app.waitFor("Complete task");
  expect(app.shows("Pause task")).toBe(true);
  await app.press("Complete task");
  await app.press("id:confirm-task-action");
  await app.waitUntil(() => !app.shows("Complete task"));
  expect(rpcParams(app, "teams.update_task").map(({ status }) => status)).toEqual(["in_progress", "completed"]);
});

test("Teams groups the scoped task board by status on wide screens", async () => {
  const app = await openPanel({ width: 1200, host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([TEAMS_TAB]),
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release" }] }),
    "teams.list_tasks": () => ({ observation: {
      status: "snapshot", cursor: "board", truncated: false, tasks: [
        { id: "task-1", subject: "Waiting for fonts", status: "blocked" },
        { id: "task-2", subject: "Review dependencies", status: "unsatisfiable" },
        { id: "task-3", subject: "Publish website", status: "completed" },
      ],
    } }),
  }) } });
  await openModuleTab(app, "Teams");
  await app.press("label:Open team Release");
  await app.waitFor("Blocked · 2");
  await app.type("label:Search tasks", "fonts");
  await app.waitFor("Blocked · 1");
  await app.waitFor("Paused · 0");
  await app.press("label:Open task Waiting for fonts");
  await app.waitFor("Pause task");
});

test("Teams pauses and resumes through the scoped task lifecycle", async () => {
  let status = "pending";
  const app = await openPanel({ width: 390, host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([TEAMS_TAB]),
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release" }] }),
    "teams.list_tasks": () => ({ observation: {
      status: "snapshot", cursor: status, truncated: false,
      tasks: [{ id: "task-1", subject: "Ship notes", status }],
    } }),
    "teams.list_task_runs": () => ({ runs: [] }),
    "teams.list_task_comments": () => ({ comments: [] }),
    "teams.list_task_events": () => ({ events: [] }),
    "teams.task.pause": () => { status = "paused"; return { status }; },
    "teams.task.resume": () => { status = "pending"; return { status }; },
  }) } });
  await openModuleTab(app, "Teams");
  await app.press("label:Open team Release");
  await app.press("label:Open task Ship notes");
  await app.waitFor("Pause task");
  await app.press("Pause task");
  await app.waitFor("Resume task");
  const pause = rpcParams(app, "teams.task.pause");
  expect(pause.map(({ task_id }) => task_id)).toEqual(["task-1"]);
  expect(pause[0].idempotency_key).toMatch(/^[a-f0-9-]{36}$/);
  await app.press("Resume task");
  await app.waitFor("Pause task");
  const resume = rpcParams(app, "teams.task.resume");
  expect(resume.map(({ task_id }) => task_id)).toEqual(["task-1"]);
  expect(resume[0].idempotency_key).toMatch(/^[a-f0-9-]{36}$/);
  expect(resume[0].idempotency_key === pause[0].idempotency_key).toBe(false);
});

test("Teams shares drag and keyboard task transitions with confirmation and read-back", async () => {
  let status = "pending";
  const task = () => ({ id: "drag-task", subject: "Move this task", status });
  const app = await openPanel({ width: 1440, host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([TEAMS_TAB]),
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release" }] }),
    "teams.list_tasks": () => ({ observation: { status: "snapshot", cursor: `cut-${status}`, truncated: false, tasks: [task()] } }),
    "teams.update_task": (params) => {
      expect((params as { task_id: string }).task_id).toBe("drag-task");
      expect(typeof (params as { idempotency_key: string }).idempotency_key).toBe("string");
      status = (params as { status: string }).status;
      return { task: task() };
    },
  }) } });
  await openModuleTab(app, "Teams");
  await app.press("label:Open team Release");
  await app.waitFor("id:drag-team-task-drag-task");
  const moveTo = async (column: string) => {
    const start = app.layout("id:drag-team-task-drag-task")!;
    const target = app.layout(`id:team-column-${column}`)!;
    expect(target.clipped).toBe(false);
    await app.drag("id:drag-team-task-drag-task", {
      x: target.x + target.width / 2 - start.x - start.width / 2,
      y: target.y + 24 - start.y - start.height / 2,
    });
  };
  await moveTo("blocked");
  expect(rpcCalls(app, "teams.update_task")).toBe(0);
  await moveTo("in_progress");
  await app.waitFor("In progress · 1");
  expect(rpcParams(app, "teams.update_task").map((params) => params.status)).toEqual(["in_progress"]);
  await app.press("Complete task");
  await app.press("Keep task status");
  expect(rpcCalls(app, "teams.update_task")).toBe(1);
  await app.press("Complete task");
  await app.press("id:confirm-task-action");
  await app.waitFor("Completed · 1");
  expect(rpcParams(app, "teams.update_task").map((params) => params.status)).toEqual(["in_progress", "completed"]);
});

test("Teams delegates managed starts to Core and sends measured approval evidence", async () => {
  const app = await openPanel({ width: 1440, host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([TEAMS_TAB]),
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release" }] }),
    "teams.list_tasks": () => ({ observation: { status: "snapshot", cursor: "cut", truncated: false, tasks: [
      { id: "managed", subject: "Scheduled work", status: "pending", dispatcher_managed: true },
      { id: "review", subject: "Review output", status: "waiting_review", require_grounding: true },
    ] } }),
    "teams.workflow.approve_step": () => ({ status: "completed" }),
  }) } });
  await openModuleTab(app, "Teams");
  await app.press("label:Open team Release");
  await app.waitFor("Starts when scheduled");
  expect(app.shows("Start task")).toBe(false);
  await app.press("Approve task");
  await app.waitFor("Approval requires a measured result.");
  expect(rpcCalls(app, "teams.workflow.approve_step")).toBe(0);
  await app.press("label:Evidence type");
  await app.press("role:option[Exit code]");
  await app.type("label:Evidence source", "  check release output  ");
  await app.type("label:Measured result", "0");
  await app.press("id:confirm-task-action");
  const [write] = rpcParams(app, "teams.workflow.approve_step");
  expect(write?.task_id).toBe("review");
  expect(write?.grounding).toEqual({ kind: "exit_code", source: "check release output", value: "0" });
  expect(typeof write?.idempotency_key).toBe("string");
});

test("Teams Workers cancels live work and shuts down dormant associations", async () => {
  const worker = { harness_id: "fixture-harness", cwd: "/workspace", session_name: "saved", state: "dormant", alive: false };
  const address = { harness: "fixture-harness", cwd: "/workspace", session_name: "saved" };
  let rows = [worker];
  const app = await openPanel({ width: 390, host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([TEAMS_TAB]),
    "teams.list": () => ({ teams: [] }),
    "acp.sessions.list": () => rows,
    "acp.sessions.cancel": () => { rows = [{ ...worker, state: "idle", alive: true }]; return { success: true }; },
    "acp.sessions.shutdown": () => { rows = []; return { success: true }; },
  }) } });
  await openModuleTab(app, "Teams");
  await openTeamsPage(app, "ACP Workers");
  await app.waitFor("dormant");
  expect(app.shows("Offline")).toBe(false);
  expect(rpcCalls(app, "acp.sessions.cancel")).toBe(0);
  rows = [{ ...worker, state: "busy", alive: true }];
  await app.host.send("aleph.event", { topic: "acp.sessions.changed", data: null });
  await app.waitFor("Online");
  await app.press("Cancel turn");
  await app.waitFor("idle");
  const cancel = rpcParams(app, "acp.sessions.cancel")[0];
  expect(cancel).toMatchObject(address);
  expect(cancel.idempotency_key).toMatch(/^[a-f0-9-]{36}$/);
  rows = [worker];
  await app.host.send("aleph.event", { topic: "acp.sessions.changed", data: null });
  await app.waitFor("dormant");
  await app.press("Shut down");
  await app.press("Confirm shut down");
  await app.waitFor("No ACP workers.");
  await app.waitFor("Sessions appear here after an agent delegates work with acp_delegate.");
  const shutdown = rpcParams(app, "acp.sessions.shutdown")[0];
  expect(shutdown).toMatchObject(address);
  expect(shutdown.idempotency_key).toMatch(/^[a-f0-9-]{36}$/);
});

test("Team details display the admitted roster and clear the board on denial", async () => {
  const team = { id: "team-1", name: "Release", description: "Coordinate releases", status: "active", leader_id: "main" };
  let admitted = true;
  const handlers = gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([TEAMS_TAB]),
    "teams.list": () => ({ teams: [team] }),
    "teams.get": (params) => {
      expect(params).toEqual({ team_id: team.id, include_tasks: false });
      return { team, members: [{ agent_id: "qa-agent", role: "reviewer" }] };
    },
    "teams.list_tasks": () => ({ observation: {
      status: "snapshot", cursor: "cut-1", truncated: false,
      tasks: [{ id: "task-1", subject: "Ship notes", status: "pending" }],
    } }),
  });
  const rpc = handlers["aleph.rpc"];
  handlers["aleph.rpc"] = async (call) => {
    if (!admitted && call.method === "teams.get") return { error: { code: -32009, message: "Unavailable" } };
    return rpc(call);
  };
  const app = await openPanel({ width: 390, host: { handlers } });
  await openModuleTab(app, "Teams");
  await app.press("label:Open team Release");
  await app.waitFor("Ship notes");
  await app.press("Team details");
  await app.waitFor("Coordinate releases");
  await app.waitFor("qa-agent");
  await openTeamsPage(app, "Kanban");
  await app.waitFor("Ship notes");
  await app.press("Team details");
  await app.waitFor("qa-agent");
  admitted = false;
  await app.press("Refresh team details");
  await app.waitFor("This team is no longer available.");
  expect(app.shows("qa-agent")).toBe(false);
  expect(app.shows("Ship notes")).toBe(false);
});

test("Task activity reuses a comment submission key and discards prior details on denial", async () => {
  let admitted = true;
  let stored = false;
  const original = { id: "comment-1", author: "main", body: "Check release notes", created_at: 1780000000 };
  const submitted = { id: "comment-2", author: "panel", body: "Ready to publish" };
  const handlers = gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([TEAMS_TAB]),
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release" }] }),
    "teams.list_tasks": () => ({ observation: {
      status: "snapshot", cursor: "cut-1", truncated: false,
      tasks: [{ id: "task-1", subject: "Ship notes", status: "pending" }],
    } }),
    "teams.task.get": () => ({ task: {
      id: "task-1", team_id: "team-1", description: "Check the release checklist", owner: "reviewer",
      priority: "high", result: "Notes reviewed", dependency_count: 1, created_at: 1780000000,
      started_at: null, completed_at: null,
    } }),
    "teams.list_task_runs": () => ({ runs: [{ id: "run-1", agent_id: "main", status: "failed", error: "Build timed out", started_at: 1780000000, ended_at: 1780000003 }] }),
    "teams.list_task_comments": () => ({ comments: stored ? [original, submitted] : [original] }),
    "teams.add_task_comment": () => ({ comment: submitted }),
    "teams.task.journal.get": () => ({ journal: {
      task_id: "task-1", agent_id: "main", summary: "Release notes checked",
      decisions: ["Keep the checklist"], artifacts_ref: ["release.md"], next_steps: ["Publish the notes"], confidence: 80,
    } }),
    "teams.list_task_events": () => ({ events: [
      { id: "event-1", event_type: "task_failed", agent_id: "main", timestamp: "2026-11-28T00:00:00Z" },
    ] }),
  });
  const rpc = handlers["aleph.rpc"];
  handlers["aleph.rpc"] = async (call) => {
    if (!admitted && call.method === "teams.task.journal.get") return { error: { code: -32009, message: "Unavailable" } };
    if (!stored && call.method === "teams.add_task_comment") {
      stored = true;
      return { error: { code: -32603, message: "Reply lost" } };
    }
    return rpc(call);
  };
  const app = await openPanel({ width: 390, host: { handlers } });
  await openModuleTab(app, "Teams");
  await app.press("label:Open team Release");
  expect(rpcParams(app, "teams.task.get")).toEqual([]);
  await app.press("label:Open task Ship notes");
  await app.waitFor("Check the release checklist");
  await app.waitFor("Owner · reviewer");
  await app.waitFor("Priority · high");
  await app.waitFor("Notes reviewed");
  await app.waitFor("Dependencies · 1");
  expect(rpcParams(app, "teams.task.get")).toEqual([{ task_id: "task-1" }]);
  await app.waitFor("Build timed out");
  await app.waitFor("Duration · 3 s");
  expect(app.texts().some((row) => row.startsWith("Ended · "))).toBe(true);
  expect(app.texts().some((row) => row.startsWith("Posted · "))).toBe(true);
  await app.waitFor("Check release notes");
  await app.waitFor("task failed · main");
  await app.waitFor("Release notes checked");
  await app.waitFor("Keep the checklist");
  await app.waitFor("Publish the notes");
  expect(rpcParams(app, "teams.task.journal.get")).toEqual([{ task_id: "task-1" }]);
  expect(rpcParams(app, "teams.list_task_runs")).toEqual([{ task_id: "task-1" }]);
  expect(rpcParams(app, "teams.list_task_comments")).toEqual([{ task_id: "task-1" }]);
  expect(rpcParams(app, "teams.list_task_events")).toEqual([{ task_id: "task-1", recent_only: true }]);
  await app.type("label:Task comment", "  Ready to publish  ");
  await app.press("Post comment");
  await app.waitFor("Unable to confirm the comment. Refresh task activity before posting again.");
  expect(app.shows("text:panel")).toBe(false);
  await app.press("Refresh task activity");
  await app.waitFor("text:panel");
  await app.press("Post comment");
  const writes = rpcParams(app, "teams.add_task_comment") as Array<{ idempotency_key: string }>;
  expect(writes).toHaveLength(2);
  expect(writes[0].idempotency_key).toMatch(/^[0-9a-f-]{36}$/);
  expect(writes[0]).toEqual({ task_id: "task-1", author: "panel", body: "Ready to publish", idempotency_key: writes[0].idempotency_key });
  expect(writes[1]).toEqual(writes[0]);
  admitted = false;
  await app.press("Refresh task activity");
  await app.waitFor("This task is no longer available.");
  expect(app.shows("Check release notes")).toBe(false);
  expect(app.shows("Ready to publish")).toBe(false);
  expect(app.shows("Build timed out")).toBe(false);
  expect(app.shows("Release notes checked")).toBe(false);
  expect(app.shows("Check the release checklist")).toBe(false);
  expect(app.shows("Notes reviewed")).toBe(false);
  await app.press("Back to tasks");
  await app.waitFor("label:Open task Ship notes");
});

function nebulaSnapshot(declarations: unknown[]) {
  return { revision: 4, declarations, project_context: { project_id: null, generation: 0 } };
}

test("desktop Memory keeps the workbench tab switcher at the bottom", async () => {
  const agents = [
    { id: "main", name: "Main Agent", is_default: true },
    ...Array.from({ length: 32 }, (_, index) => ({ id: `agent-${index}`, name: `Memory Agent ${index}` })),
  ];
  const app = await openPanel({ host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([NEBULA_TAB]),
    "agents.list": () => ({ agents }),
    "graph.query": () => ({ nodes: [], edges: [] }),
    "memory.listFacts": () => ({ facts: [], total: 0 }),
  }) } });
  const switcher = "label:Chat tools and pages";
  const switcherY = () => app.layout(switcher)!.y;
  await openModuleTab(app, "Chat");
  await app.waitFor(switcher);
  const bottom = switcherY();

  await openModuleTab(app, "Memory Nebula");
  await app.waitFor("label:Choose Agent: Main Agent");
  expect(switcherY()).toBe(bottom);
  await app.press("label:Browse notes");
  expect(switcherY()).toBe(bottom);

  await app.press("label:Choose Agent: Main Agent");
  const agent = "label:Memory Agent 0";
  await app.waitFor(agent);
  expect(switcherY()).toBe(bottom);
  const agentY = app.layout(agent)!.y;
  await app.scroll(agent, 240);
  await app.waitUntil(() => app.layout(agent)!.y < agentY);
  expect(switcherY()).toBe(bottom);

  await app.press(switcher);
  await app.press("label:More: Chat");
  await app.waitFor("label:Start new conversation");
});

test("Nebula shows scoped search and first-visit details", async () => {
  const node = { id: "concept/lab", path: "concept/lab", tags: [], agent_id: "main", name: "Lab note", category: "concept", link_count: 0 };
  const app = await openPanel({ platform: "web", host: { handlers: {
    ...gateway({
      "panel.capabilities.snapshot": () => nebulaSnapshot([NEBULA_TAB]),
      "agents.list": () => ({ agents: [
        { id: "main", name: "Research Agent", emoji: "🧪", is_default: true },
        { id: "other", name: "Other Agent", is_default: false },
      ] }),
      "graph.query": (params) => ({ nodes: (params as { agent_id: string }).agent_id === "main" ? [node] : [], edges: [] }),
      "graph.node_detail": () => ({ node, content: "Research partition body", backlinks: [] }),
    }),
    "aleph.initialRoute": () => ({ module: "aleph:memory-nebula" }),
  } } });
  await app.waitFor("🧪 Research Agent");
  await app.waitFor("Select a note in the graph to see its details.");
  await app.type("label:Search notes", "lab");
  await app.waitFor("Search scoped to Research Agent.");
  await app.press("label:Graph notes");
  await app.press("Lab note");
  await app.waitFor("Research partition body");
  await app.press("🧪 Research Agent");
  await app.press("label:Other Agent");
  await app.waitFor("No graph notes");
  expect(app.shows("Research partition body")).toBe(false);
  expect(app.shows("Lab note")).toBe(false);
  expect(rpcParams(app, "graph.query")).toEqual([{ limit: 100, agent_id: "main" }, { limit: 100, agent_id: "other" }]);
});

test("Memory sidebar submits search once and fences an old Agent result", async () => {
  const oldSearch = deferredReply<{ results: unknown[] }>();
  const app = await openPanel({ platform: "web", host: { handlers: {
    ...gateway({
      "panel.capabilities.snapshot": () => nebulaSnapshot([NEBULA_TAB]),
      "agents.list": () => ({ agents: [
        { id: "main", name: "Primary Agent", is_default: true },
        { id: "other", name: "Other Agent", is_default: false },
      ] }),
      "graph.query": () => ({ nodes: [], edges: [] }),
      "graph.search": () => oldSearch.wait(),
    }),
    "aleph.initialRoute": () => ({ module: "aleph:memory-nebula" }),
  } } });
  await app.waitFor("Primary Agent");
  const filter = "label:Search notes";
  await app.type(filter, "  release  ");
  expect(rpcCalls(app, "graph.search")).toBe(0);
  const submit = app.submit(filter);
  try {
    await oldSearch.started;
    expect(rpcCalls(app, "graph.search")).toBe(1);
    expect(rpcParams(app, "graph.search")).toEqual([{ query: "release", agent_id: "main" }]);
    await app.press("Primary Agent");
    await app.press("label:Other Agent");
    await app.waitUntil(() => rpcCalls(app, "graph.query") === 2);
  } finally {
    oldSearch.resolve({ results: [{ id: "old", agent_id: "main", name: "Old Agent result", category: "reference" }] });
    await submit;
  }
  await app.waitFor("Other Agent");
  expect(app.shows("Old Agent result")).toBe(false);
  expect(rpcParams(app, "graph.query")).toEqual([{ limit: 100, agent_id: "main" }, { limit: 100, agent_id: "other" }]);
});

test("Memory keeps the selected note when a Galaxy search resolves after detail navigation", async () => {
  const root = { id: "concept/root", path: "concept/root", tags: [], agent_id: "main", name: "Selected note", category: "concept", link_count: 0 };
  const late = { ...root, id: "concept/late", path: "concept/late", name: "Late search hit" };
  const address = { agent_id: root.agent_id, node_id: root.id };
  const pendingSearch = deferredReply<{ results: typeof root[] }>();
  const app = await openPanel({ platform: "web", width: 1280, host: { handlers: {
    ...gateway({
      "panel.capabilities.snapshot": () => nebulaSnapshot([NEBULA_TAB]),
      "memory.listFacts": () => ({ facts: [{ ...root, content: root.name }], total: 1 }),
      "graph.query": (params) => ({ nodes: [root], edges: [], focus: (params as { focus?: unknown }).focus }),
      "graph.node_detail": (params) => (params as typeof address).node_id === root.id
        ? { node: root, content: "Selected note body", backlinks: [] }
        : { node: late, content: "Late search body", backlinks: [] },
      "graph.search": () => pendingSearch.wait(),
    }),
    "aleph.initialRoute": () => ({ module: "aleph:memory-nebula" }),
  } } });
  await app.press("label:Graph notes");
  await app.press(root.name);
  await app.waitFor("Selected note body");
  const filter = "label:Search notes";
  await app.type(filter, "delayed");
  const submit = app.submit(filter);
  try {
    await pendingSearch.started;
    expect(rpcCalls(app, "graph.search")).toBe(1);
    await app.waitFor("Searching…");
    await app.press("View in list");
    await app.press("Show neighborhood");
    await app.waitFor("1 notes in this neighborhood");
  } finally {
    pendingSearch.resolve({ results: [late] });
    await submit;
  }
  await app.waitUntil(() => !app.shows("Searching…"));
  expect(rpcParams(app, "graph.node_detail")).toEqual([address]);
  expect(app.shows("Selected note body")).toBe(true);
});

test("Vault applies its facet across the entire authorized list", async () => {
  const notes = Array.from({ length: 30 }, (_, index) => ({
    id: `reference/note-${index}`, agent_id: "main", content: `Ordinary note ${index}`, category: "reference",
  }));
  const feedback = { id: "feedback/late", agent_id: "main", content: "Feedback on a later page", category: "feedback" };
  const app = await openPanel({ platform: "web", width: 390, host: { handlers: {
    ...gateway({
      "panel.capabilities.snapshot": () => nebulaSnapshot([NEBULA_TAB]),
      "agents.list": () => ({ agents: [{ id: "main", name: "Main", is_default: true }] }),
      "memory.stats": () => ({ totalFacts: 31, totalMemories: 0 }),
      "memory.listFacts": (params) => (params as { facet?: string }).facet === "feedback"
        ? { facts: [feedback], total: 1 } : { facts: notes, total: 31 },
      "graph.search": (params) => (params as { facet?: string }).facet === "feedback"
        ? { results: [{ ...feedback, name: feedback.content }] } : { results: [] },
    }),
    "aleph.initialRoute": () => ({ module: "aleph:memory-nebula", view: "table" }),
  } } });
  await app.waitFor("Ordinary note 0");
  await app.press("label:Feedback");
  expect(rpcParams(app, "memory.listFacts").at(-1)).toEqual({ agent_id: "main", limit: 30, offset: 0, facet: "feedback" });
  await app.waitFor("Feedback on a later page");
  await app.waitFor("1–1 of 1");
  expect(app.shows("Ordinary note 0")).toBe(false);
  await app.type("label:Search notes", "later");
  expect(rpcCalls(app, "graph.search")).toBe(0);
  expect(app.shows("Feedback on a later page")).toBe(true);
  await app.submit("label:Search notes");
  await app.waitFor("1–1 of 1 returned matches");
  expect(rpcParams(app, "graph.search")).toEqual([{ query: "later", agent_id: "main", facet: "feedback" }]);
  await app.clear("label:Search notes");
  expect(app.shows("1–1 of 1 returned matches")).toBe(true);
  await app.submit("label:Search notes");
  await app.waitFor("1–1 of 1");
  expect(app.shows("1–1 of 1 returned matches")).toBe(false);
});

test("Vault browses scoped categories and opens exact shared paths", async () => {
  const rows = [
    { id: "reference/shared", agent_id: "org", content: "Shared manual", category: "custom" },
    { id: "feedback/one", agent_id: "other__u-owner", content: "Feedback entry", category: "feedback" },
    { id: "goal-lessons/one", agent_id: "other__u-owner", content: "Lesson entry", category: "goal-lessons" },
  ];
  const hits = [
    { id: "reference/shared", agent_id: "org", name: "Shared org", category: "reference" },
    { id: "reference/shared", agent_id: "other__u-owner", name: "Shared private", category: "reference" },
    { id: "legacy/shared", name: "Shared legacy", category: "reference" },
  ];
  const app = await openPanel({ platform: "web", width: 390, host: { handlers: {
    ...gateway({
      "panel.capabilities.snapshot": () => nebulaSnapshot([NEBULA_TAB]),
      "agents.list": () => ({ agents: [{ id: "other", name: "Other Agent", is_default: true }] }),
      "memory.stats": () => ({ totalFacts: 3, totalMemories: 7 }),
      "memory.listFacts": (params) => {
        const { facet } = params as { facet?: string };
        const facts = !facet ? rows : rows.filter((row) => row.category ===
          (facet === "facts" ? "custom" : facet === "lessons" ? "goal-lessons" : "feedback"));
        return { facts, total: facts.length };
      },
      "graph.query": () => ({ nodes: [], edges: [] }),
      "graph.search": () => ({ results: [...hits, ...Array.from({ length: 29 }, (_, i) => ({
        id: `reference/match-${i}`, agent_id: "org", name: `Shared match ${i}`, category: "reference",
      }))] }),
      "graph.node_detail": (params) => (params as { agent_id: string }).agent_id === "org"
        ? { node: hits[0], content: "Org shared body", backlinks: [] }
        : { node: hits[1], content: "Private shared body", backlinks: [] },
    }),
    "aleph.initialRoute": () => ({ module: "aleph:memory-nebula", view: "table" }),
    "aleph.saveMemoryExport": () => ({ ok: true }),
  } } });
  await app.waitFor("3 notes · 7 raw records");
  expect(rpcParams(app, "memory.stats")).toEqual([{ agent_id: "other", skip_graph: true }]);
  await app.press("label:Facts");
  await app.waitFor("Shared manual");
  expect(app.shows("Feedback entry")).toBe(false);
  await app.press("label:Feedback");
  await app.waitFor("Feedback entry");
  expect(app.shows("Shared manual")).toBe(false);
  await app.press("label:Lessons");
  await app.waitFor("Lesson entry");
  await app.press("Export memory facts");
  await app.waitFor("Download started · 3 memory facts");
  expect(rpcParams(app, "memory.listFacts").at(-1)).toEqual({ agent_id: "other", limit: 1000, offset: 0 });
  await app.press("label:All notes");
  await app.type("label:Search notes", "shared");
  await app.submit("label:Search notes");
  await app.waitFor("Shared org");
  await app.waitFor("Shared legacy");
  expect(rpcCalls(app, "graph.node_detail")).toBe(0);
  await app.press("Next matches");
  await app.waitFor("31–32 of 32 returned matches");
  expect(rpcCalls(app, "graph.search")).toBe(1);
  await app.press("Previous matches");
  await app.press("Shared org");
  await app.waitFor("Org shared body");
  await app.press("Back to notes");
  await app.press("Shared private");
  await app.waitFor("Private shared body");
  expect(rpcParams(app, "graph.node_detail")).toEqual([
    { agent_id: "org", node_id: "reference/shared" },
    { agent_id: "other__u-owner", node_id: "reference/shared" },
  ]);
  await app.waitFor("Recently viewed");
  await app.press("Shared org");
  await app.waitFor("Org shared body");
  expect(rpcParams(app, "graph.node_detail").at(-1)).toEqual({ agent_id: "org", node_id: "reference/shared" });
  await app.press("Back to notes");
  await app.waitFor("Shared legacy");
  expect(rpcCalls(app, "graph.search")).toBe(1);
});

test("Vault retries a submitted search and recovers a page invalidated by writes", async () => {
  const row = { id: "reference/first", agent_id: "main", category: "reference", content: "First remaining note" };
  let total = 31;
  let searches = 0;
  const app = await openPanel({ platform: "web", host: { handlers: {
    ...gateway({
      "panel.capabilities.snapshot": () => nebulaSnapshot([NEBULA_TAB]),
      "agents.list": () => ({ agents: [{ id: "main", name: "Primary Agent", is_default: true }] }),
      "graph.query": () => ({ nodes: [], edges: [] }),
      "memory.listFacts": (params) => {
        const { offset } = params as { offset: number };
        const facts = Array.from({ length: Math.max(0, Math.min(30, total - offset)) }, (_, i) => ({
          ...row, id: `reference/note-${offset + i}`, content: `Note ${offset + i + 1}`,
        }));
        return { facts, total };
      },
      "graph.search": () => {
        if (++searches === 1) throw new Error("Search temporarily unavailable");
        return { results: [{ ...row, name: "Recovered search match" }] };
      },
    }),
    "aleph.initialRoute": () => ({ module: "aleph:memory-nebula", view: "table" }),
  } } });
  await app.waitFor("1–30 of 31");
  expect(rpcCalls(app, "graph.query")).toBe(0);
  await app.press("Next notes");
  await app.waitFor("31–31 of 31");
  total = 1;
  await app.press("Refresh notes");
  await app.waitFor("1–1 of 1");
  expect(rpcParams(app, "memory.listFacts")).toEqual([0, 30, 30, 0].map((offset) => ({ agent_id: "main", limit: 30, offset })));

  const input = "label:Search notes";
  await app.type(input, "recover");
  await app.submit(input);
  await app.waitFor("Unable to search notes.");
  await app.type(input, " draft");
  await app.press("Retry search");
  await app.waitFor("Recovered search match");
  expect(rpcParams(app, "graph.search")).toEqual(Array.from({ length: 2 }, () => ({ agent_id: "main", query: "recover" })));
});

test("Vault retains the last page on refresh failure and fences an old Agent reply", async () => {
  const row = { id: "reference/current", agent_id: "main", category: "reference", content: "Current note",
    updated_at: 1700000000, tags: ["project", "team"] };
  const other = { ...row, agent_id: "other", content: "Other Agent note" };
  const oldPage = deferredReply<{ facts: typeof row[]; total: number }>();
  let loads = 0;
  const app = await openPanel({ platform: "web", host: { handlers: {
    ...gateway({
      "panel.capabilities.snapshot": () => nebulaSnapshot([NEBULA_TAB]),
      "agents.list": () => ({ agents: [
        { id: "main", name: "Primary Agent", is_default: true },
        { id: "other", name: "Other Agent", is_default: false },
      ] }),
      "memory.listFacts": (params) => {
        if ((params as { agent_id: string }).agent_id === "other") return { facts: [other], total: 1 };
        loads += 1;
        if (loads === 2) throw new Error("List temporarily unavailable");
        if (loads === 3) return oldPage.wait();
        return { facts: [row], total: 1 };
      },
    }),
    "aleph.initialRoute": () => ({ module: "aleph:memory-nebula", view: "table" }),
  } } });
  await app.waitFor("Current note");
  expect(app.texts().some((text) => text.includes("2023-11-14") && text.includes("project") && text.includes("team"))).toBe(true);
  await app.press("Refresh notes");
  await app.waitFor("Unable to read notes.");
  expect(app.shows("Current note")).toBe(true);

  const retry = app.press("Retry notes");
  try {
    await oldPage.started;
    expect(loads).toBe(3);
    await app.waitFor("Refreshing notes…");
    expect(app.shows("Current note")).toBe(true);
    await app.press("Primary Agent");
    await app.press("label:Other Agent");
    await app.waitFor("Other Agent note");
    expect(app.shows("Current note")).toBe(false);
  } finally {
    oldPage.resolve({ facts: [{ ...row, content: "Late Primary Agent note" }], total: 1 });
    await retry;
  }
  expect(app.shows("Other Agent note")).toBe(true);
  expect(app.shows("Late Primary Agent note")).toBe(false);
});

test("Vault pages by Agent and opens the exact partition returned by Core", async () => {
  const rows = Array.from({ length: 30 }, (_, index) => ({
    id: `reference/note-${index}`, agent_id: "main__u-owner", content: `Vault note ${index}`, category: "reference",
  }));
  const last = { ...rows[0], id: "reference/last", content: "Last vault note" };
  let lastPageExists = true;
  const target = { agent_id: last.agent_id, node_id: last.id };
  const graph = { nodes: [{ ...last, path: last.id, tags: [], name: last.content, link_count: 0 }], edges: [], focus: target };
  const tab = { ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor, permissions: ["graph.mutate_note"] } };
  const app = await open("./App.tsx", { host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([tab]),
    "graph.query": (params) => (params as { focus?: unknown }).focus ? graph : { nodes: [], edges: [] },
    "agents.list": () => ({ agents: [
      { id: "main", name: "Primary Agent", is_default: true },
      { id: "other", name: "Other Agent", is_default: false },
    ] }),
    "memory.listFacts": (params) => {
      const { agent_id, offset } = params as { agent_id: string; offset: number };
      if (agent_id !== "main") return { facts: [], total: 0 };
      return lastPageExists ? { facts: offset ? [last] : rows, total: 31 } : { facts: offset ? [] : rows, total: 30 };
    },
    "graph.node_detail": () => ({
      node: { ...last, name: last.content }, content: "Private vault body", revision: "last-revision", backlinks: [], outgoing: [],
    }),
    "graph.mutate_note": () => {
      lastPageExists = false;
      return { address: target, status: "deleted" };
    },
    "memory.trace": () => ({
      target: last.id, notes: [last.id],
      note_sources: [{ note_path: last.id, source_path: "reference/source-note", status: "available" }],
      evidence: [{ raw_id: "raw-1", content: "Scoped evidence excerpt" }],
      facts: [{ note_path: last.id, fact_idx: 0, text: "Recorded fact", origin: "inferred", inferred: true }],
      incomplete: true,
    }),
  }) } });
  await openModuleTab(app, "Memory Nebula");
  await app.press("Browse notes");
  await app.waitFor("1–30 of 31");
  await app.press("label:Memory menu");
  expect(app.shows("label:Search notes")).toBe(false);
  await app.press("label:Memory menu");
  await app.waitFor("label:Search notes");
  await app.press("Next notes");
  await app.waitFor("31–31 of 31");
  await app.press("Last vault note");
  await app.waitFor("Private vault body");
  expect(rpcParams(app, "graph.node_detail")).toEqual([{ agent_id: last.agent_id, node_id: last.id }]);
  expect(rpcCalls(app, "memory.trace")).toBe(0);
  await app.press("Show sources");
  await app.waitFor("reference/source-note");
  await app.waitFor("Scoped evidence excerpt");
  await app.waitFor("Recorded fact");
  await app.waitFor("Some recorded sources are unavailable.");
  expect(rpcParams(app, "memory.trace")).toEqual([
    { agent_id: last.agent_id, target: last.id, kind: "note", max_results: 20, exact_partition: true },
  ]);
  await app.press("Show neighborhood");
  await app.waitFor("1 notes in this neighborhood");
  expect(rpcParams(app, "graph.query")).toEqual([
    { agent_id: "main", limit: 100 }, { focus: target, limit: 500 },
  ]);
  await app.press("Back to notes");
  await app.waitFor("31–31 of 31");
  await app.press("Last vault note");
  await app.waitFor("Private vault body");
  await app.setViewport(1100, 844);
  await app.press("Show neighborhood");
  await app.waitFor("1 notes in this neighborhood");
  await app.press("Delete");
  await app.press("Confirm delete");
  await app.waitFor("Private vault body", { state: "gone" });
  expect(rpcCalls(app, "graph.mutate_note")).toBe(1);
  expect(rpcParams(app, "graph.mutate_note")[0]).toMatchObject({ address: target, revision: "last-revision", action: { type: "delete" } });
  await app.press("Back to notes");
  await app.waitFor("1–30 of 30");
  expect(app.shows("Last vault note")).toBe(false);
  await app.press("Primary Agent");
  await app.press("Other Agent");
  await app.waitFor("0 notes");
  expect(app.shows("Private vault body")).toBe(false);
  expect(app.shows("Scoped evidence excerpt")).toBe(false);
  expect(rpcParams(app, "memory.listFacts")).toEqual([
    ...[0, 30, 30, 30, 0].map((offset) => ({ agent_id: "main", offset, limit: 30 })),
    { agent_id: "other", offset: 0, limit: 30 },
  ]);
});

test("Vault returns to the submitted facet and query after a focused neighborhood", async () => {
  const node_id = "reference/shared";
  const org = { id: node_id, path: node_id, tags: [], name: "Shared title", agent_id: "main", category: "reference", link_count: 0 };
  const personal = { ...org, name: "Personal shared title", agent_id: "main__u-owner" };
  const target = { agent_id: personal.agent_id, node_id };
  const tab = { ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor, permissions: ["graph.mutate_note"] } };
  const app = await openPanel({ width: 1100, height: 720, platform: "web", host: { handlers: {
    ...gateway({
      "panel.capabilities.snapshot": () => nebulaSnapshot([tab]),
      "agents.list": () => ({ agents: [{ id: "main", name: "Primary Agent" }] }),
      "memory.listFacts": () => ({ facts: [], total: 0 }),
      "graph.search": () => ({ results: [org, personal] }),
      "graph.node_detail": (params) => ({ node: (params as typeof target).agent_id === org.agent_id ? org : personal,
        content: "Exact note body", revision: "first", backlinks: [] }),
      "graph.query": (params) => (params as { focus?: unknown }).focus
        ? { nodes: [personal], edges: [], focus: target } : { nodes: [], edges: [] },
    }),
    "aleph.initialRoute": () => ({ module: "aleph:memory-nebula", view: "table" }),
  } } });
  await app.waitFor("No notes");
  await app.press("label:Facts");
  await app.type("label:Search notes", "shared");
  await app.submit("label:Search notes");
  await app.waitFor("1–2 of 2 returned matches");
  await app.press("Personal shared title");
  await app.waitFor("Exact note body");
  await app.press("Edit Markdown");
  await app.type("label:Note Markdown", " draft");
  await app.press("Show neighborhood").catch(() => {});
  expect(app.shows("label:Note Markdown")).toBe(true);
  expect(rpcCalls(app, "graph.query")).toBe(0);
  await app.press("Cancel");
  await app.type("label:Search notes", " draft input");
  await app.press("Show neighborhood");
  await app.waitFor("1 notes in this neighborhood");
  expect(rpcParams(app, "graph.node_detail")).toEqual([target]);
  expect(rpcParams(app, "graph.query")).toEqual([{ focus: target, limit: 500 }]);
  await app.press("Back to notes");
  await app.waitFor("1–2 of 2 returned matches");
  expect(rpcParams(app, "graph.search")).toEqual(Array.from({ length: 2 }, () => ({
    agent_id: "main", query: "shared", facet: "facts",
  })));
  await app.press("label:Galaxy");
  expect(app.shows("Back to notes")).toBe(false);
  await app.press("Browse notes");
  await app.waitFor("No notes");
  expect(rpcCalls(app, "graph.search")).toBe(2);
});

test("Vault drops the return context when sources or the exact neighborhood cannot be read", async () => {
  const target = { agent_id: "private", node_id: "reference/withdrawn" };
  const note = { id: target.node_id, path: target.node_id, tags: [], agent_id: target.agent_id, name: "Withdrawn note", category: "reference", link_count: 0 };
  let readable = true;
  let focusReadable = true;
  const app = await openPanel({ width: 1100, height: 720, platform: "web", host: { handlers: {
    ...gateway({
      "panel.capabilities.snapshot": () => nebulaSnapshot([NEBULA_TAB]),
      "memory.listFacts": () => ({ facts: [], total: 0 }),
      "graph.search": () => ({ results: readable ? [note] : [] }),
      "graph.node_detail": () => ({ node: note, content: "Old authorized detail", backlinks: [] }),
      "memory.trace": () => new FixtureRefusal("Permission denied", -32008),
      "graph.query": (params) => {
        if (!(params as { focus?: unknown }).focus) return { nodes: [], edges: [] };
        if (focusReadable) return { nodes: [note], edges: [], focus: target };
        readable = false;
        return new FixtureRefusal(`Note not found: ${note.id}`, -32602);
      },
    }),
    "aleph.initialRoute": () => ({ module: "aleph:memory-nebula", view: "table" }),
  } } });
  async function openNote() {
    await app.waitFor("No notes");
    await app.type("label:Search notes", "withdrawn");
    await app.submit("label:Search notes");
    await app.press("Withdrawn note");
    await app.waitFor("Old authorized detail");
  }
  await openNote();
  await app.press("Show sources");
  await app.waitFor("Unable to read sources.");
  await app.press("Show neighborhood");
  await app.waitFor("1 notes in this neighborhood");
  expect(app.shows("Back to notes")).toBe(false);
  await app.press("Browse notes");

  focusReadable = false;
  await openNote();
  await app.press("Show neighborhood");
  await app.waitFor(`Note not found: ${note.id}`);
  expect(app.shows("Back to notes")).toBe(false);
  expect(app.shows("Old authorized detail")).toBe(false);
  await app.press("Browse notes");
  await app.waitFor("No notes");
  expect(rpcCalls(app, "graph.search")).toBe(2);
});

test("Vault batch delete retains only retryable failures", async () => {
  const tab = { ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor, permissions: ["memory.delete"] } };
  let records = ["First record", "Second record"].map((content, index) => ({
    id: `record-${index}`, agent_id: "main__u-owner", content,
  }));
  const attempts: string[] = [];
  const handlers = gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([tab]),
    "graph.query": () => ({ nodes: [], edges: [] }),
    "agents.list": () => ({ agents: [{ id: "main", name: "Primary Agent" }] }),
    "memory.listFacts": () => ({ facts: [], total: 0 }),
    "memory.search": () => ({ memories: records, total: records.length }),
  });
  const read = handlers["aleph.rpc"];
  const app = await open("./App.tsx", { host: { handlers: { ...handlers,
    "aleph.saveMemoryExport": () => ({ ok: true }),
    "aleph.rpc": (call: { method: string; params: { id: string } }) => {
      if (call.method !== "memory.delete") return read(call);
      const { id } = call.params;
      attempts.push(id);
      if (attempts.length === 2) return { error: { code: -32603, message: "Storage unavailable" } };
      records = records.filter((record) => record.id !== id);
      return { result: { ok: true } };
    },
  } } });
  await openModuleTab(app, "Memory Nebula");
  await app.press("Browse notes");
  await app.press("Raw records");
  await app.press("Select items");
  await app.press("label:Select First record");
  await app.press("label:Select Second record");
  await app.press("Delete selected");
  expect(attempts).toEqual([]);
  await app.press("Confirm batch delete");
  await app.waitFor("1 deleted · 1 failed");
  await app.waitFor("Second record · Storage unavailable");
  await app.press("Export selected");
  await app.waitFor("Download started · 1 prepared · 0 unavailable");
  await app.waitFor("First record · Deleted");
  await app.waitFor("Second record · Storage unavailable");
  await app.press("Retry failed deletes");
  await app.press("Confirm batch delete");
  await app.waitFor("0 records");
  expect(attempts).toEqual(["record-0", "record-1", "record-1"]);
});

test("Vault batch delete keeps the settlement when returning from Galaxy", async () => {
  const tab = { ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor, permissions: ["memory.delete"] } };
  const pending = deferredReply<void>();
  let records = ["First record", "Second record"].map((content, index) => ({
    id: `record-${index}`, agent_id: "main__u-owner", content,
  }));
  const handlers = gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([tab]),
    "graph.query": () => ({ nodes: [], edges: [] }),
    "memory.listFacts": () => ({ facts: [], total: 0 }),
    "memory.search": () => ({ memories: records, total: records.length }),
    "memory.delete": async (params) => {
      await pending.wait();
      records = records.filter((record) => record.id !== (params as { id: string }).id);
      return { ok: true };
    },
  });
  const app = await openPanel({ platform: "web", host: { handlers } });
  await openModuleTab(app, "Memory Nebula");
  await app.press("Browse notes");
  await app.press("Raw records");
  await app.press("Select items");
  await app.press("label:Select First record");
  await app.press("label:Select Second record");
  await app.press("Delete selected");
  const confirm = app.press("Confirm batch delete");
  try {
    await pending.started;
    expect(rpcCalls(app, "memory.delete")).toBe(1);
    await app.press("Galaxy");
  } finally {
    pending.resolve();
    await confirm;
  }
  await app.press("Browse notes");
  await app.press("Raw records");
  await app.waitFor("1 deleted · 1 failed");
  await app.waitFor("First record · Deleted");
  await app.waitFor("Second record · Deletion paused. Request was not sent.");
  expect(rpcCalls(app, "memory.delete")).toBe(1);
  await app.press("Retry failed deletes");
  await app.press("Confirm batch delete");
  await app.waitFor("0 records");
  expect(rpcParams(app, "memory.delete").map((params) => (params as { id: string }).id))
    .toEqual(["record-0", "record-1"]);
});

test("Vault searches raw records on submit and resets the page to the filtered count", async () => {
  const records = Array.from({ length: 20 }, (_, index) => ({
    id: `record-${index}`, agent_id: "main__u-owner", content: `Initial record ${index}`,
  }));
  const last = { ...records[0], id: "record-20", content: "Final record" };
  const app = await open("./App.tsx", { host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([NEBULA_TAB]),
    "graph.query": () => ({ nodes: [], edges: [] }),
    "agents.list": () => ({ agents: [{ id: "main", name: "Primary Agent", is_default: true }] }),
    "memory.listFacts": () => ({ facts: [], total: 0 }),
    "memory.search": (params) => {
      const { query, offset } = params as { query: string; offset: number };
      if (query) return { memories: [last], total: 1 };
      return { memories: offset ? [last] : records, total: 21 };
    },
    "memory.trace": () => ({
      target: last.id, notes: ["reference/reuses-final-record"],
      evidence: [{ raw_id: last.id, content: "Final provenance excerpt", pruned: false }],
    }),
  }) } });
  await openModuleTab(app, "Memory Nebula");
  await app.press("Browse notes");
  await app.waitFor("0 notes");
  await app.press("Raw records");
  await app.waitFor("1–20 of 21");
  await app.press("Next records");
  await app.waitFor("21–21 of 21");
  await app.type("text:Search raw records", "  Final  ");
  expect(rpcParams(app, "memory.search")).toHaveLength(2);
  await app.press("Search records");
  await app.waitFor("1–1 of 1");
  expect(rpcParams(app, "memory.search")).toEqual([
    { agent_id: "main", offset: 0, limit: 20, query: "" },
    { agent_id: "main", offset: 20, limit: 20, query: "" },
    { agent_id: "main", offset: 0, limit: 20, query: "Final" },
  ]);
  expect(rpcCalls(app, "memory.trace")).toBe(0);
  await app.press("Final record");
  await app.press("Show provenance");
  await app.waitFor("reference/reuses-final-record");
  await app.waitFor("Final provenance excerpt");
  expect(rpcParams(app, "memory.trace")).toEqual([
    { agent_id: last.agent_id, target: last.id, kind: "raw", max_results: 20, exact_partition: true },
  ]);
  await app.press("Knowledge notes");
  await app.waitFor("0 notes");
  expect(app.shows("Final record")).toBe(false);
  expect(app.shows("reference/reuses-final-record")).toBe(false);
});

test("Vault exports only the selected Vault scope across pages", async () => {
  const facts = Array.from({ length: 51 }, (_, index) => ({
    id: `notes/note-${index + 1}`, agent_id: "main", content: `Note ${index + 1}`, category: "reference",
  }));
  const app = await open("./App.tsx", { host: { handlers: {
    ...gateway({
      "panel.capabilities.snapshot": () => nebulaSnapshot([NEBULA_TAB]),
      "graph.query": () => ({ nodes: [], edges: [] }),
      "agents.list": () => ({ agents: [
        { id: "main", name: "Primary Agent", is_default: true }, { id: "other", name: "Other Agent" },
      ] }),
      "memory.listFacts": (params) => {
        const { offset, agent_id } = params as { offset: number; agent_id: string };
        return agent_id === "main" ? { facts: facts.slice(offset, offset + 30), total: facts.length } : { facts: [], total: 0 };
      },
      "memory.search": () => ({ memories: [{ id: "raw", agent_id: "main__u-owner", content: "Raw only" }], total: 1 }),
      "graph.node_detail": (params) => {
        const { agent_id, node_id } = params as { agent_id: string; node_id: string };
        if (node_id === "notes/note-1") return { node: { id: node_id, agent_id, name: `Title ${node_id}` }, content: "", revision: "empty-note" };
        if (node_id === "notes/note-2") return { node: { id: node_id, agent_id, name: `Title ${node_id}` }, content: "" };
        return { node: { id: node_id, agent_id, name: `Title ${node_id}` }, content: `Body ${node_id}`, revision: node_id };
      },
    }),
    "aleph.saveMemoryExport": () => ({ ok: true }),
  } } });
  await openModuleTab(app, "Memory Nebula");
  await app.press("Browse notes");
  await app.press("Select items");
  await app.press("Select visible entries");
  await app.press("Next notes");
  await app.press("Select visible entries");
  await app.waitFor("51 selected");
  await app.waitFor("Select 50 entries or fewer to export.");
  expect(app.host.calls().filter(({ name }) => name === "aleph.saveMemoryExport")).toHaveLength(0);
  expect(rpcCalls(app, "graph.node_detail")).toBe(0);
  await app.scroll("id:memory-vault-list", 750);
  await app.press("label:Select Note 51");
  await app.waitFor("50 selected");
  await app.press("Primary Agent");
  await app.press("Other Agent");
  await app.waitFor("Select items");
  expect(app.shows("50 selected")).toBe(false);
  await app.press("Other Agent");
  await app.press("Primary Agent");
  await app.waitFor("50 selected");
  await app.press("Raw records");
  await app.waitFor("Raw only");
  await app.waitFor("Select items");
  expect(app.shows("50 selected")).toBe(false);
  await app.press("Knowledge notes");
  await app.waitFor("50 selected");
  await app.press("Export Markdown");
  await app.waitFor("Download started · 49 prepared · 1 unavailable");
  const save = app.host.calls().find(({ name }) => name === "aleph.saveMemoryExport")?.data as { content: string; format: string };
  expect(save.format).toBe("markdown");
  expect(save.content).toContain("# Title notes/note-1\n\n`notes/note-1`\n\n");
  expect(save.content).not.toContain("`notes/note-2`");
  expect(save.content).toContain("Body notes/note-50\n");
  expect(save.content).not.toContain("notes/note-51");
  expect(save.content).not.toContain("Raw only");
});

test("Vault keeps denied raw records visible and reads back the list", async () => {
  let records = [
    { id: "first", agent_id: "main__u-owner", content: "Remove this raw record" },
    { id: "second", agent_id: "main__u-owner", content: "Retain this raw record" },
  ];
  const app = await open("./App.tsx", { host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([{ ...NEBULA_TAB,
      descriptor: { ...NEBULA_TAB.descriptor, permissions: ["memory.delete"] },
    }]),
    "graph.query": () => ({ nodes: [], edges: [] }),
    "agents.list": () => ({ agents: [{ id: "main", name: "Primary Agent", is_default: true }] }),
    "memory.listFacts": () => ({ facts: [], total: 0 }),
    "memory.search": () => ({ memories: records, total: records.length }),
    "memory.delete": (params) => {
      if ((params as { id: string }).id === "second") return new FixtureRefusal("Denied");
      records = records.filter((record) => record.id !== "first");
      return { ok: true };
    },
  }) } });
  await openModuleTab(app, "Memory Nebula");
  await app.press("Browse notes");
  await app.press("Raw records");
  await app.press("Select items");
  await app.press("Select visible entries");
  await app.press("Delete selected");
  await app.press("Cancel");
  expect(rpcCalls(app, "memory.delete")).toBe(0);
  await app.press("Delete selected");
  await app.press("Confirm batch delete");
  await app.waitFor("1 deleted · 1 failed");
  await app.waitFor("0 selected");
  await app.waitFor("Retain this raw record · Denied");
  expect(app.shows("Remove this raw record")).toBe(false);
  expect(app.shows("Retain this raw record")).toBe(true);
  expect(rpcParams(app, "memory.delete").map(({ id }) => id)).toEqual(["first", "second"]);
  expect(rpcCalls(app, "memory.search")).toBe(2);
});

test("Dashboard exports the authorized memory snapshot and reports a truncated result", async () => {
  const app = await openPanel({ host: { handlers: {
    ...gateway({ "memory.listFacts": () => ({ facts: [{ id: "first", content: "First note" }], total: 1001 }) }),
    "aleph.saveMemoryExport": () => ({ ok: true }),
  } } });
  await app.press("Export memory facts");
  await app.waitFor("Download started · 1 of 1001 available memory facts");
  expect(rpcParams(app, "memory.listFacts")).toEqual([{ agent_id: "main", limit: 1000, offset: 0 }]);
  const save = app.host.calls().find(({ name }) => name === "aleph.saveMemoryExport");
  const { exported_at, ...content } = JSON.parse((save?.data as { content: string }).content);
  expect(typeof exported_at).toBe("string");
  expect(content).toEqual({
    export_type: "memory_facts", total_facts: 1, available_facts: 1001, truncated: true,
    facts: [{ id: "first", content: "First note" }],
  });
});

test("Memory tools use the selected Agent and dispose a previous partition report", async () => {
  const traceReply = deferredReply<unknown>();
  const partition = (params: unknown) => (params as { agent_id: string }).agent_id;
  const app = await openPanel({ host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([NEBULA_TAB]),
    "graph.query": () => ({ nodes: [], edges: [] }),
    "agents.list": () => ({ agents: [
      { id: "main", name: "Primary partition", is_default: true },
      { id: "research", name: "Research partition" },
    ] }),
    "memory.listFacts": () => ({ facts: [], total: 0 }),
    "memory.curated.list": (params) => ({ entries: [{ text: `${partition(params)} entry`, chars: 12 }],
      usage_chars: 12, usage_pct: 6, limit: 200, legacy: false }),
    "memory.trace": () => ({ target: "", write_decisions: [] }),
    "memory.list_corrections": (params) => ({ corrections: [
      { id: "c1", content: `${partition(params)} feedback`, status: "pending" },
    ] }),
    "memory.retrieve_with_trace": () => traceReply.wait(),
  }) } });
  await openModuleTab(app, "Memory Nebula");
  await app.press("Browse notes");
  await app.waitFor("Primary partition");
  await app.press("Primary partition");
  await app.press("Research partition");
  await app.press("Curated memory");
  await app.waitFor("research entry");
  await app.press("label:Close curated memory");
  await app.press("Show write decisions");
  expect(rpcParams(app, "memory.trace")).toEqual([
    { agent_id: "research", target: "", kind: "write_decision", max_results: 20 },
  ]);
  await app.press("Hide write decisions");
  await app.press("Memory diagnostics");
  expect(app.shows("Dream Insights")).toBe(false);
  await app.press("label:Corrections");
  await app.waitFor("research feedback");
  expect(rpcParams(app, "memory.list_corrections")).toEqual([
    { agent_id: "research", limit: 25, include_distilled: true },
  ]);
  await app.press("label:Retrieval Debug");
  await app.type("label:Memory retrieval query", "alpha");
  const tracing = app.press("Run retrieval trace");
  try {
    await traceReply.started;
    await app.waitFor("Running the retrieval trace…");
    await app.press("Research partition");
    await app.waitFor("Primary partition");
    await app.press("Primary partition");
    await app.waitFor("Memory diagnostics");
    traceReply.resolve({ results: [], trace: { stages: [{ name: "old partition", duration_ms: 1, input_count: 0, output_count: 0 }] } });
  } finally {
    traceReply.resolve({ results: [], trace: { stages: [] } });
    await tracing;
  }
  await app.press("Memory diagnostics");
  await app.press("label:Retrieval Debug");
  expect(app.shows("old partition")).toBe(false);
  expect(app.shows("research feedback")).toBe(false);
  expect(rpcParams(app, "memory.retrieve_with_trace")).toEqual([
    { agent_id: "research", query: "alpha", limit: 10 },
  ]);
  await app.press("label:Corrections");
  await app.waitFor("main feedback");
});

test("Memory opens the scoped write ledger on demand and clears it before another read", async () => {
  let denied = false;
  const base = gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([NEBULA_TAB]),
    "graph.query": () => ({ nodes: [], edges: [] }),
    "memory.trace": () => ({ target: "", write_decisions: [
      { action: "add", reason: "over_budget", subject: "Budget fixture", created_at: 1700000000 },
    ] }),
  });
  const app = await openPanel({ host: { handlers: { ...base,
    "aleph.rpc": (call: { method: string; params: unknown }) => call.method === "memory.trace" && denied
      ? { error: { code: -32000, message: "Access denied." } } : base["aleph.rpc"](call),
  } } });
  await openModuleTab(app, "Memory Nebula");
  await app.waitFor("Show write decisions");
  expect(rpcCalls(app, "memory.trace")).toBe(0);
  await app.press("Show write decisions");
  await app.waitFor("Budget fixture");
  expect(app.texts()).toContain("add · over_budget");
  expect(rpcParams(app, "memory.trace")).toEqual([
    { agent_id: "main", target: "", kind: "write_decision", max_results: 20 },
  ]);
  await app.press("Hide write decisions");
  expect(app.shows("Budget fixture")).toBe(false);
  denied = true;
  await app.press("Show write decisions");
  await app.waitFor("Unable to read write decisions.");
  expect(app.shows("Budget fixture")).toBe(false);
});

test("Curated Memory saves the Core snapshot and confirms removal", async () => {
  const app = await openPanel({ host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([NEBULA_TAB]),
    "graph.query": () => ({ nodes: [], edges: [] }),
    "memory.curated.list": () => ({ entries: [{ text: "Original entry", chars: 14 }], usage_chars: 17, usage_pct: 8, limit: 200, legacy: false }),
    "memory.curated.replace": () => ({ entries: [{ text: "Original entry revised", chars: 22 }], usage_chars: 25, usage_pct: 12, limit: 200, legacy: false }),
    "memory.curated.remove": () => ({ entries: [], usage_chars: 0, usage_pct: 0, limit: 200, legacy: false }),
  }) } });
  await openModuleTab(app, "Memory Nebula");
  await app.press("Curated memory");
  await app.waitFor("Original entry");
  await app.press("Edit entry");
  await app.type("label:Curated entry text", " revised");
  await app.press("Save entry");
  await app.waitFor("Original entry revised");
  const [replace] = rpcParams(app, "memory.curated.replace");
  const { idempotency_key: replaceKey, ...replaceParams } = replace;
  expect(typeof replaceKey).toBe("string");
  expect(replaceParams).toEqual({ agent_id: "main", old_text: "Original entry", content: "Original entry revised" });
  await app.press("Remove entry");
  expect(rpcCalls(app, "memory.curated.remove")).toBe(0);
  await app.press("Confirm removal");
  await app.waitFor("No curated entries.");
  const [remove] = rpcParams(app, "memory.curated.remove");
  const { idempotency_key: removeKey, ...removeParams } = remove;
  expect(typeof removeKey).toBe("string");
  expect(removeKey === replaceKey).toBe(false);
  expect(removeParams).toEqual({ agent_id: "main", old_text: "Original entry revised" });
});

test("Memory reads the Curated budget from the active Core snapshot", async () => {
  let empty = false;
  const app = await openPanel({ host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([NEBULA_TAB]),
    "graph.query": () => ({ nodes: [], edges: [] }),
    "memory.curated.list": () => empty
      ? { entries: [], usage_chars: 0, usage_pct: 0, limit: 200, legacy: false }
      : { entries: [{ text: "偏好", chars: 2 }], usage_chars: 2, usage_pct: 1, limit: 200, legacy: true },
  }) } });
  await openModuleTab(app, "Memory Nebula");
  await app.waitFor("Curated memory");
  expect(rpcCalls(app, "memory.curated.list")).toBe(0);
  await app.press("Curated memory");
  await app.waitFor("偏好");
  expect(app.texts()).toContain("2 / 200 characters · 1%");
  expect(app.texts()).toContain("2 characters");
  expect(app.texts()).toContain("Legacy memory format");
  expect(rpcParams(app, "memory.curated.list")).toEqual([{ agent_id: "main" }]);
  await app.press("label:Close curated memory");
  expect(app.shows("偏好")).toBe(false);
  empty = true;
  await app.press("Curated memory");
  await app.waitFor("No curated entries.");
  expect(app.shows("偏好")).toBe(false);
});

test("Nebula opens exact search addresses without assuming graph membership", async () => {
  const inGraph = { id: "concept/same", path: "concept/same", tags: [], link_count: 0, agent_id: "org-a", name: "In graph", category: "concept" };
  const outside = { ...inGraph, agent_id: "org-b", name: "Search only" };
  const second = { ...inGraph, id: "concept/second", path: "concept/second", name: "Second search result" };
  const paramsSeen: unknown[] = [];
  const target = { agent_id: "org-b", node_id: "concept/same" };
  const secondTarget = { agent_id: "org-a", node_id: second.id };
  const app = await open("./App.tsx", { width: 1280, height: 900, host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([NEBULA_TAB]),
    "graph.query": (params) => ({ nodes: [inGraph], edges: [], focus: (params as { focus?: unknown }).focus }),
    "graph.search": () => ({ results: [outside, second] }),
    "graph.node_detail": (params) => {
      paramsSeen.push(params);
      return (params as { node_id: string }).node_id === outside.id
        ? { node: outside, content: "Body from org-b", backlinks: [], outgoing: [] }
        : { node: second, content: "Body from second result", backlinks: [], outgoing: [] };
    },
  }) } });
  await openModuleTab(app, "Memory Nebula");
  await app.press("label:Graph notes");
  await app.waitFor("In graph");
  await app.type("text:Search notes", "same");
  await app.press("Search");
  await app.waitFor("Search only");
  await app.waitFor("Body from org-b");
  expect(app.texts()).toContain("Not in the current graph");
  expect(paramsSeen).toEqual([target]);
  expect(rpcParams(app, "graph.query").at(-1)).toEqual({ limit: 500, focus: target });
  expect(app.texts()).not.toContain("Edit Markdown");
  await app.press("Second search result");
  await app.waitFor("Body from second result");
  expect(paramsSeen).toEqual([target, secondTarget]);
  expect(rpcParams(app, "graph.query").at(-1)).toEqual({ limit: 500, focus: secondTarget });
});

test("Nebula wiki links use active relations and refuse ambiguous fallback results", async () => {
  const source = { id: "reference/source", agent_id: "main", name: "Source note", category: "reference", path: "reference/source.md", tags: ["guide"], link_count: 1 };
  const destination = { ...source, id: "reference/destination", name: "Destination note" };
  const target = { agent_id: destination.agent_id, node_id: destination.id };
  const app = await open("./App.tsx", { width: 1280, height: 900, host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([NEBULA_TAB]),
    "graph.query": () => ({ nodes: [source, destination], edges: [] }),
    "graph.search": () => ({ results: [
      { ...destination, id: "reference/ambiguous", name: "Ambiguous", agent_id: "main" },
      { ...destination, id: "reference/ambiguous", name: "Ambiguous", agent_id: "main__u-owner" },
    ] }),
    "graph.node_detail": (params) => (params as { node_id: string }).node_id === source.id
      ? { node: source, content: "---\ncategory: reference\npreview_marker: raw metadata\n---\n\n[[destination|Open destination]] · [[Ambiguous|Find ambiguous]]", backlinks: [], outgoing: [
        { to: destination.id, raw: "destination", status: "active", target },
      ] }
      : { node: destination, content: "Destination body", backlinks: [], outgoing: [] },
  }) } });
  await openModuleTab(app, "Memory Nebula");
  await app.press("label:Graph notes");
  await app.press("Source note");
  await app.waitFor("reference › source.md");
  await app.waitFor("Open destination");
  expect(app.texts()).toContain("guide");
  expect(app.texts().join("\n")).not.toContain("preview_marker");
  await app.press("Find ambiguous");
  await app.waitFor("This wiki link matches several notes. Select one through search.");
  expect(rpcCalls(app, "graph.node_detail")).toBe(1);
  await app.press("Open destination");
  await app.waitFor("Destination body");
  expect(rpcParams(app, "graph.search")).toEqual([{ query: "Ambiguous", agent_id: "main" }]);
  expect(rpcParams(app, "graph.node_detail").at(-1)).toEqual(target);
});

test("Compact Nebula keeps a conflicting Markdown draft and retries with an explicit revision", async () => {
  const node = { id: "concept/note", path: "concept/note", tags: [], link_count: 0, agent_id: "org-a", name: "Draft target", category: "concept" };
  const tab = { ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor, permissions: ["graph.mutate_note"] } };
  const attempts: Record<string, unknown>[] = [];
  const frontmatter = "---\ncategory: concept\ntags: [preserve-me]\n---\n\n";
  let content = frontmatter + "Original Markdown";
  let revision = "old";
  const handlers = gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([tab]),
    "graph.query": () => ({ nodes: [node], edges: [] }),
    "graph.node_detail": () => ({ node, content, revision, backlinks: [] }),
  });
  const read = handlers["aleph.rpc"];
  const app = await openPanel({ width: 390, height: 844, host: { handlers: { ...handlers,
    "aleph.rpc": (call: { method: string; params: Record<string, unknown> }) => {
      if (call.method !== "graph.mutate_note") return read(call);
      attempts.push(call.params);
      if (attempts.length === 1) {
        content = "Concurrent Markdown";
        revision = "current";
        return { error: { code: -32031, message: "Note changed. Reload it before retrying." } };
      }
      content = String((call.params.action as { content: string }).content);
      revision = "saved";
      return { result: { address: { agent_id: node.agent_id, node_id: node.id }, status: "updated" } };
    },
  } } });
  await app.press("label:More");
  await app.press("label:More: Memory Nebula");
  await app.press("label:Graph notes");
  await app.waitFor("Draft target");
  await app.press("Draft target");
  await app.waitFor("Back to notes");
  expect(app.shows("Fit graph")).toBe(false);
  await app.press("Edit Markdown");
  await app.type("label:Note Markdown", " Draft");
  await app.press("Save");
  await app.waitFor("Note changed. Reload it before retrying.");
  await app.press("Reload note");
  await app.waitFor("Concurrent Markdown");
  await app.press("Use latest revision");
  await app.press("Save");
  await app.waitFor("Edit Markdown");
  expect(attempts).toHaveLength(2);
  expect(attempts[0]).toMatchObject({ address: { agent_id: "org-a", node_id: "concept/note" }, action: { type: "update" }, revision: "old" });
  const submitted = (attempts[0].action as { content: string }).content;
  expect(submitted.startsWith(frontmatter)).toBe(true);
  expect(submitted).toContain(" Draft");
  expect(attempts[1]).toMatchObject({ revision: "current", action: attempts[0].action });
  expect(attempts[1].idempotency_key).not.toEqual(attempts[0].idempotency_key);
  await app.press("Back to notes");
  await app.waitFor("text:Browse notes");
});

test("Nebula resumes a partial rename using the original request after opening its destination", async () => {
  const agent_id = "org-a";
  const original = { agent_id, node_id: "concept/original" };
  const destination = { agent_id, node_id: "concept/renamed" };
  const failedSource = { agent_id, node_id: "concept/linking" };
  const noteRow = (target: typeof original, name: string) => ({
    agent_id, id: target.node_id, path: target.node_id, name, category: "concept", tags: [], link_count: 0,
  });
  const tab = { ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor, permissions: ["graph.mutate_note"] } };
  const attempts: unknown[] = [];
  const handlers = gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([tab]),
    "graph.query": () => ({ nodes: [noteRow(original, "Original note")], edges: [] }),
    "graph.node_detail": (params) => ({
      node: (params as typeof original).node_id === destination.node_id ? noteRow(destination, "Renamed note") : noteRow(original, "Original note"),
      content: "Markdown body", revision: "original revision", backlinks: [],
    }),
  });
  const read = handlers["aleph.rpc"];
  const app = await openPanel({ host: { handlers: { ...handlers,
    "aleph.rpc": (call: { method: string; params: Record<string, unknown> }) => {
      if (call.method !== "graph.mutate_note") return read(call);
      attempts.push(call.params);
      if (attempts.length === 1) return { error: { code: -32603, message: "Index reconciliation is required", data: {
        reconciliation_required: true, address: destination, failed_source: failedSource,
      } } };
      return { result: { address: destination, status: "renamed" } };
    },
  } } });
  await openModuleTab(app, "Memory Nebula");
  await app.press("label:Graph notes");
  await app.press("Original note");
  await app.press("Rename");
  await app.type("label:New note title", " revised");
  await app.press("Save");
  await app.waitFor("Index reconciliation is required");
  await app.waitFor("Inspect backlink source");
  await app.press("Reload affected note");
  await app.waitFor("Renamed note");
  await app.press("Resume rename");
  await app.waitFor("Edit Markdown");
  expect(attempts).toHaveLength(2);
  expect(attempts[1]).toEqual(attempts[0]);
});

test("Nebula follows addressed relationships and focuses an off-window note", async () => {
  const root = { id: "concept/root", path: "concept/root", tags: [], link_count: 1, agent_id: "org-a", name: "Root", category: "concept" };
  const neighbor = { ...root, id: "concept/neighbor", path: "concept/neighbor", name: "Neighbor" };
  const target = { agent_id: "org-a", node_id: neighbor.id };
  const app = await open("./App.tsx", { width: 1280, height: 900, host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([NEBULA_TAB]),
    "graph.query": (params) => (params as { focus?: unknown }).focus
      ? { nodes: [neighbor, root], edges: [], focus: target }
      : { nodes: [root], edges: [] },
    "graph.node_detail": (params) => (params as { node_id: string }).node_id === root.id
      ? { node: root, content: "Root body", backlinks: [], outgoing: [
        { to: neighbor.id, status: "active", label: "Follow neighbor", target },
        { to: "concept/deleted", status: "tombstone" },
      ] }
      : { node: neighbor, content: "Neighbor body", backlinks: [root.id], backlink_targets: [{ agent_id: root.agent_id, node_id: root.id }] },
  }) } });
  await openModuleTab(app, "Memory Nebula");
  await app.press("label:Graph notes");
  await app.waitFor("Root");
  await app.press("Root");
  await app.waitFor("→ Follow neighbor");
  expect(app.texts()).toContain("→ concept/deleted · tombstone");
  await app.press("→ Follow neighbor");
  await app.waitFor("Neighbor body");
  await app.press("Show neighborhood");
  await app.waitFor("2 notes in this neighborhood");
  expect(rpcParams(app, "graph.query")).toEqual([{ limit: 100, agent_id: "main" }, { limit: 500, focus: target }]);
  expect(rpcParams(app, "graph.node_detail").at(-1)).toEqual(target);
  await app.press("← concept/root");
  await app.waitFor("Root body");
  await app.press("Back to overview");
  await app.waitFor("1 of 1 graph notes");
  expect(rpcParams(app, "graph.query").at(-1)).toEqual({ limit: 100, agent_id: "main" });
});

test("Nebula keeps its graph after refresh fails and discards a late detail", async () => {
  const first = { id: "concept/first", path: "concept/first", tags: [], link_count: 0, agent_id: "org-a", name: "First note", category: "concept" };
  const second = { ...first, id: "concept/second", path: "concept/second", name: "Second note" };
  let queries = 0;
  const firstDetail = deferredReply<unknown>();
  const app = await open("./App.tsx", { width: 1280, height: 900, host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([NEBULA_TAB]),
    "graph.query": () => {
      if (++queries % 2 === 0) throw new Error("Graph temporarily unavailable");
      return { nodes: [first, second], edges: [] };
    },
    "graph.node_detail": (params) => (params as { node_id: string }).node_id === first.id
      ? firstDetail.wait()
      : { node: second, content: "Second body", backlinks: [] },
  }) } });
  await openModuleTab(app, "Memory Nebula");
  await app.press("label:Graph notes");
  await app.waitFor("First note");
  const openFirst = app.press("First note");
  await firstDetail.started;
  expect(rpcCalls(app, "graph.node_detail")).toBe(1);
  await app.press("Second note");
  await app.waitFor("Second body");
  firstDetail.resolve({ node: first, content: "Late first body", backlinks: [] });
  await openFirst;
  await app.press("Refresh graph");
  await app.waitFor("Retry graph");
  expect(app.texts()).toContain("2 of 2 graph notes");
  expect(app.texts()).toContain("Second body");
  expect(app.texts()).not.toContain("Late first body");
  await app.press("Retry graph");
  await app.waitFor("Retry graph", { state: "gone" });
  await app.press("Refresh graph");
  await app.waitFor("Retry graph");
  await app.keyboard.press("enter");
  await app.waitFor("Retry graph", { state: "gone" });
  await app.press("Close note");
  await app.setViewport(390, 844);
  await app.press("Refresh graph");
  await app.waitFor("Retry graph");
  expect(app.texts()).toContain("First note");
  await app.press("Retry graph");
  await app.waitFor("Retry graph", { state: "gone" });
  expect(queries).toBe(7);
});

test("Nebula drops a failed neighborhood when its note is closed", async () => {
  const note = { id: "concept/first", path: "concept/first", tags: [], link_count: 0, agent_id: "main", name: "First note", category: "concept" };
  const app = await open("./App.tsx", { width: 1280, height: 900, host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([NEBULA_TAB]),
    "graph.query": (params) => {
      if ((params as { focus?: unknown }).focus) throw new Error("Neighborhood unavailable");
      return { nodes: [note], edges: [] };
    },
    "graph.node_detail": () => ({ node: note, content: "First body", backlinks: [] }),
  }) } });
  await openModuleTab(app, "Memory Nebula");
  await app.press("label:Graph notes");
  await app.waitFor("First note");
  await app.press("First note");
  await app.waitFor("First body");
  await app.press("Show neighborhood");
  await app.waitFor("Retry graph");
  await app.press("Close note");
  expect(app.texts()).not.toContain("Retry graph");
  expect(app.texts()).toContain("1 of 1 graph notes");
});

test("Nebula discovery and Vault return are not carried across connection identities", async () => {
  let declarations: unknown[] = [NEBULA_TAB];
  const note = { id: "concept/private", path: "concept/private", tags: [], link_count: 0, agent_id: "org-a", name: "Original note", category: "concept", content: "Original note" };
  const target = { agent_id: note.agent_id, node_id: note.id };
  const focusedGraph = { nodes: [note], edges: [], focus: target };
  const delayedFocus = deferredReply<typeof focusedGraph>();
  const app = await open("./App.tsx", { host: { handlers: gateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot(declarations),
    "memory.listFacts": () => ({ facts: [note], total: 1 }),
    "graph.query": (params) => (params as { focus?: unknown }).focus ? delayedFocus.wait() : { nodes: [], edges: [] },
    "graph.node_detail": () => ({ node: note, content: "Old private body", backlinks: [] }),
  }) } });
  await openModuleTab(app, "Memory Nebula");
  await app.press("Browse notes");
  await app.press("Original note");
  await app.waitFor("Old private body");
  const openFocus = app.press("Show neighborhood");
  try {
    await delayedFocus.started;
    expect(rpcCalls(app, "graph.query")).toBe(2);
    declarations = [];
    await app.host.send("aleph.connection", { ...CONNECTED, subject: "fedcba9876543210fedcba9876543210" });
    await app.waitFor("label:Open Memory Nebula", { state: "gone" });
    await app.waitFor("Gateway: healthy");
  } finally {
    delayedFocus.resolve(focusedGraph);
    await openFocus;
  }
  expect(rpcParams(app, "graph.query").at(-1)).toEqual({ focus: target, limit: 500 });
  expect(app.shows("Back to notes")).toBe(false);
  expect(app.shows("1 notes in this neighborhood")).toBe(false);
  expect(app.shows("Old private body")).toBe(false);
});


// Chat: a stand-in Gateway whose transcript grows once a run completes.
const coreModeCommands = (...ids: string[]) => [
  { name: "mode", hint: "Show or change mode", is_namespace: false, mode_action: { kind: "configure" } },
  ...ids.map((id) => ({ name: id, hint: `Switch to ${id}`, is_namespace: false, mode_action: { kind: "set", id } })),
];

function chatGateway(answers: Answers = {}) {
  const transcript: { role: string; content: string; timestamp: string; run_id?: string }[] = [
    { role: "assistant", content: "Earlier answer", timestamp: "t0" },
  ];
  let active: string | null = null;
  const tools = [toolStart, toolFinish];
  const handlers = gateway({
    "chat.history": () => ({ session_key: "s-1", messages: [...transcript], total: transcript.length, active_run: active }),
    "chat.transcript_details": () => ({
      runs: active ? [] : [{ run_id: "r-1", tools, limited: false }], limited: false,
    }),
    "chat.send": (params) => {
      const { message } = params as { message: string };
      transcript.push({ role: "user", content: message, timestamp: "t1", run_id: "r-1" });
      active = "r-1";
      return { run_id: "r-1", session_key: "s-1", streaming: true };
    },
    "chat.abort": () => ({ aborted: true }),
    ...answers,
  });
  const complete = (text: string) => {
    transcript.push({ role: "assistant", content: text, timestamp: "t2", run_id: "r-1" });
    active = null;
  };
  return { handlers, complete };
}

const rpcParams = (app: { host: { calls(): { name: string; data: unknown }[] } }, method: string) =>
  app.host
    .calls()
    .filter((call) => call.name === "aleph.rpc" && (call.data as { method: string }).method === method)
    .map((call) => (call.data as { params: Record<string, unknown> }).params);

const chunk = (delta: string, seq?: number) => ({ topic: "stream.response_chunk", data: { type: "response_chunk", run_id: "r-1", delta, seq } });
const toolStart = { tool_call_id: "call-1", change: { kind: "started", display_name: "Edit", args_text: "src/main.rs" } };
const toolFinish = { tool_call_id: "call-1", change: { kind: "finished", success: true, duration_ms: 7, presentation_omitted: false } };
const toolEvent = (delta: { tool_call_id: string; change: object }, seq: number) => ({
  topic: "stream.chat_tool", data: { type: "chat_tool", run_id: "r-1", ...delta, seq },
});

test("i18n_same_stop_event", async () => {
  const token = "hit_max_iterations";
  const reason = "已达迭代上限";
  const { handlers, complete } = chatGateway({ "general_config.get": () => ({ language: "zh" }) });
  const app = await openPanel({ storage: {}, host: { handlers } });
  await app.waitFor("label:消息");
  await app.type("label:消息", "hello");
  await app.submit("label:消息");
  await app.waitFor("label:停止");
  complete("中文模型原文");
  await app.host.send("aleph.event", { topic: "stream.run_complete", data: {
    run_id: "r-1", seq: 1, summary: { terminate_reason: "budget_exhausted_partial_result", terminate_detail: token },
  } });
  await app.waitFor("中文模型原文");
  expect(app.shows("运行已停止：" + reason)).toBe(true);
});

test("i18n_same_stop_event preserves unknown tokens as plain text", async () => {
  const { handlers, complete } = chatGateway({ "general_config.get": () => ({ language: "en" }) });
  const app = await openPanel({ storage: {}, locale: "zh-CN", host: { handlers } });
  await app.waitFor("label:Message");
  await app.type("label:Message", "hello");
  await app.submit("label:Message");
  await app.waitFor("label:Stop");
  complete("中文模型原文");
  await app.host.send("aleph.event", { topic: "stream.run_complete", data: {
    run_id: "r-1", seq: 1, summary: { terminate_reason: "quota_{reason}_v9" },
  } });
  await app.waitFor("中文模型原文");
  expect(app.shows("Run stopped: quota_{reason}_v9")).toBe(true);
});

test("fresh desktop workbench restores its draft after opening session history", async () => {
  const { handlers } = chatGateway();
  const app = await openPanel({ storage: {}, host: { handlers } });
  await app.waitFor("Where shall we start?");
  await app.waitFor("Main Agent");
  await app.type("label:Message", "Keep my desktop draft");
  await app.press("label:Open chat Release notes");
  await app.waitFor("Earlier answer");
  await app.press("label:Start new conversation");
  await app.submit("label:Message");
  expect(rpcParams(app, "chat.send").map(({ session_key, message }) => [session_key, message]))
    .toEqual([[undefined, "Keep my desktop draft"]]);
});

test("Chat activity isolates sends, attachments, stop and late replies", async () => {
  const held = deferredReply<void>();
  const { handlers } = chatGateway({
    "sessions.list": () => ({ sessions: [
      { key: "s-1", label: "Release notes" }, { key: "s-2", label: "Beta notes" },
    ], count: 2 }),
    "chat.history": (params) => {
      const { session_key } = params as { session_key: string };
      return { session_key, messages: [{ role: "assistant", content: session_key === "s-1" ? "Earlier answer" : "Beta answer", timestamp: "t0" }], active_run: null };
    },
    "chat.send": async (params) => {
      const { session_key } = params as { session_key: string };
      if (session_key === "s-1") await held.wait();
      return { session_key, run_id: session_key === "s-1" ? "run-a" : "run-b" };
    },
  });
  const app = await openChat(handlers);
  app.onPick(() => [{ name: "alpha.txt", type: "text/plain", data: new Uint8Array([65]) }]);
  await app.press("label:Attach files");
  await app.waitFor("alpha.txt");
  await app.type("label:Message", "Alpha");
  const submitted = app.press("Send");
  try {
    await held.started;
    expect(rpcCalls(app, "chat.send")).toBe(1);
    await app.press("label:Open chat Beta notes");
    await app.waitFor("Beta answer");
    await app.type("label:Message", "Beta");
    await app.press("Send");
    await app.waitFor("Stop");
    await app.type("label:Message", "Beta draft");
    expect(rpcParams(app, "chat.send").map((entry) => entry.session_key)).toEqual(["s-1", "s-2"]);
    expect(rpcParams(app, "chat.send")[1].attachments).toBe(undefined);
  } finally {
    held.resolve();
    await submitted;
  }
  await app.press("Stop");
  expect(rpcParams(app, "chat.abort").map((entry) => entry.run_id)).toEqual(["run-b"]);
  expect(app.value("label:Message")).toBe("Beta draft");
  expect(app.shows("alpha.txt")).toBe(false);
});

test("Chat activity isolates sends from a new draft with a late acknowledgement", async () => {
  const held = deferredReply<void>();
  const { handlers } = chatGateway({ "chat.send": async () => {
    await held.wait();
    return { session_key: "s-1", run_id: "run-a" };
  } });
  const app = await openPanel({ host: { handlers } });
  await openModuleTab(app, "Chat");
  await app.type("label:Message", "Alpha");
  const submitted = app.press("Send");
  try {
    await held.started;
    expect(rpcCalls(app, "chat.send")).toBe(1);
    await app.press("label:Open chat Release notes");
    await app.waitFor("Earlier answer");
    await app.press("label:Start new conversation");
    await app.type("label:Message", "Brand new");
  } finally {
    held.resolve();
    await submitted;
  }
  expect(app.value("label:Message")).toBe("Brand new");
  expect(app.shows("Where shall we start?")).toBe(true);
});

test("Chat activity isolates sends with an unknown response until dismissal", async () => {
  const { handlers } = chatGateway({
    "sessions.list": () => ({ sessions: [
      { key: "s-1", label: "Release notes" }, { key: "s-2", label: "Beta notes" },
    ], count: 2 }),
    "chat.history": (params) => ({ session_key: (params as { session_key: string }).session_key,
      messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }] }),
    "chat.send": () => ({ session_key: "s-2", run_id: "run-b" }),
  });
  const base = handlers["aleph.rpc"];
  const app = await openChat({ ...handlers, "aleph.rpc": async (call: { method: string; params: unknown }) =>
    call.method === "chat.send" && (call.params as { session_key?: string }).session_key === "s-1"
      ? { error: { code: -32090, message: "disconnected" } } : base(call) });
  await app.type("label:Message", "Alpha");
  await app.press("Send");
  await app.waitFor("label:Dismiss send notice");
  await app.press("label:Open chat Beta notes");
  expect(app.shows("label:Dismiss send notice")).toBe(false);
  await app.type("label:Message", "Beta");
  await app.press("Send");
  await app.waitFor("Stop");
  await app.press("label:Open chat Release notes");
  await app.waitFor("label:Dismiss send notice");
  await app.press("label:Dismiss send notice");
  expect(rpcParams(app, "chat.send").map(({ session_key }) => session_key)).toEqual(["s-1", "s-2"]);
});

test("Chat restores multiple session keyed drafts across remounts", async () => {
  const { handlers } = chatGateway({
    "sessions.list": () => ({ sessions: [
      { key: "s-1", label: "Release notes", message_count: 3 },
      { key: "s-2", label: "Beta notes", message_count: 2 },
    ], count: 2 }),
    "chat.history": (params) => {
      const session_key = (params as { session_key: string }).session_key;
      return { session_key, messages: session_key === "s-1" ? [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }] : [], active_run: null };
    },
  });
  const app = await openChat(handlers);
  const chooseFile = (name: string) => app.onPick(() => [{ name, type: "text/plain", data: new Uint8Array([65]) }]);
  chooseFile("alpha.txt");
  await app.type("label:Message", "Alpha draft");
  await app.press("label:Attach files");
  await app.waitFor("alpha.txt");
  await app.press("label:Open chat Beta notes");
  await app.waitFor("label:Message");
  chooseFile("beta.txt");
  await app.type("label:Message", "Beta draft");
  await app.press("label:Attach files");
  await app.waitFor("beta.txt");
  await app.press("label:Settings");
  await app.press("label:Settings");
  await app.waitFor("label:Open chat Release notes");
  await app.press("label:Open chat Release notes");
  expect(app.value("label:Message")).toBe("Alpha draft");
  expect(app.shows("alpha.txt")).toBe(true);
  expect(app.shows("beta.txt")).toBe(false);
  await app.press("label:Open chat Beta notes");
  expect(app.value("label:Message")).toBe("Beta draft");
  expect(app.shows("beta.txt")).toBe(true);
  expect(app.shows("alpha.txt")).toBe(false);
  await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
  await app.host.send("aleph.connection", CONNECTED);
  await app.waitFor("label:Message");
  expect(app.value("label:Message")).toBe("");
  expect(app.shows("beta.txt")).toBe(false);
  await app.press("label:Open chat Release notes");
  expect(app.shows("alpha.txt")).toBe(false);
});

test("inline filter keeps Chat scoped and preserves the selected conversation", async () => {
  const newer = "agent:main:main:shared-new";
  const older = "agent:main:main:shared-old";
  const fallback = "agent:main:main:topic-fallback";
  const other = "agent:other:main:shared-foreign-agent";
  const { handlers } = chatGateway({
    "sessions.list": () => ({ sessions: [
      { key: newer, agent_id: "main", topic: "Shared title", updated_at: 5 },
      { key: other, agent_id: "other", topic: "Shared foreign title", updated_at: 4 },
      { key: older, agent_id: "main", topic: "Shared title", updated_at: 3 },
      { key: fallback, agent_id: "main", updated_at: 2 },
      { key: "agent:main:main:chinese", agent_id: "main", topic: "校准中文", updated_at: 1 },
    ], count: 5 }),
    "chat.history": (params) => ({
      session_key: (params as { session_key: string }).session_key, messages: [], active_run: null,
    }),
  });
  const app = await openPanel({ storage: {}, host: { handlers }, clock: {}, reducedMotion: true });
  const filter = "label:Search conversations";
  await app.waitFor("label:Agent for new conversations: Main Agent");
  await app.waitFor(`label:Open chat ${fallback}`);
  const reads = rpcCalls(app, "sessions.list");
  await app.type(filter, "校准");
  await app.compose(filter, "zhongwen");
  await app.keyboard.press("escape");
  expect(app.value(filter)).toBe("校准");
  expect(app.shows("label:Open chat 校准中文")).toBe(true);
  expect(app.shows("label:Open chat Shared title")).toBe(false);
  await app.keyboard.press("enter");
  expect(rpcCalls(app, "chat.history")).toBe(0);
  await app.compose(filter, "");
  await app.type(filter, "中文");
  expect(app.shows("label:Open chat 校准中文")).toBe(true);
  await app.clear(filter);
  await app.type(filter, " SHARED ");
  await app.waitFor(`label:Open chat ${fallback}`, { state: "gone" });
  expect(app.shows("label:Open chat Shared foreign title")).toBe(false);
  expect(app.texts().filter((text) => text === "Shared title")).toHaveLength(2);
  expect(rpcCalls(app, "chat.history")).toBe(0);
  await app.submit(filter);
  await app.waitUntil(() => rpcParams(app, "chat.history").some((params) => params.session_key === newer));
  expect(rpcParams(app, "chat.history").some((params) => params.session_key === older)).toBe(false);
  expect(rpcCalls(app, "sessions.list")).toBe(reads);

  await app.clear(filter);
  await app.type(filter, "topic-fallback");
  await app.waitFor(`label:Open chat ${fallback}`);
  expect(app.shows("label:Open chat Shared title")).toBe(false);
  await app.clear(filter);
  await app.type(filter, "does not exist");
  await app.waitFor("No matching conversations");
  await app.keyboard.press("escape");
  await app.waitFor(`label:Open chat ${fallback}`);
  expect(app.shows("label:Open chat Shared title")).toBe(true);
  expect(rpcParams(app, "chat.history").some((params) => params.session_key === fallback)).toBe(false);
});

test("inline filter matches bilingual Settings groups and clears on Escape", async () => {
  const app = await openPanel({ host: { handlers: gateway() } });
  await app.press("label:Settings");
  const input = "label:Search settings";
  await app.type(input, "基础");
  await app.waitFor("label:Settings page: Appearance");
  expect(app.shows("label:Settings page: General")).toBe(true);
  expect(app.shows("label:Settings page: Security")).toBe(false);
  await app.keyboard.press("escape");
  await app.waitFor("label:Settings page: Security");
  await app.type(input, "appearance");
  await app.waitFor("label:Settings page: General", { state: "gone" });
  expect(app.shows("label:Settings page: Appearance")).toBe(true);
  await app.clear(input);
  await app.type(input, "does not exist");
  await app.waitFor("No matching settings");
  await app.keyboard.press("escape");
  await app.waitFor("label:Settings page: General");
});

test("inline filter matches tabs without changing the active route on wide Web", async () => {
  const app = await openPanel({ platform: "web", host: { handlers: gateway() } });
  await openModuleTab(app, "Notes");
  await app.waitFor("Loading Notes…");
  const filter = "label:Search tabs";
  await app.type(filter, "对话");
  expect(app.shows("label:Open Chat")).toBe(true);
  expect(app.shows("label:Open Dashboard")).toBe(false);
  expect(app.shows("Loading Notes…")).toBe(true);
  await app.keyboard.press("escape");
  await app.waitFor("label:Open Dashboard");
});

const outcomeA = { kind: "completed", result: { generation: "life", run_id: "run-a", seq: "19" } };
const outcomeB = { kind: "failed", result: { generation: "life", run_id: "run-b", seq: "25" } };

test("Chat activity badges show one localized state per background conversation", async () => {
  let unread = true;
  const { handlers } = chatGateway({
    "sessions.list": () => ({ sessions: [
      { key: "s-1", label: "Release notes", activity: { kind: "running" } },
      { key: "s-2", label: "Beta notes", activity: { kind: "waiting" } },
      { key: "s-3", label: "Gamma", activity: { kind: "queued" } },
      { key: "s-4", label: "Delta", activity: outcomeB },
      { key: "s-5", label: "Epsilon", activity: unread ? outcomeA : undefined },
      { key: "s-6", label: "Clean", last_run: { disposition: "clean" } },
    ], count: 6 }),
    "chat.history": (params) => ({ session_key: (params as { session_key: string }).session_key, messages: [] }),
  });
  const app = await openPanel({ storage: {}, host: { handlers }, reducedMotion: true });
  await app.setViewport(1440, 1000);
  await app.waitFor("label:Open chat Release notes");
  for (const label of ["Running", "Needs your input", "Queued", "Unread failure", "Unread completion"]) {
    await app.waitFor(`label:${label}`);
  }
  expect(app.shows("id:session-activity-s-6")).toBe(false);
  await app.press("label:Open chat Release notes");
  expect(app.shows("id:session-activity-s-1")).toBe(false);
  await app.press("label:Open chat Beta notes");
  await app.waitFor("id:session-activity-s-1");
  expect(app.shows("id:session-activity-s-2")).toBe(false);
  unread = false;
  const before = rpcCalls(app, "sessions.list");
  await app.host.send("aleph.event", { topic: "stream.session_receipt_changed", data: { session_key: "s-5" } });
  await app.waitFor("id:session-activity-s-5", { state: "gone" });
  expect(rpcCalls(app, "sessions.list")).toBe(before + 1);
  expect(rpcCalls(app, "sessions.acknowledge")).toBe(0);
});

test("Chat activity visible receipt requires foreground and measured result, once", async () => {
  const { handlers } = chatGateway({
    "chat.history": () => ({ session_key: "s-1", outcome: outcomeA, messages: [
      { role: "assistant", content: "Earlier answer", timestamp: "t0", run_id: "run-a" },
    ] }),
    "sessions.acknowledge": () => ({ changed: true }),
  });
  const app = await openPanel({ storage: {}, host: { handlers }, reducedMotion: true });
  await app.waitFor("label:Open chat Release notes");
  await app.setLifecycle("background");
  await app.press("label:Open chat Release notes");
  await app.waitFor("Earlier answer");
  await app.setLifecycle("inactive");
  await app.wait(80);
  expect(rpcCalls(app, "sessions.acknowledge")).toBe(0);
  await app.setLifecycle("active");
  await app.waitUntil(() => rpcCalls(app, "sessions.acknowledge") === 1);
  await app.setLifecycle("background");
  await app.setLifecycle("active");
  await app.wait(80);
  expect(rpcParams(app, "sessions.acknowledge")).toEqual([{ session_key: "s-1", result: outcomeA.result }]);
});

test("Chat activity visible receipt keeps offscreen and unmatched results unread", async () => {
  let match = false;
  const { handlers } = chatGateway({
    "chat.history": () => ({ session_key: "s-1", outcome: outcomeA, messages: [
      ...Array.from({ length: 65 }, (_, i) => ({ role: "user", content: `Previous ${i}`, timestamp: `m${i}` })),
      { role: "assistant", content: "Earlier answer", timestamp: "t0", run_id: match ? "run-a" : "old" },
    ] }),
    "sessions.acknowledge": () => ({ changed: true }),
  });
  const app = await openChat(handlers, { reducedMotion: true });
  await app.scroll("id:chat-transcript", -1600);
  await app.waitFor("Jump to bottom");
  match = true;
  await app.host.send("aleph.event", { topic: "connection.stale", data: { dropped: 1 } });
  await app.wait(100);
  expect(rpcCalls(app, "sessions.acknowledge")).toBe(0);
  await app.keyboard.press("ctrl+end");
  await app.waitUntil(() => rpcCalls(app, "sessions.acknowledge") === 1);
});

for (const result of [outcomeA, outcomeB]) test(`Chat activity confirms a bodyless ${result.kind} only when Core verifies it`, async () => {
  let confirmed = false;
  const { handlers } = chatGateway({
    "chat.history": () => ({ session_key: "s-1", outcome: result, outcome_without_reply: confirmed,
      messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0", run_id: "old" }] }),
    "sessions.acknowledge": () => ({ changed: true }),
  });
  const app = await openChat(handlers, { reducedMotion: true });
  await app.wait(80);
  expect(rpcCalls(app, "sessions.acknowledge")).toBe(0);
  confirmed = true;
  await app.host.send("aleph.event", { topic: "connection.stale", data: { dropped: 1 } });
  await app.waitFor(`id:chat-outcome-${result.kind}`);
  await app.waitUntil(() => rpcCalls(app, "sessions.acknowledge") === 1);
  expect(rpcParams(app, "sessions.acknowledge")).toEqual([{ session_key: "s-1", result: result.result }]);
});

test("Chat activity visible receipt retries a bodyless failure only after recovery", async () => {
  let reads = 0;
  let attempts = 0;
  const { handlers } = chatGateway({
    "chat.history": () => ++reads === 1 ? new FixtureRefusal("History denied") : {
      session_key: "s-1", outcome: outcomeB, outcome_without_reply: true, messages: [],
    },
    "sessions.acknowledge": () => ++attempts === 1 ? new FixtureRefusal("Temporarily offline") : { changed: true },
  });
  const app = await openPanel({ storage: {}, host: { handlers } });
  await app.waitFor("label:Open chat Release notes");
  await app.press("label:Open chat Release notes");
  await app.waitFor("History denied");
  expect(attempts).toBe(0);
  const recover = () => app.host.send("aleph.event", { topic: "connection.stale", data: { dropped: 1 } });
  await recover();
  await app.waitFor("id:chat-outcome-failed");
  await app.waitUntil(() => attempts === 1);
  await app.wait(100);
  expect(attempts).toBe(1);
  await recover();
  await app.waitUntil(() => attempts === 2);
  expect(rpcParams(app, "sessions.acknowledge")).toEqual(Array(2).fill({ session_key: "s-1", result: outcomeB.result }));
});

test("Chat activity visible receipt ignores obscured history and an old account", async () => {
  const held = deferredReply<void>();
  let old = false;
  const { handlers } = chatGateway({
    "chat.history": async () => {
      if (old) await held.wait();
      return { session_key: "s-1", outcome: outcomeA, messages: [
        { role: "assistant", content: "Earlier answer", timestamp: "t0", run_id: "run-a" },
      ] };
    },
    "sessions.acknowledge": () => ({ changed: true }),
  });
  const app = await openPanel({ storage: {}, host: { handlers } });
  await app.waitFor("label:Open chat Release notes");
  await app.host.send("aleph.chat.foreground", false);
  await app.press("label:Open chat Release notes");
  await app.waitFor("Earlier answer");
  await app.press("label:Context");
  await app.host.send("aleph.chat.foreground", true);
  await app.wait(100);
  expect(rpcCalls(app, "sessions.acknowledge")).toBe(0);
  old = true;
  const loading = app.host.send("aleph.event", { topic: "connection.stale", data: { dropped: 1 } });
  try {
    await held.started;
    expect(rpcCalls(app, "chat.history") >= 2).toBe(true);
    await app.host.send("aleph.connection", { ...CONNECTED, subject: "second-account" });
  } finally {
    held.resolve();
    await loading;
  }
  await app.wait(100);
  expect(rpcCalls(app, "sessions.acknowledge")).toBe(0);
  expect(app.shows("Earlier answer")).toBe(false);
});

test("Chat activity badges refresh on actionable changes and reject stale running sets", async () => {
  let kind = "queued";
  const { handlers } = chatGateway({
    "sessions.list": () => ({ sessions: [{ key: "s-1", label: "Release notes", activity: { kind } }] }),
    "gateway.metrics.run_concurrency": () => ({ running_seq: 2, running_sessions: ["s-1"],
      registrations: { "s-1": { run_id: "run-a", phase: "queued" } } }),
  });
  const app = await openPanel({ storage: {}, host: { handlers } });
  await app.waitFor("label:Queued");
  const push = (topic: string, data: object = { session_key: "s-1" }) => app.host.send("aleph.event", { topic, data });
  for (const [topic, next] of [["stream.ask_user", "waiting"], ["stream.clarification_ended", "running"],
    ["approval.requested", "waiting"], ["approval.resolved", "running"], ["approval.requested", "waiting"], ["approval.expired", "running"]]) {
    kind = next;
    await push(topic);
    await app.waitFor(next === "waiting" ? "label:Needs your input" : "label:Running");
  }
  kind = "queued";
  await push("stream.running_set_changed", { seq: 4, running: ["s-1"], registrations: { "s-1": { run_id: "run-b", phase: "queued" } } });
  await app.waitFor("label:Queued");
  const reads = rpcCalls(app, "sessions.list");
  await push("stream.running_set_changed", { seq: 3, running: [] });
  expect(rpcCalls(app, "sessions.list")).toBe(reads);
  expect(app.shows("1 active session")).toBe(true);
});

test("Chat sidebar displays the latest authorized running-session snapshot", async () => {
  let active = ["s-1"];
  let snapshotSequence = 7;
  const { handlers } = chatGateway({
    "gateway.metrics.run_concurrency": () => ({ running_seq: snapshotSequence, running_sessions: active }),
  });
  const app = await openPanel({ storage: {}, host: { handlers } });
  await app.setViewport(1440, 844);
  await app.waitFor("1 active session");
  expect(rpcCalls(app, "gateway.metrics.run_concurrency")).toBe(1);
  const push = (seq: number, running: string[]) => app.host.send("aleph.event", {
    topic: "stream.running_set_changed", data: { seq, running },
  });
  await push(8, ["s-1", "s-2"]);
  await app.waitFor("2 active sessions");
  await push(7, ["s-1"]);
  expect(app.shows("2 active sessions")).toBe(true);
  active = [];
  snapshotSequence = 9;
  await app.host.send("aleph.event", { topic: "connection.stale", data: { dropped: 1 } });
  await app.waitFor("0 active sessions");
  expect(rpcCalls(app, "gateway.metrics.run_concurrency")).toBe(2);
  await app.host.send("aleph.connection", { state: "disconnected" });
  expect(app.shows("0 active sessions")).toBe(false);
});

test("desktop team previews only enrich teams from the authorized directory", async () => {
  let subject = "Verify release";
  const { handlers } = chatGateway({
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release team" }, { id: "team-2", name: "Support team" }] }),
    "agents.teams": () => ({ teams: [
      { id: "team-1", members_preview: [{ id: "main", name: "Main Agent" }], last_message: "Release is ready" },
      { id: "foreign", last_message: "Outside the team directory" },
    ] }),
    "teams.chat.history": () => ({ items: [] }),
    "teams.chat.thread": () => ({ items: [
      { kind: "artifact", artifact_id: "release-notes", title: "Verified team handoff", agent_id: "main", content: "Completed checks" },
    ] }),
    "teams.list_tasks": () => ({ observation: { status: "snapshot", cursor: "release-cursor", truncated: false,
      tasks: [{ id: "release-task", subject, status: "pending" }] } }),
  });
  const app = await openPanel({ storage: {}, host: { handlers } });
  await app.waitFor("Release is ready");
  await app.waitFor("label:Support team");
  expect(app.texts()).not.toContain("Outside the team directory");
  expect(rpcParams(app, "agents.teams")).toEqual([{ agent_id: "main" }]);
  await app.press("label:Release team");
  await app.waitFor("label:Message team");
  expect(rpcParams(app, "teams.chat.history")).toEqual([{ team_id: "team-1" }]);
  await app.setViewport(1440, 844);
  await app.press("Team tasks");
  await app.waitFor("label:Open task Verify release");
  expect(app.shows("label:Message team")).toBe(true);
  expect(rpcParams(app, "teams.list_tasks")[0]).toEqual({ team_id: "team-1", observation: {} });
  expect(rpcCalls(app, "teams.chat.thread")).toBe(0);
  await app.type("label:Message team", "Keep this team draft");
  await app.press("label:Deliverables");
  await app.waitFor("Verified team handoff");
  expect(app.shows("label:Open task Verify release")).toBe(false);
  expect(rpcParams(app, "teams.chat.thread")).toEqual([{ team_id: "team-1" }]);
  expect(app.value("label:Message team")).toBe("Keep this team draft");
  await app.press("label:Tasks");
  await app.waitFor("label:Open task Verify release");
  await app.press("Team pages");
  await app.press("label:Overview");
  await app.press("label:Close team tasks");
  expect(app.shows("label:Open task Verify release")).toBe(false);
  subject = "Publish release";
  await app.host.send("aleph.event", { topic: "team.team-1.task.updated", data: {} });
  await app.waitFor("label:Show task status for Publish release");
  await app.press("label:Show task status for Publish release");
  await app.waitFor("Back to tasks");
  expect(rpcParams(app, "teams.list_tasks").every(({ team_id }) => team_id === "team-1")).toBe(true);
});

test("Chat sidebar keeps an unread team message until history loads successfully", async () => {
  let failed = true;
  const { handlers } = chatGateway({
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release team" }] }),
    "teams.chat.history": () => failed ? new FixtureRefusal("Team history unavailable") : { items: [] },
  });
  const app = await openPanel({ storage: {}, host: { handlers } });
  await app.waitFor("label:Release team");
  const unread = "id:unread-team-team-1";
  const notify = () => app.host.send("aleph.event", { topic: "team.team-1.message", data: {} });
  await notify();
  await app.waitFor(unread);
  await app.press("label:Release team");
  await app.waitFor("Team history unavailable");
  expect(app.shows(unread)).toBe(true);
  failed = false;
  await notify();
  await app.waitFor("No team messages yet");
  await app.waitFor(unread, { state: "gone" });
});

test("team mentions match authorized member names and complete by keyboard", async () => {
  const { handlers } = chatGateway({
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release team" }] }),
    "teams.chat.history": () => ({ items: [] }),
    "teams.get": () => ({ team: { id: "team-1" }, members: [{ agent_id: "quality" }] }),
    "agents.list": () => ({ agents: [
      { id: "main", name: "Main Agent" }, { id: "quality", name: "Release reviewer" },
      { id: "external", name: "Unrelated reviewer" },
    ] }),
  });
  const app = await openPanel({ storage: {}, host: { handlers } });
  await app.waitFor("label:Release team");
  await app.press("label:Release team");
  const input = "label:Message team";
  await app.type(input, "Please @review");
  await app.waitFor("label:Mention Release reviewer (@quality)");
  expect(app.shows("label:Mention Unrelated reviewer (@external)")).toBe(false);
  await app.keyboard.press("down");
  await app.keyboard.press("enter");
  expect(app.value(input)).toBe("Please @quality ");
  expect(rpcCalls(app, "teams.chat.send")).toBe(0);
});

test("workflow_command_roundtrip discovers the template command and echoes the receipt only on retry", async () => {
  const text = "/workflow run MixedCase  原文  ";
  let settled = false;
  const { handlers } = chatGateway({
    "commands.list": () => ({ commands: [{ name: "workflow", hint: "Workflow", is_namespace: false }] }),
    "chat.send": () => ({ session_key: "s-1", run_id: "r-1", message_id: "opaque.receipt" }),
    "chat.history": () => ({ session_key: "s-1", active_run: null, messages: settled ? [
      { role: "user", content: text, timestamp: "t0", run_id: "r-1" },
      { role: "assistant", content: "Step check · attempt 1 · child c1 · execution complete · archive pending", timestamp: "t1", run_id: "r-1" },
    ] : [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }] }),
  });
  const app = await openChat(handlers);
  await app.setViewport(1280, 800);
  await app.type("label:Message", "/workf");
  await app.waitFor("label:/workflow run");
  const command = app.layout("label:/workflow run")!;
  expect(command.clipped).toBe(false);
  expect(command.x >= 0 && command.x + command.width <= 1280).toBe(true);
  await app.press("label:/workflow run");
  await app.type("label:Message", "MixedCase  原文  ");
  await app.setViewport(390, 600);
  expect(app.value("label:Message")).toBe(text);
  const input = app.layout("label:Message")!;
  expect(input.clipped).toBe(false);
  expect(input.width).toBeGreaterThan(160);
  const send = app.layout("label:Send")!;
  expect(send.clipped).toBe(false);
  expect(send.x >= 0 && send.x + send.width <= 390).toBe(true);
  expect(send.y >= input.y + input.height && send.y + send.height <= 600).toBe(true);
  expect(rpcCalls(app, "chat.send")).toBe(0);
  await app.press("Send");
  settled = true;
  await app.host.send("aleph.event", { topic: "stream.run_complete", data: { type: "run_complete", run_id: "r-1" } });
  await app.waitFor("Step check · attempt 1 · child c1 · execution complete · archive pending");
  await app.press("label:Retry last prompt");
  const calls = rpcParams(app, "chat.send");
  expect(calls.map(params => params.message)).toEqual([text, text]);
  expect(calls[0].retry_message_id).toBe(undefined);
  expect(calls[1].retry_message_id).toBe("opaque.receipt");
  for (const call of calls) {
    expect(call.team_id).toBe(undefined);
    expect(call.workflow).toBe(undefined);
  }
});

test("desktop slash suggestions refresh the selected agent's command catalogue", async () => {
  let noteCommand = "find";
  const { handlers } = chatGateway({
    "agents.list": () => ({ agents: [{ id: "main", name: "Main Agent" }, { id: "work", name: "Work Agent" }], default_id: "main" }),
    "commands.list": () => ({ commands: [{ name: "notes", is_namespace: true, hint: "Notes", children: [
      { name: noteCommand, hint: "Find notes", param_hint: "<query>" },
    ] }] }),
  });
  const app = await openPanel({ storage: {}, host: { handlers } });
  await app.waitFor("label:Agent for new conversations: Main Agent");
  await app.press("label:Agent for new conversations: Main Agent");
  await app.press("Work Agent");
  await app.type("label:Message", "/no");
  await app.waitFor("label:/notes find");
  await app.clear("label:Message");
  noteCommand = "lookup";
  await app.type("label:Message", "/no");
  await app.press("label:/notes lookup");
  await app.type("label:Message", "release");
  expect(rpcParams(app, "commands.list").slice(0, 2)).toEqual([
    { interface: "panel", agent_id: "work" }, { interface: "panel", agent_id: "work" },
  ]);
  expect(rpcParams(app, "chat.send")).toHaveLength(0);
  await app.submit("label:Message");
  expect(rpcParams(app, "chat.send").map(({ agent_id, message }) => [agent_id, message]))
    .toEqual([["work", "/notes lookup release"]]);
});

async function checkModeAlias(command: string, id: string, label: string) {
  let mode: string | null = "work";
  const ids = ["chat", "work", "code", "design", "research", "trade"];
  const { handlers } = chatGateway({
    "commands.list": () => ({ commands: coreModeCommands(...ids) }),
    "config.get_tool_permissions": () => ({ mode: "work", modes: ids.map((id) => ({ id })) }),
    "chat.history": () => ({ session_key: "s-1", messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }],
      session: { mode } }),
    "sessions.patch": (params) => {
      mode = (params as { metadata: { session_mode: string | null } }).metadata.session_mode;
      return { session_key: "s-1", updated: true };
    },
  });
  const app = await openChat(handlers);
  await app.type("label:Message", command);
  await app.submit("label:Message");
  await app.waitFor(`Mode · ${label}`);
  await app.type("label:Message", "/mode default");
  await app.submit("label:Message");
  await app.waitFor("Mode · Default");
  expect(rpcParams(app, "sessions.patch")).toEqual([
    { session_key: "s-1", metadata: { session_mode: id } },
    { session_key: "s-1", metadata: { session_mode: null } },
  ]);
  expect(rpcParams(app, "chat.send")).toHaveLength(0);
  expect(rpcParams(app, "workbench.create")).toHaveLength(0);
  expect(rpcParams(app, "workbench.trade")).toHaveLength(0);
  await app.type("label:Message", "/mode");
  await app.submit("label:Message");
  await app.waitFor("Mode: Work. Modes: Chat, Work, Code, Design, Research, Trade (simulation). Use /mode <id> or /mode default.");
  expect(rpcParams(app, "sessions.patch")).toHaveLength(2);
}

test("Chat Design mode aliases persist and reset without sending a model turn", async () => {
  await checkModeAlias("/design", "design", "Design");
});

test("Chat Trade mode aliases persist and reset without sending a model turn", async () => {
  await checkModeAlias("/trade", "trade", "Trade (simulation)");
  await checkModeAlias("/mode trade", "trade", "Trade (simulation)");
});

function researchSnapshot(revision = "1") {
  return {
    session_key: "s-1", study_id: "study", run_id: "r-1", revision,
    state: "awaiting_approval", brief: "Compare runtimes", reason: null,
    questions: [{ id: "q1", text: "Which is faster?" }],
    sources: [{ id: "s1", locator: "file:times", title: "Measurements", excerpt: "Measured 19 ms", digest: "digest",
      lead_only: false, private: true, excluded: false }],
    findings: [{ id: "f1", question_id: "q1", text: "Small difference", kind: "disputed", stale: true,
      dependencies: ["s1"], counterevidence: ["s1"] }],
    decisions: [{ id: "d1", kind: "query", detail: "runtime stats", destination: "Example Search", status: "pending" },
      { id: "d2", kind: "experiment", detail: "Run benchmark in sandbox", destination: "/work", status: "pending" }],
    reports: [{ id: "report", title: "Performance", content: "Original private report", private: true, stale: false }],
    budget: { queries: 3, fetches: 2, experiments: 0 },
  };
}

function researchGateway(mode: string, answers: Answers = {}, active: string | null = "r-1") {
  return gateway({
    "chat.history": () => ({ session_key: "s-1", active_run: active,
      messages: [{ role: "assistant", content: "Earlier answer", run_id: active ? "prior" : "r-1" }],
      session: { mode, mode_route: { run_id: "r-1", mode: "research", reason: "model" } } }),
    "research.list": () => ({ items: [researchSnapshot()] }),
    "research.get": () => researchSnapshot(),
    ...answers,
  });
}

test("Research auto selection rejects a higher revision from a different live run", async () => {
  const app = await openChat(researchGateway("research", {
    "research.get": () => ({ ...researchSnapshot("2"), run_id: "r-2" }),
  }));
  await app.waitFor("Research changed. Refresh to review it.");
  expect(app.shows("Approve query")).toBe(false);
});

test("Research history resumes a partial report and accepts a notified run change without restoring a late response", async () => {
  let study = { ...researchSnapshot(), state: "partial", decisions: [] };
  const held = deferredReply<void>();
  const app = await openChat(researchGateway("auto", {
    "research.get": () => study,
    "research.update": async () => {
      await held.wait();
      return { ...researchSnapshot("2"), state: "running" };
    },
  }, null));
  await app.waitFor("Last turn Research");
  await app.press("label:Open workspace");
  await app.press("label:Workspace views >> Research");
  await app.press("Compare runtimes");
  await app.waitFor("Partial");
  await app.waitFor("Resume research");
  const resume = app.press("Resume research");
  await held.started;
  study = { ...study, revision: "3", run_id: "r-2", state: "running" };
  const notified = app.host.send("aleph.event", { topic: "research.changed",
    data: { session_key: "s-1", study_id: "study", revision: "3" } });
  try {
    await waitForView("resumed run before old command reply", () => app.shows("Revision 3"));
  } finally {
    held.resolve();
    await Promise.all([resume, notified]);
  }
  expect(app.shows("Revision 3")).toBe(true);
  expect(app.shows("Approve query")).toBe(false);
  expect(rpcParams(app, "research.update")[0].action).toEqual({ kind: "resume" });
});

test("Research opens cited findings and keeps closed studies and stale reports read-only", async () => {
  const initial = researchSnapshot();
  let state = "stopped";
  const app = await openChat(researchGateway("research", {
    "research.get": () => ({ ...initial, state, reports: [{ ...initial.reports[0], stale: true }],
      findings: [...initial.findings, { ...initial.findings[0], id: "f2", text: "Summary", dependencies: ["f1"] }] }),
  }));
  await app.waitFor("Which is faster?");
  expect(app.shows("Edit question")).toBe(false);
  expect(app.shows("Add question")).toBe(false);
  expect(app.shows("Approve query")).toBe(false);
  await app.press("label:Research sections >> Findings");
  await app.press("label:Evidence · Small difference");
  await app.waitFor("All findings");
  expect(app.shows("Summary")).toBe(false);
  await app.press("label:Evidence · Measurements");
  await app.waitFor("Measured 19 ms");
  expect(app.shows("Exclude source")).toBe(false);
  expect(app.shows("Add source")).toBe(false);
  await app.press("label:Research sections >> Findings");
  await app.press("Performance");
  await app.waitFor("Original private report");
  expect(app.shows("Export report")).toBe(false);
  state = "failed";
  await app.press("Refresh research");
  await app.waitFor("Failed");
  await app.press("label:Research sections >> Questions");
  expect(app.shows("Remove question")).toBe(false);
  expect(rpcParams(app, "research.update")).toHaveLength(0);
});

test("Research batch consent includes only pending queries and blocks unsaved edits", async () => {
  const initial = researchSnapshot();
  const app = await openChat(researchGateway("research", {
    "research.get": () => ({ ...initial, decisions: [...initial.decisions, { ...initial.decisions[0], id: "d3", detail: "second" }] }),
    "research.update": () => ({ ...initial, revision: "2" }),
  }));
  await app.waitFor("Approve all queries");
  await app.clear("label:Edit query >> nth=0");
  expect(app.shows("Approve all queries")).toBe(false);
  await app.type("label:Edit query >> nth=0", "runtime stats");
  await app.waitFor("Approve all queries");
  await app.press("Approve all queries");
  await app.waitFor("Revision 2");
  expect(rpcParams(app, "research.update").map(p => p.action)).toEqual([
    { kind: "decide_queries", ids: ["d1", "d3"], approve: true },
  ]);
});

test("Research sends scope separately and requires confirmation after editing an outbound query", async () => {
  const initial = researchSnapshot();
  let revision = 1;
  const app = await openChat(researchGateway("research", {
    "research.get": () => ({ ...initial, source_scope: { local_only: false, domains: ["old.org"] } }),
    "research.update": () => ({ ...initial, revision: String(++revision), source_scope: { local_only: true, domains: ["one.org", "two.org"] },
      decisions: [{ ...initial.decisions[0], detail: revision > 2 ? "public stats" : "runtime stats" }] }),
  }));
  await app.waitFor("Which is faster?");
  await app.press("label:Research sections >> Sources");
  await app.waitFor("old.org");
  await app.clear("label:Allowed domains");
  await app.type("label:Allowed domains", "one.org, two.org");
  await app.press("Local only");
  await app.press("Save source scope");
  await app.waitFor("Revision 2");
  await app.press("label:Research sections >> Questions");
  await app.clear("label:Edit query");
  await app.type("label:Edit query", "public stats");
  expect(app.shows("Approve query")).toBe(false);
  await app.press("Save query");
  await app.waitFor("Revision 3");
  expect(rpcParams(app, "research.update")).toHaveLength(2);
  await app.press("Approve query");
  await app.waitFor("Revision 4");
  expect(rpcParams(app, "research.update").map(p => p.action)).toEqual([
    { kind: "set_scope", local_only: true, domains: ["one.org", "two.org"] },
    { kind: "edit_query", id: "d1", terms: "public stats" },
    { kind: "decide_query", id: "d1", approve: true },
  ]);
});

test("Research auto routing follows only the live run and respects workspace dismissal", async () => {
  const app = await openChat(researchGateway("auto"), { clock: {}, reducedMotion: true });
  await app.waitFor("Which is faster?");
  await app.press("label:Close research");
  await app.host.send("aleph.event", { topic: "research.changed", data: { session_key: "s-1", study_id: "study", revision: "4" } });
  expect(app.shows("Which is faster?")).toBe(false);
  await app.clock!.runFor(100);
  await app.keyboard.press("enter");
  await app.waitFor("Which is faster?");
  await app.press("label:Workspace views >> Canvas");
  await app.host.send("aleph.event", { topic: "research.changed", data: { session_key: "s-1", study_id: "study", revision: "5" } });
  expect(app.shows("Which is faster?")).toBe(false);
});

test("Research follows the new live study after chat recovers a different run", async () => {
  const first = researchSnapshot();
  const next = { ...first, study_id: "second", run_id: "r-2", brief: "Second research" };
  let active = first;
  const app = await openChat(researchGateway("research", {
    "chat.history": () => ({ session_key: first.session_key, active_run: active.run_id, session: { mode: "research" },
      messages: [{ role: "assistant", content: "Earlier answer", run_id: active === first ? "old" : first.run_id }] }),
    "research.list": () => ({ items: [next, first] }),
    "research.get": params => (params as { study_id: string }).study_id === first.study_id ? first : next,
  }));
  await app.waitFor(first.brief);
  active = next;
  await app.host.send("aleph.event", { topic: "connection.stale", data: { dropped: 1 } });
  await app.waitFor(next.brief);
  expect(app.shows(first.brief)).toBe(false);
});

test("workspace opens decimal research revisions without rounding", async () => {
  const study = researchSnapshot("9007199254740993");
  const app = await openChat(researchGateway("research", {
    "research.list": () => ({ items: [study] }), "research.get": () => study,
  }));
  await app.waitFor("Revision 9007199254740993");
  await app.press("label:Close research");
  await app.press("label:Open workspace");
  await app.waitFor("Revision 9007199254740993");
});

test("Research history is explicit even if the last run routed to research", async () => {
  const app = await openChat(researchGateway("auto", {}, null));
  await app.waitFor("Last turn Research");
  expect(app.shows("Which is faster?")).toBe(false);
  expect(rpcParams(app, "research.list")).toHaveLength(0);
  await app.press("label:Open workspace");
  await app.press("label:Workspace views >> Research");
  await app.waitFor("Compare runtimes");
  expect(app.shows("Which is faster?")).toBe(false);
  await app.press("Compare runtimes");
  await app.waitFor("Which is faster?");
  await app.setViewport(390, 844);
  await app.press("label:Research sections >> Findings");
  await app.waitFor("Small difference");
  await app.press("label:Counterevidence · Measurements");
  await app.waitFor("Measured 19 ms");
  expect(rpcParams(app, "research.update")).toHaveLength(0);
});

test("Research refreshes gaps, ignores unrelated notifications and preserves edits across conflict", async () => {
  let revision = "1";
  const app = await openChat(researchGateway("research", {
    "research.get": () => researchSnapshot(revision),
    "research.update": () => { revision = "8"; return new FixtureRefusal("revision conflict"); },
  }));
  await app.waitFor("Which is faster?");
  await app.type("label:New question", "Why the difference?");
  const before = rpcParams(app, "research.get").length;
  const notify = (session_key: string) => app.host.send("aleph.event", { topic: "research.changed",
    data: { session_key, study_id: "study", revision: "7" } });
  await notify("other");
  expect(rpcParams(app, "research.get")).toHaveLength(before);
  revision = "7";
  await notify("s-1");
  await app.waitFor("Revision 7");
  await app.press("Add question");
  await app.waitFor("Revision 8");
  expect(app.shows("Why the difference?")).toBe(true);
  const [params] = rpcParams(app, "research.update");
  expect(params.expected_revision).toBe("7");
  expect(params.action).toEqual({ kind: "add_question", text: "Why the difference?" });
  expect(typeof params.command_id).toBe("string");
});

test("Research keeps drafts across same-user reconnect but requires a fresh authorized read", async () => {
  let allowed = true;
  const app = await openChat(researchGateway("research", {
    "research.get": () => allowed ? researchSnapshot("2") : new FixtureRefusal("Permission denied"),
    "research.list": () => allowed ? { items: [researchSnapshot()] } : new FixtureRefusal("Permission denied"),
  }));
  await app.waitFor("Which is faster?");
  await app.type("label:New question", "Resume this edit");
  await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
  allowed = false;
  await app.host.send("aleph.connection", CONNECTED);
  await app.waitFor("Earlier answer");
  if (!app.shows("label:Close research")) {
    await app.press("label:Open workspace");
    await app.press("label:Workspace views >> Research");
  }
  await app.waitFor("Permission denied");
  expect(app.shows("Resume this edit")).toBe(false);
  expect(app.shows("Which is faster?")).toBe(false);
  allowed = true;
  await app.press("Refresh research");
  await app.waitFor("Resume this edit");
});

test("Research does not select another run and renders an empty list", async () => {
  let items = [{ ...researchSnapshot(), run_id: "old" }];
  const app = await openChat(researchGateway("research", { "research.list": () => ({ items }) }));
  await app.waitUntil(() => rpcParams(app, "research.list").length > 0);
  expect(app.shows("Which is faster?")).toBe(false);
  items = [];
  await app.press("label:Open workspace");
  await app.press("label:Workspace views >> Research");
  await app.waitFor("No research in this conversation yet.");
});

test("Research pauses on the first question edit and waits for settlement before saving", async () => {
  let study = { ...researchSnapshot(), state: "running", decisions: [] };
  const app = await openChat(researchGateway("research", {
    "research.get": () => study,
    "research.update": params => {
      const { action } = params as { action: { kind: string } };
      study = { ...study, revision: String(Number(study.revision) + 1), state: action.kind === "pause" ? "pausing" : "paused" };
      return study;
    },
  }));
  await app.waitFor("Which is faster?");
  await app.clear("label:Edit question");
  expect(rpcParams(app, "research.update").map(p => p.action)).toEqual([{ kind: "pause" }]);
  await app.waitFor("Pausing");
  await app.type("label:Edit question", "Which is cheaper?");
  expect(app.enabled("Save question")).toBe(false);
  await app.submit("label:Edit question");
  expect(rpcParams(app, "research.update")).toHaveLength(1);
  study = { ...study, revision: "3", state: "paused" };
  await app.host.send("aleph.event", { topic: "research.changed", data: { session_key: "s-1", study_id: "study", revision: "3" } });
  await app.waitFor("Revision 3");
  await app.press("Save question");
  await app.waitFor("Revision 4");
  expect(app.shows("Resume research")).toBe(true);
  const updates = rpcParams(app, "research.update");
  expect(updates.map(p => p.expected_revision)).toEqual(["1", "3"]);
  expect(updates.map(p => p.action)).toEqual([
    { kind: "pause" }, { kind: "edit_question", id: "q1", text: "Which is cheaper?" },
  ]);
});

test("Research retries a conflicted draft pause on the same active run", async () => {
  const running = { ...researchSnapshot(), state: "running", decisions: [] };
  let revision = "1";
  const app = await openChat(researchGateway("research", {
    "research.get": () => ({ ...running, revision }),
    "research.update": () => {
      if (revision === "1") {
        revision = "2";
        throw new Error("revision conflict: 2");
      }
      return { ...running, revision: "3", state: "paused" };
    },
  }));
  await app.waitFor("Which is faster?");
  await app.type("label:New question", "Keep this draft");
  await app.waitFor("Revision 3");
  const updates = rpcParams(app, "research.update");
  expect(updates.map(p => p.expected_revision)).toEqual(["1", "2"]);
  expect(updates.map(p => p.action)).toEqual([{ kind: "pause" }, { kind: "pause" }]);
  expect(app.shows("Keep this draft")).toBe(true);
});

test("Research pauses with the refreshed revision when typing overlaps a notification", async () => {
  const running = { ...researchSnapshot(), state: "running", decisions: [] };
  const held = deferredReply<void>();
  let refresh = false;
  const app = await openChat(researchGateway("research", {
    "research.get": async () => {
      if (!refresh) return running;
      await held.wait();
      return { ...running, revision: "2" };
    },
    "research.update": () => ({ ...running, revision: "3", state: "paused" }),
  }));
  await app.waitFor("Which is faster?");
  refresh = true;
  const notification = app.host.send("aleph.event", { topic: "research.changed", data: { session_key: "s-1", study_id: "study", revision: "2" } });
  await held.started;
  const edit = app.type("label:New question", "During refresh");
  try {
    await waitForView("draft during refresh", () => app.shows("During refresh"));
    expect(rpcParams(app, "research.update")).toHaveLength(0);
  } finally {
    held.resolve();
    await Promise.all([notification, edit]);
  }
  await app.waitFor("Revision 3");
  const updates = rpcParams(app, "research.update");
  expect(updates.map(p => p.action)).toEqual([{ kind: "pause" }]);
  expect(updates[0].expected_revision).toBe("2");
  expect(app.shows("During refresh")).toBe(true);
});

test("Research keeps domain input editable during pause and saves scope only after settlement", async () => {
  const held = deferredReply<void>();
  const study = { ...researchSnapshot(), state: "running", decisions: [] };
  const app = await openChat(researchGateway("research", {
    "research.get": () => study,
    "research.update": async params => {
      const { action } = params as { action: { kind: string } };
      if (action.kind === "pause") await held.wait();
      return { ...study, revision: action.kind === "pause" ? "2" : "3", state: "paused" };
    },
  }));
  await app.waitFor("Which is faster?");
  await app.press("label:Research sections >> Sources");
  const input = "label:Allowed domains";
  const typing = app.type(input, "one");
  await held.started;
  try {
    expect(app.enabled(input)).toBe(true);
    expect(app.enabled("Save source scope")).toBe(false);
  } finally {
    held.resolve();
    await typing;
  }
  await app.waitFor("Revision 2");
  await app.type(input, ".org");
  await app.press("Local only");
  await app.press("Save source scope");
  await app.waitFor("Revision 3");
  const updates = rpcParams(app, "research.update");
  expect(updates.map(p => p.action)).toEqual([{ kind: "pause" }, { kind: "set_scope", local_only: true, domains: ["one.org"] }]);
  expect(updates.map(p => p.expected_revision)).toEqual(["1", "2"]);
});

for (const field of ["Local only", "Allowed domains", "Source location", "New question"]) {
  test(`Research pauses on first edit of ${field} and refuses to save after a pause conflict`, async () => {
    let revision = "1";
    const app = await openChat(researchGateway("research", {
      "research.get": () => ({ ...researchSnapshot(revision), state: "running", decisions: [] }),
      "research.update": () => { revision = "2"; return new FixtureRefusal("revision conflict"); },
    }));
    await app.waitFor("Which is faster?");
    if (field !== "New question") {
      await app.press("label:Research sections >> Sources");
      await app.type("label:Filter sources", "Measure");
      expect(rpcParams(app, "research.update")).toHaveLength(0);
    }
    if (field === "Local only") await app.press(field);
    else await app.type(`label:${field}`, "a");
    await app.waitFor("Revision 2");
    const updates = rpcParams(app, "research.update");
    expect(updates.map(p => p.action)).toEqual([{ kind: "pause" }, { kind: "pause" }]);
    expect(updates.map(p => p.expected_revision)).toEqual(["1", "2"]);
    expect(app.enabled(field === "New question" ? "Add question" : field === "Source location" ? "Add source" : "Save source scope")).toBe(false);
  });
}

test("Research sends edits and controls with the latest Core revision and no implicit resume", async () => {
  let study = { ...researchSnapshot(), state: "running" };
  const app = await openChat(researchGateway("research", {
    "research.get": () => study,
    "research.update": params => {
      const { action } = params as { action: { kind: string; text?: string } };
      study = { ...study, revision: String(Number(study.revision) + 1),
        state: action.kind === "resume" ? "running" : action.kind === "stop" ? "stopped" : "paused" };
      if (action.kind === "edit_question") study.questions = [{ id: "q1", text: action.text! }];
      if (action.kind === "remove_question") study.questions = [];
      if (action.kind === "exclude_source" || action.kind === "restore_source") {
        study.sources = [{ ...study.sources[0], excluded: action.kind === "exclude_source" }];
      }
      return study;
    },
  }));
  await app.waitFor("Which is faster?");
  const command = async (label: string, revision: number) => {
    await app.press(label);
    await app.waitFor(`Revision ${revision}`);
  };
  await command("Pause research", 2);
  await app.clear("label:Edit question");
  await app.type("label:Edit question", "Which is cheaper?");
  await command("Save question", 3);
  await command("Remove question", 4);
  await app.press("label:Research sections >> Sources");
  await app.type("label:Filter sources", "zzz");
  await app.waitFor("No matching sources");
  await app.clear("label:Filter sources");
  await command("Exclude source", 5);
  await command("Restore source", 6);
  await app.type("label:Source location", "file:prices");
  await command("Add source", 7);
  await command("Resume research", 8);
  await command("Stop research", 9);
  expect(app.shows("Resume research")).toBe(false);
  const updates = rpcParams(app, "research.update");
  expect(updates.map(p => p.action)).toEqual([
    { kind: "pause" }, { kind: "edit_question", id: "q1", text: "Which is cheaper?" }, { kind: "remove_question", id: "q1" },
    { kind: "exclude_source", id: "s1" }, { kind: "restore_source", id: "s1" }, { kind: "add_source", locator: "file:prices" },
    { kind: "resume" }, { kind: "stop" },
  ]);
  expect(updates.map(p => p.expected_revision)).toEqual(["1", "2", "3", "4", "5", "6", "7", "8"]);
  expect(new Set(updates.map(p => p.command_id)).size).toBe(8);
});

test("Research never allows a decision against a snapshot behind the notified revision", async () => {
  let revision = "1";
  const app = await openChat(researchGateway("research", { "research.get": () => researchSnapshot(revision) }));
  await app.waitFor("Revision 1");
  revision = "3";
  await app.host.send("aleph.event", { topic: "research.changed", data: { session_key: "s-1", study_id: "study", revision: "9" } });
  await app.waitFor("Research changed. Refresh to review it.");
  expect(app.shows("Approve experiment")).toBe(false);
  revision = "9";
  await app.press("Refresh research");
  await app.waitFor("Revision 9");
  expect(app.shows("Approve experiment")).toBe(true);
});

test("Research rejects a late foreign snapshot and never saves a denied report", async () => {
  let foreign = false;
  const saves: unknown[] = [];
  const handlers = researchGateway("research", {
    "research.get": () => foreign ? { ...researchSnapshot(), session_key: "s-2", brief: "Foreign research" } : researchSnapshot(),
    "research.update": () => new FixtureRefusal("Export refused"),
  });
  const exportHandlers = { ...handlers, "aleph.saveMemoryExport": (params: unknown) => { saves.push(params); return { ok: true }; } };
  const app = await openChat(exportHandlers);
  await app.waitFor("Which is faster?");
  await app.press("label:Research sections >> Findings");
  await app.press("Performance");
  await app.press("Export report");
  await app.waitFor("Export refused");
  expect(saves).toHaveLength(0);
  foreign = true;
  await app.host.send("aleph.event", { topic: "connection.stale", data: {} });
  await app.waitFor("Research changed. Refresh to review it.");
  expect(app.shows("Foreign research")).toBe(false);
});

test("Research decisions are explicit and separate export uses only Core-authorized content", async () => {
  const saves: unknown[] = [];
  let revision = 1;
  const handlers = researchGateway("research", {
    "research.update": (params) => (params as { action: { kind: string } }).action.kind === "export_report"
      ? { filename: "report.md", content: "Authorized copy" } : researchSnapshot(String(++revision)),
  });
  const exportHandlers = { ...handlers, "aleph.saveMemoryExport": (params: unknown) => { saves.push(params); return { ok: true }; } };
  const app = await openChat(exportHandlers);
  await app.waitFor("runtime stats");
  expect(app.shows("Example Search")).toBe(true);
  expect(app.shows("Run benchmark in sandbox")).toBe(true);
  await app.press("Deny query");
  await app.waitFor("Revision 2");
  await app.press("Approve experiment");
  await app.waitFor("Revision 3");
  await app.press("label:Research sections >> Findings");
  await app.press("Performance");
  await app.waitFor("Original private report");
  expect(saves).toHaveLength(0);
  await app.press("Export report");
  await app.waitUntil(() => saves.length === 1);
  expect(saves).toEqual([{ content: "Authorized copy", format: "markdown" }]);
  expect(rpcParams(app, "research.update").map(p => p.action)).toEqual([
    { kind: "decide_query", id: "d1", approve: false }, { kind: "confirm_experiment", id: "d2", approve: true },
    { kind: "export_report", id: "report" },
  ]);
});

test("Chat keeps Auto selected across routing, completion and reset", async () => {
  const ids = ["auto", "work", "code", "chat"];
  let mode: string | null = "work";
  let active: string | null = null;
  let route = { run_id: "prior", mode: "code", reason: "model" };
  const messages = [{ role: "assistant", content: "Earlier answer", run_id: "prior" }];
  const { handlers } = chatGateway({
    "commands.list": () => ({ commands: coreModeCommands(...ids) }),
    "config.get_tool_permissions": () => ({ mode: "auto", modes: ids.map(id => ({ id })) }),
    "chat.history": () => ({ session_key: "s-1", active_run: active, session: { mode, mode_route: route }, messages }),
    "sessions.patch": (params) => {
      mode = (params as { metadata: { session_mode: string | null } }).metadata.session_mode;
      return { session_key: "s-1", updated: true };
    },
    "chat.send": () => {
      active = "r-1";
      messages.push({ role: "user", content: "Continue", run_id: active });
      return { run_id: active, session_key: "s-1", streaming: true };
    },
  });
  const app = await openChat(handlers);
  await app.waitFor("Mode · Work");
  expect(app.shows("Last turn Code")).toBe(false);
  await app.type("label:Message", "/auto");
  await app.submit("label:Message");
  await app.waitFor("Mode · Auto");
  await app.waitFor("Last turn Code");
  await app.type("label:Message", "Continue");
  await app.submit("label:Message");
  await app.waitFor("label:Stop");
  expect(rpcParams(app, "chat.send")[0].mode).toBe(undefined);
  expect(app.shows("Last turn Code")).toBe(false);
  expect(app.shows("This turn Code")).toBe(false);
  route = { run_id: "r-1", mode: "chat", reason: "timeout" };
  await app.host.send("aleph.event", { topic: "stream.session_updated",
    data: { type: "session_updated", session_key: "s-1", origin_run_id: "r-1" } });
  await app.waitFor("This turn Chat · Routing timed out");
  messages.push({ role: "assistant", content: "Done", run_id: "r-1" });
  active = null;
  await app.host.send("aleph.event", { topic: "stream.run_complete", data: { type: "run_complete", run_id: "r-1" } });
  await app.waitFor("Last turn Chat · Routing timed out");
  await app.waitFor("Done");
  await app.type("label:Message", "/mode default");
  await app.submit("label:Message");
  await app.waitUntil(() => app.value("label:Message") === "");
  await app.waitFor("Mode · Auto");
  await app.waitFor("Last turn Chat · Routing timed out");
  expect(rpcParams(app, "sessions.patch")).toEqual([
    { session_key: "s-1", metadata: { session_mode: "auto" } },
    { session_key: "s-1", metadata: { session_mode: null } },
  ]);
  await app.press("label:Start new conversation");
  expect(app.shows("Last turn Chat · Routing timed out")).toBe(false);
});

test("Chat reopens the last Auto decision even if that run produced no assistant message", async () => {
  const { handlers } = chatGateway({
    "chat.history": () => ({ session_key: "s-1", messages: [
      { role: "assistant", content: "Earlier answer", run_id: "r-1" },
      { role: "user", content: "Try again" },
    ], session: { mode: "auto", last_run: { run_id: "r-2" },
      mode_route: { run_id: "r-2", mode: "chat", reason: "timeout" } } }),
  });
  const app = await openChat(handlers);
  await app.waitFor("Earlier answer");
  await app.waitFor("Last turn Chat · Routing timed out");
});

test("Chat refreshes inherited Auto and Design preview without pinning an old route", async () => {
  let defaultMode = "work";
  let mode: string | null = null;
  const { handlers } = chatGateway({
    "config.get_tool_permissions": () => ({ mode: "work", modes: [{ id: "auto" }, { id: "work" }] }),
    "chat.history": () => ({ session_key: "s-1", messages: [{ role: "assistant", content: "Earlier answer", run_id: "r-1" }],
      session: { mode, default_mode: defaultMode, mode_route: { run_id: "r-1", mode: "design", reason: "model" } } }),
  });
  const app = await openChat({ ...handlers, "aleph.connection": () => ({ ...CONNECTED, native_browser_workspace: true }) },
    { clock: {}, reducedMotion: true });
  await app.setViewport(1320, 844);
  const refresh = () => app.host.send("aleph.event", { topic: "stream.session_updated",
    data: { type: "session_updated", session_key: "s-1", origin_run_id: "r-1" } });
  await app.waitFor("Earlier answer");
  expect(app.shows("Last turn Design")).toBe(false);
  defaultMode = "auto";
  await refresh();
  await app.waitFor("Mode · Auto");
  await app.waitFor("Last turn Design");
  await app.waitFor("Prototype preview");
  expect(rpcParams(app, "browser.design_preview")).toHaveLength(0);
  defaultMode = "work";
  await refresh();
  await app.waitFor("Mode · Default");
  expect(app.shows("Last turn Design")).toBe(false);
  expect(app.shows("Prototype preview")).toBe(false);
  mode = "work";
  defaultMode = "auto";
  await refresh();
  await app.waitFor("Mode · Work");
  expect(app.shows("Last turn Design")).toBe(false);
  expect(app.shows("Prototype preview")).toBe(false);
  expect(rpcParams(app, "sessions.patch")).toHaveLength(0);
});

test("Chat Design captures stay in the originating draft and send through image attachments", async () => {
  const { tuple, encoded, screenshot, capture } = designSelectionFixture();
  let captureStarted!: () => void;
  let releaseCapture!: () => void;
  const started = new Promise<void>((resolve) => { captureStarted = resolve; });
  const held = new Promise<void>((resolve) => { releaseCapture = resolve; });
  let attempts = 0;
  let canStartManaged = false;
  let runtimeAvailable = false;
  let redaction: "safe" | "pending" | null = "safe";
  let viewerCount = 0;
  let frameError: number | null = null;
  let openDenial: { code: number; next: "pending" | "session" | "queue" } | null = null;
  let listError: FixtureRefusal | null = null;
  const { handlers } = chatGateway({
    "commands.list": () => ({ commands: [
      { name: "design", mode_action: { kind: "set", id: "design" } },
      { name: "mode", mode_action: { kind: "configure" } },
    ] }),
    "chat.history": (params) => {
      const key = (params as { session_key: string }).session_key;
      return { session_key: key, messages: [{ role: "assistant", content: key === "s-1" ? "Earlier answer" : "Other answer" }],
        session: { mode: "design" } };
    },
    "sessions.list": () => ({ sessions: [
      { key: "s-1", label: "Release notes", message_count: 1 },
      { key: "s-2", label: "Other draft", message_count: 1 },
    ] }),
    "browser.design_preview": async (params) => {
      const { session_key, operation } = params as { session_key: string; operation: { action: string; request: unknown } };
      expect(session_key).toBe("s-1");
      switch (operation.action) {
        case "list": return listError ?? {
          managed_launch_supported: canStartManaged,
          runtime_available: runtimeAvailable,
          resources: runtimeAvailable && redaction ? [{ resource_id: "prototype", redaction, revision: 1 }] : [],
        };
        case "decide":
          expect(operation.request).toEqual({ resource_id: "prototype", expected_revision: 1, decision: "safe" });
          redaction = "safe";
          return { updated: true };
        case "open":
          viewerCount++;
          if (openDenial) {
            const { code, next } = openDenial;
            if (next === "pending") redaction = "pending";
            if (next === "session") listError = new FixtureRefusal("Session access denied", -32008);
            if (next === "queue") listError = new FixtureRefusal("Preview status request queue is full", -32603);
            openDenial = null;
            return new FixtureRefusal("Fixture open denied", code);
          }
          return { viewer_id: `viewer-${viewerCount}` };
        case "frame":
          if (frameError !== null) {
            const code = frameError;
            frameError = null;
            return new FixtureRefusal("Fixture preview failure", code);
          }
          return { frame: encoded };
        case "close": return { closed: true };
        case "capture":
          expect(operation.request).toMatchObject({ resource_id: "prototype", frame: tuple });
          if (++attempts === 1) { captureStarted(); await held; }
          if (attempts === 2 || attempts === 3) return { ...capture, screenshot: { status: "unavailable" } };
          return capture;
        default: throw new Error(`Unexpected preview operation ${operation.action}`);
      }
    },
  });
  const app = await openChat({ ...handlers, "aleph.connection": () => ({ ...CONNECTED, native_browser_workspace: true }) },
    { clock: {}, reducedMotion: true });
  await app.setViewport(1320, 844);
  const openPreview = async () => {
    await app.press("Prototype preview");
    await app.waitFor("Open preview 1");
    await app.press("Open preview 1");
    await app.waitFor("id:design-preview-frame");
  };
  const openSession = async (label: string) => {
    const target = `label:Open chat ${label}`;
    if (!app.shows(target)) await openModuleTab(app, "Sessions");
    await app.press(target);
  };
  await app.press("Prototype preview");
  await app.waitFor("This platform cannot start managed prototypes.");
  canStartManaged = true;
  await app.press("Refresh preview");
  await app.waitFor("The prototype preview runtime is unavailable.");
  runtimeAvailable = true;
  await app.press("Close preview");
  await openPreview();
  frameError = -32033;
  const opened = viewerCount;
  await app.press("Refresh preview");
  await app.waitFor("id:design-preview-frame");
  expect(viewerCount).toBe(opened + 1);
  // Core deliberately uses the same refusal for a removed grant and an unknown ID.
  frameError = -32008;
  await app.press("Refresh preview");
  await app.waitFor("id:design-preview-frame");
  expect(viewerCount).toBe(opened + 2);
  frameError = -32603;
  await app.press("Refresh preview");
  await app.waitFor("Fixture preview failure");
  expect(viewerCount).toBe(opened + 2);
  await app.press("Open preview 1");
  await app.waitFor("id:design-preview-frame");
  let expectedViewerCount = opened + 3;
  for (const code of [-32008, -32033]) {
    frameError = -32033;
    openDenial = { code, next: "pending" };
    await app.press("Refresh preview");
    await app.waitFor("Confirm preview is safe to display");
    expect(app.shows("Open preview 1")).toBe(false);
    expect(app.shows("id:design-preview-frame")).toBe(false);
    expect(viewerCount).toBe(++expectedViewerCount);
    await app.press("Confirm preview is safe to display");
    await app.waitFor("Open preview 1");
    await app.press("Open preview 1");
    await app.waitFor("id:design-preview-frame");
    expectedViewerCount++;
  }
  for (const next of ["session", "queue"] as const) {
    frameError = -32033;
    openDenial = { code: -32008, next };
    await app.press("Refresh preview");
    await app.waitFor(next === "session" ? "Session access denied" : "Preview status request queue is full");
    expect(app.shows("Open preview 1")).toBe(false);
    expect(app.shows("id:design-preview-frame")).toBe(false);
    expect(viewerCount).toBe(++expectedViewerCount);
    listError = null;
    await app.press("Refresh preview");
    await app.waitFor("Open preview 1");
    expect(viewerCount).toBe(expectedViewerCount);
    await app.press("Open preview 1");
    await app.waitFor("id:design-preview-frame");
    expectedViewerCount++;
  }
  redaction = null;
  await app.press("Refresh preview");
  await app.waitFor("This conversation has no managed prototype preview.");
  expect(app.shows("id:design-preview-frame")).toBe(false);
  redaction = "safe";
  await app.press("Refresh preview");
  await app.waitFor("Open preview 1");
  await app.press("Open preview 1");
  await app.waitFor("id:design-preview-frame");
  const firstPick = app.press("id:design-preview-frame");
  try {
    await started;
    await openSession("Other draft");
    await app.waitFor("Other answer");
  } finally {
    releaseCapture();
    await firstPick;
  }
  expect(app.shows(capture.locator)).toBe(false);
  await openSession("Release notes");
  await app.waitFor("Earlier answer");
  expect(app.shows(capture.locator)).toBe(false);
  await openPreview();
  await app.press("id:design-preview-frame");
  await app.waitFor("Screenshot unavailable.");
  expect(app.shows(capture.locator)).toBe(false);
  await app.press("Select again");
  expect(app.shows(capture.locator)).toBe(false);
  await app.press("id:design-preview-frame");
  await app.waitFor("Keep element details");
  await app.press("Keep element details");
  await app.waitFor(capture.locator);
  await app.press(`label:Remove ${capture.locator}`);
  await app.press("id:design-preview-frame");
  await app.waitFor(capture.locator);
  for (const command of ["/design", "/mode"]) {
    await app.type("label:Message", command);
    await app.submit("label:Message");
    await app.waitUntil(() => app.texts().some((value) => value.includes("Your draft and attachments were kept")));
    expect(app.value("label:Message")).toBe(command);
    expect(app.shows(capture.locator)).toBe(true);
    expect(rpcParams(app, "sessions.patch")).toHaveLength(0);
    expect(rpcParams(app, "chat.send")).toHaveLength(0);
    await app.clear("label:Message");
  }
  await app.type("label:Message", "Increase the button contrast");
  await app.press("Send");
  const [sent] = rpcParams(app, "chat.send");
  expect(sent.session_key).toBe("s-1");
  expect(sent.message).toContain(capture.locator);
  expect(sent.attachments).toEqual([{ name: "design-element-2.jpg", mime_type: "image/jpeg", data: screenshot }]);
});

for (const [initialMode, hasScreenshot] of [["design", true], ["design", false], ["auto", false]] as const) {
  test(`Chat Design sends ${hasScreenshot ? "an image selection" : "confirmed element details"} without a comment (${initialMode})`, async () => {
    const { encoded, capture, screenshot } = designSelectionFixture();
    let mode: string = initialMode;
    const { handlers } = chatGateway({
      "chat.history": () => ({ session_key: "s-1", messages: [{ role: "assistant", content: "Earlier answer", run_id: "r-1" }],
        session: { mode, mode_route: { run_id: "r-1", mode: "design", reason: "model" } } }),
      "browser.design_preview": (params) => {
        const { operation } = params as { operation: { action: string } };
        switch (operation.action) {
          case "list": return { runtime_available: true, managed_launch_supported: true,
            resources: [{ resource_id: "prototype", redaction: "safe", revision: 1 }] };
          case "open": return { viewer_id: "viewer" };
          case "frame": return { frame: encoded };
          case "capture": return hasScreenshot ? capture : { ...capture, screenshot: { status: "unavailable" } };
          case "close": return { closed: true };
          default: throw new Error(`Unexpected preview operation ${operation.action}`);
        }
      },
    });
    const app = await openChat({ ...handlers, "aleph.connection": () => ({ ...CONNECTED, native_browser_workspace: true }) },
      { clock: {}, reducedMotion: true });
    await app.setViewport(1320, 844);
    if (mode === "auto") await app.waitFor("Last turn Design");
    expect(rpcParams(app, "browser.design_preview")).toHaveLength(0);
    await app.press("Prototype preview");
    await app.waitFor("Open preview 1");
    await app.press("Open preview 1");
    await app.waitFor("id:design-preview-frame");
    if (mode === "auto") {
      const changeMode = async (next: string) => {
        mode = next;
        await app.host.send("aleph.event", { topic: "stream.session_updated",
          data: { type: "session_updated", session_key: "s-1", origin_run_id: "r-1" } });
      };
      await app.press("id:design-preview-frame");
      await app.waitFor("Keep element details");
      await changeMode("design");
      await app.waitFor("Mode · Design");
      await changeMode("auto");
      await app.waitFor("Last turn Design");
      await app.press("Keep element details");
      await app.waitFor("The draft changed or is full. Select the element again.");
      expect(app.shows(capture.locator)).toBe(false);
    }
    const pick = async () => {
      await app.press("id:design-preview-frame");
      if (!hasScreenshot) {
        await app.waitFor("Keep element details");
        await app.press("Keep element details");
      }
      await app.waitFor(capture.locator);
    };
    await pick();
    await app.press(`label:Remove ${capture.locator}`);
    await app.submit("label:Message");
    expect(rpcParams(app, "chat.send")).toHaveLength(0);
    await pick();
    if (hasScreenshot) await app.press("Send");
    else await app.submit("label:Message");
    await app.waitUntil(() => rpcParams(app, "chat.send").length === 1);
    const [sent] = rpcParams(app, "chat.send");
    expect(sent.session_key).toBe("s-1");
    expect(sent.message).toContain(capture.locator);
    if (hasScreenshot) {
      const files = sent.attachments as { name: string; mime_type: string; data: string }[];
      expect(files).toHaveLength(1);
      expect(files[0]).toMatchObject({ mime_type: "image/jpeg", data: screenshot });
      expect(sent.message).toContain(files[0].name);
    } else {
      expect(sent.attachments ?? []).toEqual([]);
      expect(sent.message).toContain('"screenshot": null');
    }
  });
}

test("Chat Design releases a reopened viewer received after leaving Chat", async () => {
  const { encoded } = designSelectionFixture();
  let reopenStarted!: () => void;
  let releaseOpen!: () => void;
  const started = new Promise<void>((resolve) => { reopenStarted = resolve; });
  const held = new Promise<void>((resolve) => { releaseOpen = resolve; });
  let opens = 0;
  let stale = false;
  const { handlers } = chatGateway({
    "chat.history": () => ({ session_key: "s-1", messages: [{ role: "assistant", content: "Earlier answer" }],
      session: { mode: "design" } }),
    "browser.design_preview": async (params) => {
      const { operation } = params as { operation: { action: string } };
      switch (operation.action) {
        case "list": return { resources: [{ resource_id: "prototype", redaction: "safe", revision: 1 }] };
        case "open":
          if (++opens === 1) return { viewer_id: "initial" };
          reopenStarted();
          await held;
          return { viewer_id: "late" };
        case "frame": return stale ? new FixtureRefusal("Old preview", -32033) : { frame: encoded };
        case "close": return { closed: true };
        default: throw new Error(`Unexpected preview operation ${operation.action}`);
      }
    },
  });
  const app = await openChat({ ...handlers, "aleph.connection": () => ({ ...CONNECTED, native_browser_workspace: true }) },
    { clock: {}, reducedMotion: true });
  await app.setViewport(1320, 844);
  await app.press("Prototype preview");
  await app.waitFor("Open preview 1");
  await app.press("Open preview 1");
  await app.waitFor("id:design-preview-frame");
  stale = true;
  const refresh = app.press("Refresh preview");
  try {
    await started;
    await app.press("label:Settings");
    await app.waitFor("label:Settings page: General");
    expect(app.shows("id:design-preview")).toBe(false);
  } finally {
    releaseOpen();
    await refresh;
  }
  const requests = () => rpcParams(app, "browser.design_preview")
    .map((request) => request.operation as { action: string; viewer_id?: string });
  await app.waitUntil(() => requests().some((operation) => operation.viewer_id === "late" && operation.action === "close"));
  expect(requests().filter((operation) => operation.viewer_id === "late"))
    .toEqual([{ action: "close", viewer_id: "late" }]);
});

async function openChat(handlers: ReturnType<typeof gateway>, options: Partial<OpenOptions> = {}) {
  const app = await openPanel({ ...options, host: { handlers } });
  await openModuleTab(app, "Sessions");
  await app.press("label:Open chat Release notes");
  await app.waitFor("Earlier answer");
  return app;
}

test("history tool detail budget counts assistant runs only", async () => {
  const assistantRuns = Array.from({ length: 12 }, (_, i) => `completed-${i}`);
  const { handlers } = chatGateway({
    "chat.history": () => ({
      session_key: "s-1",
      active_run: "attachment-only",
      messages: [
        ...assistantRuns.map((run_id, i) => ({
          role: "assistant", content: i === 0 ? "Earlier answer" : `Answer ${i}`,
          run_id, timestamp: `t${i}`,
        })),
        { role: "user", content: "Attached question", run_id: "attachment-only", timestamp: "t12" },
      ],
    }),
    "chat.transcript_details": (params) => ({
      runs: (params as { run_ids: string[] }).run_ids.map((run_id) => ({ run_id, tools: [], limited: false })),
      limited: false,
    }),
  });
  const app = await openPanel({ host: { handlers } });
  await openModuleTab(app, "Sessions");
  await app.press("label:Open chat Release notes");
  await app.waitFor("Attached question");
  expect(rpcParams(app, "chat.transcript_details")).toEqual([{ session_key: "s-1", run_ids: assistantRuns }]);
});

const questionnaireWrites = (app: Parameters<typeof rpcParams>[0]) =>
  rpcParams(app, "clarification.resolve").map(({ idempotency_key, ...params }) => {
    expect(String(idempotency_key)).toMatch(/^[\da-f]{8}-[\da-f]{4}-4[\da-f]{3}-[89ab][\da-f]{3}-[\da-f]{12}$/);
    return params;
  });

const selectQuestion = {
  id: "choice", prompt: "Select deployment?", multi_select: true,
  options: [
    { label: "Alpha", description: "Shared QA", preview: "```toml\nport = 42\n```" },
    { label: "Beta" },
  ],
};
const textQuestion = { id: "literal", prompt: "Type the reply", options: [{ label: "Existing reply" }] };
const secretQuestion = { id: "secret", prompt: "Enter the test value", options: [], secret: true };
const pendingQuestionnaire = (request_id = "request-1", answered = 0) => ({
  session_key: "s-1", request_id, run_id: "r-1", answered,
  questions: [selectQuestion, textQuestion, secretQuestion],
});
const askEvent = (request_id: string) => ({ topic: "stream.ask_user", data: {
  type: "ask_user", session_key: "s-1", request_id, run_id: "r-1",
} });

test("previews independently and submits one exact guarded batch after review", async () => {
  let pending = [pendingQuestionnaire()];
  const { handlers } = chatGateway({
    "clarification.pending": () => ({ pending }),
    "clarification.resolve": () => { pending = []; return { status: "answered" }; },
  });
  const app = await openChat(handlers);
  await app.waitFor("Select deployment?");
  await app.type("label:Message", "ordinary draft");
  await app.press("label:Preview Alpha");
  await app.waitFor("port = 42");
  expect(rpcParams(app, "clarification.resolve")).toEqual([]);
  await app.press("label:Hide preview for Alpha");
  await app.waitFor("port = 42", { state: "gone" });
  await app.press("label:Beta");
  await app.press("Continue");
  await app.press("Enter your own answer");
  await app.type("label:Your answer", "1");
  await app.press("Continue");
  await app.type("label:Your answer", "private-test-value");
  await app.press("Review answers");
  await app.waitFor("Hidden answer");
  expect(app.texts()).not.toContain("private-test-value");
  expect(rpcParams(app, "clarification.resolve")).toEqual([]);
  await app.press("Submit answers");
  await app.waitFor("Submit answers", { state: "gone" });
  expect(questionnaireWrites(app)).toEqual([{
    session_key: "s-1", expected_request_id: "request-1", expected_question_id: "choice",
    action: { kind: "submit", answers: [
      { question_id: "choice", answer: { kind: "choices", indices: [1] } },
      { question_id: "literal", answer: { kind: "text", text: "1" } },
      { question_id: "secret", answer: { kind: "text", text: "private-test-value" } },
    ] },
  }]);
  await app.press("Send");
  expect(rpcParams(app, "chat.send")[0]?.message).toBe("ordinary draft");
});

test("questionnaire refresh clears a read error when the request ends", async () => {
  let failRead = true;
  const { handlers } = chatGateway({
    "clarification.pending": () => {
      if (failRead) throw new Error("Snapshot temporarily unavailable");
      return { pending: [] };
    },
  });
  const app = await openChat(handlers);
  await app.waitFor("Could not refresh questions.");
  failRead = false;
  await app.host.send("aleph.event", {
    topic: "stream.clarification_ended", data: { session_key: "s-1", request_id: "request-1" },
  });
  await app.waitFor("Could not refresh questions.", { state: "gone" });
  expect(app.texts()).not.toContain("Refresh questions");
  expect(questionnaireWrites(app)).toEqual([]);
});

test("questionnaire refresh restores unconfirmed write feedback after retry", async () => {
  let failRead = false;
  const { handlers } = chatGateway({
    "clarification.pending": () => {
      if (failRead) throw new Error("Snapshot temporarily unavailable");
      return { pending: [pendingQuestionnaire("request-1", 2)] };
    },
    "clarification.resolve": () => {
      failRead = true;
      throw new Error("Connection lost before write acknowledgement");
    },
  });
  const app = await openChat(handlers);
  await app.waitFor("Enter the test value");
  await app.type("label:Your answer", "draft answer");
  await app.press("Review answers");
  await app.press("Submit answers");
  await app.waitFor("Could not refresh questions.");
  failRead = false;
  await app.press("Refresh questions");
  await app.waitFor("Could not confirm the action. Check the current questionnaire before trying again.");
  expect(app.texts()).not.toContain("Could not refresh questions.");
  expect(app.texts()).toContain("Hidden answer");
  expect(questionnaireWrites(app)).toEqual([{
    session_key: "s-1", expected_request_id: "request-1", expected_question_id: "secret",
    action: { kind: "submit", answers: [{ question_id: "secret", answer: { kind: "text", text: "draft answer" } }] },
  }]);
});

test("rereads current guards after advance and ignores a late ask after reconnect", async () => {
  let pending = [pendingQuestionnaire()];
  const { handlers } = chatGateway({
    "sessions.list": () => ({ sessions: [
      { key: "s-1", label: "Release notes", message_count: 3 },
      { key: "s-2", label: "Build notes", message_count: 2 },
    ], count: 2 }),
    "clarification.pending": () => ({ pending }),
    "clarification.resolve": () => { pending = []; return { status: "cancelled" }; },
  });
  const app = await openChat(handlers);
  await app.waitFor("Select deployment?");
  pending = [pendingQuestionnaire("request-1", 1)];
  await app.host.send("aleph.event", askEvent("request-1"));
  await app.waitFor("Type the reply");
  await app.press("Cancel questions");
  await app.waitFor("Type the reply", { state: "gone" });
  expect(questionnaireWrites(app)).toEqual([{
    session_key: "s-1", expected_request_id: "request-1", expected_question_id: "literal",
    action: { kind: "cancel" },
  }]);
  pending = [pendingQuestionnaire("request-2")];
  await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
  await app.host.send("aleph.connection", CONNECTED);
  await app.waitFor("Select deployment?");
  await app.press("label:Beta");
  await app.press("label:Open chat Build notes");
  await app.waitFor("Select deployment?", { state: "gone" });
  await app.press("label:Open chat Release notes");
  await app.waitFor("Select deployment?");
  expect(rpcParams(app, "clarification.resolve")).toHaveLength(1);
  pending = [];
  await app.host.send("aleph.event", askEvent("request-1"));
  await app.waitFor("Select deployment?", { state: "gone" });
  expect(rpcParams(app, "clarification.resolve").length).toBe(1);
});

test("keeps later drafts when another panel advances the same questionnaire", async () => {
  let pending = [pendingQuestionnaire()];
  const { handlers } = chatGateway({
    "clarification.pending": () => ({ pending }),
    "clarification.resolve": () => ({ status: "stale" }),
  });
  const app = await openChat(handlers);
  await app.waitFor("Select deployment?");
  await app.press("label:Beta");
  await app.press("label:Alpha");
  await app.press("Continue");
  await app.press("label:Existing reply");
  await app.press("Continue");
  await app.type("label:Your answer", "secret draft");
  await app.press("Review answers");
  await app.waitFor("Beta, Alpha");
  pending = [pendingQuestionnaire("request-1", 1)];
  await app.host.send("aleph.event", askEvent("request-1"));
  await app.waitFor("Type the reply");
  await app.press("Continue");
  await app.press("Review answers");
  await app.waitFor("Hidden answer");
  await app.press("Submit answers");
  await app.waitFor("Questions changed. Check the current questionnaire before trying again.");
  expect(questionnaireWrites(app)).toEqual([{
    session_key: "s-1", expected_request_id: "request-1", expected_question_id: "literal",
    action: { kind: "submit", answers: [
      { question_id: "literal", answer: { kind: "choices", indices: [0] } },
      { question_id: "secret", answer: { kind: "text", text: "secret draft" } },
    ] },
  }]);
});

test("ignores an older pending read and recovers a lost write without resending", async () => {
  let completeRead!: (reply: unknown) => void;
  let failWrite!: (error: Error) => void;
  let startedRead!: () => void;
  let startedWrite!: () => void;
  const reading = new Promise<void>((resolve) => { startedRead = resolve; });
  const writing = new Promise<void>((resolve) => { startedWrite = resolve; });
  const oldRead = new Promise((resolve) => { completeRead = resolve; });
  const lostWrite = new Promise((_, reject) => { failWrite = reject; });
  let pending = [pendingQuestionnaire()];
  let holdRead = false;
  const { handlers } = chatGateway({
    "clarification.pending": () => {
      if (holdRead) {
        startedRead();
        return oldRead;
      }
      return { pending };
    },
    "clarification.resolve": () => {
      startedWrite();
      return lostWrite;
    },
  });
  const app = await openChat(handlers);
  await app.waitFor("Select deployment?");
  holdRead = true;
  const oldEvent = app.host.send("aleph.event", askEvent("request-1"));
  try {
    await reading;
    holdRead = false;
    pending = [pendingQuestionnaire("request-2", 2)];
    await app.host.send("aleph.event", askEvent("request-2"));
    await app.waitFor("Enter the test value");
  } finally {
    completeRead({ pending: [pendingQuestionnaire()] });
    await oldEvent;
  }
  await app.type("label:Your answer", "answer before disconnect");
  await app.press("Review answers");
  const submit = app.press("Submit answers");
  try {
    await writing;
    await app.keyboard.press("return");
    expect(rpcParams(app, "clarification.resolve")).toHaveLength(1);
    pending = [];
  } finally {
    failWrite(new Error("Connection lost"));
    await submit;
  }
  await app.waitFor("Submit answers", { state: "gone" });
  expect(questionnaireWrites(app)).toEqual([{
    session_key: "s-1", expected_request_id: "request-2", expected_question_id: "secret",
    action: { kind: "submit", answers: [
      { question_id: "secret", answer: { kind: "text", text: "answer before disconnect" } },
    ] },
  }]);
});

test("resumes the acknowledged session after Settings and same-subject reconnect", async () => {
  const { handlers } = chatGateway();
  const app = await openPanel({ host: { handlers } });
  await openModuleTab(app, "Chat");
  await app.type("label:Message", "keep this conversation");
  await app.press("Send");
  await app.waitFor("Stop");
  await app.press("label:Settings");
  await app.press("label:Settings");
  await app.waitFor("Earlier answer");
  await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
  await app.host.send("aleph.connection", CONNECTED);
  await app.waitFor("Earlier answer");
  expect(rpcParams(app, "chat.history").map((params) => params.session_key)).toEqual(["s-1", "s-1"]);
  expect(rpcParams(app, "chat.send").length).toBe(1);
  expect(rpcParams(app, "chat.abort").length).toBe(0);
  await app.host.send("aleph.connection", { ...CONNECTED, subject: "different" });
  await app.waitFor("Where shall we start?");
  expect(rpcParams(app, "chat.history").length).toBe(2);
});

test("endpoint and anonymous handshakes do not reuse a previous selection", async () => {
  const { handlers } = chatGateway();
  const app = await openChat(handlers);
  await app.host.send("aleph.connection", { ...CONNECTED, endpoint: "https://other.aleph.test" });
  await app.waitFor("Where shall we start?");
  await app.host.send("aleph.connection", { ...CONNECTED, subject: null });
  await app.waitFor("Where shall we start?");
  expect(rpcParams(app, "chat.history").length).toBe(1);
  await app.press("label:Open chat Release notes");
  await app.waitFor("Earlier answer");
  await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
  await app.host.send("aleph.connection", { ...CONNECTED, subject: null });
  await app.waitFor("Where shall we start?");
  expect(rpcParams(app, "chat.history").length).toBe(2);
});

test("hidden Chat does not accept or save a Sessions target", async () => {
  const { handlers } = chatGateway();
  const app = await openPanel({ host: { handlers } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Settings");
  await app.press("label:Settings page: Tab layout");
  await app.press("label:Hide Chat");
  await app.press("label:Settings");
  await openModuleTab(app, "Sessions");
  await app.press("label:Open chat Release notes");
  await app.waitFor("Chat is hidden. Show it in Settings to open this conversation.");
  await app.press("label:Settings");
  await app.press("label:Settings page: Tab layout");
  await app.press("label:Show Chat");
  await app.press("label:Settings");
  await openModuleTab(app, "Chat");
  await app.waitFor("Where shall we start?");
  expect(rpcParams(app, "chat.history").length).toBe(0);
});

test("a denied selected session cannot receive a send until explicitly starting over", async () => {
  const { handlers } = chatGateway();
  const base = handlers["aleph.rpc"];
  handlers["aleph.rpc"] = (call) => call.method === "chat.history"
    ? Promise.resolve({ error: { code: -32009, message: "session not found" } })
    : base(call);
  const app = await openPanel({ host: { handlers } });
  await openModuleTab(app, "Sessions");
  await app.press("label:Open chat Release notes");
  await app.waitFor("session not found");
  expect(app.texts()).not.toContain("No messages yet");
  await app.type("label:Message", "do not recreate it");
  await app.submit("label:Message");
  expect(rpcParams(app, "chat.send").length).toBe(0);
  await app.press("label:Start new conversation");
  await app.type("label:Message", "explicitly new");
  await app.press("Send");
  expect(rpcParams(app, "chat.send").map((params) => [params.session_key, params.message])).toEqual([[undefined, "explicitly new"]]);
  expect(rpcParams(app, "chat.abort").length).toBe(0);
});

test("Chat follows a rename but leaves a conversation deleted in another window", async () => {
  const sessions: { key: string; label: string; topic?: string; message_count: number }[] = [
    { key: "s-1", label: "Release notes", message_count: 3 },
    { key: "s-2", label: "Build notes", message_count: 5 },
  ];
  const { handlers } = chatGateway({
    "sessions.list": () => ({ sessions: sessions.map((row) => ({ ...row })), count: sessions.length }),
  });
  const app = await openChat(handlers);

  // A store-level rename is not a deletion: keep the open transcript.
  sessions[0].topic = "Renamed notes";
  await app.host.send("aleph.event", { topic: "stream.session_updated",
    data: { type: "session_updated", session_key: "s-1" } });
  await app.waitFor("label:Open chat Renamed notes");
  await app.waitFor("Renamed notes");
  expect(app.shows("Earlier answer")).toBe(true);
  expect(app.shows("This conversation was deleted in another window.")).toBe(false);

  sessions.splice(0, 1);
  await app.host.send("aleph.event", { topic: "stream.session_updated",
    data: { type: "session_updated", session_key: "s-1" } });
  await app.waitFor("This conversation was deleted in another window.");
  expect(app.shows("Earlier answer")).toBe(false);
  expect(app.shows("label:Open conversation files")).toBe(false);
  const historyReads = rpcParams(app, "chat.history").length;

  // The shell must forget the deleted key too, not just clear this mount.
  await app.press("label:Settings");
  await app.press("label:Settings");
  await app.waitFor("Where shall we start?");
  expect(rpcParams(app, "chat.history")).toHaveLength(historyReads);
});

test("Chat keeps the open transcript when an existence reply contains an invalid session key", async () => {
  let sessions: { key?: string; label: string; message_count: number }[] = [
    { key: "s-1", label: "Release notes", message_count: 3 },
  ];
  const { handlers } = chatGateway({
    "sessions.list": () => ({ sessions: sessions.map((row) => ({ ...row })), count: sessions.length }),
  });
  const app = await openChat(handlers);

  sessions = [
    { label: "Missing key", message_count: 0 },
    { key: "s-2", label: "Valid session in the same reply", message_count: 1 },
  ];
  await app.host.send("aleph.event", { topic: "stream.session_updated",
    data: { type: "session_updated", session_key: "s-1" } });
  await app.waitFor("label:Open chat Valid session in the same reply");
  expect(app.shows("Earlier answer")).toBe(true);
  expect(app.shows("This conversation was deleted in another window.")).toBe(false);
});

test("Chat ignores an existence reply from before the conversation was reopened", async () => {
  const first = deferredReply<void>();
  const second = deferredReply<void>();
  const delayed: typeof first[] = [];
  const { handlers } = chatGateway({
    "sessions.list": async () => {
      const reply = delayed.shift();
      if (reply) {
        await reply.wait();
        return { sessions: [{ key: "s-2", label: "Delayed list delivered", message_count: 1 }], count: 1 };
      }
      return { sessions: [
        { key: "s-1", label: "Release notes", message_count: 1 },
        { key: "s-2", label: "Build notes", message_count: 1 },
      ], count: 2 };
    },
    "chat.history": (params) => {
      const { session_key } = params as { session_key: string };
      return { session_key, messages: [{ role: "assistant", content: session_key === "s-1" ? "Earlier answer" : "Build answer", timestamp: "t0" }] };
    },
  });
  const app = await openChat(handlers);
  const reads = rpcParams(app, "sessions.list").length;
  delayed.push(first, second);
  const update = app.host.send("aleph.event", { topic: "stream.session_updated",
    data: { type: "session_updated", session_key: "s-1" } });
  let pump: Promise<void> | undefined;
  try {
    // Both the sidebar and the active conversation refresh. Give the second
    // handler a driver step of its own before dispatching the next click.
    await first.started;
    pump = app.wait(0);
    await second.started;
    expect(rpcParams(app, "sessions.list").length).toBe(reads + 2);
    await app.press("label:Open chat Build notes");
    await app.waitFor("Build answer");
    await app.press("label:Open chat Release notes");
    await app.waitFor("Earlier answer");
  } finally {
    first.resolve();
    second.resolve();
    await Promise.all([update, pump]);
  }
  await app.waitFor("label:Open chat Delayed list delivered");
  await app.waitFor("Earlier answer");
  expect(app.shows("This conversation was deleted in another window.")).toBe(false);
});

test("Chat leaves a deleted conversation while its send is in flight and ignores the late acknowledgement", async () => {
  const held = deferredReply<void>();
  const sessions = [{ key: "s-1", label: "Release notes", message_count: 3 }];
  const { handlers } = chatGateway({
    "sessions.list": () => ({ sessions: sessions.map((row) => ({ ...row })), count: sessions.length }),
    "chat.send": async () => {
      await held.wait();
      return { run_id: "late", session_key: "s-1", streaming: true };
    },
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "send before deletion");
  const submitted = app.press("Send");
  try {
    await held.started;
    expect(rpcParams(app, "chat.send").length).toBe(1);
    sessions.splice(0, 1);
    await app.host.send("aleph.event", { topic: "stream.session_updated",
      data: { type: "session_updated", session_key: "s-1" } });
    await app.waitFor("This conversation was deleted in another window.");
    expect(app.shows("Earlier answer")).toBe(false);
  } finally {
    held.resolve();
    await submitted;
  }

  // A late send result belongs to the deleted conversation, not the new one.
  expect(app.shows("This conversation was deleted in another window.")).toBe(true);
  expect(app.shows("Earlier answer")).toBe(false);
  expect(app.shows("label:Open conversation files")).toBe(false);

  // The late acknowledgement must not linger in the shell's next-mount intent.
  const historyReads = rpcParams(app, "chat.history").length;
  await app.press("label:Settings");
  await app.press("label:Settings");
  await app.waitFor("Where shall we start?");
  expect(rpcParams(app, "chat.history")).toHaveLength(historyReads);
});

test("Chat keeps its ordinary composer when Canvas sends a generation", async () => {
  let revision = 0;
  const canvas = { id: "cv-draft", title: "Draft canvas", revision: 0, shapes: [], created_at_ms: 1, updated_at_ms: 1 };
  const { handlers } = chatGateway({
    "canvas.list": () => ({ canvases: [{ ...canvas, shape_count: 0 }] }),
    "canvas.get": () => ({ canvas, selection: [] }),
    "canvas.apply": () => ({ revision: ++revision }),
  });
  const app = await openPanel({ host: { handlers } });
  await openModuleTab(app, "Chat");
  await app.type("label:Message", "ordinary draft");
  app.onPick(() => [{ name: "ordinary.txt", type: "text/plain", data: new Uint8Array([65]) }]);
  await app.press("label:Attach files");
  await app.waitFor("ordinary.txt");
  await openCanvasWorkspace(app);
  await app.press("label:Open canvas Draft canvas");
  await app.waitFor("Add image frame");
  await app.press("Add image frame");
  await app.waitFor("label:Image prompt");
  await app.type("label:Image prompt", "A blue square");
  await app.press("Generate image");
  await app.waitUntil(() => rpcParams(app, "chat.send").length === 1);
  expect(rpcParams(app, "chat.send")[0].attachments).toBe(undefined);
  await app.press("Back to canvases");
  await app.press("Close Canvas library");
  await app.waitFor("ordinary.txt");
  expect(app.value("label:Message")).toBe("ordinary draft");
  await app.press("label:Start new conversation");
  expect(app.value("label:Message")).toBe("");
  expect(app.shows("ordinary.txt")).toBe(false);
  await app.press("label:Open chat Release notes");
  expect(app.value("label:Message")).toBe("ordinary draft");
  expect(app.shows("ordinary.txt")).toBe(true);
});

test("Chat Canvas first acknowledgement keeps pending text edits and unsent attachments", async () => {
  const held = deferredReply<void>();
  let revision = 0;
  const canvas = { id: "cv-pending", title: "Pending canvas", revision: 0, shapes: [], created_at_ms: 1, updated_at_ms: 1 };
  const { handlers } = chatGateway({
    "canvas.list": () => ({ canvases: [{ ...canvas, shape_count: 0 }] }),
    "canvas.get": () => ({ canvas, selection: [] }),
    "canvas.apply": () => ({ revision: ++revision }),
    "chat.send": async () => { await held.wait(); return { session_key: "s-1", run_id: "r-1", streaming: true }; },
  });
  const app = await openPanel({ host: { handlers }, clock: {}, reducedMotion: true });
  await openModuleTab(app, "Chat");
  await app.type("label:Message", "ordinary draft");
  app.onPick(() => [{ name: "ordinary.txt", type: "text/plain", data: new Uint8Array([65]) }]);
  await app.press("label:Attach files");
  await openCanvasWorkspace(app);
  await app.press("label:Open canvas Pending canvas");
  await app.press("Add image frame");
  await app.type("label:Image prompt", "A blue square");
  const generated = app.press("Generate image");
  try {
    await held.started;
    expect(rpcParams(app, "chat.send").length).toBe(1);
    await app.press("Back to canvases");
    await app.press("Close Canvas library");
    await app.clear("label:Message");
    await app.type("label:Message", "edited while pending");
  } finally {
    held.resolve();
    await generated;
  }
  await app.waitFor("Stop");
  expect(app.value("label:Message")).toBe("edited while pending");
  expect(app.shows("ordinary.txt")).toBe(true);
  await app.press("label:Start new conversation");
  expect(app.value("label:Message")).toBe("");
  await app.press("label:Open chat Release notes");
  expect(app.value("label:Message")).toBe("edited while pending");
  expect(app.shows("ordinary.txt")).toBe(true);
});

test("Chat transfers newer first-send edits to the acknowledged session only", async () => {
  const held = deferredReply<void>();
  const { handlers } = chatGateway({ "chat.send": async () => {
    await held.wait();
    return { session_key: "s-1", run_id: "r-1", streaming: true };
  } });
  const app = await openPanel({ host: { handlers } });
  await openModuleTab(app, "Chat");
  await app.type("label:Message", "submitted text");
  const submitted = app.press("Send");
  try {
    await held.started;
    expect(rpcParams(app, "chat.send").length).toBe(1);
    await app.type("label:Message", "newer draft");
  } finally {
    held.resolve();
    await submitted;
  }
  await app.waitFor("Stop");
  expect(app.value("label:Message")).toBe("newer draft");
  await app.press("label:Start new conversation");
  expect(app.value("label:Message")).toBe("");
  await app.press("label:Open chat Release notes");
  expect(app.value("label:Message")).toBe("newer draft");
});

test("Chat refusal leaves another session attachment error intact", async () => {
  const held = deferredReply<void>();
  const { handlers } = chatGateway({
    "sessions.list": () => ({ sessions: [
      { key: "s-1", label: "Release notes", message_count: 3 },
      { key: "s-2", label: "Beta", message_count: 0 },
    ], count: 2 }),
    "chat.history": (params) => ({ session_key: (params as { session_key: string }).session_key, messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }], active_run: null }),
    "chat.send": async () => { await held.wait(); return new FixtureRefusal("Alpha refused"); },
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "Alpha text");
  const submitted = app.press("Send");
  try {
    await held.started;
    expect(rpcParams(app, "chat.send").length).toBe(1);
    await app.press("label:Settings");
    await app.press("label:Settings");
    await app.press("label:Open chat Beta");
    app.onPick(() => [{ name: "large.txt", type: "text/plain", data: new Uint8Array(512 * 1024 + 1) }]);
    await app.press("label:Attach files");
    await app.waitFor("Some files exceed the limit of 10 attachments and 512 KiB per message.");
  } finally {
    held.resolve();
    await submitted;
    await app.type("label:Message", "Beta keeps editing");
  }
  expect(app.shows("Some files exceed the limit of 10 attachments and 512 KiB per message.")).toBe(true);
});

test("Chat settles a held refusal in its session after remount and keeps newer text", async () => {
  const held = deferredReply<void>();
  const { handlers } = chatGateway({ "chat.send": async () => {
    await held.wait();
    return new FixtureRefusal("Definite send refusal");
  } });
  const app = await openChat(handlers);
  app.onPick(() => [{ name: "submitted.txt", type: "text/plain", data: new Uint8Array([65]) }]);
  await app.type("label:Message", "submitted text");
  await app.press("label:Attach files");
  await app.waitFor("submitted.txt");
  const submitted = app.press("Send");
  try {
    await held.started;
    expect(rpcParams(app, "chat.send").length).toBe(1);
    await app.press("label:Settings");
    await app.press("label:Settings");
    await app.waitFor("label:Message");
    await app.type("label:Message", "replacement text");
    app.onPick(() => [{ name: "newer.txt", type: "text/plain", data: new Uint8Array([66]) }]);
    await app.press("label:Attach files");
    await app.waitFor("newer.txt");
    expect(app.enabled("Send")).toBe(false);
    expect(rpcParams(app, "chat.send")).toHaveLength(1);
    expect(app.value("label:Message")).toBe("replacement text");
    expect(app.shows("newer.txt")).toBe(true);
  } finally {
    held.resolve();
    await submitted;
  }
  await app.waitFor("submitted.txt");
  expect(app.value("label:Message")).toBe("replacement text");
  expect(app.shows("newer.txt")).toBe(true);
  expect(app.shows("A send may have reached Aleph. Check Sessions before sending again.")).toBe(false);
  await app.press("label:Settings");
  await app.press("label:Settings");
  await app.waitFor("submitted.txt");
  expect(app.value("label:Message")).toBe("replacement text");
});

test("Chat restores a definite refusal received while unmounted", async () => {
  const held = deferredReply<void>();
  const { handlers } = chatGateway({ "chat.send": async () => {
    await held.wait();
    return new FixtureRefusal("Definite send refusal");
  } });
  const app = await openChat(handlers);
  await app.type("label:Message", "restore this text");
  app.onPick(() => [{ name: "hidden.txt", type: "text/plain", data: new Uint8Array([65]) }]);
  await app.press("label:Attach files");
  await app.waitFor("hidden.txt");
  const submitted = app.press("Send");
  try {
    await held.started;
    expect(rpcParams(app, "chat.send").length).toBe(1);
    await app.press("label:Settings");
  } finally {
    held.resolve();
    await submitted;
  }
  await app.press("label:Settings");
  await app.waitFor("hidden.txt");
  expect(app.value("label:Message")).toBe("restore this text");
  expect(app.shows("A send may have reached Aleph. Check Sessions before sending again.")).toBe(false);
});

test("an acknowledged send after unmount does not adopt its late key", async () => {
  const held = deferredReply<void>();
  const { handlers } = chatGateway({ "chat.send": async () => {
    await held.wait();
    return { run_id: "late", session_key: "late-session", streaming: true };
  } });
  const app = await openPanel({ host: { handlers } });
  await openModuleTab(app, "Chat");
  await app.type("label:Message", "a late send");
  const submitted = app.press("Send");
  try {
    await held.started;
    expect(rpcParams(app, "chat.send").length).toBe(1);
    await app.press("label:Settings");
  } finally {
    held.resolve();
    await submitted;
  }
  await app.press("label:Settings");
  await app.waitFor("Where shall we start?");
  expect(app.texts()).not.toContain("A send may have reached Aleph. Check Sessions before sending again.");
  expect(rpcParams(app, "chat.history").length).toBe(0);
  expect(rpcParams(app, "chat.send").length).toBe(1);
});

test("late send results and notices cannot cross the subject boundary", async () => {
  const held = deferredReply<void>();
  const { handlers } = chatGateway({ "chat.send": async () => {
    await held.wait();
    return { run_id: "late", session_key: "private-session", streaming: true };
  } });
  const app = await openPanel({ host: { handlers } });
  await openModuleTab(app, "Chat");
  await app.type("label:Message", "private send");
  const submitted = app.press("Send");
  try {
    await held.started;
    expect(rpcParams(app, "chat.send").length).toBe(1);
    await app.host.send("aleph.connection", { ...CONNECTED, subject: "different" });
  } finally {
    held.resolve();
    await submitted;
  }
  await app.waitFor("Where shall we start?");
  expect(app.texts()).not.toContain("A send may have reached Aleph. Check Sessions before sending again.");
  expect(rpcParams(app, "chat.history").length).toBe(0);
  expect(rpcParams(app, "chat.send").length).toBe(1);
});

for (const viewport of [
  { platform: "macos", width: 1360, height: 900 },
  { platform: "web", width: 390, height: 844 },
] as const) {
  test(`Chat context progress ${viewport.platform} ${viewport.width} recovers, reopens by keyboard and cancels`, async () => {
    const { handlers } = chatGateway({
      "context.breakdown": () => ({ session_key: "s-1", turn: 7, dynamic_bytes_sent: 0, layers: [], tools: [],
        messages: { tool_results: 0, reasoning: 0, other: 0 } }),
    });
    const app = await openChat(handlers, viewport);
    const inView = (selector: string) => {
      const box = app.layout(selector)!;
      expect(box.hidden).toBe(false);
      expect(box.clipped).toBe(false);
      expect(box.width).toBeGreaterThan(0);
      expect(box.height).toBeGreaterThan(0);
      expect(box.x).toBeGreaterThanOrEqual(0);
      expect(box.y).toBeGreaterThanOrEqual(0);
      expect(box.x + box.width).toBeLessThanOrEqual(viewport.width);
      expect(box.y + box.height).toBeLessThanOrEqual(viewport.height);
    };
    const run = { run_id: "r-1", session_key: "s-1" };
    const progress = (seq: number, request_id: string, phase: string, extra = {}) => app.host.send("aleph.event", {
      topic: "stream.agent_trace", data: { ...run, seq, event: { kind: "context_progress", progress: {
        ...run, request_id, phase, version: null, estimated: true, continued: false,
        before_tokens: null, after_tokens: null, saved_tokens: null, reason: null, ...extra,
      } } },
    });
    await app.type("label:Message", "Continue the draft");
    await app.press("Send");
    await app.waitFor("label:Stop");
    await progress(1, "window", "window", { omitted: [[2, 4], [8, 8]], estimated: false });
    await app.waitFor("text:Omitted");
    inView("text:Omitted");
    inView("label:Stop");
    await app.press("label:Context");
    const omissions = "text:This request omitted history rows 2–4, 8. Recover with session_decompress.";
    await app.waitFor(omissions);
    inView(omissions);
    await progress(2, "full", "window", { estimated: false });
    await app.waitUntil(() => !app.shows(omissions) && !app.shows("text:Omitted"));
    await app.press("Close Context");
    await progress(3, "first", "queued");
    await app.waitFor("text:Queued");
    await progress(4, "first", "running");
    await app.waitFor("text:Compacting");
    inView("label:Context");
    inView("text:Compacting");
    inView("label:Stop");
    await progress(5, "first", "failed", { reason: "unavailable" });
    await app.waitFor("text:Failed");
    await app.press("label:Context");
    const failure = "text:Context compaction · Failed · Compaction unavailable";
    await app.waitFor(failure);
    inView(failure);
    await app.press("Close Context");
    expect(app.shows(failure)).toBe(false);
    await app.keyboard.press("enter");
    await app.waitFor(failure);

    await progress(6, "retry", "running");
    await app.waitFor("text:Compacting");
    expect(app.shows(failure)).toBe(false);
    const receipt = { version: 7, before_tokens: 90, after_tokens: 35, saved_tokens: 55 };
    await progress(7, "retry", "committed", receipt);
    const detail = "text:Context compaction · Compacted · Estimated fragment 90 → 35 tokens · Estimated savings 55 tokens";
    await app.waitFor(`${detail} · Continuation unconfirmed`);
    await progress(8, "retry", "committed", { ...receipt, continued: true });
    await app.waitFor("text:Continued");
    inView(`${detail} · Same run continued`);
    await app.press("Close Context");

    await progress(9, "last", "running");
    await app.waitFor("text:Compacting");
    await app.press("label:Stop");
    await app.waitUntil(() => rpcCalls(app, "chat.abort") === 1);
    expect(rpcParams(app, "chat.abort")).toEqual([run]);
    await progress(10, "last", "cancelled", { reason: "cancelled" });
    await app.waitFor("text:Cancelled");
    await progress(11, "last", "running");
    expect(app.shows("text:Compacting")).toBe(false);
    inView("text:Cancelled");
  });
}

test("context separates sent prompt, pre-trim skill and estimated tool results", async () => {
  const { handlers } = chatGateway({
    "context.breakdown": () => ({
      session_key: "s-1", turn: 7, dynamic_bytes_sent: 20,
      layers: [
        { name: "identity", zone: "stable", bytes: 100, tokens: 25 },
        { name: "skill_instructions", zone: "dynamic", bytes: 80, tokens: 20 },
      ],
      tools: [{ name: "Edit", schema_bytes: 70, description_bytes: 30 }],
      messages: { tool_results: 9, reasoning: 0, other: 2 },
    }),
  });
  const app = await openChat(handlers);
  expect(rpcParams(app, "context.breakdown")).toHaveLength(0);
  await app.press("Context");
  await app.waitFor("Last measured request · turn 7");
  expect(app.texts()).toContain("System Prompt · 120 bytes sent");
  expect(app.texts()).toContain("Skill · 80 bytes before trimming (part of System Prompt)");
  expect(app.texts()).toContain("Tool schemas · 100 bytes");
  expect(app.texts()).toContain("Tool results · 9 estimated tokens");
  expect(app.texts()).toContain("Provider input · Unknown");
  expect(rpcParams(app, "context.breakdown")).toEqual([{ session_key: "s-1" }]);
});

test("Context restores trigger focus and ignores replies after closing or changing conversation", async () => {
  const result = { session_key: "s-1", turn: 7, dynamic_bytes_sent: 0, layers: [], tools: [],
    messages: { tool_results: 0, reasoning: 0, other: 0 } };
  const replies: (() => void)[] = [];
  let observeRequest: (() => void) | undefined;
  const { handlers } = chatGateway({ "context.breakdown": () => new Promise((resolve) => {
    replies.push(() => resolve(result));
    observeRequest?.();
  }) });
  const app = await openChat(handlers);
  const discardPendingContext = async (open: () => Promise<void>, dismiss: () => Promise<void>, switched = false) => {
    const requested = new Promise<boolean>(resolve => { observeRequest = () => resolve(true); });
    const opening = open();
    let dismissing: Promise<void> | undefined;
    try {
      expect(await Promise.race([requested, opening.then(() => false)])).toBe(true);
      await waitForView("Close Context to be shown", () => app.shows("Close Context"));
      dismissing = dismiss();
      await waitForView("Close Context to be gone", () => !app.shows("Close Context"));
      if (switched) await waitForView("Earlier answer to be gone", () => !app.shows("Earlier answer"));
    } finally {
      observeRequest = undefined;
      for (const reply of replies.splice(0)) reply();
      await Promise.all([opening, dismissing]);
    }
    expect(app.shows("Last measured request · turn 7")).toBe(false);
  };
  const close = () => app.press("Close Context");
  const reopenWithKeyboard = () => app.keyboard.press("enter");
  await discardPendingContext(() => app.press("label:Context"), close);
  await discardPendingContext(reopenWithKeyboard, close);
  await discardPendingContext(reopenWithKeyboard, () => app.press("label:Start new conversation"), true);
  expect(rpcParams(app, "context.breakdown")).toEqual(Array.from({ length: 3 }, () => ({ session_key: "s-1" })));
});

test("assistant Markdown uses callouts and bounded Mermaid with source fallback", async () => {
  const history = [
    "Earlier answer", "", "> [!NOTE]", "> Read the docs.", "", "https://example.com/manual", "",
    "```mermaid", "flowchart TD", "A[Start] --> B[Done]", "```", "",
    "```mermaid", "sequenceDiagram", "A->>B: plain fallback", "```", "",
    "[Do not open](javascript:alert%281%29)", "<!--aleph-mermaid:0-->",
  ].join("\n");
  const { handlers } = chatGateway({ "chat.history": () => ({
    session_key: "s-1", messages: [{ role: "assistant", content: history, timestamp: "t0" }], active_run: null,
  }) });
  const app = await openChat(handlers);
  await app.waitFor("Read the docs.");
  await app.waitFor("text:https://example.com/manual");
  await app.waitFor("label:Mermaid flowchart: Start, Done");
  await app.waitFor("Mermaid source · unsupported diagram");
  await app.waitFor("Do not open");
  expect(app.texts()).toContain("<!--aleph-mermaid:0-->");
});

for (const transition of ["different subject", "revoked snapshot", "new session"]) {
  test(`workspace ignores late Canvas after ${transition}`, async () => {
    const held = deferredReply<void>();
    let revoked = false;
    const canvas = { id: "private", title: "Private drawing", revision: 1, shapes: [], created_at_ms: 1, updated_at_ms: 1 };
    const { handlers } = chatGateway({
      "panel.capabilities.snapshot": () => revoked ? null : { revision: 4, declarations: [], project_context: { project_id: null, generation: 0 } },
      "canvas.list": () => ({ canvases: [{ ...canvas, shape_count: 0 }] }),
      "canvas.get": async () => { await held.wait(); return { canvas, selection: [] }; },
    });
    const app = await openPanel({ host: { handlers } });
    await openModuleTab(app, "Chat");
    await openCanvasWorkspace(app);
    const opening = app.press("label:Open canvas Private drawing");
    try {
      await held.started;
      if (transition === "different subject") await app.host.send("aleph.connection", { ...CONNECTED, subject: "different" });
      else if (transition === "revoked snapshot") {
        revoked = true;
        await app.host.send("aleph.event", { topic: "capabilities.changed", data: {} });
      } else await app.press("label:Open chat Release notes");
    } finally {
      held.resolve();
      await opening;
    }
    await app.waitFor("label:Open workspace");
    expect(app.shows("Back to canvases")).toBe(false);
    expect(app.shows("Private drawing")).toBe(false);
    expect(rpcCalls(app, "canvas.get")).toBe(1);
  });
}

for (const rename of [false, true]) test(`workbench regression Canvas ${rename ? "rename" : "create"} draft survives tab changes`, async () => {
  const row = { id: "one", title: "Original", shape_count: 0, revision: 3 };
  const app = await openChat(chatGateway({ "canvas.list": () => ({ canvases: [row] }) }).handlers);
  await openCanvasWorkspace(app);
  await app.press(rename ? "label:Rename canvas Original" : "New canvas");
  await app.type("label:Canvas title", " draft");
  await app.press("label:Workspace views >> Files");
  await app.press("label:Workspace views >> Canvas");
  await app.waitFor("label:Canvas title");
  expect(app.value("label:Canvas title")).toBe(rename ? "Original draft" : " draft");
  expect(rpcCalls(app, "canvas.list")).toBe(2);
  expect(rpcCalls(app, "canvas.apply") + rpcCalls(app, "canvas.create")).toBe(0);
});

for (const onReturn of [true, false]) test(`workbench regression Canvas rename conflict ${onReturn ? "on return" : "on submit"} requires review`, async () => {
  let row = { id: "one", title: "Original", shape_count: 0, revision: 3 };
  let saved = false;
  const app = await openChat(chatGateway({
    "canvas.list": () => saved ? new FixtureRefusal("Offline") : { canvases: [row] },
    "canvas.apply": params => {
      if ((params as { base_revision: number }).base_revision !== row.revision) return new FixtureRefusal("Conflict", -32031);
      saved = true;
      return { revision: row.revision + 1 };
    },
  }).handlers);
  await openCanvasWorkspace(app);
  await app.press("label:Rename canvas Original");
  await app.type("label:Canvas title", " draft");
  if (onReturn) await app.press("label:Workspace views >> Files");
  row = { ...row, title: "Remote", revision: 4 };
  if (onReturn) await app.press("label:Workspace views >> Canvas");
  else await app.press("Save canvas title");
  await app.waitFor("Current title: Remote");
  expect(app.value("label:Canvas title")).toBe("Original draft");
  await app.type("label:Canvas title", " updated");
  expect(app.shows("Current title: Remote")).toBe(true);
  expect(app.enabled("Save canvas title")).toBe(false);
  await app.press("Use current revision");
  const attempts = () => rpcParams(app, "canvas.apply").map(p => p.base_revision);
  expect(attempts()).toEqual(onReturn ? [] : [3]);
  row = { ...row, title: "Changed again", revision: 5 };
  await app.press("Save canvas title");
  await app.waitFor("Current title: Changed again");
  expect(app.value("label:Canvas title")).toBe("Original draft updated");
  expect(app.enabled("Save canvas title")).toBe(false);
  await app.press("Use current revision");
  await app.press("Save canvas title");
  await app.waitFor("The change was saved. Refresh to load the updated library.");
  expect(attempts()).toEqual(onReturn ? [4, 5] : [3, 4, 5]);
  expect(app.shows("label:Canvas title")).toBe(false);
  expect(rpcParams(app, "canvas.apply").at(-1)?.ops).toEqual([{ op: "set_doc_meta", title: "Original draft updated" }]);
});

test("workbench regression Canvas rename conflict keeps input when reloading fails and clears on revocation", async () => {
  let offline = false;
  const row = { id: "one", title: "Original", shape_count: 0, revision: 3 };
  const app = await openChat(chatGateway({
    "canvas.list": () => offline ? new FixtureRefusal("Offline") : { canvases: [row] },
    "canvas.apply": () => new FixtureRefusal("Conflict", -32031),
  }).handlers);
  await openCanvasWorkspace(app);
  await app.press("label:Rename canvas Original");
  await app.type("label:Canvas title", " draft");
  offline = true;
  await app.press("Save canvas title");
  await app.waitFor("Could not load the Canvas library.");
  expect(app.value("label:Canvas title")).toBe("Original draft");
  expect(app.enabled("Save canvas title")).toBe(false);
  offline = false;
  row.revision = 4;
  await app.press("Refresh canvases");
  await app.waitFor("Use current revision");
  await app.press("label:Workspace views >> Files");
  await app.host.send("aleph.connection", { ...CONNECTED, subject: "different" });
  await app.waitFor("label:Open workspace");
  await openCanvasWorkspace(app);
  await app.waitFor("label:Rename canvas Original");
  expect(app.shows("label:Canvas title")).toBe(false);
  expect(rpcCalls(app, "canvas.apply")).toBe(1);
});

test("workbench regression Canvas rename conflict ignores a late reply after a newer edit", async () => {
  const held = deferredReply<void>();
  const row = { id: "one", title: "Original", shape_count: 0, revision: 3 };
  const app = await openChat(chatGateway({
    "canvas.list": () => ({ canvases: [row] }),
    "canvas.apply": async () => { await held.wait(); return new FixtureRefusal("Conflict", -32031); },
  }).handlers);
  await openCanvasWorkspace(app);
  await app.press("label:Rename canvas Original");
  await app.type("label:Canvas title", " draft");
  const saving = app.press("Save canvas title");
  try {
    await held.started;
    await app.press("label:Workspace views >> Files");
    row.revision = 4;
    await app.press("label:Workspace views >> Canvas");
    await app.waitFor("label:Canvas title");
    await app.type("label:Canvas title", " newer");
  } finally {
    held.resolve();
    await saving;
  }
  await app.press("label:Workspace views >> Files");
  await app.press("label:Workspace views >> Canvas");
  await app.waitFor("Use current revision");
  expect(app.value("label:Canvas title")).toBe("Original draft newer");
  expect(rpcCalls(app, "canvas.apply")).toBe(1);
});

test("workbench regression Canvas rename keeps an unconfirmed edit until access is denied", async () => {
  const row = { id: "one", title: "Original", shape_count: 0, revision: 3 };
  let denied = false;
  const app = await openChat(chatGateway({
    "canvas.list": () => ({ canvases: [row] }),
    "canvas.apply": () => denied ? new FixtureRefusal("Not found", -32009) : new FixtureRefusal("Offline"),
  }).handlers);
  await openCanvasWorkspace(app);
  await app.press("label:Rename canvas Original");
  await app.type("label:Canvas title", " draft");
  await app.press("Save canvas title");
  await app.waitFor("The change could not be confirmed. Refresh the library before retrying.");
  expect(app.value("label:Canvas title")).toBe("Original draft");
  expect(app.enabled("Save canvas title")).toBe(false);
  await app.press("Refresh canvases");
  await app.waitUntil(() => app.enabled("Save canvas title"));
  denied = true;
  await app.press("Save canvas title");
  await app.waitUntil(() => !app.shows("label:Canvas title"));
  await app.press("Refresh canvases");
  await app.waitFor("label:Rename canvas Original");
  expect(app.shows("label:Canvas title")).toBe(false);
  expect(rpcCalls(app, "canvas.apply")).toBe(2);
});

test("workbench regression Canvas does not restore a rename after access is lost", async () => {
  const row = { id: "private", title: "Original", shape_count: 0, revision: 3 };
  let allowed = true;
  const app = await openChat(chatGateway({ "canvas.list": () => ({ canvases: allowed ? [row] : [] }) }).handlers);
  await openCanvasWorkspace(app);
  await app.press("label:Rename canvas Original");
  await app.type("label:Canvas title", " private");
  await app.press("label:Workspace views >> Files");
  allowed = false;
  await app.press("label:Workspace views >> Canvas");
  await app.waitFor("No canvases");
  expect(app.shows("label:Canvas title")).toBe(false);
  allowed = true;
  await app.press("Refresh canvases");
  await app.waitFor("label:Rename canvas Original");
  expect(app.shows("label:Canvas title")).toBe(false);
});

test("workbench regression denied Canvas offer preserves Files", async () => {
  const app = await openChat(chatGateway({ "canvas.get": () => new FixtureRefusal("Denied", -32008) }).handlers);
  await app.type("label:Message", "Draw");
  await app.press("Send");
  await app.waitFor("Stop");
  await app.press("label:Open conversation files");
  await app.host.send("aleph.event", { topic: "stream.agent_trace", data: { run_id: "r-1", session_key: "s-1", seq: 2,
    event: { kind: "tool_call_completed", call: { tool_name: "canvas" },
      result: { Success: { output: JSON.stringify({ canvas_id: "private" }) } } } } });
  await app.waitUntil(() => rpcCalls(app, "canvas.get") === 1);
  await app.wait(100);
  expect(app.shows("label:Close conversation files")).toBe(true);
});

test("workbench regression Research restores each live study and its history independently", async () => {
  const first = researchSnapshot();
  for (let index = 0; index < 12; index++) {
    first.findings.push({ ...first.findings[0], id: `finding-${index}`, text: `Finding ${index}` });
    first.sources.push({ ...first.sources[0], id: `source-${index}`, title: `Source ${index}` });
  }
  const next = { ...first, study_id: "second", run_id: "r-2", brief: "Second research" };
  let active = first;
  const app = await openChat(researchGateway("research", {
    "chat.history": () => ({ session_key: first.session_key, active_run: active.run_id, session: { mode: "research" },
      messages: [{ role: "assistant", content: "Earlier answer", run_id: active === first ? "old" : first.run_id }] }),
    "research.list": () => ({ items: [next, first] }),
    "research.get": params => (params as { study_id: string }).study_id === first.study_id ? first : next,
  }));
  await app.waitFor(first.brief);
  await app.press("label:Research sections >> Findings");
  const scrollStudy = async (brief: string, distance: number) => {
    const top = app.layout(brief)!.y;
    await app.scroll(brief, distance);
    const y = app.layout(brief)!.y;
    expect(y).toBeLessThan(top);
    return y;
  };
  const firstY = await scrollStudy(first.brief, 70);
  active = next;
  await app.host.send("aleph.event", { topic: "connection.stale", data: { dropped: 1 } });
  await app.waitFor(next.brief);
  await app.press("label:Research sections >> Sources");
  const nextY = await scrollStudy(next.brief, 125);
  await app.press("Research history");
  await app.press(first.brief);
  await app.waitFor("Small difference");
  expect(app.layout(first.brief)!.y).toBe(firstY);
  await app.press("Research history");
  await app.press(next.brief);
  await app.waitFor("label:Filter sources");
  expect(app.layout(next.brief)!.y).toBe(nextY);
  await app.press("Research history");
  await app.press("label:Workspace views >> Files");
  await app.press("label:Workspace views >> Research");
  await app.waitFor(first.brief);
  expect(app.shows("label:Filter sources")).toBe(false);
});

test("workspace empty directory keeps focus and a Canvas hint rechecks only its target", async () => {
  const reads: string[] = [];
  const { handlers } = chatGateway({
    "canvas.list": () => ({ canvases: [] }),
    "canvas.get": params => {
      const id = (params as { canvas_id: string }).canvas_id;
      reads.push(id);
      return { canvas: { id, title: id, revision: reads.length, shapes: [], created_at_ms: 1, updated_at_ms: 1 }, selection: [] };
    },
  });
  const app = await openChat(handlers, { clock: {}, reducedMotion: true });
  await app.type("label:Message", "Draw");
  await app.press("Send");
  await app.waitFor("Stop");
  await openCanvasWorkspace(app);
  await app.waitFor("No canvases");
  await app.host.send("aleph.event", { topic: "stream.agent_trace", data: { run_id: "r-1", session_key: "s-1", seq: 2,
    event: { kind: "tool_call_completed", call: { tool_name: "canvas" },
      result: { Success: { output: JSON.stringify({ canvas_id: "specific" }) } } } } });
  await app.waitFor("Open Canvas · specific");
  expect(app.shows("No canvases")).toBe(true);
  expect(app.shows("Back to canvases")).toBe(false);
  await app.press("Open Canvas · specific");
  await app.waitFor("Back to canvases");
  expect(reads).toEqual(["specific", "specific"]);
});

test("workspace tray cannot restore a different subject's files", async () => {
  let items = [{ id: "old", filename: "private.md", mime_type: "text/markdown", size: 3 }];
  const state = { ...CONNECTED, workspace_tray: true };
  const app = await openPanel({ storage: {}, host: { handlers: {
    ...gateway({ "artifacts.tray": () => ({ items }) }), "aleph.connection": () => state,
  } } });
  await app.press("label:Open file tray");
  await app.waitFor("label:Attach private.md");
  items = [];
  await app.host.send("aleph.connection", { ...state, subject: "another" });
  await app.waitFor("label:Open file tray");
  expect(app.shows("label:Attach private.md")).toBe(false);
  await app.press("label:Open file tray");
  await app.waitUntil(() => rpcCalls(app, "artifacts.tray") === 2);
  expect(app.shows("label:Attach private.md")).toBe(false);
});

test("workspace restores composer focus when the opener loses authorization", async () => {
  let granted = true;
  const { handlers } = chatGateway({
    "panel.capabilities.snapshot": () => granted ? { revision: 4, declarations: [], project_context: { project_id: null, generation: 0 } } : null,
    "browser.workspace": () => ({ type: "tabs", tabs: [] }),
  });
  const app = await openChat({ ...handlers, "aleph.connection": () => ({ ...CONNECTED, native_browser_workspace: true }) }, { clock: {} });
  await app.press("id:panel-main-pane >> label:Browser");
  await app.waitFor("label:Back to Chat");
  await app.wait(100);
  granted = false;
  await app.host.send("aleph.event", { topic: "capabilities.changed", data: {} });
  await app.waitUntil(() => !app.shows("label:Back to Chat"));
  await app.wait(100);
  await app.keyboard.press("a");
  expect(app.value("label:Message")).toBe("a");
});

for (const change of ["none", "switch", "tab", "document", "generation", "url", "denied", "missing epoch"] as const) {
  test(`Website feedback checks the displayed browser frame · ${change}`, async () => {
    const tabs = ["alpha", "beta"].map(id => ({ id, generation: 3, engine: "chromium", url: `https://${id}.test/` }));
    const { screenshot } = designSelectionFixture();
    let checking = false;
    let release!: () => void;
    const held = new Promise<void>(resolve => { release = resolve; });
    const app = await openChat({ ...chatGateway({ "browser.workspace": async params => {
      const request = params as { action: string; tab: string };
      if (request.action === "list") return { type: "tabs", tabs };
      const tab = tabs.find(item => item.id === request.tab)!;
      if (checking && change === "switch") await held;
      if (checking && change === "denied") return new FixtureRefusal("Access revoked", -32008);
      const current = checking && change === "url" ? { ...tab, url: "https://redirect.test/" }
        : checking && change === "tab" ? { ...tab, id: "beta" } : tab;
      return { type: "frame", tab: checking && change === "generation" ? { ...tab, generation: 4 } : current,
        frame: { document_epoch: change === "missing epoch" ? undefined : checking && change === "document" ? 8 : 7,
          viewport: { width: 320, height: 240 }, jpeg_base64_chunks: [checking ? "different" : screenshot] } };
    } }).handlers, "aleph.connection": () => ({ ...CONNECTED, native_browser_workspace: true }) }, { clock: {}, reducedMotion: true });
    await app.press("id:panel-main-pane >> label:Browser");
    await app.waitFor("id:desktop-browser-frame");
    checking = true;
    const click = app.press("Website feedback");
    try {
      await app.waitUntil(() => rpcCalls(app, "browser.workspace") >= 3 || rpcCalls(app, "browser.design_preview") > 0);
      if (change === "switch") await app.press("text:https://beta.test/");
    } finally { release(); await click; }
    expect(rpcCalls(app, "browser.design_preview")).toBe(0);
    expect(rpcParams(app, "browser.workspace")[2]).toMatchObject({ action: "tab", tab: "alpha", generation: 3, command: { action: "frame" } });
    await app.type("label:Message", "Check the page");
    await app.press("Send");
    const [sent] = rpcParams(app, "chat.send");
    if (change === "none") {
      expect(sent.message).toContain("Website feedback");
      expect(sent.message).toContain("https://alpha.test/");
      expect(sent.message).toContain('"width": 320');
      expect(sent.attachments).toMatchObject([{ mime_type: "image/jpeg", data: screenshot }]);
    } else {
      expect(sent.message).toBe("Check the page");
      expect(sent.attachments ?? []).toEqual([]);
    }
    for (const method of ["canvas.apply", "canvas.create", "workbench.create", "workbench.apply"]) expect(rpcCalls(app, method)).toBe(0);
  });
}

test("workspace resumes the last browser tab with its fresh generation", async () => {
  let generation = 1;
  const tabs = () => (generation === 1 ? ["alpha", "beta"] : ["beta"]).map(id => ({ id, generation, engine: "native", url: `https://${id}.test` }));
  const app = await openChat({ ...chatGateway({ "browser.workspace": params => {
    const request = params as { action: string; tab: string };
    return request.action === "list" ? { type: "tabs", tabs: tabs() } : { type: "tab", tab: tabs().find(row => row.id === request.tab) };
  } }).handlers, "aleph.connection": () => ({ ...CONNECTED, native_browser_workspace: true }) }, { clock: {} });
  await submitLocal(app, "/browser alpha");
  await app.press("text:https://beta.test");
  await app.press("label:Workspace views >> Canvas");
  generation++;
  await app.press("label:Workspace views >> Browser");
  await app.waitFor("label:Browser address");
  const frames = rpcParams(app, "browser.workspace").filter(row => row.action === "tab");
  expect(frames[frames.length - 1]).toMatchObject({ tab: "beta", generation: 2 });
});

test("workspace releases hidden viewers after a tab switch", async () => {
  const tab = { id: "one", generation: 7, engine: "native", url: "about:blank" };
  const app = await openChat({ ...chatGateway({ "browser.workspace": params => (params as { action: string }).action === "list"
    ? { type: "tabs", tabs: [tab] } : { type: "tab", tab } }).handlers,
    "aleph.connection": () => ({ ...CONNECTED, native_browser_workspace: true }) }, { clock: {}, reducedMotion: true });
  await app.press("id:panel-main-pane >> label:Browser");
  await app.waitUntil(() => rpcCalls(app, "browser.workspace") > 1);
  await app.press("label:Workspace views >> Canvas");
  await app.waitFor("New canvas");
  const before = rpcCalls(app, "browser.workspace");
  await app.wait(1500);
  const hiddenFrameRequests = rpcCalls(app, "browser.workspace") - before;
  expect(hiddenFrameRequests).toBe(0);
});

for (const platform of ["linux", "macos", "web"] as const) test(`workspace resize uses the mouse, keyboard and reset on ${platform}`, async () => {
  const app = await openChat(chatGateway().handlers, { platform });
  await app.setViewport(1480, 844);
  await app.press("label:Open workspace");
  await app.waitFor("label:Reset workspace width");
  const width = () => app.layout("id:panel-workspace-pane")!.width;
  const initial = width();
  await app.wait(100);
  await app.press("label:Reset workspace width");
  await app.keyboard.press("ArrowLeft");
  expect(width()).toBe(initial + 24);
  await app.press("label:Reset workspace width");
  expect(width()).toBe(initial);
  await app.drag("label:Resize workspace", { x: -70 });
  expect(width()).toBeGreaterThan(initial);
  await app.press("label:Reset workspace width");
  expect(width()).toBe(initial);
});

test("workspace opens a Canvas link without a session and rechecks on return", async () => {
  const canvas = { id: "linked", title: "Linked", revision: 1, shapes: [], created_at_ms: 1, updated_at_ms: 1 };
  const app = await openPanel({ platform: "web", host: { handlers: { ...gateway({
    "canvas.list": () => ({ canvases: [] }), "canvas.get": () => ({ canvas, selection: [] }),
  }), "aleph.initialRoute": () => null } } });
  await openModuleTab(app, "Chat");
  await app.host.send("aleph.route.changed", { canvas: canvas.id });
  await app.waitFor("Back to canvases");
  await app.press("Close Canvas library");
  await app.press("label:Open workspace");
  await app.waitFor("Back to canvases");
  expect(rpcParams(app, "canvas.get")).toEqual([{ canvas_id: canvas.id }, { canvas_id: canvas.id }]);
  await app.press("Back to canvases");
  await app.waitFor("No canvases");
  await app.press("New canvas");
  await app.waitFor("label:Canvas title");
});

test("Chat toggles the workspace and restores its selected view", async () => {
  const { handlers } = chatGateway();
  const app = await openChat(handlers);
  await app.setViewport(1320, 844);
  await app.press("label:Open workspace");
  await app.waitFor("label:Close conversation files");
  await app.press("label:Collapse workspace");
  await openCanvasWorkspace(app);
  await app.waitFor("label:Close Canvas library");
  await app.press("label:Collapse workspace");
  await app.setViewport(390, 844);
  await app.press("label:Open workspace");
  await app.waitFor("label:Close Canvas library");
  expect(app.shows("label:Message")).toBe(false);
  await app.press("Back");
  await app.waitFor("label:Open workspace");
  expect(app.shows("label:Message")).toBe(true);
});

test("Chat counts distinct conversation files from live invalidations without reopening the workspace", async () => {
  let filenames = ["existing.txt"];
  const { handlers } = chatGateway({
    "artifacts.summary": (params) => ({ session_key: (params as { session_key: string }).session_key,
      items: filenames.map((filename) => ({ id: filename, filename, size: 1, text_preview: true })) }),
  });
  const app = await openChat(handlers);
  await app.waitUntil(() => rpcCalls(app, "artifacts.summary") === 1);
  expect(app.shows("label:Open workspace")).toBe(true);
  expect(app.shows("1")).toBe(false);
  filenames = [...filenames, "new.txt"];
  await app.host.send("aleph.event", { topic: "session.artifact", data: { session_key: "unrelated" } });
  expect(rpcCalls(app, "artifacts.summary")).toBe(1);
  const arrival = { topic: "session.artifact", data: { session_key: "s-1" } };
  await app.host.send("aleph.event", arrival);
  await app.waitFor("1");
  await app.host.send("aleph.event", arrival);
  await app.waitUntil(() => rpcCalls(app, "artifacts.summary") === 3);
  expect(app.shows("1")).toBe(true);
  expect(app.shows("2")).toBe(false);
  await app.press("label:Open workspace");
  await app.waitFor("label:Preview new.txt");
  expect(app.shows("1")).toBe(false);
  expect(rpcCalls(app, "artifacts.summary")).toBe(3);
});

test("Chat reveals live Canvas output and respects dismissal within that run", async () => {
  const canvas = (id: string) => ({ id, title: id, revision: 0, shapes: [], created_at_ms: 1, updated_at_ms: 1 });
  let run = "first-run";
  let running: string | null = null;
  const admission = deferredReply<void>();
  const { handlers } = chatGateway({
    "chat.history": () => ({ session_key: "s-1", active_run: running,
      messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }] }),
    "chat.send": async () => {
      running = run;
      if (run === "second-run") await admission.wait();
      return { session_key: "s-1", run_id: run, streaming: true };
    },
    "canvas.list": () => ({ canvases: [] }),
    "canvas.get": (params) => ({ canvas: canvas((params as { canvas_id: string }).canvas_id), selection: [] }),
  });
  const app = await openChat(handlers);
  const completion = (run_id: string, seq: number, id: string, session_key?: string) =>
    app.host.send("aleph.event", { topic: "stream.agent_trace", data: { run_id, seq, session_key,
      event: { kind: "tool_call_completed", call: { tool_name: "canvas" },
        result: { Success: { output: JSON.stringify({ canvas_id: id }) } } } } });
  await completion("historical", 2, "old");
  expect(app.shows("label:Open workspace")).toBe(true);
  await app.type("label:Message", "Draw a square");
  await app.press("Send");
  await app.waitFor("Stop");
  await completion(run, 2, "unrelated", "other-session");
  expect(app.shows("label:Open workspace")).toBe(true);
  await completion(run, 2, "first-drawing");
  await app.waitFor("Back to canvases");
  await completion(run, 3, "new-drawing");
  await app.waitUntil(() => rpcCalls(app, "canvas.get") === 2);
  await app.press("label:Close Canvas library");
  await completion(run, 4, "same-run-drawing");
  expect(app.shows("label:Open workspace")).toBe(true);
  expect(rpcParams(app, "canvas.get")).toEqual([{ canvas_id: "first-drawing" }, { canvas_id: "new-drawing" }]);
  running = null;
  await app.host.send("aleph.event", { topic: "stream.run_complete", data: { run_id: run, seq: 5 } });
  await app.waitUntil(() => !app.shows("Stop"));
  run = "second-run";
  await app.type("label:Message", "Draw a circle");
  const sending = app.press("Send");
  try {
    await admission.started;
    await completion(run, 1, "second-drawing");
    await completion("another-run", 2, "another-drawing");
    expect(app.shows("label:Open workspace")).toBe(true);
  } finally {
    admission.resolve();
    await sending;
  }
  await app.waitFor("Back to canvases");
  await app.waitUntil(() => rpcCalls(app, "canvas.get") === 3);
  expect(rpcParams(app, "canvas.get")).toEqual([
    { canvas_id: "first-drawing" }, { canvas_id: "new-drawing" }, { canvas_id: "second-drawing" },
  ]);
});

test("conversation file previews render Markdown and preserve literal text", async () => {
  const content = "# Release notes\n\n**Ready for review.**";
  const files = [
    { id: "notes", filename: "release.md", mime_type: "text/markdown; charset=utf-8" },
    { id: "plain", filename: "literal.txt", mime_type: "text/plain" },
  ];
  const { handlers } = chatGateway({
    "artifacts.summary": () => ({ session_key: "s-1", items: files.map((file) => ({ ...file, size: content.length, text_preview: true })) }),
    "artifacts.read_text": (params) => {
      const { id } = params as { id: string };
      return { ...files.find((file) => file.id === id), content, truncated: id === "notes" };
    },
  });
  const app = await openChat(handlers);
  await app.setViewport(1320, 844);
  await app.press("label:Open conversation files");
  await app.waitFor("label:Preview release.md");
  expect(app.shows("Earlier answer")).toBe(true);
  expect(app.shows("label:Message")).toBe(true);
  await app.press("label:Preview release.md");
  await app.waitFor("Release notes");
  await app.waitFor("Ready for review.");
  expect(app.shows("Preview truncated.")).toBe(true);
  await app.setViewport(390, 844);
  await app.waitFor("Ready for review.");
  expect(app.shows("label:Message")).toBe(false);
  await app.setViewport(1320, 844);
  await app.waitFor("label:Message");
  await app.press("Back to files");
  await app.press("label:Preview literal.txt");
  await app.waitFor("text:" + content);
  expect(app.shows("Preview truncated.")).toBe(false);
  expect(rpcParams(app, "artifacts.read_text")).toEqual([
    { session_key: "s-1", id: "notes" }, { session_key: "s-1", id: "plain" },
  ]);
  await app.press("label:Close conversation files");
  await app.waitFor("label:Open conversation files");
  expect(app.shows("text:" + content)).toBe(false);
});

test("Chat pins a session artifact and attaches the retained bytes from its tray", async () => {
  const item = { id: "pinned-file", filename: "release.md", mime_type: "text/markdown", size: 3 };
  const { handlers } = chatGateway({
    "artifacts.summary": () => ({ session_key: "s-1", items: [{ ...item, id: "notes", text_preview: true }] }),
    "artifacts.tray": (params) => {
      switch ((params as { op: string }).op) {
        case "pin_artifact": return { item };
        case "list": return { items: [item] };
        case "read": return { filename: item.filename, size: item.size, offset: 0, data: ["YWJj"] };
        default: throw new Error("Unexpected tray operation");
      }
    },
  });
  handlers["aleph.connection"] = () => ({ ...CONNECTED, workspace_tray: true });
  const app = await openChat(handlers);
  await app.setViewport(1320, 844);
  await app.press("label:Open conversation files");
  await app.press("label:Pin release.md");
  await app.press("label:Attach release.md");
  await app.waitFor("label:Remove release.md");
  expect(rpcParams(app, "artifacts.tray")).toEqual([
    { op: "pin_artifact", session_key: "s-1", id: "notes" },
    { op: "list" }, { op: "read", id: "pinned-file", offset: 0 },
  ]);
});

test("project chat reopens its bound workspace and opens a published document on demand", async () => {
  const root = "/projects/release";
  const url = "/artifact/report?cap=test-token";
  const report = { id: "report", filename: "summary.html", size: 42, browser_preview: true };
  const { handlers } = chatGateway({
    "chat.history": () => ({ session_key: "s-1", session: { project_id: "p-release" },
      messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }] }),
    "projects.workspace.list": () => ({ root_bound: true, workspace_path: root,
      entries: [{ name: "notes.txt", is_dir: false, size: 13 }] }),
    "projects.workspace.read": () => ({ content: "Release notes from the bound folder" }),
    "artifacts.summary": () => ({ session_key: "s-1", items: [report] }),
    "artifacts.list": () => ({ session_key: "s-1", items: [{ id: report.id, url }] }),
  });
  const app = await openChat({ ...handlers,
    "aleph.connection": () => ({ ...CONNECTED, browser_origin: "https://aleph.test" }),
  });
  await app.press("label:Open conversation files");
  await app.waitFor("label:Open summary.html in browser");
  expect(rpcCalls(app, "artifacts.list")).toBe(0);
  expect(app.openedUrls()).toEqual([]);
  await app.press("Project workspace");
  await app.waitFor(root);
  await app.press("label:Open file notes.txt");
  await app.waitFor("Release notes from the bound folder");
  expect(rpcParams(app, "projects.workspace.list")).toEqual([{ project_id: "p-release" }]);
  expect(rpcParams(app, "projects.workspace.read")).toEqual([{ project_id: "p-release", rel_path: "notes.txt" }]);
  await app.press("Published files");
  await app.press("label:Open summary.html in browser");
  expect(rpcParams(app, "artifacts.list")).toEqual([{ session_key: "s-1" }]);
  expect(app.openedUrls()).toEqual([`https://aleph.test${url}`]);
});

test("Web conversation downloads address the selected file even without a preview", async () => {
  const row = { id: "archive", filename: "archive.bin", size: 90, text_preview: false, image_preview: false };
  const { handlers } = chatGateway({
    "artifacts.summary": () => ({ session_key: "s-1", items: [row] }),
  });
  const downloadHost = { ...handlers, "aleph.downloadArtifact": () => ({ error: { code: 404 } }) };
  const app = await openChat(downloadHost, { platform: "web" });
  await app.press("label:Open conversation files");
  await app.press("label:Download archive.bin");
  await app.waitFor("Could not download this file.");
  expect(app.host.calls().filter(({ name }) => name === "aleph.downloadArtifact").map(({ data }) => data))
    .toEqual([{ session_key: "s-1", id: "archive", size: 90 }]);
});

test("conversation image preview uses scoped bytes and clears when closed", async () => {
  const png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNQbN0NAAIsAWIjQg4GAAAAAElFTkSuQmCC";
  const image = { id: "screenshot", filename: "screenshot.png", mime_type: "image/png", size: atob(png).length };
  const { handlers } = chatGateway({
    "artifacts.summary": () => ({ session_key: "s-1", items: [
      { ...image, image_preview: true, text_preview: false },
      { id: "vector", filename: "vector.svg", mime_type: "image/svg+xml", size: 10, image_preview: false, text_preview: false },
    ] }),
    "artifacts.read_image": () => ({ ...image, data: png }),
  });
  const app = await openChat(handlers);
  await app.press("label:Open conversation files");
  await app.waitFor("screenshot.png");
  expect(app.shows("label:Preview vector.svg")).toBe(false);
  await app.press("label:Preview screenshot.png");
  await app.waitFor("label:Image preview for screenshot.png");
  expect(rpcParams(app, "artifacts.read_image")).toEqual([{ session_key: "s-1", id: "screenshot" }]);
  await app.press("Back to files");
  expect(app.shows("label:Image preview for screenshot.png")).toBe(false);
});

test("an open live Mermaid fence remains readable code", async () => {
  const { handlers } = chatGateway();
  const app = await openChat(handlers);
  await app.type("label:Message", "draw a diagram");
  await app.press("Send");
  await app.host.send("aleph.event", chunk("```mermaid\nflowchart LR\nA[Live start] --> B[Live end]"));
  await app.waitFor("text:flowchart LR\nA[Live start] --> B[Live end]");
  expect(app.shows("label:Mermaid flowchart: Live start, Live end")).toBe(false);
});

test("stopping keeps the complete received answer", async () => {
  const { handlers } = chatGateway();
  const app = await openChat(handlers, { clock: {}, reducedMotion: false });
  await app.type("label:Message", "Stream a burst");
  await app.press("Send");
  await app.waitFor("Stop");
  const burst = `Live prefix ${"正文👩🏽‍💻 ".repeat(64)} newest marker`;
  await app.host.send("aleph.event", chunk(burst));
  await app.press("Stop");
  expect(rpcParams(app, "chat.abort")).toHaveLength(1);
  await app.waitUntil(() => app.texts().includes(burst));
});

test("a run error keeps the complete received answer", async () => {
  const { handlers } = chatGateway();
  const app = await openChat(handlers, { clock: {}, reducedMotion: false });
  await app.type("label:Message", "Stream before an error");
  await app.press("Send");
  await app.waitFor("Stop");
  await app.host.send("aleph.event", chunk(`Before failure ${"正文 ".repeat(64)} final received words`));
  await app.host.send("aleph.event", {
    topic: "stream.run_error", data: { run_id: "r-1", error: "Fixture ended the run" },
  });
  await app.waitFor("The reply failed: Fixture ended the run");
  expect(app.texts().some((text) => text.includes("final received words"))).toBe(true);
});

test("a session opens in chat and its reply streams in, then history takes over", async () => {
  const { handlers, complete } = chatGateway();
  const app = await openChat(handlers);
  expect(rpcParams(app, "chat.history")[0]).toEqual({ session_key: "s-1", limit: 200, scrollback: {}, context_progress: true, run_observation: {} });

  await app.type("label:Message", "你好");
  await app.press("Send");
  await app.waitFor("Stop");
  const [sent] = rpcParams(app, "chat.send");
  expect(sent.message).toBe("你好");
  expect(sent.session_key).toBe("s-1");
  expect(sent.channel).toBe("gui:chat");
  expect(sent.stream).toBe(true);
  expect(String(sent.idempotency_key)).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);

  await app.host.send("aleph.event", chunk("Hel"));
  await app.host.send("aleph.event", { topic: "stream.response_chunk", data: { run_id: "other", delta: "nope" } });
  await app.host.send("aleph.event", chunk("lo"));
  await app.waitFor("Hello");
  expect(app.shows("nope")).toBe(false);

  complete("Hello, world");
  const loads = rpcParams(app, "chat.history").length;
  await app.host.send("aleph.event", { topic: "stream.run_complete", data: { type: "run_complete", run_id: "r-1" } });
  await app.waitFor("Hello, world");
  await app.waitFor("Stop", { state: "gone" });
  expect(app.texts().filter((text) => text === "Hello, world")).toEqual(["Hello, world"]);
  expect(rpcParams(app, "chat.history").length).toBe(loads + 1);
});

test("Thought reader switches between the admitted original and translation", async () => {
  const block = { session_key: "s-1", run_id: "r-1", block_id: "thought-1" };
  const destination = { label: "Fixture translator", revision: "1" };
  const pendingReceipt = deferredReply<void>();
  let starts = 0;
  const { handlers, complete } = chatGateway({
    "trace.by_runs": () => ({ runs: { "r-1": [{ thought_block_ref: block, text: "Original thought" }] } }),
    "thought.translation.engines": () => ({ machine: destination }),
    "thought.translation.start": async () => {
      if (++starts === 2) await pendingReceipt.wait();
      return {};
    },
    "thought.translation.cancel": () => ({}),
  });
  complete("Settled answer");
  const app = await openChat(handlers);
  await app.press("Thought blocks");
  await app.waitFor("Original thought");
  await app.press("Translate with Fixture translator");
  const [request] = rpcParams(app, "thought.translation.start");
  expect(request).toMatchObject({ block, engine: "machine", target: "en", expected_destination: destination });
  await app.host.send("aleph.event", { topic: "thought.translation.update", data: {
    request_id: request.request_id, update: { type: "completed", text: "Translated thought" },
  } });
  await app.waitFor("Translated thought");
  expect(app.shows("Original thought")).toBe(true);
  await app.press("Translation");
  await app.waitFor("Original thought", { state: "gone" });
  await app.press("Original");
  await app.waitFor("Original thought");
  expect(app.shows("Translated thought")).toBe(false);
  const starting = app.press("Translate with Fixture translator");
  await pendingReceipt.started;
  expect(rpcCalls(app, "thought.translation.start")).toBe(2);
  const pending = rpcParams(app, "thought.translation.start")[1];
  await app.press("中文");
  await app.waitFor("Cancelling translation…");
  expect(rpcParams(app, "thought.translation.cancel")).toEqual([]);
  pendingReceipt.resolve();
  await app.waitUntil(() => rpcCalls(app, "thought.translation.cancel") === 1);
  await starting;
  expect(rpcParams(app, "thought.translation.cancel")).toEqual([{ request_id: pending.request_id }]);
  await app.host.send("aleph.event", { topic: "thought.translation.update", data: {
    request_id: pending.request_id, update: { type: "completed", text: "Stale English translation" },
  } });
  expect(app.shows("Stale English translation")).toBe(false);
  await app.press("Translate with Fixture translator");
  expect(rpcParams(app, "thought.translation.start")[2]?.target).toBe("zh");
  await app.press("Back to conversation");
  await app.waitFor("Settled answer");
});

test("an older page failure is retryable without losing the visible transcript", async () => {
  let olderCalls = 0;
  const messages = Array.from({ length: 30 }, (_, index) => ({
    message_id: `tail-${index}`, timestamp: "same", role: "assistant",
    content: index === 29 ? "Earlier answer" : `Reply ${index}`,
  }));
  const { handlers } = chatGateway({ "chat.history": (params) => {
    const before = (params as { scrollback?: { before?: string } }).scrollback?.before;
    if (before) {
      ++olderCalls;
      if (olderCalls === 1) return { session_key: "s-1", messages };
      return { session_key: "s-1", active_run: "untrusted-older-status",
        messages: [{ message_id: "older", timestamp: "same", role: "user", content: "First saved message" }],
        scrollback: { requested_before: before, next_before: null, status: "ready" } };
    }
    return { session_key: "s-1", messages,
      scrollback: { requested_before: null, next_before: "older-boundary", status: "ready" } };
  } });
  const app = await openChat(handlers);
  await app.press("Load older messages");
  await app.waitFor("Older messages could not be loaded.");
  expect(app.texts()).toContain("Earlier answer");
  await app.press("Retry older messages");
  await app.waitFor("No earlier messages");
  expect(app.texts()).toContain("Earlier answer");
  expect(app.texts()).not.toContain("Stop");
  await app.scroll("id:chat-transcript", -5000);
  await app.waitFor("First saved message");
  expect(rpcParams(app, "chat.history").slice(1).map((params) => params.scrollback)).toEqual([
    { before: "older-boundary" }, { before: "older-boundary" },
  ]);
});

test("a successful reply keeps revealing before terminal history replaces its live row", async () => {
  const reply = `Reply start ${"visible text ".repeat(48)}Reply end`;
  let ended = false;
  const { handlers } = chatGateway({
    "chat.history": () => ({
      session_key: "s-1", active_run: null,
      messages: [
        { role: "assistant", content: "Earlier answer", timestamp: "t0" },
        ...(ended ? [{ role: "assistant", content: reply, run_id: "r-1", timestamp: "t1" }] : []),
      ],
    }),
  });
  const app = await openChat(handlers, { clock: {}, reducedMotion: false });
  await app.type("label:Message", "start a long reply");
  await app.press("Send");
  await app.waitFor("Stop");
  await app.host.send("aleph.event", chunk(reply, 1));
  await app.wait(200);
  expect(app.shows("text:" + reply)).toBe(false);
  expect(app.shows("id:chat-reveal-edge")).toBe(true);
  const reads = rpcParams(app, "chat.history").length;
  ended = true;
  await app.host.send("aleph.event", { topic: "stream.run_complete", data: { run_id: "r-1", seq: 2 } });
  await app.wait(200);
  expect(rpcParams(app, "chat.history").length).toBe(reads);
  expect(app.shows("text:" + reply)).toBe(false);
  expect(app.shows("id:chat-reply-status")).toBe(true);
  await app.wait(6500);
  await app.waitFor("Thought blocks");
  expect(app.shows("id:chat-reveal-edge")).toBe(false);
  expect(app.shows("id:chat-reply-status")).toBe(false);
  expect(rpcParams(app, "chat.history").length).toBe(reads + 1);
});

test("terminal history gets one follow-up when the committed stamp arrives late", async () => {
  let readsAfterTerminal = 0;
  let ended = false;
  const { handlers } = chatGateway({
    "chat.history": () => ({
      session_key: "s-1", active_run: null,
      messages: [
        { role: "assistant", content: "Earlier answer", timestamp: "t0" },
        ...(ended && ++readsAfterTerminal >= 2
          ? [{ role: "assistant", content: "Stamped answer", run_id: "r-1", timestamp: "t2" }]
          : []),
      ],
    }),
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "wait for the stamp");
  await app.press("Send");
  await app.waitFor("Stop");
  await app.host.send("aleph.event", chunk("Transient answer", 1));
  ended = true;
  await app.host.send("aleph.event", { topic: "stream.run_complete", data: { run_id: "r-1", seq: 2 } });
  await app.waitFor("Stamped answer");
  expect(readsAfterTerminal).toBe(2);
  expect(app.shows("Transient answer")).toBe(false);
  expect(app.shows("Unconfirmed turn")).toBe(false);
});

test("an older unconfirmed preview does not retry an already stamped completion", async () => {
  let sends = 0;
  let stamped = false;
  const { handlers } = chatGateway({
    "chat.send": () => ({ run_id: `r-${++sends}`, session_key: "s-1", streaming: true }),
    "chat.history": () => ({
      session_key: "s-1", active_run: null,
      messages: [
        { role: "assistant", content: "Earlier answer", timestamp: "t0" },
        ...(stamped ? [{ role: "assistant", content: "Stamped second turn", run_id: "r-2", timestamp: "t2" }] : []),
      ],
    }),
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "first turn");
  await app.press("Send");
  await app.waitFor("Stop");
  await app.host.send("aleph.event", { topic: "stream.run_complete", data: { run_id: "r-1", seq: 1 } });
  await app.waitFor("Unconfirmed turn");
  await app.type("label:Message", "second turn");
  await app.press("Send");
  await app.waitFor("Stop");
  const loads = rpcParams(app, "chat.history").length;
  stamped = true;
  await app.host.send("aleph.event", { topic: "stream.run_complete", data: { run_id: "r-2", seq: 1 } });
  await app.waitFor("Stamped second turn");
  await app.waitFor("Unconfirmed turn");
  await new Promise((resolve) => setTimeout(resolve, 750));
  expect(rpcParams(app, "chat.history").length).toBe(loads + 1);
});

test("text and authorized tool rows interleave without moving on finish", async () => {
  const { handlers, complete } = chatGateway();
  const app = await openChat(handlers, { clock: {}, reducedMotion: false });
  await app.type("label:Message", "edit the file");
  await app.press("Send");
  await app.waitFor("Stop");
  const before = `Before tool ${"x".repeat(160)} prior text end`;
  await app.host.send("aleph.event", chunk(before, 1));
  await app.host.send("aleph.event", toolEvent(toolStart, 3));
  await app.waitFor("text:" + before);
  await app.host.send("aleph.event", chunk("After tool", 4));
  await app.waitFor("After tool");
  await app.waitFor("Running");
  await app.host.send("aleph.event", toolEvent(toolFinish, 8));
  await app.host.send("aleph.event", toolEvent(toolStart, 3));
  await app.waitFor("Done");
  const seen = app.texts();
  const title = "Edit · src/main.rs";
  expect(seen.filter((text) => text === title)).toHaveLength(1);
  expect(seen.indexOf(before)).toBeLessThan(seen.indexOf(title));
  expect(seen.indexOf(title)).toBeLessThan(seen.indexOf("After tool"));
  complete("Committed answer");
  await app.host.send("aleph.event", { topic: "stream.run_complete", data: { run_id: "r-1", seq: 9 } });
  await app.waitFor("Committed answer");
  expect(app.texts().filter((text) => text === title)).toHaveLength(1);
  expect(app.texts().filter((text) => text === "Committed answer")).toHaveLength(1);
  expect(app.shows("text:" + before)).toBe(false);
});

const planStamp = (revision: string) => ({ instance_id: "fixture-core", revision });
const planChange = (revision: string, plan: unknown, session_key = "s-1") => ({
  topic: "chat.plan.changed", data: { session_key, plan_stamp: planStamp(revision), plan },
});
const numberedPlan = (count: number) => ({
  objective: "Verify the release",
  items: Array.from({ length: count }, (_, i) => ({
    number: i + 1, text: `Task ${i + 1}`, status: i === 5 ? "in_progress" : i === 4 ? "completed" : "pending",
  })),
});

test("Chat renders the restored, live and settled session plan", async () => {
  const restored = numberedPlan(6);
  restored.items[0].status = "completed";
  restored.items[1].status = "completed";
  restored.items[4].status = "pending";
  const { handlers } = chatGateway({
    "chat.history": () => ({ session_key: "s-1", plan: restored, plan_stamp: planStamp("1"),
      messages: [{ role: "assistant", content: "Earlier answer" }] }),
  });
  handlers["aleph.connection"] = () => ({ ...CONNECTED, live_events: true });
  const app = await openChat(handlers);
  await app.waitFor("5 more");
  await app.waitFor("2/6");
  await app.waitFor("label:In progress #6 Task 6");
  expect(app.shows("Task 1")).toBe(false);
  expect(app.shows("Task 2")).toBe(false);
  await app.press("label:Show 5 more tasks");
  await app.waitFor("Task 1");
  await app.waitFor("label:Completed #2 Task 2");
  expect(app.texts().filter(text => text.startsWith("Task "))).toEqual(["Task 1", "Task 2", "Task 3", "Task 4", "Task 5", "Task 6"]);
  await app.host.send("aleph.event", planChange("2", numberedPlan(7)));
  await app.waitFor("Task 7");
  await app.host.send("aleph.event", planChange("4", numberedPlan(1), "s-2"));
  await app.host.send("aleph.event", planChange("1", null));
  expect(app.shows("Task 7")).toBe(true);
  await app.host.send("aleph.event", planChange("3", numberedPlan(1)));
  await app.waitFor("0/1");
  expect(app.shows("Task 6")).toBe(false);
  await app.press("label:Collapse tasks");
  await app.waitFor("1 more");
  await app.type("label:Message", "Ship it");
  await app.press("Send");
  await app.waitFor("Stop");
  await app.host.send("aleph.event", planChange("4", { objective: "Only an objective" }));
  await app.waitFor("Only an objective");
  await app.host.send("aleph.event", planChange("5", null));
  expect(app.shows("Only an objective")).toBe(false);
});

test("Chat plan localizes controls without disturbing the subagent disclosure", async () => {
  const plan = numberedPlan(6);
  plan.items[5].text = "检查 Cafe\u0301 的发布说明";
  const { handlers } = chatGateway({
    "general_config.get": () => ({ language: "zh-CN" }),
    "subagent.tree": () => ({ nodes: [{ node_id: "c-1", parent_id: null, depth: 1, root_session: "s-1",
      task: "独立校对", lifecycle: "running", started_at_ms: 1, elapsed_ms: 0, tool_count: 0 }] }),
    "chat.history": () => ({ session_key: "s-1", messages: [], plan_stamp: planStamp("1"), plan }),
  });
  handlers["aleph.connection"] = () => ({ ...CONNECTED, live_events: true });
  const app = await openPanel({ storage: {}, host: { handlers } });
  await app.press("label:Open chat Release notes");
  await app.waitFor("另外 5 条");
  await app.waitFor(`label:进行中 #6 ${plan.items[5].text}`);
  await app.press("label:显示子智能体");
  await app.waitFor("独立校对");
  await app.press("label:再显示 5 条任务");
  await app.waitFor("收起");
  await app.press("label:收起任务");
  await app.waitFor("另外 5 条");
  expect(app.shows("独立校对")).toBe(true);
});

test("Chat plan retry keeps the last snapshot, transcript and draft", async () => {
  let reads = 0;
  const { handlers } = chatGateway({
    "chat.history": () => ++reads === 2 ? new FixtureRefusal("Unavailable") : ({
      session_key: "s-1", plan: numberedPlan(reads === 1 ? 1 : 4), plan_stamp: planStamp(String(reads)),
      messages: [{ role: "assistant", content: reads === 1 ? "Earlier answer" : "Do not replace transcript" }],
    }),
  });
  handlers["aleph.connection"] = () => ({ ...CONNECTED, live_events: true });
  const app = await openChat(handlers);
  await app.type("label:Message", "Keep my draft");
  await app.host.send("aleph.event", planChange("2", { items: [{ text: "Partial", status: "pending" }] }));
  await app.press("label:Retry plan sync");
  await app.waitUntil(() => reads === 2);
  await app.waitFor("1 more");
  await app.press("label:Retry plan sync");
  await app.waitFor("4 more");
  expect(app.shows("label:Retry plan sync")).toBe(false);
  expect(app.shows("Earlier answer")).toBe(true);
  expect(app.value("label:Message")).toBe("Keep my draft");
});

test("Chat plan buffers a newer update before history and shares a single terminal correction", async () => {
  let start!: () => void;
  let finish!: (history: unknown) => void;
  const reading = new Promise<void>((resolve) => { start = resolve; });
  const held = new Promise<unknown>((resolve) => { finish = resolve; });
  let reads = 0;
  const { handlers } = chatGateway({
    "chat.history": () => {
      if (++reads === 1) {
        start();
        return held;
      }
      return { session_key: "s-1", messages: [{ role: "assistant", content: "Settled" }],
        plan_stamp: planStamp("3"), plan: numberedPlan(4) };
    },
  });
  handlers["aleph.connection"] = () => ({ ...CONNECTED, live_events: true });
  const app = await openPanel({ host: { handlers } });
  await openModuleTab(app, "Sessions");
  const open = app.press("label:Open chat Release notes");
  try {
    await reading;
    await app.host.send("aleph.event", planChange("2", numberedPlan(6)));
  } finally {
    finish({ session_key: "s-1", messages: [], active_run: "r-1", plan_stamp: planStamp("1"), plan: null });
    await open;
  }
  await app.waitFor("5 more");
  expect(reads).toBe(1);
  await app.host.send("aleph.event", { topic: "stream.run_complete", data: { run_id: "r-1", seq: 1,
    summary: { plan: { objective: "Legacy stale" } } } });
  await app.waitFor("Settled");
  await app.waitFor("4 more");
  expect(app.shows("Legacy stale")).toBe(false);
  expect(reads).toBe(2);
});

test("Chat plan clears the conversation when the current correction loses access", async () => {
  const { handlers } = chatGateway({
    "chat.history": (params) => (params as { limit: number }).limit === 1
      ? new FixtureRefusal("Session unavailable", -32009)
      : { session_key: "s-1", plan_stamp: planStamp("1"), plan: numberedPlan(1),
        messages: [{ role: "assistant", content: "Earlier answer" }] },
  });
  handlers["aleph.connection"] = () => ({ ...CONNECTED, live_events: true });
  const app = await openChat(handlers);
  await app.waitFor("1 more");
  await app.host.send("aleph.event", planChange("2", { items: [{ text: "Partial", status: "pending" }] }));
  await app.press("label:Retry plan sync");
  await app.waitUntil(() => !app.shows("Earlier answer"));
  expect(app.shows("1 more")).toBe(false);
  expect(app.shows("label:Retry plan sync")).toBe(false);
});

for (const code of [-32000, -32009]) test(`Chat plan uses terminal history when an older correction fails later (${code})`, async () => {
  const correction = deferredReply<FixtureRefusal>();
  let reads = 0;
  const { handlers } = chatGateway({
    "chat.history": (params) => {
      if ((params as { limit: number }).limit === 1) return correction.wait();
      if (++reads === 1) return { session_key: "s-1", active_run: "r-1", plan_stamp: planStamp("1"),
        plan: numberedPlan(1), messages: [{ role: "assistant", content: "Earlier answer" }] };
      return { session_key: "s-1", plan_stamp: planStamp("3"), plan: numberedPlan(4),
        messages: [{ role: "assistant", run_id: "r-1", content: "Settled" }] };
    },
  });
  handlers["aleph.connection"] = () => ({ ...CONNECTED, live_events: true });
  const app = await openChat(handlers);
  await app.host.send("aleph.event", planChange("2", { items: [{ text: "Partial", status: "pending" }] }));
  const retry = app.press("label:Retry plan sync");
  try {
    await correction.started;
    expect(rpcCalls(app, "chat.history")).toBe(2);
    await app.host.send("aleph.event", { topic: "stream.run_complete", data: { run_id: "r-1", seq: 1 } });
    await app.waitFor("Settled");
    expect(app.shows("4 more")).toBe(true);
  } finally {
    correction.resolve(new FixtureRefusal("Unavailable", code));
    await retry;
  }
  await app.type("label:Message", "Follow up");
  expect(app.shows("Settled")).toBe(true);
  expect(app.shows("4 more")).toBe(true);
  expect(app.shows("label:Retry plan sync")).toBe(false);
  expect(rpcCalls(app, "chat.history")).toBe(3);
});

test("Chat plan resets expansion when switching sessions and ignores late corrections", async () => {
  const correction = deferredReply<unknown>();
  const { handlers } = chatGateway({
    "sessions.list": () => ({ sessions: [
      { key: "s-1", label: "Release notes", message_count: 3 },
      { key: "s-2", label: "Beta notes", message_count: 2 },
    ], count: 2 }),
    "chat.history": (params) => {
      const { session_key, limit } = params as { session_key: string; limit: number };
      if (limit === 1) return correction.wait();
      return { session_key, plan: numberedPlan(6), plan_stamp: planStamp("1"),
        messages: [{ role: "assistant", content: session_key === "s-1" ? "Earlier answer" : "Beta answer" }] };
    },
  });
  handlers["aleph.connection"] = () => ({ ...CONNECTED, live_events: true });
  const app = await openChat(handlers);
  await app.press("label:Show 5 more tasks");
  await app.waitFor("Task 5");
  await app.host.send("aleph.event", planChange("2", { items: [{ text: "Partial", status: "pending" }] }));
  const retry = app.press("label:Retry plan sync");
  try {
    await correction.started;
    expect(rpcCalls(app, "chat.history")).toBe(2);
    await app.press("label:Open chat Beta notes");
    await app.waitFor("Beta answer");
    await app.waitFor("5 more");
    await app.press("label:Open chat Release notes");
    await app.waitFor("Earlier answer");
  } finally {
    correction.resolve({ session_key: "s-1", plan: null, plan_stamp: planStamp("9") });
    await retry;
  }
  await app.waitFor("5 more");
  expect(app.shows("Task 5")).toBe(false);
});

test("Chat plan keeps the composer usable on narrow screens and supports keyboard collapse", async () => {
  const { handlers } = chatGateway({
    "chat.history": () => ({ session_key: "s-1", plan: numberedPlan(28), plan_stamp: planStamp("1"),
      messages: [{ role: "assistant", content: "Earlier answer" }] }),
  });
  handlers["aleph.connection"] = () => ({ ...CONNECTED, live_events: true });
  const app = await openChat(handlers);
  await app.press("label:Show 27 more tasks");
  await app.waitFor("Collapse");
  await app.keyboard.press("enter");
  await app.waitFor("27 more");
  expect(app.shows("Task 5")).toBe(false);
  await app.press("label:Show 27 more tasks");
  expect(app.layout("Task 1")!.clipped).toBe(false);
  await app.scroll("id:plan-rows", 1200);
  expect(app.layout("Task 28")!.clipped).toBe(false);
  await app.setViewport(390, 600);
  const input = app.layout("label:Message")!;
  expect(input.clipped).toBe(false);
  expect(input.y + input.height).toBeLessThanOrEqual(600);
  expect(input.y).toBeGreaterThan(app.layout("1/28")!.y);
  await app.type("label:Message", "Still usable");
  expect(app.layout("label:Send")!.clipped).toBe(false);
  await app.host.send("aleph.event", planChange("2", numberedPlan(1)));
  await app.waitFor("Task 1");
  expect(app.layout("Task 1")!.clipped).toBe(false);
  await app.press("label:Send");
  expect(rpcParams(app, "chat.send")[0]).toMatchObject({ session_key: "s-1", message: "Still usable" });
});

test("Chat keeps legacy tool and terminal plans in the activity workspace and composer", async () => {
  const checklist = (status: string) => ({ objective: "Verify the release", items: [{ text: "Check the diff", status }] });
  let plan = checklist("pending");
  let answer = "Earlier answer";
  const { handlers } = chatGateway({
    "chat.history": () => ({ session_key: "s-1", plan, messages: [{ role: "assistant", content: answer }] }),
  });
  const app = await openChat(handlers);
  await app.press("Activity");
  await app.waitFor("label:Pending #1 Check the diff");
  await app.press("label:Close workspace");
  await app.waitFor("0/1");
  await app.press("label:Show 1 more task");
  await app.waitFor("label:Pending #1 Check the diff");
  await app.type("label:Message", "Verify the release");
  await app.press("Send");
  await app.waitFor("Stop");
  await app.host.send("aleph.event", { topic: "stream.agent_trace", data: { run_id: "r-1", seq: 1,
    event: { kind: "tool_call_completed", iteration: 0,
      call: { tool_id: "plan-1", tool_name: "scratchpad", input: null, duration_ms: 1, scratchpad_completion_seq: 1 },
      result: { Success: { output: { snapshot: checklist("in_progress") } } } } } });
  await app.waitFor("label:In progress #1 Check the diff");
  plan = checklist("completed");
  answer = "Release verified";
  await app.host.send("aleph.event", { topic: "stream.run_complete", data: { run_id: "r-1", seq: 2, summary: { plan } } });
  await app.waitFor("label:Completed #1 Check the diff");
  await app.waitFor(answer);
});

test("Chat rereads an in-flight child snapshot and keeps the parent on denied history", async () => {
  const child = { node_id: "c-1", parent_id: null, depth: 1, root_session: "s-1", task: "Summarize the diff",
    lifecycle: "running", started_at_ms: 1, elapsed_ms: 0, tool_count: 0, child_session: "child-1" };
  let resolveSnapshot!: (value: unknown) => void;
  let snapshotStarted!: () => void;
  const reading = new Promise<void>((resolve) => { snapshotStarted = resolve; });
  const heldSnapshot = new Promise<unknown>((resolve) => { resolveSnapshot = resolve; });
  let treeReads = 0;
  let childAvailable = false;
  const { handlers } = chatGateway({
    "subagent.tree": (params) => {
      if ((params as { root_session: string }).root_session !== "s-1") return { nodes: [] };
      if (++treeReads > 1) return { nodes: [child] };
      snapshotStarted();
      return heldSnapshot;
    },
    "chat.history": (params) => {
      const { session_key } = params as { session_key: string };
      return { session_key, messages: [{ role: "assistant", content: session_key === "s-1" ? "Earlier answer" : "Child transcript" }] };
    },
  });
  const rpc = handlers["aleph.rpc"];
  handlers["aleph.rpc"] = (call) => call.method === "chat.history" &&
    (call.params as { session_key?: string }).session_key === "child-1" && !childAvailable
    ? Promise.resolve({ error: { code: -32009, message: "session not found" } }) : rpc(call);
  const app = await openPanel({ host: { handlers } });
  await openModuleTab(app, "Sessions");
  const open = app.press("label:Open chat Release notes");
  try {
    await reading;
    await app.host.send("aleph.event", { topic: "run.subagent_tree", data: { kind: "settled", node_id: child.node_id,
      root_session: "s-1", lifecycle: "completed", duration_ms: 17, iterations: 1, tool_calls_made: 2, total_tokens: 9 } });
  } finally {
    resolveSnapshot({ nodes: [] });
    await open;
  }
  await app.waitFor("label:Show subagents");
  expect(treeReads).toBe(2);
  await app.press("label:Show subagents");
  await app.waitFor("completed · 2 tool calls");
  await app.press(child.task);
  await app.waitFor("Subagent history is unavailable.");
  expect(app.shows("Earlier answer")).toBe(true);
  childAvailable = true;
  await app.press(child.task);
  await app.waitFor("Child transcript");
  expect(rpcParams(app, "chat.history").filter((params) => params.session_key === "child-1")).toHaveLength(2);
});

test("a pending child navigation cannot steal a newly started parent run", async () => {
  const child = { node_id: "c-1", parent_id: null, depth: 1, root_session: "s-1", task: "Review the output",
    lifecycle: "completed", started_at_ms: 1, elapsed_ms: 1, tool_count: 0, child_session: "child-1" };
  let childStarted!: () => void;
  let releaseChild!: (value: unknown) => void;
  const reading = new Promise<void>((resolve) => { childStarted = resolve; });
  const heldHistory = new Promise<unknown>((resolve) => { releaseChild = resolve; });
  const { handlers } = chatGateway({
    "subagent.tree": () => ({ nodes: [child] }),
    "chat.history": (params) => {
      if ((params as { session_key: string }).session_key === "child-1") {
        childStarted();
        return heldHistory;
      }
      return { session_key: "s-1", messages: [{ role: "assistant", content: "Earlier answer" }] };
    },
  });
  const app = await openChat(handlers);
  await app.press("label:Show subagents");
  const childNavigation = app.press(child.task);
  try {
    await reading;
    await app.type("label:Message", "Keep working here");
    await app.press("Send");
    await app.waitFor("Stop");
  } finally {
    releaseChild({ session_key: "child-1", messages: [{ role: "assistant", content: "Child transcript" }] });
    await childNavigation;
  }
  await app.host.send("aleph.event", chunk("Still in the parent run", 1));
  await app.waitFor("Still in the parent run");
  expect(app.shows("Child transcript")).toBe(false);
});

test("tool grouping keeps a visible reader and shows member states when collapsed", async () => {
  const { handlers } = chatGateway({ "trace.tool_output": () => ({
    tool_call_id: "read-1", offset: 0, total_bytes: 11, source: "inline", text: "read output", truncated: false,
  }) });
  const app = await openChat(handlers);
  await app.type("label:Message", "Read both files");
  await app.press("Send");
  await app.waitFor("Stop");
  const read = (id: string, file: string) => ({ tool_call_id: id,
    change: { kind: "started", display_name: "Read", args_text: file } });
  await app.host.send("aleph.event", toolEvent(read("read-1", "a.txt"), 1));
  await app.host.send("aleph.event", toolEvent({ ...toolFinish, tool_call_id: "read-1" }, 2));
  await app.press("label:Expand Read · a.txt");
  await app.waitFor("read output");
  await app.host.send("aleph.event", toolEvent(read("read-2", "b.txt"), 3));
  await app.waitFor("▾ Explored 2 calls");
  expect(app.shows("read output")).toBe(true);
  await app.press("▾ Explored 2 calls");
  await app.waitFor("1 running");
  expect(app.shows("read output")).toBe(false);
  await app.host.send("aleph.event", toolEvent({ tool_call_id: "read-2", change: { ...toolFinish.change, success: false } }, 4));
  await app.waitFor("1 failed");
  expect(app.shows("▸ Explored 2 calls")).toBe(true);
});

test("a folded non-leading tool reader stays open as the transcript grows", async () => {
  const { handlers } = chatGateway({ "trace.tool_output": () => ({
    tool_call_id: "read-2", offset: 0, total_bytes: 13, source: "inline", text: "second output", truncated: false,
  }) });
  const app = await openChat(handlers);
  await app.type("label:Message", "Read both files");
  await app.press("Send");
  await app.waitFor("Stop");
  for (const [index, file] of ["a.txt", "b.txt"].entries()) {
    const tool_call_id = `read-${index + 1}`;
    await app.host.send("aleph.event", toolEvent({ tool_call_id,
      change: { kind: "started", display_name: "Read", args_text: file } }, index * 2 + 1));
    await app.host.send("aleph.event", toolEvent({ ...toolFinish, tool_call_id }, index * 2 + 2));
  }
  await app.press("▸ Explored 2 calls");
  await app.press("label:Expand Read · b.txt");
  await app.waitFor("second output");
  await app.press("Open full screen");
  await app.waitFor("Close reader");
  await app.host.send("aleph.event", chunk("Another transcript row", 5));
  expect(app.shows("Close reader")).toBe(true);
  expect(app.shows("second output")).toBe(true);
  await app.press("Close reader");
  await app.waitFor("second output");
  expect(rpcParams(app, "trace.tool_output")).toHaveLength(1);
});

test("edit card shows recorded diff, opens full screen and pages masked output", async () => {
  const { handlers } = chatGateway({
    "trace.tool_output": (params) => {
      const offset = (params as { offset: number }).offset;
      return { tool_call_id: "call-1", offset, total_bytes: 8, source: "inline",
        text: offset === 0 ? "你😀" : "!", truncated: offset === 0 };
    },
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "edit the file");
  await app.press("Send");
  await app.waitFor("Stop");
  await app.host.send("aleph.event", toolEvent(toolStart, 1));
  await app.host.send("aleph.event", toolEvent({ ...toolFinish, change: { ...toolFinish.change,
    presentation: { kind: "file_changes", changes: [{ path: "src/main.rs", kind: "modified", added: 1,
      removed: 1, hunks: [{ old_start: 3, new_start: 3,
        lines: [{ tag: "del", text: "before change" }, { tag: "add", text: "after change" }] }] }] },
  } }, 2));
  await app.waitFor("Done");
  expect(rpcParams(app, "trace.tool_output")).toHaveLength(0);
  await app.press("label:Expand Edit · src/main.rs");
  await app.waitFor("你😀");
  await app.waitFor("src/main.rs · +1 -1");
  expect(rpcParams(app, "trace.tool_output")).toEqual([
    { session_key: "s-1", run_id: "r-1", tool_call_id: "call-1", offset: 0, limit: 20480 },
  ]);
  await app.press("Open full screen");
  await app.waitFor("Exit full screen");
  expect(app.shows("label:Chat tools and pages")).toBe(false);
  expect(app.shows("你😀")).toBe(true);
  await app.setViewport(600, 900);
  expect(app.shows("Before")).toBe(false);
  await app.setViewport(1500, 900);
  await app.waitFor("Before");
  await app.waitFor("After");
  await app.waitFor("before change");
  await app.waitFor("after change");
  await app.setViewport(600, 900);
  expect(app.shows("Before")).toBe(false);
  await app.waitFor("after change");
  await app.keyboard.press("escape");
  await app.waitFor("label:Chat tools and pages");
  await app.setViewport(1500, 900);
  await app.host.send("aleph.event", { topic: "stream.run_complete", data: { run_id: "r-1", seq: 3 } });
  await app.waitFor("Send");
  for (const layout of ["unified", "split"]) {
    await app.type("label:Message", `/diff ${layout}`);
    await app.press("Send");
    await app.press("Open full screen");
    await app.waitFor("after change");
    expect(app.shows("Before")).toBe(layout === "split");
    expect(app.shows("After")).toBe(layout === "split");
    await app.keyboard.press("escape");
    await app.waitFor("label:Chat tools and pages");
  }
  expect(app.shows("你😀")).toBe(true);
  expect(rpcParams(app, "trace.tool_output")).toHaveLength(1);
  await app.press("Open full screen");
  await app.waitFor("Close reader");
  await app.press("Close reader");
  await app.press("Load more output");
  await app.waitFor("你😀!");
  expect(rpcParams(app, "trace.tool_output").map((request) => request.offset)).toEqual([0, 7]);
  expect(rpcParams(app, "file.read")).toHaveLength(0);
});

test("collapsed tool ignores a stale page and expiry discards earlier output", async () => {
  const firstPage = deferredReply<unknown>();
  let requests = 0;
  const { handlers } = chatGateway({
    "trace.tool_output": (params) => {
      const offset = (params as { offset: number }).offset;
      requests += 1;
      if (requests === 1) return firstPage.wait();
      if (offset > 0) return { tool_call_id: "call-1", offset, total_bytes: 0, source: "expired", text: "", truncated: true };
      return { tool_call_id: "call-1", offset, total_bytes: 6, source: "persisted", text: "fresh", truncated: true };
    },
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "execute tool");
  await app.press("Send");
  await app.waitFor("Stop");
  await app.host.send("aleph.event", toolEvent(toolStart, 1));
  await app.host.send("aleph.event", toolEvent(toolFinish, 2));
  const expand = app.press("label:Expand Edit · src/main.rs");
  await firstPage.started;
  await app.waitFor("label:Collapse Edit · src/main.rs");
  await app.press("label:Collapse Edit · src/main.rs");
  await app.waitFor("label:Expand Edit · src/main.rs");
  firstPage.resolve({ tool_call_id: "call-1", offset: 0, total_bytes: 5, source: "inline", text: "stale", truncated: false });
  await expand;
  expect(app.shows("stale")).toBe(false);
  await app.press("label:Expand Edit · src/main.rs");
  await app.waitFor("fresh");
  await app.press("Load more output");
  await app.waitFor("Tool output expired.");
  expect(app.shows("fresh")).toBe(false);
});

test("manual reading counts live arrivals, preserves the anchor and supports Ctrl+End", async () => {
  const earlier = Array.from({ length: 80 }, (_, index) => ({
    message_id: `history-${index}`, role: "assistant", content: `History item ${index}`, timestamp: `t${index}`,
  }));
  const { handlers } = chatGateway({
    "chat.history": (params) => {
      const before = (params as { scrollback?: { before?: string } }).scrollback?.before;
      return before ? {
        session_key: "s-1", messages: [{ message_id: "older", role: "user", content: "Older page", timestamp: "old" }],
        scrollback: { requested_before: before, next_before: null, status: "ready" },
      } : {
        session_key: "s-1", messages: [...earlier, { message_id: "last", role: "assistant", content: "Earlier answer", timestamp: "last" }],
        active_run: "r-1", scrollback: { requested_before: null, next_before: "older-boundary", status: "ready" },
      };
    },
  });
  const app = await openChat(handlers);
  await app.host.send("aleph.event", chunk("Live tail", 1));
  await app.waitFor("Live tail");
  await app.scroll("id:chat-transcript", -1600);
  await app.waitFor("Jump to bottom");
  await app.host.send("aleph.event", chunk(" while reading", 2));
  await app.press("Load older messages");
  await app.waitFor("No earlier messages");
  expect(app.shows("1 new")).toBe(false);
  await app.host.send("aleph.event", toolEvent(toolStart, 3));
  await app.waitFor("1 new");
  expect(app.shows("Live tail while reading")).toBe(false);
  await app.keyboard.press("ctrl+end");
  await app.waitFor("Live tail while reading");
  await app.waitFor("Jump to bottom", { state: "gone" });
  await app.scroll("id:chat-transcript", -1500);
  await app.press("Jump to bottom");
  await app.waitFor("Jump to bottom", { state: "gone" });
});

test("reopening an active run marks the prefix missing and retains its suffix", async () => {
  const { handlers } = chatGateway();
  const base = handlers["aleph.rpc"];
  const app = await openChat({
    ...handlers,
    "aleph.rpc": async (call) => call.method === "chat.history"
      ? { result: { session_key: "s-1", messages: [{ role: "assistant", content: "Earlier answer" }], active_run: "r-1" } }
      : base(call),
  });
  await app.waitFor("Earlier live updates may be missing.");
  await app.host.send("aleph.event", chunk("Live suffix", 104));
  await app.waitFor("Live suffix");
  await app.host.send("aleph.event", { topic: "connection.stale", data: { dropped: 2 } });
  await app.waitUntil(() => rpcParams(app, "chat.history").length === 2);
  await app.waitFor("Live suffix");
  expect(app.shows("Earlier live updates may be missing.")).toBe(true);
});

test("Chat resumes its run observation after reconnect and renews an expired cursor", async () => {
  let reads = 0;
  const { handlers } = chatGateway({
    "chat.history": () => {
      ++reads;
      return {
        session_key: "s-1",
        messages: [{ role: "assistant", content: reads >= 3 ? "Current transcript" : "Earlier answer" }],
        run_observation: reads === 2
          ? { status: "resync_required" }
          : { status: "snapshot", cursor: reads === 1 ? "original-cut" : "current-cut", markers: [] },
      };
    },
  });
  const app = await openChat(handlers);
  await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
  await app.host.send("aleph.connection", CONNECTED);
  await app.waitFor("Current transcript");
  await app.host.send("aleph.event", { topic: "connection.stale", data: { dropped: 2 } });
  await app.waitUntil(() => rpcParams(app, "chat.history").length === 4);
  expect(rpcParams(app, "chat.history").map((params) => params.run_observation)).toEqual([
    {}, { cursor: "original-cut" }, {}, { cursor: "current-cut" },
  ]);
  expect(rpcParams(app, "chat.send")).toEqual([]);
});

test("a live gap reloads the admitted transcript and preserves the draft when admission is lost", async () => {
  const { handlers } = chatGateway();
  const base = handlers["aleph.rpc"];
  let reads = 0;
  handlers["aleph.rpc"] = async (call) => {
    if (call.method !== "chat.history" || ++reads === 1) return base(call);
    if (reads === 2) return { error: { code: -32009, message: "session not found" } };
    return { result: { session_key: "s-1", messages: [{ role: "assistant", content: "Fresh snapshot" }] } };
  };
  const app = await openChat(handlers);
  await app.type("label:Message", "Keep the draft");
  await app.host.send("aleph.event", { topic: "connection.stale", data: { dropped: 2 } });
  await app.waitFor("session not found");
  expect(app.shows("Earlier answer")).toBe(false);
  expect(app.shows("Resyncing conversation…")).toBe(false);
  await app.submit("label:Message");
  expect(rpcParams(app, "chat.send").length).toBe(0);
  await app.press("Retry history");
  await app.waitFor("Fresh snapshot");
  expect(app.shows("Earlier answer")).toBe(false);
  await app.press("Send");
  expect(rpcParams(app, "chat.send").map((params) => params.message)).toEqual(["Keep the draft"]);
});

test("chunks delivered before the send reply adopt only its run", async () => {
  const { handlers } = chatGateway();
  const base = handlers["aleph.rpc"];
  const waiting = deferredReply<void>();
  const app = await openChat({
    ...handlers,
    "aleph.rpc": async (call) => {
      if (call.method === "chat.send") await waiting.wait();
      return base(call);
    },
  });
  await app.type("label:Message", "deliver early");
  const submitted = app.press("Send");
  await waiting.started;
  expect(rpcParams(app, "chat.send").length).toBe(1);
  await app.host.send("aleph.event", { topic: "stream.response_chunk", data: { run_id: "foreign", delta: "Other run", seq: 1 } });
  await app.host.send("aleph.event", chunk("Early text", 2));
  expect(app.shows("Early text")).toBe(false);
  waiting.resolve();
  await submitted;
  await app.waitFor("Early text");
  expect(app.shows("Other run")).toBe(false);
});

test("Chat resolves only a current approval using Core’s offered decisions", async () => {
  const pending = [{ record: { id: "approval-1", session_key: "s-1", command: "Fixture action",
    reason: "Fixture reason", allowed_decisions: ["deny"] }, remaining_ms: 60_000 },
  { record: { id: "foreign", session_key: "s-2", command: "Foreign action", allowed_decisions: ["allow-once"] }, remaining_ms: 60_000 }];
  const { handlers } = chatGateway({
    "exec.approvals.pending": () => ({ pending: [...pending] }),
    "exec.approval.resolve": () => { pending.shift(); return { ok: true }; },
  });
  const app = await openChat(handlers);
  await app.waitFor("Fixture action");
  await app.press("Waiting for approval");
  await app.waitFor("Fixture action");
  expect(app.texts()).not.toContain("Foreign action");
  expect(app.texts()).not.toContain("Allow once");
  await app.press("Deny");
  await app.type("label:Reason for denial", "Fixture objection");
  await app.press("Confirm denial");
  const [decision] = rpcParams(app, "exec.approval.resolve");
  expect(decision).toEqual({ id: "approval-1", decision: "deny", reason: "Fixture objection",
    idempotency_key: decision?.idempotency_key });
  expect(typeof decision?.idempotency_key).toBe("string");
  expect(app.texts()).not.toContain("Fixture action");
  expect(rpcCalls(app, "exec.approvals.pending")).toBe(2);
});

test("Chat does not submit an expired execution approval", async () => {
  const { handlers } = chatGateway({
    "exec.approvals.pending": () => ({ pending: [{ record: {
      id: "expired", session_key: "s-1", command: "Expired fixture action", allowed_decisions: ["deny"],
    }, remaining_ms: 0 }] }),
  });
  const app = await openChat(handlers);
  await app.waitFor("This approval has expired. Refresh before deciding.");
  expect(app.enabled("Deny")).toBe(false);
  expect(rpcCalls(app, "exec.approval.resolve")).toBe(0);
});

test("Chat honors permanent approvals and reuses the retry key", async () => {
  const pending = [{ record: {
    id: "permanent", session_key: "s-1", command: "Permanent fixture action",
    expires_at_ms: 0, allowed_decisions: ["allow-once"],
  }, remaining_ms: 0 }];
  let attempts = 0;
  const { handlers } = chatGateway({
    "exec.approvals.pending": () => ({ pending: [...pending] }),
    "exec.approval.resolve": () => {
      attempts += 1;
      if (attempts === 1) throw new Error("temporary approval failure");
      pending.shift();
      return { ok: true };
    },
  });
  const app = await openChat(handlers);
  await app.waitFor("No deadline.");
  expect(app.enabled("Allow once")).toBe(true);
  await app.press("Allow once");
  await app.waitFor("Could not confirm execution approvals.");
  await app.waitUntil(() => app.enabled("Allow once"));
  await app.press("Allow once");
  await app.waitUntil(() => rpcCalls(app, "exec.approval.resolve") === 2);
  const decisions = rpcParams(app, "exec.approval.resolve");
  expect(decisions[0]?.idempotency_key).toBe(decisions[1]?.idempotency_key);
  expect(typeof decisions[0]?.idempotency_key).toBe("string");
});

async function submitLocal(app: Awaited<ReturnType<typeof openChat>>, text: string) {
  await app.type("label:Message", text);
  await app.submit("label:Message");
  await app.waitUntil(() => app.value("label:Message") === "");
}

test("action_parity /new closes the named session and loads its replacement", async () => {
  const app = await openChat(chatGateway({
    "sessions.new": () => ({ new_session_key: "s-2" }),
    "chat.history": params => ({ session_key: (params as {session_key: string}).session_key,
      messages: [{ role: "assistant", content: (params as {session_key: string}).session_key === "s-2" ? "New epoch" : "Earlier answer" }] }),
  }).handlers);
  await submitLocal(app, "/new closing topic");
  await app.waitFor("New epoch");
  expect(rpcParams(app, "sessions.new")).toEqual([{ session_key: "s-1", topic: "closing topic" }]);
  expect(app.shows("Earlier answer")).toBe(false);
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("action_parity /requests opens only current approvals", async () => {
  const app = await openChat(chatGateway({
    "exec.approvals.pending": () => ({ pending: [{ record: { id: "approval-1", session_key: "s-1", command: "Fixture action",
      reason: "Fixture reason", allowed_decisions: ["deny"] }, remaining_ms: 60000 }] }),
  }).handlers);
  await app.waitFor("Waiting for approval");
  await submitLocal(app, "/requests");
  await app.waitFor("Fixture reason");
  await app.waitFor("Deny");
  expect(rpcCalls(app, "exec.approval.resolve")).toBe(0);
});

test("action_parity /todo follows plan navigation and visibility", async () => {
  const app = await openChat(chatGateway({ "chat.history": () => ({ session_key: "s-1", plan: numberedPlan(6), plan_stamp: planStamp("1"),
    messages: [{role: "assistant", content: "Earlier answer"}] }) }).handlers);
  await submitLocal(app, "/todo expand");
  await app.waitFor("label:Collapse tasks");
  await submitLocal(app, "/todo next");
  await app.waitFor("2. Task 2");
  await submitLocal(app, "/todo prev");
  await app.waitFor("1. Task 1");
  await submitLocal(app, "/todo collapse");
  await app.waitFor("label:Show 5 more tasks");
  await submitLocal(app, "/todo");
  await app.waitFor("label:Show 5 more tasks", { state: "gone" });
  expect(app.shows("label:Collapse tasks")).toBe(false);
  await submitLocal(app, "/todo");
  await app.waitFor("label:Show 5 more tasks");
});

const actionProvider = (id: string, model: string) => ({ id, display_name: id, default_model: model, base_url: "", protocol: "openai",
  color: "", aliases: [], modalities: [], models: [], has_api_key: false, verified: false, enabled: false, is_default: false,
  auth_kind: "api_key", endpoint: "cloud", requires_explicit_model: false, discoverable: true, roster: [{ id: model, source: "preset_fallback" }] });

test("action_parity /providers filters the authorized catalogue and reports denial", async () => {
  let denied = false;
  const app = await openChat(chatGateway({ "providers.catalog": () => denied ? new FixtureRefusal("operator required") :
    ({items: [actionProvider("fixture-match", "local"), actionProvider("second", "elsewhere")]}) }).handlers);
  await submitLocal(app, "/providers LOCAL");
  await app.waitFor("fixture-match");
  expect(rpcParams(app, "providers.catalog")).toEqual([{ view: "all" }]);
  denied = true;
  await app.type("label:Message", "/providers");
  await app.press("Send");
  await app.waitFor("operator required");
  expect(app.value("label:Message")).toBe("/providers");
});

test("action_parity /browser lists native tabs without opening an external URL", async () => {
  const app = await openChat({ ...chatGateway({ "browser.workspace": () => ({type: "tabs", tabs: []}) }).handlers,
    "aleph.connection": () => ({...CONNECTED, native_browser_workspace: true}) });
  await submitLocal(app, "/browser");
  await app.waitUntil(() => rpcCalls(app, "browser.workspace") > 0);
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("action_parity /tool-output inspects exactly the requested call", async () => {
  const app = await openChat(chatGateway({ "trace.tool_output": () => ({ tool_call_id: "call-1", offset: 0,
    total_bytes: 7, source: "inline", text: "visible", truncated: false }) }).handlers);
  await submitLocal(app, "edit the file");
  await app.waitFor("Stop");
  await app.host.send("aleph.event", toolEvent(toolStart, 1));
  await app.host.send("aleph.event", toolEvent(toolFinish, 2));
  await app.waitFor("Done");
  await app.type("label:Message", "/tool-output call-1");
  await app.submit("label:Message");
  await app.waitFor("Exit full screen");
  await app.waitFor("visible");
  expect(rpcParams(app, "trace.tool_output")).toEqual([{ session_key: "s-1", run_id: "r-1", tool_call_id: "call-1", offset: 0, limit: 20480 }]);
  expect(rpcCalls(app, "chat.send")).toBe(1);
});

test("action_parity /replay rejects a live run and ctrl+c stops it once", async () => {
  const app = await openChat(chatGateway({ "trace.get": () => ({ task_id: "abc" }) }).handlers);
  await submitLocal(app, "start");
  await app.waitFor("Stop");
  await app.type("label:Message", "/replay abc");
  await app.submit("label:Message");
  await app.waitFor("Wait for this run to settle before opening a replay.");
  expect(rpcCalls(app, "trace.get")).toBe(0);
  await app.clear("label:Message");
  await app.keyboard.press("ctrl+c");
  await app.waitUntil(() => rpcCalls(app, "chat.abort") === 1);
  expect(rpcParams(app, "chat.abort")[0].run_id).toBe("r-1");
});

test("action_parity /verbose reveals only the matching authorized thought blocks", async () => {
  const app = await openChat(chatGateway({
    "chat.history": () => ({session_key:"s-1", messages:[{ role:"assistant", run_id:"r-1", content:"Earlier answer" }]}),
    "trace.by_runs": () => ({runs:{"r-1":[
      {thought_block_ref:{session_key:"s-1",run_id:"r-1",block_id:"one"},text:"Visible reasoning"},
      {thought_block_ref:{session_key:"other",run_id:"r-1",block_id:"two"},text:"Foreign reasoning"},
    ]}}),
  }).handlers);
  await app.waitFor("Thought blocks");
  expect(rpcCalls(app, "trace.by_runs")).toBe(0);
  await submitLocal(app, "/verbose");
  await app.waitFor("Visible reasoning");
  expect(app.shows("Foreign reasoning")).toBe(false);
  await submitLocal(app, "/verbose");
  await app.waitFor("Visible reasoning", {state:"gone"});
  expect(rpcParams(app, "trace.by_runs")).toEqual([{session_key:"s-1",run_ids:["r-1"],thoughts_only:true}]);
});

test("action_parity /browser requests only the named tab and its current generation", async () => {
  const tabs = ["other", "chosen"].map(id => ({id, generation: 3, engine:"native", url:"about:blank"}));
  const app = await openChat({ ...chatGateway({ "browser.workspace": params => (params as { action: string }).action === "list"
    ? {type:"tabs", tabs} : {type:"tab", tab:tabs[1]} }).handlers,
    "aleph.connection": () => ({...CONNECTED, native_browser_workspace:true}) });
  await submitLocal(app, "/browser chosen");
  await app.waitUntil(() => rpcCalls(app, "browser.workspace") >= 2);
  expect(rpcParams(app, "browser.workspace")[1]).toEqual({action:"tab",tab:"chosen",generation:3,command:{action:"frame"}});
});

test("action_parity /browser refuses an unknown tab without selecting another one", async () => {
  const app = await openChat({ ...chatGateway({ "browser.workspace": () => ({type:"tabs", tabs:[{id:"other", generation:1, title:"Other", url:"about:blank"}]}) }).handlers,
    "aleph.connection": () => ({...CONNECTED, native_browser_workspace:true}) });
  await app.type("label:Message", "/browser missing");
  await app.press("Send");
  await app.waitFor("Browser resource unavailable.");
  expect(rpcParams(app, "browser.workspace")).toEqual([{action:"list"}]);
  expect(app.value("label:Message")).toBe("/browser missing");
});

test("action_parity /detail and /verbose have independent visible state", async () => {
  const app = await openChat(chatGateway().handlers);
  for (const [command, receipt] of [["/detail full", "Detail: full"], ["/verbose", "Verbose mode: on"],
    ["/detail", "Detail: full (usage: /detail brief|full)"], ["/verbose", "Verbose mode: off"], ["/detail brief", "Detail: brief"]]) {
    await submitLocal(app, command);
    await app.waitFor(receipt);
  }
});

for (const command of ["agents", "context"]) test(`action_parity /${command} opens the session view`, async () => {
  const app = await openChat(chatGateway({ "context.breakdown": () => new FixtureRefusal("no measurement") }).handlers);
  const method = command === "agents" ? "subagent.tree" : "context.breakdown";
  const before = rpcCalls(app, method);
  await app.type("label:Message", `/${command}`);
  await app.press("Send");
  if (command === "agents") await app.waitFor("Conversation activity");
  await app.waitUntil(() => rpcCalls(app, method) === before + 1);
  if (command === "agents") expect(rpcParams(app, method)[before]).toEqual({ root_session: "s-1" });
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("action_parity keyboard cancels only the active question", async () => {
  let pending = [pendingQuestionnaire()];
  const app = await openChat(chatGateway({
    "clarification.pending": () => ({ pending }),
    "clarification.resolve": () => { pending = []; return { status: "cancelled" }; },
  }).handlers);
  await app.waitFor("Select deployment?");
  await app.keyboard.press("ctrl+x");
  await app.waitFor("Select deployment?", { state: "gone" });
  expect(questionnaireWrites(app)).toHaveLength(1);
  expect(rpcCalls(app, "chat.abort")).toBe(0);
});

test("action_parity keyboard composer newline does not send", async () => {
  const app = await openChat(chatGateway().handlers, { platform: "linux", storage: {
    [PREFS_KEY]: JSON.stringify({ version: 1, keybindings: { "shell.settings": { key: "mod+j" } } }),
  } });
  await app.type("label:Message", "multi");
  await app.keyboard.press("ctrl+j");
  expect(app.value("label:Message")).toBe("multi\n");
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("action_parity keyboard model refresh retains filtering", async () => {
  const app = await openChat(chatGateway({ "chat.models.list": () => ({ items: [{ provider: "local", model: "a", provider_label: "Local", model_label: "Model" }] }) }).handlers);
  await app.type("label:Message", "/pick-model missing");
  await app.press("Send");
  await app.waitFor("No model choices are available.");
  await app.keyboard.press("ctrl+r");
  await app.waitUntil(() => rpcCalls(app, "chat.models.list") === 2);
  await app.waitFor("No model choices are available.");
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("action_parity keyboard preserves drafts and disconnects only on an empty composer", async () => {
  const handlers = { ...chatGateway().handlers, "aleph.disconnect": () => null };
  const app = await openChat(handlers);
  await app.type("label:Message", "unsaved");
  await app.keyboard.press("ctrl+d");
  expect(app.value("label:Message")).toBe("unsaved");
  expect(app.host.calls().filter(c => c.name === "aleph.disconnect")).toHaveLength(0);
  await app.clear("label:Message");
  await app.keyboard.press("ctrl+d");
  await app.waitUntil(() => app.host.calls().filter(c => c.name === "aleph.disconnect").length === 1);
  expect(rpcCalls(app, "chat.abort")).toBe(0);
});

test("action_parity keyboard request and help invoke their active handlers", async () => {
  const app = await openChat(chatGateway({ "commands.list": () => ({commands: []}) }).handlers);
  await app.keyboard.press("ctrl+p");
  await app.waitFor("No pending requests.");
  await app.clear("label:Message");
  await app.keyboard.press("f1");
  await app.waitUntil(() => rpcCalls(app, "commands.list") > 0);
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

for (const revoked of [false, true]) test(`action_parity plugin shortcut rechecks current grants revoked=${revoked}`, async () => {
  let visible = true;
  const app = await openChat(chatGateway({
    "commands.list": () => ({ commands: visible ? [{ name: "sample-plugin", source_type: "plugin", internal_id: "fixture.run", hint: "Example" }] : [] }),
  }).handlers, { storage: { [PREFS_KEY]: JSON.stringify({ version: 1, keybindings: { "aleph:chat/rpc:plugin:fixture.run": { key: "mod+j" } } }) } });
  visible = !revoked;
  await app.keyboard.press("mod+j");
  await app.waitUntil(() => rpcCalls(app, "commands.list") >= 2);
  if (revoked) {
    await app.keyboard.press("mod+j");
    expect(rpcCalls(app, "chat.send")).toBe(0);
    expect(app.value("label:Message")).toBe("");
  } else {
    await app.waitUntil(() => rpcCalls(app, "chat.send") === 1);
    expect(rpcParams(app, "chat.send")[0].message).toBe("/sample-plugin");
  }
});

for (const via of ["button", "escape"]) test(`action_parity force insert ${via} honors abort and revoked identity`, async () => {
  let visible = true;
  const app = await openChat(chatGateway({
    "chat.history": () => ({ session_key: "s-1", queue_controls: true, active_run: "observed", messages: [{ role: "assistant", content: "Earlier answer" }] }),
    "commands.list": () => ({ commands: visible ? [{ name: "sample-plugin", source_type: "plugin", internal_id: "fixture.run", hint: "Example" }] : [] }),
  }).handlers);
  await app.type("label:Message", "/sample");
  if (via === "button") await app.press("label:/sample-plugin");
  else {
    await app.waitFor("label:/sample-plugin");
    await app.type("label:Message", "-plugin");
    await app.keyboard.press("escape");
    expect(app.shows("label:/sample-plugin")).toBe(false);
    expect(rpcCalls(app, "chat.send")).toBe(0);
  }
  visible = false;
  async function insert() {
    if (via === "button") await app.press("label:Force insert");
    else await app.keyboard.press("escape");
  }
  await insert();
  await app.waitFor("Unavailable command /sample-plugin");
  expect(app.value("label:Message")?.trim()).toBe("/sample-plugin");
  await app.clear("label:Message");
  await app.type("label:Message", "/abort");
  if (via === "escape") await app.keyboard.press("escape");
  await insert();
  await app.waitUntil(() => rpcCalls(app, "chat.abort") === 1);
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("action_parity cannot retarget an old plugin draft on retry", async () => {
  let id = "a";
  const app = await openChat(chatGateway({ "commands.list": () => ({ commands: [{ name: "alias", source_type: "plugin", internal_id: id, hint: id }] }) }).handlers);
  await app.type("label:Message", "/ali");
  await app.press("label:/alias");
  id = "b";
  await app.submit("label:Message");
  await app.waitFor("Unavailable command /alias");
  const count = rpcCalls(app, "commands.list");
  await app.submit("label:Message");
  await app.waitUntil(() => rpcCalls(app, "commands.list") > count);
  expect(rpcCalls(app, "chat.send")).toBe(0);
  await app.clear("label:Message");
  await app.type("label:Message", "/ali");
  await app.press("label:/alias");
  await app.submit("label:Message");
  await app.waitUntil(() => rpcCalls(app, "chat.send") === 1);
});

test("action_parity restored draft rejects a same-name plugin replacement", async () => {
  let id = "a";
  const app = await openChat(chatGateway({
    "sessions.list": () => ({ sessions: [
      {key: "s-1", label: "Release notes", message_count: 3}, {key: "s-2", label: "Build notes", message_count: 2},
    ], count: 2 }),
    "chat.history": params => ({ session_key: (params as {session_key:string}).session_key, messages: [{role:"assistant", content:"Earlier answer"}] }),
    "commands.list": () => ({ commands: [{name: "alias", source_type: "plugin", internal_id: id, hint: "Plugin"}] }),
  }).handlers, {storage: { [PREFS_KEY]: JSON.stringify({ version: 1, keybindings: { "aleph:chat/rpc:plugin:a": { key: "mod+j" } } }) }});
  await app.type("label:Message", "/ali");
  await app.press("label:/alias");
  const original = app.value("label:Message");
  await app.press("label:Open chat Build notes");
  await app.waitUntil(() => rpcParams(app, "commands.list").some(p => p.session_key === "s-2"));
  expect(app.value("label:Message")).toBe("");
  id = "b";
  const count = rpcCalls(app, "commands.list");
  await app.press("label:Open chat Release notes");
  await app.waitUntil(() => rpcCalls(app, "commands.list") > count && app.value("label:Message") === original);
  await app.submit("label:Message");
  await app.waitFor("Unavailable command /alias");
  expect(app.value("label:Message")).toBe(original);
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("action_parity late first acknowledgement preserves the target command identity", async () => {
  const held = deferredReply<void>();
  let id = "a";
  const { handlers } = chatGateway({
    "chat.send": async () => {
      await held.wait();
      return { session_key: "s-1", run_id: "r-1", streaming: true };
    },
    "commands.list": () => ({ commands: [{name: "alias", source_type: "plugin", internal_id: id, hint: "Plugin"}] }),
  });
  const app = await openPanel({ host: { handlers }, clock: {}, reducedMotion: true,
    storage: { [PREFS_KEY]: JSON.stringify({ version: 1, keybindings: { "aleph:chat/rpc:plugin:a": { key: "mod+j" } } }) },
  });
  await openModuleTab(app, "Chat");
  await app.type("label:Message", "submitted");
  const submitted = app.press("Send");
  let original: string | null = "";
  try {
    await held.started;
    expect(app.value("label:Message")).toBe("");
    await app.press("label:Open chat Release notes");
    await app.type("label:Message", "/ali");
    await app.press("label:/alias");
    original = app.value("label:Message");
  } finally { held.resolve(); await submitted; }
  await app.waitUntil(() => app.value("label:Message") === original);
  await app.press("label:Start new conversation");
  id = "b";
  const count = rpcCalls(app, "commands.list");
  await app.press("label:Open chat Release notes");
  await app.waitUntil(() => rpcCalls(app, "commands.list") > count && app.value("label:Message") === original);
  await app.submit("label:Message");
  expect(rpcCalls(app, "chat.send")).toBe(1);
  await app.waitFor("Unavailable command /alias");
  expect(app.value("label:Message")).toBe(original);
});

test("action_parity plugin shortcut reloads the active session authorization", async () => {
  const app = await openChat(chatGateway({
    "sessions.list": () => ({ sessions: [
      {key: "s-1", label: "Release notes", message_count: 3}, {key: "s-2", label: "Build notes", message_count: 2},
    ], count: 2 }),
    "chat.history": params => ({ session_key: (params as {session_key:string}).session_key, messages: [{role:"assistant", content:"Earlier answer"}] }),
    "commands.list": params => ({ commands: (params as {session_key:string}).session_key === "s-1"
      ? [{ name: "demo", source_type: "plugin", internal_id: "first", hint: "Canonical" }] : [] }),
  }).handlers, {storage: { [PREFS_KEY]: JSON.stringify({ version: 1, keybindings: { "aleph:chat/rpc:plugin:first": { key: "mod+j" } } }) }});
  await app.press("label:Open chat Build notes");
  await app.waitUntil(() => rpcParams(app, "commands.list").some(p => p.session_key === "s-2"));
  await app.keyboard.press("mod+j");
  expect(rpcCalls(app, "chat.send")).toBe(0);
  await app.press("label:Open chat Release notes");
  await app.waitUntil(() => rpcParams(app, "commands.list").filter(p => p.session_key === "s-1").length >= 2);
  await app.keyboard.press("mod+j");
  await app.waitUntil(() => rpcCalls(app, "chat.send") === 1);
  expect(rpcParams(app, "chat.send")[0].session_key).toBe("s-1");
});

test("action_parity canonical demo wins over a differently cased alias", async () => {
  const storage = { [PREFS_KEY]: JSON.stringify({ version: 1, keybindings: {
    "aleph:chat/rpc:plugin:other": { key: "alt+g" }, "aleph:chat/rpc:plugin:first": { key: "mod+j" },
  } }) };
  const app = await openChat(chatGateway({ "commands.list": () => ({ commands: [
    { name: "demo", source_type: "plugin", internal_id: "first", hint: "Canonical" },
    { name: "DEMO", source_type: "plugin", internal_id: "other", hint: "Alias" },
  ] }) }).handlers, { storage });
  await app.keyboard.press("alt+g");
  expect(rpcCalls(app, "chat.send")).toBe(0);
  await app.keyboard.press("mod+j");
  await app.waitUntil(() => rpcCalls(app, "chat.send") === 1);
  expect(rpcParams(app, "chat.send")[0].message).toBe("/demo");
});

test("action_parity compact discovers plugin commands", async () => {
  const app = await openChat(chatGateway({ "commands.list": () => ({ commands: [{ name: "sample-plugin", source_type: "plugin", internal_id: "a", hint: "Example" }] }) }).handlers, { width: 390 });
  await app.type("label:Message", "/sam");
  await app.press("label:/sample-plugin");
  expect(app.value("label:Message")?.trim()).toBe("/sample-plugin");
});

test("action_parity /memory-mode reads session wire values after patch", async () => {
  let mode: string | null = null;
  const app = await openChat(chatGateway({
    "chat.history": () => ({ session_key: "s-1", session: { memory_mode: mode }, messages: [{ role: "assistant", content: "Earlier answer" }] }),
    "sessions.patch": params => { mode = (params as {metadata: {memory_mode: string | null}}).metadata.memory_mode; return {}; },
  }).handlers);
  for (const word of ["off", "on", "default"]) {
    await submitLocal(app, `/memory-mode ${word}`);
    expect(mode).toBe(word === "default" ? null : word);
    await submitLocal(app, "/memory-mode");
    await app.waitFor(word);
  }
});

test("action_parity keyboard provider refresh retains filtering and selected id", async () => {
  let denied = false;
  const app = await openChat(chatGateway({
    "providers.catalog": () => ({items: [actionProvider("second", "elsewhere"), actionProvider("also", "local"), actionProvider("fixture-match", "local")]}),
    "providers.modelsRefresh": () => denied ? new FixtureRefusal("refresh denied") : ({providers: [{provider:"fixture-match", ok:true}]}),
  }).handlers);
  await submitLocal(app, "/providers LOCAL");
  await app.waitFor("fixture-match");
  await app.press("fixture-match");
  await app.keyboard.press("ctrl+r");
  await app.waitUntil(() => rpcCalls(app, "providers.catalog") === 2);
  expect(rpcParams(app, "providers.modelsRefresh")).toEqual([{provider: "fixture-match"}]);
  expect(app.shows("second")).toBe(false);
  denied = true;
  await app.keyboard.press("ctrl+r");
  await app.waitFor("refresh denied");
  expect(rpcParams(app, "providers.modelsRefresh")[1]).toEqual({provider: "fixture-match"});
});

test("action_parity /browser requests Frames for a published resource and revokes failed launches", async () => {
  let denied = false;
  const app = await openChat({ ...chatGateway({
    "browser.workspace": () => ({type:"tabs", tabs:[{id:"chosen", generation:1, url:"about:blank"}]}),
    "browser.viewer.resource.list": () => ({resources: [{resource_id: "res_live_1", expires_at_ms: Date.now() + 60000}]}),
    "browser.viewer.grant.issue": () => denied ? new FixtureRefusal("denied") : ({grant_id: "test", launch_url: "https://wrong.test/#grant_id=test&nonce=fixture"}),
    "browser.viewer.grant.revoke": () => ({}),
  }).handlers, "aleph.connection": () => ({...CONNECTED, browser_origin: "https://aleph.test", native_browser_workspace:true}) });
  await app.type("label:Message", "/browser res_live_1");
  await app.submit("label:Message");
  await app.waitUntil(() => rpcCalls(app, "browser.viewer.grant.revoke") === 1);
  expect(rpcParams(app, "browser.viewer.grant.issue")).toEqual([{resource_id:"res_live_1",permissions:["frames"]}]);
  expect(rpcParams(app, "browser.viewer.grant.revoke")).toEqual([{grant_id:"test"}]);
  denied = true;
  await app.submit("label:Message");
  await app.waitUntil(() => rpcCalls(app, "browser.viewer.grant.issue") === 2);
  expect(rpcCalls(app, "browser.viewer.grant.revoke")).toBe(1);
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("action_parity /browser desktop IPC directs published resources to paired Web", async () => {
  const app = await openChat({ ...chatGateway({
    "browser.viewer.resource.list": () => ({resources: []}),
  }).handlers, "aleph.connection": () => ({...CONNECTED, endpoint: "desktop-ipc", browser_origin: "https://aleph.test"}) });
  await app.type("label:Message", "/browser res_live_1");
  await app.submit("label:Message");
  await app.waitFor("Published resources require a paired Web connection. Desktop IPC is unsupported.");
  expect(rpcCalls(app, "browser.viewer.resource.list")).toBe(0);
  expect(app.value("label:Message")).toBe("/browser res_live_1");
});

for (const platform of ["linux", "web"] as const) test(`action_parity /browser opens only the issuer URL for the authorized resource on ${platform}`, async () => {
  const launch_url = "https://aleph.test/viewer/browser#grant_id=test&nonce=fixture";
  const app = await openChat({ ...chatGateway({
    "browser.viewer.resource.list": () => ({resources: [{resource_id: "res_live_1", expires_at_ms: Date.now() + 60000}]}),
    "browser.viewer.grant.issue": () => ({grant_id: "test", launch_url}),
  }).handlers, "aleph.connection": () => ({...CONNECTED, ...(platform === "web" ? {endpoint: "https://aleph.test"} : {browser_origin: "https://aleph.test"})}) }, {platform});
  await submitLocal(app, "/browser res_live_1");
  expect(rpcParams(app, "browser.viewer.grant.issue")).toEqual([{resource_id:"res_live_1",permissions:["frames"]}]);
  expect(app.openedUrls()).toEqual([launch_url]);
  expect(rpcCalls(app, "browser.viewer.grant.revoke")).toBe(0);
});

test("action_parity fixed transcript key conflicts in settings", async () => {
  const app = await openPanel({ platform: "linux", host: { handlers: gateway() }, storage: { [LAYOUT_KEY]: OVERVIEW_LAYOUT, [PREFS_KEY]: JSON.stringify({ version: 1 }) } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Settings");
  await app.press("label:Settings page: Shortcuts");
  await app.type("label:Shortcut for Settings", "ctrl+end");
  await app.submit("label:Shortcut for Settings");
  await app.waitFor("Conflicts with Scroll to bottom");
  expect(JSON.parse((await app.storage())[PREFS_KEY]).keybindings?.["shell.settings"]).toBeUndefined();
});

test("action_parity revoked plugin completions cannot become chat messages", async () => {
  let visible = true;
  const app = await openChat(chatGateway({
    "commands.list": () => ({ commands: visible ? [{ name: "sample-plugin", source_type: "plugin", internal_id: "fixture.run", hint: "Example" }] : [] }),
  }).handlers);
  await app.type("label:Message", "/sample");
  await app.press("label:/sample-plugin");
  visible = false;
  await app.submit("label:Message");
  await app.waitFor("Unavailable command /sample-plugin");
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

for (const mode of ["off", "new", "all", "verbose"]) {
  test(`action_parity tools stream ${mode}`, async () => {
    const { handlers } = chatGateway({ "trace.tool_output": () => ({
      tool_call_id: "call-1", offset: 0, total_bytes: 11, source: "inline", text: "tool result", truncated: false,
    }) });
    const app = await openChat(handlers, { storage: { [PREFS_KEY]: JSON.stringify({ version: 1,
      keybindings: { "aleph:chat/expand": { key: "mod+j" } } }) } });
    await app.type("label:Message", `/tools ${mode}`);
    await app.submit("label:Message");
    await app.waitFor(`tools ${mode}`);
    await app.type("label:Message", "edit the file");
    await app.press("Send");
    await app.waitFor("Stop");
    await app.host.send("aleph.event", toolEvent(toolStart, 1));
    if (mode !== "off") await app.waitFor("Running");
    expect(app.shows("Edit · src/main.rs")).toBe(mode !== "off");
    await app.host.send("aleph.event", toolEvent({ tool_call_id: "call-1", change: { kind: "working" } }, 2));
    expect(app.shows("In progress")).toBe(mode === "all" || mode === "verbose");
    await app.host.send("aleph.event", toolEvent(toolFinish, 3));
    if (mode !== "off") await app.waitFor("Done");
    expect(app.shows("In progress")).toBe(false);
    expect(app.shows("Edit · src/main.rs")).toBe(mode !== "off");
    if (mode === "verbose") await app.waitFor("tool result");
    expect(app.shows("tool result")).toBe(mode === "verbose");
    if (mode === "all") {
      await app.keyboard.press("mod+j");
      await app.waitFor("tool result");
      await app.keyboard.press("mod+j");
      await app.waitUntil(() => !app.shows("tool result"));
    }
  });
}

test("action_parity retry refuses a reconnected prompt without input provenance", async () => {
  const app = await openChat(chatGateway({
    "chat.history": () => ({ session_key: "s-1", total: 8, messages: [
      { role: "user", content: "last question", run_id: "old", timestamp: "t0" },
      { role: "assistant", content: "Earlier answer", run_id: "old", timestamp: "t1" },
    ] }),
    "session.truncate": () => ({ messages_removed: 2 }),
  }).handlers);
  await app.type("label:Message", "/jump-user");
  await app.press("Send");
  await app.waitUntil(() => app.value("label:Message") === "");
  expect(rpcCalls(app, "chat.send")).toBe(0);
  await app.type("label:Message", "/retry");
  await app.press("Send");
  await app.waitFor("The previous prompt input provenance is unavailable.");
  expect(rpcCalls(app, "session.truncate")).toBe(0);
  expect(rpcCalls(app, "chat.send")).toBe(0);
  expect(app.value("label:Message")).toBe("/retry");
});

for (const mismatch of ["session", "run", "text", "total", "active"]) {
  test(`action_parity retry refuses mismatched ${mismatch}`, async () => {
    let stale = false;
    const { handlers } = chatGateway({
      "chat.history": () => ({ session_key: stale && mismatch === "session" ? "s-2" : "s-1",
        total: stale && mismatch === "total" ? null : 8,
        active_run: stale && mismatch === "active" ? "new" : null,
        messages: [
          { role: "user", content: stale && mismatch === "text" ? "different" : "last question", run_id: stale && mismatch === "run" ? "other" : "r-1", timestamp: "t0" },
          { role: "assistant", content: "Earlier answer", run_id: "r-1", timestamp: "t1" },
        ] }),
      "session.truncate": () => ({ messages_removed: 2 }),
    });
    const app = await openChat(handlers);
    await app.type("label:Message", "last question");
    await app.press("Send");
    await app.waitFor("Stop");
    await app.host.send("aleph.event", { topic: "stream.run_complete", data: { run_id: "r-1", seq: 9 } });
    await app.waitFor("Send");
    stale = true;
    await app.type("label:Message", "/retry");
    await app.press("Send");
    await app.waitFor("The previous prompt input provenance is unavailable.");
    expect(rpcCalls(app, "session.truncate")).toBe(0);
    expect(rpcCalls(app, "chat.send")).toBe(1);
  });
}

for (const attached of [true, false]) {
  test(`action_parity retry checks the submitted prompt with attachments=${attached}`, async () => {
    const { handlers, complete } = chatGateway({ "session.truncate": () => ({ messages_removed: 2 }) });
    const app = await openChat(handlers);
    if (attached) {
      app.onPick(() => [{ name: "keep.txt", type: "text/plain", data: new Uint8Array([65]) }]);
      await app.press("label:Attach files");
      await app.waitFor("keep.txt");
    }
    await app.type("label:Message", "last question");
    await app.press("Send");
    await app.waitFor("Stop");
    complete("Committed answer");
    await app.host.send("aleph.event", { topic: "stream.run_complete", data: { run_id: "r-1", seq: 9 } });
    await app.waitFor("Committed answer");
    await app.type("label:Message", "/retry");
    await app.press("Send");
    if (attached) {
      await app.waitFor("The attachments required by the previous prompt cannot be reconstructed.");
      expect(rpcCalls(app, "session.truncate")).toBe(0);
      expect(rpcCalls(app, "chat.send")).toBe(1);
      expect(app.value("label:Message")).toBe("/retry");
    } else {
      await app.waitFor("Aleph · replying");
      expect(rpcParams(app, "session.truncate")).toEqual([{ session_key: "s-1", keep_count: 1 }]);
      expect(rpcCalls(app, "chat.send")).toBe(2);
      expect(rpcParams(app, "chat.send")[1].message).toBe("last question");
    }
  });
}

test("action_parity stop preserves the command when abort fails", async () => {
  const app = await openChat(chatGateway({ "chat.abort": () => new FixtureRefusal("abort refused") }).handlers);
  await app.type("label:Message", "question");
  await app.press("Send");
  await app.waitFor("Stop");
  await app.type("label:Message", "/stop");
  await app.submit("label:Message");
  await app.waitFor("abort refused");
  expect(app.value("label:Message")).toBe("/stop");
});

test("action_parity undo uses server ordinals and never falls through to chat", async () => {
  const app = await openChat(chatGateway({
    "chat.history": () => ({ session_key: "s-1", total: 14, messages: [
      { role: "user", content: "last question", timestamp: "t0" },
      { role: "tool", content: "tool answer", timestamp: "t1" },
      { role: "assistant", content: "Earlier answer", timestamp: "t2" },
    ] }),
    "session.truncate": () => ({ messages_removed: 3 }),
  }).handlers);
  await app.type("label:Message", "/undo");
  await app.press("Send");
  await app.waitFor("Reverted last turn.");
  expect(rpcParams(app, "session.truncate")).toEqual([{ session_key: "s-1", keep_count: 11 }]);
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

for (const word of ["sessions", "resume"]) test(`action_parity /${word} opens session search`, async () => {
  const app = await openChat(chatGateway().handlers);
  await app.type("label:Message", `/${word}`);
  await app.press("Send");
  await app.waitFor("label:Search conversations");
  await app.keyboard.press("r");
  expect(app.value("label:Search conversations")).toBe("r");
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

for (const word of ["abort", "stop"]) test(`action_parity /${word} targets only the live reply`, async () => {
  const app = await openChat(chatGateway().handlers);
  await app.type("label:Message", "slow question");
  await app.press("Send");
  await app.type("label:Message", `/${word}`);
  await app.submit("label:Message");
  await app.waitUntil(() => rpcCalls(app, "chat.abort") === 1);
  expect(rpcParams(app, "chat.abort")[0].run_id).toBe("r-1");
  expect(rpcCalls(app, "chat.send")).toBe(1);
});

test("action_parity local failures keep the command without leaking a chat turn", async () => {
  const app = await openChat(chatGateway({
    "providers.catalog": () => ({ items: [actionProvider("chat", "default")] }),
    "sessions.new": () => ({ new_session_key: "s-1" }),
  }).handlers);
  for (const [text, expected] of [
    ["/tool-output missing", "No matching message in this conversation."],
    ["/jump-user", "No matching message in this conversation."],
    ["/requests", "No pending requests."], ["/retry", "Nothing to undo."],
    ["/todo next", "No tasks in this session."], ["/browser", "Browser workspace unavailable on this host"],
    ["/providers missing", "No matching providers"], ["/new topic", "Missing new session"],
    ["/verbose ignored", "Invalid /verbose arguments"], ["/agents ignored", "Invalid /agents arguments"],
    ["/resume ignored", "Invalid /sessions arguments"], ["/replays ignored", "Invalid /replays arguments"],
    ["/quit ignored", "Invalid /quit arguments"], ["/memory-mode maybe", "/memory-mode on|off|default"],
  ]) {
    await app.type("label:Message", text);
    await app.press("Send");
    await app.waitFor(expected);
    expect(app.value("label:Message")).toBe(text);
    await app.clear("label:Message");
  }
  expect(rpcParams(app, "sessions.new")).toEqual([{ session_key: "s-1", topic: "topic" }]);
  expect(rpcCalls(app, "chat.send")).toBe(0);
  expect(rpcCalls(app, "session.truncate")).toBe(0);
});

test("action_parity presentation commands clear only the visible transcript", async () => {
  const app = await openChat(chatGateway().handlers);
  for (const text of ["/tools off", "/detail full", "/verbose", "/diff unified", "/clear"]) {
    await app.type("label:Message", text);
    await app.press("Send");
    await app.waitUntil(() => app.value("label:Message") === "");
  }
  await app.waitUntil(() => !app.shows("Earlier answer"));
  expect(rpcCalls(app, "session.truncate")).toBe(0);
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("action_parity local aliases invoke session RPCs and keep invalid input", async () => {
  const app = await openChat(chatGateway({
    "session.compact": () => ({ compacted: true }), "session.usage": () => ({ tokens: 7 }),
    "sessions.patch": () => ({ ok: true }), "trace.get": () => ({ task: {task_id: "abc"}, traces: [
      {step: 7, event: { kind: "tool_summary", iteration: 2, summary: "Projected trace detail" }}] }),
    "trace.list": () => ({ traces: [{ task_id: "abc", status: "completed", event_count: 1 }], next_cursor: null }),
  }).handlers);
  for (const text of ["/compact a topic", "/compress another", "/usage", "/memory-mode off", "/replays", "/replay abc"]) {
    await app.type("label:Message", text);
    await app.press("Send");
    if (text === "/replays") await app.waitFor("abc · completed · 1");
    if (text === "/replay abc") await app.waitFor("Replay abc\n7. Tool summary: Projected trace detail");
    await app.wait(30);
  }
  expect(rpcParams(app, "session.compact")).toEqual([{ session_key: "s-1", instructions: "a topic" }, { session_key: "s-1", instructions: "another" }]);
  expect(rpcParams(app, "session.usage")).toEqual([{ session_key: "s-1" }]);
  expect(rpcParams(app, "sessions.patch")).toEqual([{ session_key: "s-1", metadata: { memory_mode: "off" } }]);
  expect(rpcParams(app, "trace.get")).toEqual([{ task_id: "abc" }]);
  expect(rpcParams(app, "trace.list")).toEqual([{ limit: 10 }]);
  await app.type("label:Message", "/memory-mode bogus");
  await app.press("Send");
  await app.waitFor("/memory-mode on|off|default");
  expect(rpcCalls(app, "sessions.patch")).toBe(1);
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("action_parity rejected disconnect preserves the command", async () => {
  const handlers = { ...chatGateway().handlers, "aleph.disconnect": () => ({ error: { message: "fixture denied" } }) };
  const app = await openChat(handlers);
  await app.type("label:Message", "/exit");
  await app.press("Send");
  await app.waitFor("fixture denied");
  expect(app.value("label:Message")).toBe("/exit");
  expect(rpcCalls(app, "chat.abort")).toBe(0);
});

for (const word of ["quit", "q", "exit"]) test(`action_parity /${word} disconnects only the local client`, async () => {
  const handlers = { ...chatGateway().handlers, "aleph.disconnect": () => null };
  const app = await openChat(handlers);
  await app.type("label:Message", `/${word}`);
  await app.press("Send");
  await app.wait(30);
  expect(app.host.calls().filter(call => call.name === "aleph.disconnect").length).toBe(1);
  expect(rpcCalls(app, "chat.send")).toBe(0);
  expect(rpcCalls(app, "chat.abort")).toBe(0);
});

function thinkingFixture() {
  let view = { choices: ["low", "high"], legacy_choices: ["2", "4", "low", "high", "default"], requested: "low", effective: "low", source: "builtin", default_level: null as string | null,
    can_save: true, revision: "1", model_key: "target", budgets: {}, reason: null };
  const write = (params: unknown) => {
    const { operation } = params as { operation: "clear_session" | { set_session?: string; save_default?: string; legacy_session?: string } };
    const save = operation !== "clear_session" && operation.save_default;
    const follow = operation === "clear_session" || (save && view.source !== "session");
    const level = operation === "clear_session" ? view.default_level ?? "low" : operation.set_session ?? operation.save_default ?? "high";
    view = { ...view, requested: level, effective: level, source: follow ? "default" : "session",
      default_level: save || view.default_level, revision: String(Number(view.revision) + 1) };
    return view;
  };
  return {
    "commands.list": () => ({ commands: ["thinking", "think"].map(name => ({ name, internal_id: "thinking.select", source_type: "builtin", hint: "Reasoning" })) }),
    "thinking.get": () => view, "sessions.patch": write, "thinking.set": write, "session.create": () => ({ session_key: "s-2" }),
  };
}

for (const width of [1100, 390]) test(`thinking_picker commands and selection at ${width}px`, async () => {
  const app = await openChat(chatGateway(thinkingFixture()).handlers, { width, platform: width === 390 ? "web" : "macos" });
  await app.waitFor("Reasoning · Low");
  await app.type("label:Message", "/thinking HIGH ");
  await app.press("Send");
  await app.waitFor("Reasoning · High");
  await app.press("label:Choose reasoning depth");
  await app.press("label:Follow default");
  await app.waitFor("Reasoning · Low");
  expect(rpcParams(app, "sessions.patch")).toEqual([
    { session_key: "s-1", revision: "1", model_key: "target", operation: { set_session: "high" } },
    { session_key: "s-1", revision: "2", model_key: "target", operation: "clear_session" },
  ]);
  await app.type("label:Message", "/thinking bogus");
  await app.press("Send");
  await app.waitFor("Available levels: low, high");
  expect(rpcCalls(app, "sessions.patch")).toBe(2);
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("thinking_picker keyboard selects once and restores composer focus", async () => {
  const app = await openChat(chatGateway(thinkingFixture()).handlers);
  await app.type("label:Message", "/think");
  await app.press("Send");
  await app.waitFor("label:Reasoning High");
  await app.keyboard.press("down");
  await app.keyboard.press("ctrl+s");
  await app.waitFor("Reasoning · High");
  expect(rpcParams(app, "thinking.set")).toEqual([{ session_key: "s-1", revision: "1", model_key: "target", operation: { save_default: "high" } }]);
  await app.keyboard.press("shift+tab");
  await app.waitFor("Reasoning · Low");
  await app.press("label:Choose reasoning depth");
  await app.keyboard.press("ctrl+c");
  expect(app.shows("label:Reasoning High")).toBe(false);
  expect(rpcCalls(app, "sessions.patch")).toBe(1);
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

for (const width of [1100, 390]) test(`thinking_picker floating list and focus at ${width}px`, async () => {
  const fixture = thinkingFixture();
  const app = await openChat(chatGateway(fixture).handlers, { width, height: 800, platform: width === 390 ? "web" : "macos" });
  await app.type("label:Message", "/thinking");
  await app.press("Send");
  await app.waitFor("label:Reasoning High");
  for (const row of ["Follow default", "Reasoning Low", "Reasoning High"]) {
    const box = app.layout(`label:${row}`)!;
    expect(box.x).toBeGreaterThanOrEqual(0);
    expect(box.x + box.width).toBeLessThanOrEqual(width);
    expect(box.y).toBeGreaterThanOrEqual(0);
    expect(box.y + box.height).toBeLessThanOrEqual(800);
  }
  await app.keyboard.press("down");
  await app.keyboard.press("enter");
  await app.waitFor("Reasoning · High");
  expect(rpcCalls(app, "thinking.set")).toBe(0);
  expect(rpcCalls(app, "sessions.patch")).toBe(1);
  await app.compose("label:Message", "nihao");
  await app.keyboard.press("shift+tab");
  await app.compose("label:Message", "");
  expect(rpcCalls(app, "sessions.patch")).toBe(1);
  await app.press("label:Choose reasoning depth");
  await app.keyboard.press("escape");
  expect(app.shows("label:Follow default")).toBe(false);
  expect(rpcCalls(app, "chat.abort")).toBe(0);
  expect(rpcCalls(app, "chat.send")).toBe(0);
  await app.type("label:Message", "/thinking h");
  await app.waitFor("label:/thinking high");
  expect(app.shows("label:/thinking low")).toBe(false);
});

test("thinking_picker saves highlighted choice for follower and existing override", async () => {
  const fixture = thinkingFixture();
  const app = await openChat(chatGateway(fixture).handlers);
  await app.press("label:Choose reasoning depth");
  await app.keyboard.press("down");
  await app.press("Set as default · Ctrl+S");
  await app.waitFor("Reasoning · High");
  await app.press("label:Choose reasoning depth");
  expect(app.accessibility("label:Follow default")?.selected).toBe(true);
  await app.press("label:Reasoning Low");
  await app.waitFor("Reasoning · Low");
  await app.press("label:Choose reasoning depth");
  await app.keyboard.press("down");
  await app.keyboard.press("ctrl+s");
  await app.waitFor("Reasoning · High");
  await app.press("label:Choose reasoning depth");
  expect(app.accessibility("label:Reasoning High")?.selected).toBe(true);
  expect(rpcCalls(app, "sessions.patch")).toBe(1);
  expect(rpcCalls(app, "thinking.set")).toBe(2);
});

test("thinking_picker denied default, unsupported model and restored intent", async () => {
  const fixture = thinkingFixture();
  const models = ["small", "none", "big"].map(provider => ({ provider, provider_label: provider, model: "m", model_label: "m" }));
  const app = await openChat(chatGateway({ ...fixture, "chat.models.list": () => ({ items: models }),
    "thinking.get": (params) => {
      const target = (params as {model_override?: {provider: string}}).model_override?.provider;
      const basic = { ...fixture["thinking.get"](), can_save: false, requested: "high", default_level: "high", effective: "high" };
      if (target === "none") return { ...basic, choices: [], effective: null, reason: "unsupported" };
      if (target === "small") return { ...basic, choices: ["low"], effective: "low", reason: "level_unavailable", budgets: { low: 2048 } };
      return basic;
    },
  }).handlers);
  await app.waitFor("Reasoning · High");
  for (const model of models) {
    await app.press("label:Choose chat model");
    await app.press(`label:Choose ${model.provider} m`);
    if (model.provider === "small") {
      await app.waitFor("Reasoning · High → Low (level unavailable)");
      await app.press("label:Choose reasoning depth");
      await app.waitFor("Light reasoning · 2048 tokens");
      expect(app.texts().some(text => text.includes("Low · Effective"))).toBe(true);
      expect(app.accessibility("label:Reasoning Low")?.selected).toBe(false);
      expect(app.shows("Set as default · Ctrl+S")).toBe(false);
      await app.keyboard.press("ctrl+s");
      await app.keyboard.press("escape");
      expect(rpcCalls(app, "thinking.set")).toBe(0);
    } else if (model.provider === "none") {
      expect(app.shows("label:Choose reasoning depth")).toBe(false);
    } else await app.waitFor("Reasoning · High");
  }
});

test("thinking_picker stale read cannot overwrite a newer session", async () => {
  const fixture = thinkingFixture();
  const first = deferredReply<unknown>();
  const app = await openChat(chatGateway({ ...fixture,
    "chat.models.list": () => ({ items: [{ provider: "old", model: "m", provider_label: "Old", model_label: "M" }] }),
    "thinking.get": params => (params as {model_override?: unknown}).model_override ? first.wait() : fixture["thinking.get"](),
  }).handlers);
  await app.press("label:Choose chat model");
  const switching = app.press("label:Choose Old M");
  await first.started;
  try {
    await app.press("label:Start new conversation");
  } finally {
    first.resolve({ ...fixture["thinking.get"](), effective: "high" });
  }
  await switching;
  await app.waitFor("Reasoning · Low");
  await app.type("label:Message", "draft");
  expect(app.shows("Reasoning · High")).toBe(false);
  expect(app.shows("Reasoning · Low")).toBe(true);
});

for (const refuse of [true, false]) test(`thinking_picker preserves first directory, refusal=${refuse}`, async () => {
  const path = "/Volumes/Project X";
  const directory = directoryFixture();
  const app = await openChat(chatGateway({ ...thinkingFixture(),
    "sessions.directory": params => refuse && (params as {action: string}).action === "switch"
      ? { revision: 0, state: "default", error: "permission_denied" } : directory(params),
    "chat.send": () => new FixtureRefusal("Stop after capture"),
  }).handlers);
  await app.press("label:Start new conversation");
  await app.type("label:Message", `/cwd '${path}'`);
  await app.press("Send");
  await app.waitFor(path);
  await app.type("label:Message", "/thinking HIGH");
  await app.press("Send");
  expect(rpcParams(app, "sessions.directory").filter(p => p.action === "switch")).toEqual([
    { session_key: "s-2", action: "switch", expected_revision: 0, path },
  ]);
  if (refuse) {
    expect(app.value("label:Message")).toBe("/thinking HIGH");
    expect(rpcCalls(app, "sessions.patch")).toBe(0);
    await app.clear("label:Message");
  } else await app.waitFor("Reasoning · High");
  await app.waitFor(path);
  await app.type("label:Message", "Do the work");
  await app.press("Send");
  const sent = rpcParams(app, "chat.send")[0];
  expect(sent.initial_directory).toBe(refuse ? path : undefined);
  if (!refuse) expect(sent.session_key).toBe("s-2");
});

for (const change of ["none", "during", "target", "choices"]) test(`thinking_picker delayed background refresh ${change}`, async () => {
  const fixture = thinkingFixture();
  const held = deferredReply<unknown>();
  let delay = false;
  const app = await openChat(chatGateway({ ...fixture, "thinking.get": () => delay ? held.wait() : fixture["thinking.get"]() }).handlers);
  await app.press("label:Choose reasoning depth");
  await app.keyboard.press("down");
  delay = true;
  const refresh = app.host.send("aleph.event", { topic: "stream.session_updated", data: { session_key: "s-1" } });
  await held.started;
  const confirm = change === "during" ? app.keyboard.press("ctrl+s") : null;
  held.resolve({ ...fixture["thinking.get"](), revision: "2", model_key: change === "target" ? "new" : "target",
    choices: change === "choices" ? ["low"] : ["low", "high"] });
  await refresh;
  await (confirm ?? app.keyboard.press("ctrl+s"));
  expect(rpcParams(app, "thinking.set")).toEqual(change === "none" || change === "during" ? [
    { session_key: "s-1", revision: "2", model_key: "target", operation: { save_default: "high" } },
  ] : []);
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("thinking_picker binds a new session, rereads the revision and preserves legacy arguments", async () => {
  const fixture = thinkingFixture();
  const app = await openChat(chatGateway({ ...fixture,
    "thinking.get": params => ({ ...fixture["thinking.get"](), revision: (params as { session_key?: string }).session_key ? "bound" : null }),
  }).handlers);
  await app.press("label:Start new conversation");
  await app.type("label:Message", "/thinking bogus");
  await app.press("Send");
  expect(rpcCalls(app, "session.create")).toBe(0);
  for (const value of ["bogus", "3"]) {
    await app.clear("label:Message");
    await app.type("label:Message", `/think ${value}`);
    await app.press("Send");
    expect(rpcCalls(app, "session.create")).toBe(0);
    expect(rpcCalls(app, "sessions.patch")).toBe(0);
    expect(rpcCalls(app, "chat.send")).toBe(0);
  }
  await app.clear("label:Message");
  await app.type("label:Message", "/think 2");
  await app.press("Send");
  await app.waitFor("Reasoning · High");
  expect(rpcCalls(app, "session.create")).toBe(1);
  expect(rpcParams(app, "sessions.patch")).toEqual([{ session_key: "s-2", revision: "bound", model_key: "target", operation: { legacy_session: "2" } }]);
  await app.type("label:Message", "/think DEFAULT");
  await app.press("Send");
  expect(rpcParams(app, "sessions.patch")[1].operation).toEqual({ legacy_session: "default" });
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("thinking_picker pending save is single and refusal preserves the confirmed value", async () => {
  const fixture = thinkingFixture();
  const held = deferredReply<unknown>();
  const app = await openChat(chatGateway({ ...fixture, "thinking.set": () => held.wait() }).handlers);
  await app.press("label:Choose reasoning depth");
  await app.keyboard.press("down");
  const save = app.keyboard.press("ctrl+s");
  await held.started;
  await app.keyboard.press("ctrl+s");
  fixture["thinking.get"]().revision = "changed";
  held.resolve(new FixtureRefusal("Revision changed", -32031));
  await save;
  await app.waitFor("Revision changed");
  expect(app.shows("Reasoning · Low")).toBe(true);
  await app.keyboard.press("enter");
  expect(rpcParams(app, "sessions.patch")[0].revision).toBe("changed");
  expect(rpcCalls(app, "thinking.set")).toBe(1);
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("desktop Chat preserves session options and leaves memory policy to Core", async () => {
  let mode: string | null = "work";
  const { handlers } = chatGateway({
    "config.get_tool_permissions": () => ({ mode: "chat", modes: [{ id: "chat" }, { id: "work" }, { id: "code" }],
      exec_tier: "auto", session_tiers: [{ id: "ask" }, { id: "auto" }], memory: "on", memory_modes: [{ id: "on" }, { id: "off" }] }),
    "chat.history": () => ({ session_key: "s-1", messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }],
      session: { mode, memory_mode: "off" } }),
    "sessions.patch": (params) => {
      const { metadata } = params as { metadata: Record<string, string | null> };
      if ("session_mode" in metadata) mode = metadata.session_mode;
      return { session_key: "s-1", updated: true };
    },
  });
  const app = await openChat(handlers, { clock: {}, reducedMotion: true });
  const modeReads = rpcCalls(app, "config.get_tool_permissions");
  await app.press("Mode · Work");
  await app.waitFor("label:Mode Code");
  expect(rpcCalls(app, "config.get_tool_permissions") - modeReads).toBe(1);
  await app.press("label:Mode Code");
  await app.waitFor("Mode · Code");
  expect(app.shows("Memory · Off")).toBe(false);
  expect(rpcParams(app, "sessions.patch")).toEqual([
    { session_key: "s-1", metadata: { session_mode: "code" } },
  ]);

  await app.press("label:Start new conversation");
  await app.press("Mode · Default");
  await app.press("label:Mode Work");
  await app.press("Execution permissions · Default");
  await app.press("label:Execution permissions Ask");
  expect(app.shows("Memory · Default")).toBe(false);
  await app.type("label:Message", "Use my conversation preferences");
  await app.press("Send");
  const params = rpcParams(app, "chat.send")[0];
  expect(params).toMatchObject({ mode: "work", exec_tier: "ask" });
  expect(params.memory).toBeUndefined();
  expect(rpcCalls(app, "sessions.patch")).toBe(1);
});

for (const width of [1100, 390]) test(`execution tier selector and slash command share the same selection at ${width}px`, async () => {
  let execTier: string | null = "ask";
  const { handlers } = chatGateway({
    "config.get_tool_permissions": () => ({ exec_tier: "full", session_tiers: ["plan", "ask", "auto", "full"].map((id) => ({ id })) }),
    "chat.history": () => ({ session_key: "s-1", messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }],
      session: { exec_tier: execTier } }),
    "sessions.patch": (params) => {
      execTier = (params as { metadata: { exec_tier: string | null } }).metadata.exec_tier;
      return { session_key: "s-1", updated: true };
    },
  });
  const app = await openChat(handlers, { width });
  const command = async (text: string) => {
    await app.type("label:Message", text);
    await app.submit("label:Message");
  };
  await app.press("Execution permissions · Ask");
  await app.press("label:Execution permissions Auto");
  await app.waitFor("Execution permissions · Auto");
  await command("/tier");
  await app.waitFor("label:Execution permissions Auto");
  expect(app.accessibility("label:Execution permissions Auto")?.selected).toBe(true);
  expect(app.value("label:Message")).toBe("");
  await app.press("Close");

  await command("/tier plan");
  await app.waitFor("Execution permissions · Plan");
  await app.press("Execution permissions · Plan");
  await app.waitFor("label:Execution permissions Plan");
  expect(app.accessibility("label:Execution permissions Plan")?.selected).toBe(true);
  await app.press("Close");

  await command("/tier default");
  await app.waitFor("Execution permissions · Default");
  await command("/tier");
  await app.waitFor("label:Use default · Full access");
  expect(app.accessibility("label:Use default · Full access")?.selected).toBe(true);
  expect(rpcParams(app, "sessions.patch")).toEqual([
    { session_key: "s-1", metadata: { exec_tier: "auto" } },
    { session_key: "s-1", metadata: { exec_tier: "plan" } },
    { session_key: "s-1", metadata: { exec_tier: null } },
  ]);
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("execution tier commands retain refused drafts and accept only Core's exact tier IDs", async () => {
  let acknowledge = false;
  const { handlers } = chatGateway({
    "commands.list": () => ({ commands: [] }),
    "config.get_tool_permissions": () => ({ exec_tier: "ask", session_tiers: [{ id: "ask" }, { id: "auto" }] }),
    "chat.history": () => ({ session_key: "s-1", messages: [{ role: "assistant", content: "Earlier answer" }],
      session: { exec_tier: "ask" } }),
    "sessions.patch": () => acknowledge ? { session_key: "s-1", updated: true } : new FixtureRefusal("Denied"),
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "/tier invalid");
  await app.submit("label:Message");
  await app.waitFor("Unknown execution tier: invalid. Choose ask, auto.");
  expect(app.value("label:Message")).toBe("/tier invalid");
  await app.clear("label:Message");
  await app.type("label:Message", "/tier full");
  await app.submit("label:Message");
  await app.waitFor("Unknown execution tier: full. Choose ask, auto.");
  expect(app.value("label:Message")).toBe("/tier full");

  app.onPick(() => [{ name: "note.txt", type: "text/plain", data: new Uint8Array([65, 66]) }]);
  await app.press("label:Attach files");
  await app.waitFor("note.txt");
  await app.clear("label:Message");
  await app.type("label:Message", "/tier auto");
  await app.submit("label:Message");
  await app.waitFor("Submit the tier command on its own. Your draft and attachments were kept.");
  expect(app.value("label:Message")).toBe("/tier auto");
  expect(app.shows("note.txt")).toBe(true);
  expect(app.shows("Execution permissions · Ask")).toBe(true);
  expect(rpcCalls(app, "sessions.patch")).toBe(0);
  await app.press("label:Remove note.txt");

  await app.submit("label:Message");
  await app.waitFor("Could not confirm the conversation’s execution permissions.");
  expect(app.value("label:Message")).toBe("/tier auto");
  expect(app.shows("Execution permissions · Ask")).toBe(true);
  acknowledge = true;
  await app.submit("label:Message");
  await app.waitUntil(() => rpcCalls(app, "sessions.patch") === 2);
  await app.waitFor("Could not confirm the conversation’s execution permissions.");
  expect(app.value("label:Message")).toBe("/tier auto");
  expect(app.shows("Execution permissions · Ask")).toBe(true);
  expect(rpcCalls(app, "chat.send")).toBe(0);

  await app.clear("label:Message");
  await app.type("label:Message", "/tiered");
  await app.submit("label:Message");
  expect(rpcParams(app, "chat.send").map((params) => params.message)).toEqual(["/tiered"]);
});

test("execution tier draft is carried by the first real send and then read back", async () => {
  let storedTier: string | null = null;
  let messages = [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }];
  const { handlers } = chatGateway({
    "config.get_tool_permissions": () => ({ exec_tier: "ask", session_tiers: [{ id: "ask" }, { id: "plan" }] }),
    "chat.history": () => ({ session_key: "s-1", messages, session: { exec_tier: storedTier } }),
    "chat.send": (params) => {
      if (typeof (params as { exec_tier?: unknown }).exec_tier === "string") {
        storedTier = (params as { exec_tier: string }).exec_tier;
      }
      return { session_key: "s-1", run_id: "r-1", streaming: true };
    },
  });
  const app = await openChat(handlers);
  await app.press("label:Start new conversation");
  await app.type("label:Message", "/tier plan");
  await app.submit("label:Message");
  await app.waitFor("Execution permissions · Plan");
  expect(app.value("label:Message")).toBe("");
  expect(rpcCalls(app, "sessions.patch")).toBe(0);
  expect(rpcCalls(app, "chat.send")).toBe(0);

  await app.type("label:Message", "First message");
  await app.submit("label:Message");
  expect(rpcParams(app, "chat.send")[0]).toMatchObject({ message: "First message", exec_tier: "plan" });
  expect(rpcParams(app, "chat.send")[0].session_key).toBeUndefined();
  expect(storedTier).toBe("plan");
  messages = [{ role: "assistant", content: "First answer", timestamp: "t1" }];
  await app.host.send("aleph.event", { topic: "stream.run_complete", data: { type: "run_complete", run_id: "r-1" } });
  await app.waitFor("First answer");
  await app.waitFor("Execution permissions · Plan");
  await app.type("label:Message", "Second message");
  await app.submit("label:Message");
  expect(rpcParams(app, "chat.send")[1]).toMatchObject({ session_key: "s-1", message: "Second message" });
  expect(rpcParams(app, "chat.send")[1].exec_tier).toBeUndefined();
  expect(rpcCalls(app, "sessions.patch")).toBe(0);
});

test("execution tier patch acknowledgement cannot change another conversation or consume its draft", async () => {
  const held = deferredReply<void>();
  const sessions = [{ key: "s-1", label: "Release notes", message_count: 3 }, { key: "s-2", label: "Build notes", message_count: 1 }];
  const { handlers } = chatGateway({
    "sessions.list": () => ({ sessions: sessions.map((row) => ({ ...row })), count: sessions.length }),
    "config.get_tool_permissions": () => ({ exec_tier: "ask", session_tiers: [{ id: "plan" }] }),
    "chat.history": (params) => {
      const key = (params as { session_key: string }).session_key;
      return { session_key: key, messages: [{ role: "assistant", content: key === "s-1" ? "Earlier answer" : "Build answer" }],
        session: { exec_tier: key === "s-1" ? "ask" : "full" } };
    },
    "sessions.patch": async () => {
      await held.wait();
      return { session_key: "s-1", updated: true };
    },
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "/tier plan");
  const submitted = app.submit("label:Message");
  try {
    await held.started;
    expect(rpcCalls(app, "sessions.patch")).toBe(1);
    sessions.shift();
    await app.host.send("aleph.event", { topic: "stream.session_updated",
      data: { type: "session_updated", session_key: "s-1" } });
    await app.waitFor("This conversation was deleted in another window.");
    await app.press("label:Open chat Build notes");
    await app.waitFor("Execution permissions · Full access");
    await app.type("label:Message", "/tier plan");
  } finally {
    held.resolve();
    await submitted;
  }
  expect(app.value("label:Message")).toBe("/tier plan");
  expect(app.shows("Execution permissions · Full access")).toBe(true);
  expect(app.shows("Could not confirm the conversation’s execution permissions.")).toBe(false);
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("execution tier selector and command read back session updates and reconnects", async () => {
  let execTier: string | null = "ask";
  const { handlers } = chatGateway({
    "config.get_tool_permissions": () => ({ exec_tier: "auto", session_tiers: ["ask", "auto", "full"].map((id) => ({ id })) }),
    "chat.history": () => ({ session_key: "s-1", messages: [{ role: "assistant", content: "Earlier answer" }],
      session: { exec_tier: execTier } }),
  });
  const app = await openChat(handlers);
  execTier = "auto";
  await app.host.send("aleph.event", { topic: "stream.session_updated",
    data: { type: "session_updated", session_key: "s-1" } });
  await app.waitFor("Execution permissions · Auto");
  await app.type("label:Message", "/tier");
  await app.submit("label:Message");
  await app.waitFor("label:Execution permissions Auto");
  expect(app.accessibility("label:Execution permissions Auto")?.selected).toBe(true);

  execTier = "full";
  await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
  await app.host.send("aleph.connection", CONNECTED);
  await app.waitFor("Execution permissions · Full access");
  await app.press("Execution permissions · Full access");
  await app.waitFor("label:Execution permissions Full access");
  expect(app.accessibility("label:Execution permissions Full access")?.selected).toBe(true);
  expect(rpcCalls(app, "sessions.patch")).toBe(0);
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("appearance_config imports once, sends only the edited field and observes the other window", async () => {
  let version = 1;
  let points = 17;
  let imports = 0;
  const edits: unknown[] = [];
  const { handlers } = chatGateway();
  const host = {
    ...handlers,
    "aleph.fontScale": (request: { points: number }) => ({ factor: request.points / 15, family: "inherited", size: "applied" }),
    "aleph.appearance": (request: { op: string; target?: string; edit?: unknown }) => {
      if (request.op === "import") imports++;
      if (request.op === "edit") edits.push(request);
      const tui = request.target === "tui";
      return { target: tui ? "tui" : "desktop", revision: version, canEditTui: true, watching: true,
        appearance: tui ? null : { scheme: "dark", fontSize: points }, theme: tui ? "jade" : null };
    },
  };
  const app = await openChat(host);
  const font = () => app.host.calls().filter(c => c.name === "aleph.fontScale").at(-1)?.data;
  expect(font()).toMatchObject({ points: 17, factor: null });
  await app.type("label:Message", "/config theme tui jade");
  await app.submit("label:Message");
  await app.waitUntil(() => edits.length > 0);
  expect(edits[0]).toMatchObject({ op: "edit", target: "tui", edit: { kind: "tuiTheme", value: "jade" } });
  points = 21;
  version++;
  await app.host.send("aleph.appearance.changed", { target: "desktop" });
  await app.waitUntil(() => (font() as { points?: number })?.points === 21);
  expect(imports).toBe(1);
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("appearance_config keeps a usable compact input with enlarged text", async () => {
  const { handlers } = chatGateway();
  const app = await openChat({ ...handlers, ...{ "aleph.fontScale": () => ({ factor: 1.5, family: "inherited", size: "applied" }) } },
    { platform: "web" });
  await app.setViewport(360, 850);
  await app.waitFor("label:Message");
  expect(app.layout("label:Message")!.width).toBeGreaterThan(160);
  const toggle = app.layout("id:panel-workspace-toggle")!;
  expect(toggle.width).toBeLessThanOrEqual(64);
  expect(toggle.x + toggle.width).toBeLessThanOrEqual(360);
  expect(app.layout("id:chat-conversation-title")!.width).toBeGreaterThan(60);
});

test("appearance_config keeps the theme alias and interactive choices local", async () => {
  const { handlers } = chatGateway();
  const app = await openChat(handlers, { platform: "web" });
  await app.type("label:Message", "\uFEFF/theme dark\uFEFF");
  await app.submit("label:Message");
  await app.waitUntil(() => app.value("label:Message") === "");
  expect(JSON.parse((await app.storage())[PREFS_KEY]).appearance.scheme).toBe("dark");
  await app.type("label:Message", "/config");
  await app.submit("label:Message");
  await app.waitFor("label:Configure font");
  await app.press("label:Configure font");
  await app.press("label:Configure Desktop");
  await app.press("label:Font size");
  expect(app.value("label:Message")).toBe("/config font desktop size ");
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("appearance_config keeps Web edits local and never dispatches TUI operations", async () => {
  const { handlers } = chatGateway();
  const app = await openChat(handlers, { platform: "web" });
  await app.type("label:Message", "/config fond panel size 19");
  await app.submit("label:Message");
  await app.waitUntil(() => app.value("label:Message") === "");
  expect(JSON.parse((await app.storage())[PREFS_KEY]).appearance.fontSize).toBe(19);
  await app.type("label:Message", "/config theme tui jade");
  await app.submit("label:Message");
  await app.waitUntil(() => app.value("label:Message") === "");
  expect(app.host.calls().some(c => c.name === "aleph.appearance")).toBe(false);
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("appearance_config forwards raw queries and local errors only for complete single-line commands", async () => {
  const calls: string[] = [];
  const sdk = { runAppearanceCommand: async (input: string) => {
    calls.push(input);
    return input.includes("73") ? "Invalid size" : "Desktop font";
  } };
  for (const ordinary of ["/configuration", "/config/theme", "explain /config", "`/config`", "\r/config", "/config\n",
    "/config\u0085font", "/config\u2028font", "/config\u2029font", "/themes", "/theme\ndark", "/theme\n"]) {
    expect(dispatchAppearanceCommand(sdk, ordinary, false)).toBe(null);
  }
  const query = "  /config font desktop  ";
  const invalid = "/config font desktop size 73";
  expect(await dispatchAppearanceCommand(sdk, query, false)).toBe("Desktop font");
  expect(await dispatchAppearanceCommand(sdk, invalid, false)).toBe("Invalid size");
  expect(calls).toEqual([query, invalid]);
  expect(await dispatchAppearanceCommand({}, "/config", false)).toBe("Appearance commands are unavailable.");
});

test("appearance_config queries stay out of team messages", async () => {
  const { handlers } = chatGateway({
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release team" }] }),
    "teams.chat.history": () => ({ items: [] }),
  });
  const app = await openPanel({ storage: {}, host: { handlers } });
  await app.waitFor("label:Release team");
  await app.press("label:Release team");
  await app.type("label:Message team", " /config font desktop  ");
  await app.submit("label:Message team");
  await app.waitUntil(() => app.value("label:Message team") === "");
  expect(rpcCalls(app, "teams.chat.send")).toBe(0);
});

test("appearance_config handles direct questionnaire text without staging it as an answer", async () => {
  const { handlers } = chatGateway({
    "clarification.pending": () => ({ pending: [pendingQuestionnaire()] }),
  });
  const app = await openChat(handlers);
  await app.waitFor("Select deployment?");
  await app.press("label:Beta");
  await app.press("Continue");
  await app.waitFor("Type the reply");
  await app.press("Enter your own answer");
  await app.type("label:Your answer", "/config theme desktop dark");
  await app.press("Continue");
  await app.waitUntil(() => app.value("label:Your answer") === "");
  expect(app.shows("Type the reply")).toBe(true);
  expect(JSON.parse((await app.storage())[PREFS_KEY]).appearance.scheme).toBe("dark");
  expect(questionnaireWrites(app)).toEqual([]);
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("appearance_config preserves an unreadable native record instead of falling back to legacy writes", async () => {
  const { handlers } = chatGateway();
  const app = await openChat({ ...handlers, ...{ "aleph.appearance": () => { throw new Error("unknown field future"); } } });
  await app.type("label:Message", "/config theme desktop dark");
  await app.submit("label:Message");
  await app.waitUntil(() => app.value("label:Message") === "");
  expect((await app.storage())[PREFS_KEY]).toBe(undefined);
});

test("appearance_config query keeps the pending questionnaire open and its answer intact", async () => {
  const { handlers } = chatGateway({
    "clarification.pending": () => ({ pending: [pendingQuestionnaire()] }),
  });
  const app = await openChat(handlers);
  await app.waitFor("Select deployment?");
  await app.press("label:Beta");
  await app.type("label:Message", "/config");
  const before = new Set(app.texts());
  await app.press("label:Send");
  await app.waitUntil(() => app.value("label:Message") === "");
  expect(app.texts().some(text => text.trim() && !before.has(text))).toBe(true);
  expect(app.shows("Select deployment?")).toBe(true);
  await app.press("Continue");
  await app.waitFor("Type the reply");
  expect(questionnaireWrites(app)).toEqual([]);
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

for (const action of ["Queue follow-up", "Force insert"]) test(`appearance_config rejects an invalid size before ${action} and retains the file`, async () => {
  const { handlers } = chatGateway({
    "chat.history": () => ({ session_key: "s-1", queue_controls: true, active_run: "observed",
      pending: [{ run_id: "waiting", ahead: 0, owned: true, message: "Existing follow-up" }],
      messages: [{ role: "assistant", content: "Earlier answer" }] }),
  });
  const app = await openChat(handlers);
  app.onPick(() => [{ name: "keep.txt", type: "text/plain", data: new Uint8Array([65]) }]);
  await app.press("label:Attach files");
  await app.waitFor("keep.txt");
  await app.type("label:Message", "/config font desktop size 73");
  const before = new Set(app.texts());
  await app.press(`label:${action}`);
  await app.waitUntil(() => app.value("label:Message") === "");
  expect(app.texts().some(text => text.trim() && !before.has(text))).toBe(true);
  expect(rpcCalls(app, "chat.send")).toBe(0);
  expect(rpcCalls(app, "chat.abort")).toBe(0);
  expect(app.shows("Existing follow-up")).toBe(true);
  expect(app.shows("keep.txt")).toBe(true);
});

for (const input of ["/configuration", "/config/theme", "/config\n", "\n/config theme desktop dark", "/config\nfont desktop", "```\n/config\n```"])
  test(`appearance_config leaves ${JSON.stringify(input)} in ordinary chat`, async () => {
    const { handlers } = chatGateway({ "commands.list": () => ({ commands: [] }) });
    const app = await openChat(handlers);
    await app.type("label:Message", input);
    await app.submit("label:Message");
    await app.waitUntil(() => rpcCalls(app, "chat.send") === 1);
    expect(rpcParams(app, "chat.send")[0].message).toBe(input.trim());
  });

test("execution tier commands stay local while a turn and its follow-up are queued", async () => {
  const { handlers } = chatGateway({
    "chat.history": () => ({ session_key: "s-1", queue_controls: true, active_run: "observed",
      pending: [{ run_id: "waiting", ahead: 0, owned: true, message: "Existing follow-up" }],
      messages: [{ role: "assistant", content: "Earlier answer" }], session: { exec_tier: "ask" } }),
  });
  const app = await openChat(handlers);
  const busy = "Wait for the current operation to finish before changing execution permissions.";
  await app.type("label:Message", "/tier default");
  await app.press("label:Queue follow-up");
  await app.waitFor(busy);
  expect(app.value("label:Message")).toBe("/tier default");
  await app.press("label:Force insert");
  expect(app.value("label:Message")).toBe("/tier default");
  await app.clear("label:Message");
  await app.type("label:Message", "/tier plan");
  await app.submit("label:Message");
  await app.waitFor(busy);
  expect(app.value("label:Message")).toBe("/tier plan");
  expect(app.shows("Existing follow-up")).toBe(true);
  expect(app.shows("Execution permissions · Ask")).toBe(true);
  expect(rpcCalls(app, "sessions.patch")).toBe(0);
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("desktop composer requests project commands for the attached session", async () => {
  const { handlers } = chatGateway({
    "commands.list": () => ({ commands: [{ name: "notes", hint: "Project notes" }] }),
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "/no");
  await app.waitFor("label:/notes");
  expect(rpcParams(app, "commands.list").at(-1)).toEqual({ interface: "panel", session_key: "s-1" });
});

test("desktop Chat switches the mode with the /mode command without starting a turn", async () => {
  let mode: string | null = "work";
  const { handlers } = chatGateway({
    "commands.list": () => ({ commands: [{ name: "notes", hint: "Notes" }] }),
    "config.get_tool_permissions": () => ({ mode: "work",
      modes: [{ id: "chat" }, { id: "work" }, { id: "code" }, { id: "design" }] }),
    "chat.history": () => ({ session_key: "s-1", messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }],
      session: { mode } }),
    "sessions.patch": (params) => {
      const { metadata } = params as { metadata: Record<string, string | null> };
      if ("session_mode" in metadata) mode = metadata.session_mode;
      return { session_key: "s-1", updated: true };
    },
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "/mode");
  await app.waitFor("label:/mode code");
  await app.press("label:/mode code");
  expect(app.value("label:Message")).toBe("/mode code");
  await app.submit("label:Message");
  await app.waitUntil(() => rpcParams(app, "sessions.patch").length === 1);
  await app.waitFor("Mode · Code");
  expect(app.value("label:Message")).toBe("");
  expect(rpcParams(app, "chat.send")).toHaveLength(0);

  // `/mode default` clears the override, and a mode Core adds later stays
  // selectable through the same command.
  await app.type("label:Message", "/mode default");
  await app.submit("label:Message");
  await app.waitUntil(() => rpcParams(app, "sessions.patch").length === 2);
  await app.waitFor("Mode · Default");
  await app.type("label:Message", "/mode design");
  await app.submit("label:Message");
  await app.waitUntil(() => rpcParams(app, "sessions.patch").length === 3);
  expect(rpcParams(app, "sessions.patch")).toEqual([
    { session_key: "s-1", metadata: { session_mode: "code" } },
    { session_key: "s-1", metadata: { session_mode: null } },
    { session_key: "s-1", metadata: { session_mode: "design" } },
  ]);
  expect(rpcParams(app, "chat.send")).toHaveLength(0);
});

test("the mode command lists the current mode and Core's options", async () => {
  const { handlers } = chatGateway({
    "config.get_tool_permissions": () => ({ mode: "work", modes: [{ id: "work" }, { id: "code" }] }),
    "chat.history": () => ({ session_key: "s-1", messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }],
      session: { mode: "code" } }),
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "/mode");
  await app.submit("label:Message");
  await app.waitFor("Mode: Code. Modes: Work, Code. Use /mode <id> or /mode default.");
  expect(app.value("label:Message")).toBe("");
  expect(rpcParams(app, "chat.send")).toHaveLength(0);
});

test("a mode Core does not offer is refused and keeps the draft", async () => {
  const { handlers } = chatGateway({
    "config.get_tool_permissions": () => ({ mode: "work", modes: [{ id: "work" }, { id: "code" }] }),
    "chat.history": () => ({ session_key: "s-1", messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }],
      session: { mode: "work" } }),
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "/mode design");
  await app.submit("label:Message");
  await app.waitFor("Unknown mode: design. Choose work, code.");
  expect(app.value("label:Message")).toBe("/mode design");
  expect(rpcParams(app, "sessions.patch")).toHaveLength(0);
  expect(rpcParams(app, "chat.send")).toHaveLength(0);
});

test("a refused mode patch keeps the draft and reports the error", async () => {
  const { handlers } = chatGateway({
    "config.get_tool_permissions": () => ({ mode: "work", modes: [{ id: "work" }, { id: "code" }] }),
    "chat.history": () => ({ session_key: "s-1", messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }],
      session: { mode: "work" } }),
    "sessions.patch": () => ({ session_key: "s-1", updated: false }),
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "/mode code");
  await app.submit("label:Message");
  await app.waitFor("Could not confirm the conversation’s mode.");
  expect(app.value("label:Message")).toBe("/mode code");
  expect(rpcParams(app, "chat.send")).toHaveLength(0);
});

test("a name that only starts like the mode command is an ordinary message", async () => {
  const { handlers } = chatGateway({
    "commands.list": () => ({ commands: coreModeCommands("work", "code") }),
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "/modeX");
  await app.submit("label:Message");
  await app.waitUntil(() => rpcParams(app, "chat.send").length === 1);
  expect(rpcParams(app, "chat.send")[0].message).toBe("/modeX");
});

test("a stale mode reply leaves the new conversation and its draft intact", async () => {
  const held = deferredReply<void>();
  const sessions = [{ key: "s-1", label: "Release notes", message_count: 3 }];
  const { handlers } = chatGateway({
    "sessions.list": () => ({ sessions: sessions.map((row) => ({ ...row })), count: sessions.length }),
    "config.get_tool_permissions": () => ({ mode: "work", modes: [{ id: "work" }, { id: "code" }] }),
    "chat.history": () => ({ session_key: "s-1", messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }],
      session: { mode: "work" } }),
    "sessions.patch": async () => {
      await held.wait();
      return { session_key: "s-1", updated: true };
    },
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "/mode code");
  const submitted = app.submit("label:Message");
  try {
    await held.started;
    expect(rpcParams(app, "sessions.patch").length).toBe(1);
    sessions.splice(0, 1);
    await app.host.send("aleph.event", { topic: "stream.session_updated",
      data: { type: "session_updated", session_key: "s-1" } });
    await app.waitFor("This conversation was deleted in another window.");
    await app.type("label:Message", "a new question");
  } finally {
    held.resolve();
    await submitted;
  }
  expect(app.shows("Could not confirm the conversation’s mode.")).toBe(false);
  expect(app.value("label:Message")).toBe("a new question");
  expect(app.shows("Mode · Code")).toBe(false);
});

test("compact Chat mode commands use Core choices and read back persisted changes", async () => {
  let mode: string | null = "work";
  let fixedMode: string | null = null;
  const { handlers } = chatGateway({
    "commands.list": () => ({ commands: coreModeCommands("chat", "work", "code", "design") }),
    "config.get_tool_permissions": () => ({ mode: "chat", modes: ["chat", "work", "code", "design"].map((id) => ({ id })) }),
    "chat.history": () => ({ session_key: "s-1", messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }],
      session: { mode, fixed_mode: fixedMode } }),
    "sessions.patch": (params) => {
      mode = (params as { metadata: { session_mode: string | null } }).metadata.session_mode;
      return { session_key: "s-1", updated: true };
    },
  });
  const app = await openChat(handlers, { width: 390 });
  await app.waitFor("Mode · Work");
  await app.type("label:Message", "/mode design");
  await app.submit("label:Message");
  await app.waitFor("Mode · Design");
  await app.type("label:Message", "/MODE default");
  await app.submit("label:Message");
  await app.waitFor("Mode · Default");
  expect(rpcParams(app, "sessions.patch")).toEqual([
    { session_key: "s-1", metadata: { session_mode: "design" } },
    { session_key: "s-1", metadata: { session_mode: null } },
  ]);

  mode = "code";
  await app.host.send("aleph.event", { topic: "stream.session_updated", data: { type: "session_updated", session_key: "s-1" } });
  await app.waitFor("Mode · Code");
  mode = "work";
  fixedMode = "design";
  await app.host.send("aleph.event", { topic: "stream.session_updated", data: { type: "session_updated", session_key: "s-1" } });
  await app.waitFor("Mode · Design (fixed)");
  await app.type("label:Message", "/chat");
  await app.submit("label:Message");
  await app.waitFor("This conversation is fixed to design mode.");
  expect(app.value("label:Message")).toBe("/chat");
  await app.clear("label:Message");
  fixedMode = "chat";
  await app.host.send("aleph.event", { topic: "stream.session_updated", data: { type: "session_updated", session_key: "s-1" } });
  await app.waitFor("Mode · Chat (fixed)");
  await app.type("label:Message", "/mode default");
  await app.submit("label:Message");
  await app.waitFor("This conversation is fixed to chat mode.");
  expect(app.value("label:Message")).toBe("/mode default");
  expect(rpcParams(app, "sessions.patch")).toHaveLength(2);
  expect(rpcParams(app, "chat.send")).toHaveLength(0);
});

test("desktop Chat consumes a standalone mode alias before sending the first turn", async () => {
  const { handlers } = chatGateway({
    "config.get_tool_permissions": () => ({ mode: "chat", modes: [{ id: "chat" }, { id: "work" }, { id: "code" }] }),
    "commands.list": () => ({ commands: coreModeCommands("chat", "work", "code", "design") }),
  });
  const app = await openChat(handlers);
  await app.press("label:Start new conversation");
  await app.type("label:Message", "/wo");
  await app.press("label:/work");
  await app.submit("label:Message");
  await app.waitFor("Mode · Work");
  expect(rpcParams(app, "sessions.patch")).toHaveLength(0);
  expect(rpcParams(app, "chat.send")).toHaveLength(0);
  await app.type("label:Message", "/work on the release notes");
  await app.submit("label:Message");
  await app.waitFor("Mode command usage /mode chat | work | code | design | default");
  expect(app.value("label:Message")).toBe("/work on the release notes");
  expect(rpcParams(app, "chat.send")).toHaveLength(0);
  await app.clear("label:Message");
  await app.type("label:Message", "Work on the release notes");
  await app.submit("label:Message");
  await app.waitUntil(() => rpcParams(app, "chat.send").length === 1);
  expect(rpcParams(app, "chat.send")[0]).toMatchObject({ message: "Work on the release notes", mode: "work" });
});

test("desktop Chat completes Core modes and keeps Gateway commands available", async () => {
  const { handlers } = chatGateway({
    "config.get_tool_permissions": () => ({ mode: "chat", modes: ["chat", "work", "code", "design"].map((id) => ({ id })) }),
    "commands.list": () => ({ commands: [...coreModeCommands("chat", "work", "code", "design"),
      { name: "notes", hint: "Open release notes", is_namespace: false }] }),
  });
  const app = await openChat(handlers);
  await app.press("label:Start new conversation");
  await app.type("label:Message", "/mode d");
  await app.press("label:/mode design");
  await app.submit("label:Message");
  await app.waitFor("Mode · Design");
  await app.type("label:Message", "/mode de");
  await app.press("label:/mode default");
  await app.submit("label:Message");
  await app.waitFor("Mode · Default");
  await app.type("label:Message", "/no");
  await app.waitFor("Open release notes");
  expect(rpcParams(app, "chat.send")).toHaveLength(0);
});

test("mode updates arriving during the first history read are reconciled", async () => {
  const held = deferredReply<void>();
  const { handlers } = chatGateway({
    "chat.history": async (params) => {
      if ((params as { limit?: number }).limit === 1) return { session_key: "s-1", session: { mode: "code" } };
      await held.wait();
      return { session_key: "s-1", messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }],
        session: { mode: "work" } };
    },
  });
  const app = await openPanel({ width: 390, host: { handlers } });
  await openModuleTab(app, "Sessions");
  const opening = app.press("label:Open chat Release notes");
  try {
    await held.started;
    expect(rpcCalls(app, "chat.history")).toBe(1);
    await app.host.send("aleph.event", { topic: "stream.session_updated",
      data: { type: "session_updated", session_key: "s-1", origin_run_id: "remote" } });
  } finally {
    held.resolve();
    await opening;
  }
  await app.waitFor("Mode · Code");
  expect(rpcParams(app, "chat.history").at(-1)).toMatchObject({ session_key: "s-1", limit: 1 });
});

test("the first turn reports a mode write confirmed missing at completion", async () => {
  let finished = false;
  const { handlers } = chatGateway({
    "commands.list": () => ({ commands: coreModeCommands("work") }),
    "config.get_tool_permissions": () => ({ mode: "chat", modes: [{ id: "work" }] }),
    "chat.history": () => ({ session_key: "s-1", messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }],
      session: { mode: finished ? "chat" : null } }),
  });
  const app = await openChat(handlers);
  await app.press("label:Start new conversation");
  await app.type("label:Message", "/work");
  await app.submit("label:Message");
  await app.waitFor("Mode · Work");
  await app.type("label:Message", "First Work turn");
  await app.submit("label:Message");
  expect(rpcParams(app, "chat.send")[0]).toMatchObject({ mode: "work" });
  await app.host.send("aleph.event", { topic: "stream.session_updated", data: { type: "session_updated", session_key: "s-1" } });
  expect(app.shows("Could not persist work mode. Choose the mode again for the next turn.")).toBe(false);
  finished = true;
  await app.host.send("aleph.event", { topic: "stream.run_complete", data: { type: "run_complete", run_id: "r-1" } });
  await app.waitFor("Could not persist work mode. Choose the mode again for the next turn.");
  await app.waitFor("Mode · Chat");
});

test("desktop composer queues a follow-up and follows its server admission", async () => {
  let active = "active";
  let pending: { run_id: string; ahead: number; owned: boolean; message: string }[] = [];
  const { handlers } = chatGateway({
    "chat.history": () => ({ session_key: "s-1", queue_controls: true, active_run: active, pending,
      messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }] }),
    "chat.send": (params) => {
      const { message } = params as { message: string };
      pending = [{ run_id: "next", ahead: 0, owned: true, message }];
      return { session_key: "s-1", run_id: "next", queue_controls: true };
    },
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "Follow this reply");
  await app.submit("label:Message");
  await app.waitFor("Queued follow-ups (1)");
  await app.waitFor("Follow this reply");
  expect(app.value("label:Message")).toBe("");
  expect(rpcParams(app, "chat.send")[0]).toMatchObject({ session_key: "s-1", message: "Follow this reply", queue_mode: "queue" });
  expect(rpcParams(app, "chat.abort")).toEqual([]);

  pending = [];
  active = "next";
  await app.host.send("aleph.event", { topic: "stream.run_complete", data: { run_id: "active" } });
  await app.host.send("aleph.event", { topic: "stream.run_accepted", data: { run_id: "next", session_key: "s-1" } });
  await app.host.send("aleph.event", { topic: "stream.response_chunk", data: { run_id: "next", seq: 1, delta: "Follow-up answer" } });
  await app.waitFor("Follow-up answer");
  expect(app.shows("Queued follow-ups (1)")).toBe(false);
  await app.press("label:Stop");
  expect(rpcParams(app, "chat.abort").at(-1)).toMatchObject({ run_id: "next", session_key: "s-1" });
});

test("desktop composer edits and removes owned queued drafts without overwriting new input", async () => {
  const pending = [
    { run_id: "edit-me", ahead: 0, owned: true, message: "Recovered words" },
    { run_id: "remove-me", ahead: 1, owned: true, message: "Discard these words" },
    { run_id: "foreign", ahead: 2, owned: false, message: "Another user's follow-up" },
  ];
  const recovered = { message: "Recovered words", attachments: [{ name: "note.txt", mime_type: "text/plain", data: "QUI=" }] };
  const content = JSON.stringify(recovered);
  const item = { run_id: "edit-me", recovery_id: "recover-edit-me", byte_len: content.length };
  const deferred = deferredReply<void>();
  let available = false;
  const { handlers } = chatGateway({
    "chat.history": () => ({ session_key: "s-1", queue_controls: true, active_run: "active", pending: [...pending],
      recoverable_drafts: available ? [item] : [], messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }] }),
    "chat.queue.withdraw": async params => {
      const { run_id, action } = params as { run_id: string; action: string };
      if (run_id === "edit-me" && action === "edit") await deferred.wait();
      const index = pending.findIndex(entry => entry.run_id === run_id && entry.owned);
      if (index < 0) return new FixtureRefusal("Draft unavailable");
      pending.splice(index, 1);
      if (action === "remove") return { status: "removed" };
      available = true;
      return { status: "recoverable", ...item };
    },
    "chat.queue.recovery.read": () => ({ offset: 0, data_base64: btoa(content), next_offset: null }),
    "chat.queue.recovery.ack": () => { available = false; return { status: "acknowledged" }; },
  });
  const app = await openChat(handlers);
  const editing = app.press("id:queued-edit-edit-me");
  try {
    await deferred.started;
    expect(rpcCalls(app, "chat.queue.withdraw")).toBe(1);
    await app.type("label:Message", "Keep my new input");
  } finally {
    deferred.resolve();
    await editing;
  }
  await app.waitFor("Recover draft");
  expect(app.value("label:Message")).toBe("Keep my new input");
  expect(rpcCalls(app, "chat.queue.recovery.read")).toBe(0);
  expect(rpcCalls(app, "chat.queue.recovery.ack")).toBe(0);
  await app.keyboard.press("mod+a");
  await app.keyboard.press("Backspace");
  await app.press("Recover draft");
  await app.waitFor("note.txt");
  await app.waitFor("Recover draft", { state: "gone" });
  expect(app.value("label:Message")).toBe(recovered.message);
  expect(rpcParams(app, "chat.queue.recovery.ack")[0]).toMatchObject({ session_key: "s-1", recovery_id: item.recovery_id });
  await app.press("id:queued-remove-remove-me");
  await app.waitFor("Discard these words", { state: "gone" });
  expect(app.shows("Another user's follow-up")).toBe(true);
  expect(app.shows("id:queued-remove-foreign")).toBe(false);
  expect(rpcParams(app, "chat.queue.withdraw")).toMatchObject([
    { session_key: "s-1", run_id: "edit-me", action: "edit" },
    { session_key: "s-1", run_id: "remove-me", action: "remove" },
  ]);
  expect(rpcCalls(app, "chat.abort")).toBe(0);
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("desktop Chat creates a roster team from the sidebar and reuses the key after rejection", async () => {
  let created = false;
  const { handlers } = chatGateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([TEAMS_TAB]),
    "agents.list": () => ({ agents: [{ id: "main", name: "Main Agent" }, { id: "reviewer", name: "Review Agent" }], default_id: "main" }),
    "teams.create_from_roster": () => {
      if (!created) { created = true; return new FixtureRefusal("Please retry this group chat"); }
      return { team_id: "review-team" };
    },
    "teams.chat.history": () => ({ items: [] }),
    "teams.list_members": () => ({ members: [] }),
    "teams.list_tasks": () => ({ tasks: [] }),
  });
  const app = await openChat(handlers);
  await app.press("label:Team chats");
  await app.press("label:Review Agent");
  await app.press("Create group chat");
  await app.waitFor("Please retry this group chat");
  await app.press("Create group chat");
  await app.waitFor("label:Message team");
  expect(rpcParams(app, "agents.list").some(params => params?.runnable_only === true)).toBe(true);
  const [first, second] = rpcParams(app, "teams.create_from_roster");
  expect(first).toMatchObject({ leader_id: "main", member_ids: ["reviewer"] });
  expect(first.team_name).toBe(undefined);
  expect(typeof first.idempotency_key).toBe("string");
  expect(first).toEqual(second);
  expect(rpcParams(app, "teams.chat.history")[0]).toMatchObject({ team_id: "review-team" });
  await app.press("label:Hide sidebar");
  expect(app.shows("id:desktop-chat-sidebar")).toBe(false);
  await app.press("label:Show sidebar");
  expect(app.shows("id:desktop-chat-sidebar")).toBe(true);
});

test("desktop composer force insert keeps the draft on a stale target", async () => {
  const { handlers } = chatGateway({
    "chat.history": () => ({ session_key: "s-1", queue_controls: true, active_run: "observed",
      pending: [{ run_id: "waiting", ahead: 0, owned: true, message: "Existing follow-up", directory: { state: "selected", cwd: "/work/queued-A", revision: 3 } }],
      messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }] }),
    "chat.send": () => new FixtureRefusal("The run has changed. Try again.", -32004),
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "Retain my draft");
  await app.press("label:Force insert");
  await app.waitFor("The run has changed. Try again.");
  expect(app.value("label:Message")).toBe("Retain my draft");
  expect(app.shows("Existing follow-up")).toBe(true);
  expect(app.shows("Queued in /work/queued-A")).toBe(true);
  expect(rpcParams(app, "chat.send")[0]).toMatchObject({ session_key: "s-1", message: "Retain my draft",
    queue_mode: "force_insert", interrupt_run_id: "observed" });
  expect(rpcParams(app, "chat.abort")).toEqual([]);
});

test("desktop composer queues and force-inserts attachment-only drafts", async () => {
  let queued = false;
  const { handlers } = chatGateway({
    "chat.history": () => ({ session_key: "s-1", active_run: "observed", queue_controls: true,
      pending: queued ? [{ run_id: "file-follow-up", ahead: 0, owned: true, message: "" }] : [],
      messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }] }),
    "chat.send": (params) => {
      queued = (params as { queue_mode?: string }).queue_mode === "queue";
      return { session_key: "s-1", run_id: queued ? "file-follow-up" : "inserted", queue_controls: true };
    },
  });
  const app = await openChat(handlers);
  app.onPick(() => [{ name: "note.txt", type: "text/plain", data: new Uint8Array([65, 66]) }]);
  await app.press("label:Attach files");
  await app.waitFor("note.txt");
  await app.press("label:Queue follow-up");
  await app.waitFor("Attachments only");
  await app.press("label:Force insert");
  await app.waitFor("Attachments only", { state: "gone" });
  expect(rpcParams(app, "chat.send")).toMatchObject([
    { message: "", queue_mode: "queue", attachments: [{ name: "note.txt", mime_type: "text/plain", data: "QUI=" }] },
    { message: "", queue_mode: "force_insert", interrupt_run_id: "observed" },
  ]);
});

test("desktop composer keeps its draft when the connected Core has no queue controls", async () => {
  const { handlers } = chatGateway({
    "chat.history": () => ({ session_key: "s-1", active_run: "active",
      messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }] }),
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "Keep my follow-up draft");
  await app.submit("label:Message");
  expect(app.shows("label:Queue follow-up")).toBe(false);
  expect(app.shows("label:Force insert")).toBe(false);
  expect(app.value("label:Message")).toBe("Keep my follow-up draft");
  expect(rpcParams(app, "chat.send")).toEqual([]);
});

for (const platform of ["macos", "web"] as const) test(`${platform === "macos" ? "desktop" : "web"} composer action buttons open selectable menus above the toolbar`, async () => {
  const { handlers } = chatGateway({
    ...thinkingFixture(),
    "chat.models.list": () => ({ items: [{ provider: "fixture", model: "fast", provider_label: "Fixture", model_label: "Fast" }] }),
    "config.get_tool_permissions": () => ({
      mode: "chat", modes: [{ id: "work" }, { id: "future-mode" }], session_tiers: [{ id: "ask" }],
      memory_modes: [{ id: "off" }],
    }),
  });
  const app = await openChat(handlers, { platform, clock: {}, reducedMotion: true });
  await app.press("label:Start new conversation");
  await app.type("label:Message", "Choose settings and send this attachment");
  app.onPick(() => [{ name: "fixture.txt", type: "text/plain", data: new Uint8Array([65, 66]) }]);
  await app.press("label:Attach files");
  await app.waitFor("fixture.txt");
  expect(app.picks().map(({ kind }) => kind)).toEqual(["files"]);
  expect(app.shows("Memory · Default")).toBe(false);
  for (const [trigger, choice, selected] of [
    ["label:Choose chat model", "label:Choose Fixture Fast", "Fixture · Fast"],
    ["Mode · Default", "label:Mode Work", "Mode · Work"],
    ["Execution permissions · Default", "label:Execution permissions Ask", "Execution permissions · Ask"],
    ["label:Choose reasoning depth", "label:Reasoning High", "Reasoning · High"],
  ]) {
    const anchor = app.layout(trigger)!;
    await app.press(trigger);
    await app.waitFor(choice);
    if (choice === "label:Mode Work") {
      expect(app.shows("Multi-step work with the standard tool set.")).toBe(true);
      expect(app.shows("Execution permissions govern approvals. Mode changes apply from the next turn.")).toBe(true);
      expect(app.accessibility("Use default · Chat")?.selected).toBe(true);
      expect(app.shows("label:Mode future-mode")).toBe(true);
    }
    const item = app.layout(choice)!;
    expect(app.layout(trigger)).toEqual(anchor);
    expect(item.y + item.height).toBeLessThanOrEqual(anchor.y);
    await app.press(choice);
    await app.waitFor(selected);
    expect(app.shows(choice)).toBe(false);
  }
  await app.press("Send");
  expect(rpcParams(app, "chat.send")[0]).toMatchObject({
    message: "Choose settings and send this attachment", mode: "work", exec_tier: "ask",
    attachments: [{ name: "fixture.txt", mime_type: "text/plain", data: "QUI=" }],
  });
});

test("desktop composer keeps its draft and send action when the window narrows", async () => {
  const { handlers } = chatGateway();
  const app = await openChat(handlers);
  await app.type("label:Message", "Keep this compact draft");
  await app.setViewport(390, 768);
  expect(app.value("label:Message")).toBe("Keep this compact draft");
  const send = app.layout("label:Send")!;
  expect(send.x >= 0 && send.x + send.width <= 390).toBe(true);
  await app.press("label:Send");
  expect(rpcParams(app, "chat.send")[0]).toMatchObject({ session_key: "s-1", message: "Keep this compact draft" });
});

test("desktop composer leaves uncommitted input method text out of sends", async () => {
  const { handlers } = chatGateway();
  const app = await openChat(handlers);
  await app.compose("label:Message", "nihao");
  expect(app.value("label:Message")).toBe("");
  await app.submit("label:Message");
  expect(rpcCalls(app, "chat.send")).toBe(0);
  await app.compose("label:Message", "");
  await app.paste("label:Message", { text: "你好" });
  await app.press("label:Send");
  expect(rpcParams(app, "chat.send")).toHaveLength(1);
  expect(rpcParams(app, "chat.send")[0]?.message).toBe("你好");
});

test("desktop composer clear draft keeps attachments and transcript", async () => {
  const { handlers } = chatGateway();
  const app = await openChat(handlers);
  await app.type("label:Message", "Draft to clear");
  app.onPick(() => [{ name: "keep.txt", type: "text/plain", data: new Uint8Array([65]) }]);
  await app.press("label:Attach files");
  await app.waitFor("keep.txt");
  await app.press("label:Conversation actions");
  await app.press("Clear draft");
  expect(app.value("label:Message")).toBe("");
  expect(app.shows("keep.txt")).toBe(true);
  expect(app.shows("Earlier answer")).toBe(true);
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("desktop composer refuses to retry a prompt without current-session input provenance", async () => {
  const { handlers } = chatGateway({
    "chat.history": () => ({ session_key: "s-1", active_run: null, messages: [
      { role: "user", content: "The previous prompt", timestamp: "t0" },
      { role: "assistant", content: "Earlier answer", timestamp: "t1" },
    ] }),
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "Current editing draft");
  app.onPick(() => [{ name: "draft.txt", type: "text/plain", data: new Uint8Array([66]) }]);
  await app.press("label:Attach files");
  await app.waitFor("draft.txt");
  await app.press("label:Retry last prompt");
  await app.waitFor("The previous prompt input provenance is unavailable.");
  expect(rpcCalls(app, "chat.send")).toBe(0);
  expect(app.value("label:Message")).toBe("Current editing draft");
  expect(app.shows("draft.txt")).toBe(true);
});

test("desktop composer retries only the locally submitted settled run and keeps the draft", async () => {
  let committedRun: string | null = null;
  const { handlers } = chatGateway({
    "chat.history": () => ({ session_key: "s-1", active_run: null, messages: committedRun ? [
      { role: "user", content: "Verified prompt", timestamp: "t0", run_id: committedRun },
      { role: "assistant", content: "Verified answer", timestamp: "t1", run_id: committedRun },
    ] : [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }] }),
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "Verified prompt");
  await app.press("Send");
  committedRun = "r-1";
  await app.host.send("aleph.event", { topic: "stream.run_complete", data: { type: "run_complete", run_id: committedRun } });
  await app.waitFor("Verified answer");
  await app.type("label:Message", "Keep this different draft");
  app.onPick(() => [{ name: "draft.txt", type: "text/plain", data: new Uint8Array([66]) }]);
  await app.press("label:Attach files");
  await app.waitFor("draft.txt");
  await app.press("label:Retry last prompt");
  expect(rpcParams(app, "chat.send").map(params => params.message)).toEqual(["Verified prompt", "Verified prompt"]);
  expect(rpcParams(app, "chat.send")[1].attachments).toBe(undefined);
  expect(app.value("label:Message")).toBe("Keep this different draft");
  expect(app.shows("draft.txt")).toBe(true);
});

test("desktop composer opens existing voice controls without taking the chat draft", async () => {
  const { handlers } = chatGateway({
    "panel.capabilities.snapshot": () => ({ ...nebulaSnapshot([]), voice_available: true }),
    "voice.status": () => ({ enabled: true, state: "Ready" }),
    "voice.turn.capture": (params) => ({ capture_id: (params as { capture_id: string }).capture_id, limit_reached: false }),
    "voice.turn.capture_ready": () => ({ ready: true }),
  });
  const voiceHandlers = { ...handlers,
    "aleph.connection": () => ({ ...CONNECTED, voice_binding: "fixture-voice" }),
    "aleph.voice.availability": () => ({ capture: true, playback: true, capture_transport: "desktop" }),
  };
  const app = await openChat(voiceHandlers);
  await app.type("label:Message", "Keep this draft");
  await app.press("label:Voice conversation");
  await app.waitFor("label:Start voice conversation");
  expect(app.shows("Earlier answer")).toBe(true);
  expect(rpcCalls(app, "voice.turn.capture")).toBe(0);
  await app.press("label:Start voice conversation");
  await app.waitUntil(() => rpcCalls(app, "voice.turn.capture") === 1);
  await app.keyboard.press("escape");
  expect(app.shows("label:Start voice conversation")).toBe(false);
  await app.press("Send");
  expect(rpcParams(app, "chat.send")[0]?.message).toBe("Keep this draft");
});

const chatDirectoryProject = { id: "composer-fixture", name: "Composer fixture", workspace_path: "/fixture/composer" };

function directoryFixture() {
  const sessions = new Map<string, { revision: number; state: string; cwd?: string }>();
  return (params: unknown) => {
    const { session_key, action, path } = params as { session_key: string; action: string; path?: string };
    const previous = sessions.get(session_key) ?? { revision: 0, state: "default" };
    if (action === "inspect") return previous;
    const current = { revision: previous.revision + 1, state: path ? "selected" : "default", cwd: path };
    sessions.set(session_key, current);
    return current;
  };
}

for (const activation of ["existing", "new", "hold"]) test(`desktop composer dictation uses ${activation === "new" ? "the Core-assigned session" : activation === "hold" ? "hold and release in the selected session" : "the selected session"}`, async () => {
  let captureId = "";
  let captureCount = 0;
  const { handlers } = chatGateway({
    "panel.capabilities.snapshot": () => ({ ...nebulaSnapshot([]), voice_available: true }),
    "voice.status": () => ({ enabled: true, state: "Ready" }),
    "voice.turn.capture": (params) => {
      captureId = (params as { capture_id: string }).capture_id;
      captureCount += 1;
      return { capture_id: captureId, limit_reached: false };
    },
    "voice.turn.capture_ready": () => ({ ready: true }),
    "voice.turn.capture_finish": () => ({ finished: true }),
    "voice.turn.transcribe": () => ({ text: "A voice message" }),
    "sessions.directory": activation === "new"
      ? () => ({ revision: 1, state: "selected", cwd: chatDirectoryProject.workspace_path }) : directoryFixture(),
    "projects.list": () => ({ projects: [chatDirectoryProject] }),
  });
  const voiceHandlers = { ...handlers,
    "aleph.connection": () => ({ ...CONNECTED, voice_binding: "fixture-voice" }),
    "aleph.voice.availability": () => ({ capture: true, playback: true, capture_transport: "desktop" }),
  };
  const app = await openChat(voiceHandlers);
  if (activation === "new") await app.press("label:Start new conversation");
  await app.press("label:Choose working directory");
  await app.press("label:Use working directory Composer fixture");
  await app.type("label:Message", "Keep this draft");
  if (activation === "hold") {
    await app.dragAndHold("label:Voice conversation", { x: 0, y: 0 }, { hold: 600 });
    await app.waitUntil(() => rpcCalls(app, "voice.turn.capture") === 1);
    expect(rpcCalls(app, "chat.send")).toBe(0);
    await app.drop();
  } else {
    await app.press("label:Voice conversation");
    await app.press("Record voice message");
  }
  await app.waitUntil(() => rpcCalls(app, "chat.send") === 1);
  const request = rpcParams(app, "chat.send")[0];
  expect(request).toMatchObject({ message: "A voice message", voice_input: true, run_only: true,
    idempotency_key: captureId });
  expect(request.initial_directory).toBe(activation === "new" ? chatDirectoryProject.workspace_path : undefined);
  expect(request.project_root).toBe(undefined);
  expect(request.project_id).toBe(undefined);
  expect(request.session_key).toBe(activation === "new" ? undefined : "s-1");
  await app.waitFor("A voice message");
  expect(app.value("label:Message")).toBe("Keep this draft");
  if (activation === "new") {
    await app.keyboard.press("escape");
    await app.waitFor(chatDirectoryProject.workspace_path);
  }
  if (activation === "hold") {
    await app.press("label:Stop voice conversation");
    const finishes = rpcCalls(app, "voice.turn.capture_finish");
    await app.press("Record voice message");
    await app.waitUntil(() => captureCount === 2);
    expect(rpcCalls(app, "voice.turn.capture_finish")).toBe(finishes);
    await app.keyboard.press("escape");
  }
});

test("desktop composer directory does not send a dictation recorded for an earlier folder", async () => {
  const transcription = deferredReply<{ text: string }>();
  let revision = 1;
  const { handlers } = chatGateway({
    "panel.capabilities.snapshot": () => ({ ...nebulaSnapshot([]), voice_available: true }),
    "voice.status": () => ({ enabled: true, state: "Ready" }),
    "voice.turn.capture": params => ({ capture_id: (params as { capture_id: string }).capture_id, limit_reached: false }),
    "voice.turn.capture_ready": () => ({ ready: true }),
    "voice.turn.transcribe": () => transcription.wait(),
    "sessions.directory": () => ({ revision, state: "selected", cwd: `/work/${revision}` }),
  });
  const voiceHandlers = { ...handlers,
    "aleph.connection": () => ({ ...CONNECTED, voice_binding: "fixture-voice" }),
    "aleph.voice.availability": () => ({ capture: true, playback: true, capture_transport: "desktop" }),
  };
  const app = await openChat(voiceHandlers);
  await app.waitFor("/work/1");
  await app.press("label:Voice conversation");
  const recording = app.press("Record voice message");
  try {
    await transcription.started;
    revision = 2;
    await app.host.send("aleph.event", { topic: "sessions.directory.changed", data: { session_key: "s-1", revision } });
    await app.waitFor("/work/2");
  } finally {
    transcription.resolve({ text: "Run the checks" });
    await recording;
  }
  await app.waitUntil(() => rpcCalls(app, "chat.send") > 0 || app.shows("Could not send voice turn"));
  expect(rpcCalls(app, "chat.send")).toBe(0);
});

test("desktop composer exports and confirms clearing history without losing its draft", async () => {
  let cleared = false;
  const { handlers } = chatGateway({
    "chat.history": () => ({ session_key: "s-1", messages: cleared ? [] : [
      { role: "assistant", content: "Earlier answer", timestamp: "t0" },
    ], active_run: null }),
    "session.export_html": () => ({ filename: "conversation.md" }),
    "chat.clear": () => { cleared = true; return { session_key: "s-1", cleared }; },
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "Keep this draft");
  await app.press("label:Conversation actions");
  await app.press("label:Export Markdown");
  await app.waitFor("Exported conversation.md");
  expect(rpcParams(app, "session.export_html")[0]).toMatchObject({ session_key: "s-1", format: "markdown" });
  await app.press("label:Conversation actions");
  await app.press("label:Clear conversation history");
  expect(rpcCalls(app, "chat.clear")).toBe(0);
  await app.press("Confirm clear");
  await app.waitUntil(() => !app.shows("Earlier answer"));
  expect(rpcParams(app, "chat.clear")).toEqual([{ session_key: "s-1" }]);
  await app.press("Send");
  expect(rpcParams(app, "chat.send")[0]).toMatchObject({ session_key: "s-1", message: "Keep this draft" });
});

test("panel actions are 28 px tall on the desktop and 44 px under touch layout", async () => {
  for (const [options, height] of [[{}, 28], [{ platform: "web", width: 390 }, 44]] as const) {
    const app = await openChat(chatGateway().handlers, options);
    await app.press("label:Conversation actions");
    await app.press("label:Clear conversation history");
    await app.waitFor("Confirm clear");
    expect(app.layout("id:clear-conversation-confirm")?.height).toBe(height);
    expect(app.layout("id:clear-conversation-cancel")?.height).toBe(height);
  }
});

test("desktop composer opens projects from the single working-directory control", async () => {
  const projectTab = { ...NEBULA_TAB, descriptor: { ...NEBULA_TAB.descriptor,
    key: { plugin_id: "aleph", tab_id: "projects" }, label: "Projects", entry: "shell/projects" } };
  const project = { id: "fixture-project", name: "Fixture project", status: "active",
    workspace_path: null, member_ids: [], owner_user_id: null, manageable: false };
  const { handlers } = chatGateway({
    "panel.capabilities.snapshot": () => nebulaSnapshot([projectTab]),
    "projects.list": () => ({ projects: [project] }),
    "projects.get": () => ({ project }),
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "Keep the current draft until I choose");
  expect(app.shows("Open projects")).toBe(false);
  await app.press("label:Choose working directory");
  await app.press("Open projects");
  await app.waitFor("label:Open project Fixture project");
  expect(app.shows("Earlier answer")).toBe(true);
  await app.press("label:Open project Fixture project");
  await app.waitFor("Open project chat");
  expect(rpcParams(app, "projects.get")).toEqual([{ id: project.id }]);
});

test("desktop composer directory handles quoted paths, inspection and reset without sending a turn", async () => {
  let current = { revision: 3, state: "default", cwd: "/agent/home" };
  const { handlers } = chatGateway({
    "sessions.directory": params => {
      const { action } = params as { action: string };
      if (action === "switch") current = { revision: 4, state: "selected", cwd: "/work/中文 A" };
      if (action === "reset") current = { revision: 5, state: "default", cwd: "/agent/home" };
      return current;
    },
    "commands.list": () => ({ commands: [] }),
  });
  const app = await openChat(handlers);
  await app.type("label:Message", '/cwd "/work/中文 A"');
  await app.press("Send");
  expect(rpcParams(app, "chat.send")).toHaveLength(0);
  expect(rpcParams(app, "sessions.directory").at(-1)).toEqual({
    session_key: "s-1", action: "switch", expected_revision: 3, path: "/work/中文 A",
  });
  await app.waitFor("/work/中文 A");
  expect(app.value("label:Message")).toBe("");
  await app.type("label:Message", "/cwd");
  await app.keyboard.press("enter");
  expect(rpcParams(app, "sessions.directory").at(-1)).toEqual({ session_key: "s-1", action: "inspect" });
  await app.type("label:Message", "/cwd --reset");
  await app.press("Send");
  expect(rpcParams(app, "sessions.directory").at(-1)).toEqual({ session_key: "s-1", action: "reset", expected_revision: 4 });
  await app.waitFor("/agent/home");
  expect(app.shows("/work/中文 A")).toBe(false);
  expect(app.shows("Earlier answer")).toBe(true);
  expect(rpcParams(app, "chat.send")).toHaveLength(0);
});

test("desktop composer directory keeps bad commands out of chat and preserves rejected drafts", async () => {
  const { handlers } = chatGateway({
    "sessions.directory": (params) => (params as { action: string }).action === "inspect"
      ? { revision: 6, state: "selected", cwd: "/old" }
      : new FixtureRefusal("Permission denied", -32008),
    "commands.list": () => ({ commands: [] }),
  });
  const app = await openChat(handlers);
  for (const text of ["/cwd ../relative", '/cwd "/unclosed', "/cwd /bad\npath", "/cwd $HOME", "/cwd ''"]) {
    await app.clear("label:Message");
    await app.type("label:Message", text);
    await app.press("Send");
    expect(app.value("label:Message")).toBe(text);
  }
  expect(rpcParams(app, "sessions.directory")).toHaveLength(1);
  await app.clear("label:Message");
  await app.type("label:Message", "/cwd C:\\Work Folder\\中文");
  await app.press("Send");
  expect(rpcParams(app, "sessions.directory").at(-1)?.path).toBe("C:\\Work Folder\\中文");
  expect(app.value("label:Message")).toBe("/cwd C:\\Work Folder\\中文");
  expect(app.shows("/old")).toBe(true);
  expect(rpcParams(app, "chat.send")).toHaveLength(0);
});

test("desktop composer directory shows Core corrections and creates only after explicit confirmation", async () => {
  const path = "/work/new folder";
  const current = { revision: 7, state: "selected", cwd: "/work/old" };
  const { handlers } = chatGateway({
    "sessions.directory": params => {
      const { action } = params as { action: string };
      if (action === "inspect") return current;
      if (action === "create") return { revision: 8, state: "selected", cwd: path };
      return { ...current, error: "Folder missing", suggestions: ["/work/near", "/b", "/c", "/d", "/e", "/f"], confirmation: "create-7" };
    },
  });
  const app = await openChat(handlers, { width: 390, platform: "web" });
  await app.type("label:Message", `/cwd ${path}`);
  await app.press("Send");
  expect(rpcParams(app, "sessions.directory").map(row => row.action)).toEqual(["inspect", "switch"]);
  await app.waitFor("Folder missing");
  expect(app.shows("/work/near")).toBe(true);
  expect(app.shows("/f")).toBe(false);
  expect(app.shows("/work/old")).toBe(true);
  expect(app.value("label:Message")).toBe(`/cwd ${path}`);
  await app.press("Confirm create folder");
  expect(rpcParams(app, "sessions.directory").at(-1)).toEqual({
    session_key: "s-1", action: "create", expected_revision: 7, path, confirmation: "create-7",
  });
  await app.waitFor(path);
  expect(app.value("label:Message")).toBe("");
  expect(rpcParams(app, "chat.send")).toHaveLength(0);
});

test("desktop composer directory applies a suggestion without deleting newer input and discards obsolete confirmations", async () => {
  const { handlers } = chatGateway({
    "sessions.directory": params => {
      const { action, path } = params as { action: string; path?: string };
      if (action === "inspect") return { revision: 1, state: "default" };
      if (path === "/work/near") return { revision: 2, state: "selected", cwd: path };
      return { revision: 1, state: "default", error: "Folder missing", suggestions: ["/work/near"], confirmation: "ticket" };
    },
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "/cwd /work/new");
  await app.press("Send");
  await app.waitFor("Confirm create folder");
  await app.clear("label:Message");
  await app.type("label:Message", "A newer draft");
  await app.press("/work/near");
  expect(app.shows("Confirm create folder")).toBe(false);
  expect(app.value("label:Message")).toBe("A newer draft");
  expect(rpcParams(app, "sessions.directory").at(-1)).toEqual({ session_key: "s-1", action: "switch", path: "/work/near", expected_revision: 1 });
  expect(rpcParams(app, "chat.send")).toHaveLength(0);
});

test("desktop composer directory shows the authoritative selection after a conflict without retrying", async () => {
  const { handlers } = chatGateway({
    "sessions.directory": params => (params as { action: string }).action === "inspect"
      ? { revision: 1, state: "selected", cwd: "/work/old" }
      : { revision: 2, state: "selected", cwd: "/work/other", error: "conflict" },
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "/cwd /work/new");
  await app.press("Send");
  await app.waitFor("The working directory changed. Check the current folder and try again.");
  expect(app.shows("/work/other")).toBe(true);
  expect(app.value("label:Message")).toBe("/cwd /work/new");
  expect(rpcParams(app, "sessions.directory")).toHaveLength(2);
});

test("desktop composer directory ignores late inspections and refreshes only the selected session", async () => {
  const held = deferredReply<unknown>();
  let reads = 0;
  const { handlers } = chatGateway({
    "sessions.directory": () => ++reads === 2 ? held.wait() : ({ state: "selected", cwd: `/work/${reads}`, revision: reads }),
  });
  const app = await openChat(handlers);
  const changed = (session_key: string, revision: number) => app.host.send("aleph.event", {
    topic: "sessions.directory.changed", data: { session_key, revision },
  });
  await changed("s-2", 20);
  await changed("s-1", 1);
  expect(reads).toBe(1);
  const late = changed("s-1", 2);
  try {
    await held.started;
    await changed("s-1", 3);
    await app.waitFor("/work/3");
    await app.type("label:Message", "Use the latest folder");
    expect(app.enabled("Send")).toBe(true);
  } finally {
    held.resolve({ state: "selected", cwd: "/work/2", revision: 2 });
    await late;
  }
  expect(app.shows("/work/3")).toBe(true);
  expect(app.shows("/work/2")).toBe(false);
  const failedRegistration = (revision: number) => app.host.send("aleph.event", {
    topic: "sessions.directory.changed", data: { session_key: "s-1", revision, recents_failed: true },
  });
  const warning = "Folder switched. Could not save it to recent projects.";
  await failedRegistration(2);
  expect(app.shows(warning)).toBe(false);
  await failedRegistration(3);
  expect(app.shows(warning)).toBe(true);
  expect(app.shows("/work/3")).toBe(true);
  expect(reads).toBe(3);
});

test("desktop composer directory hides the old path and holds the draft until the latest refresh", async () => {
  const pending = deferredReply<unknown>();
  let reads = 0;
  const { handlers } = chatGateway({
    "sessions.directory": () => ++reads === 1 ? { revision: 1, state: "selected", cwd: "/work/old" } : pending.wait(),
  });
  const app = await openChat(handlers);
  await app.waitFor("/work/old");
  await app.type("label:Message", "Run the checks");
  const refresh = app.host.send("aleph.event", { topic: "sessions.directory.changed", data: { session_key: "s-1", revision: 2 } });
  try {
    await pending.started;
    await app.keyboard.press("enter");
    expect(rpcCalls(app, "chat.send")).toBe(0);
    expect(app.shows("/work/old")).toBe(false);
    expect(app.shows("Refreshing working directory…")).toBe(true);
    expect(app.value("label:Message")).toBe("Run the checks");
  } finally {
    pending.resolve({ revision: 2, state: "selected", cwd: "/work/new" });
    await refresh;
  }
  await app.waitFor("/work/new");
  expect(app.shows("Refreshing working directory…")).toBe(false);
  await app.press("Send");
  expect(rpcParams(app, "chat.send")[0]).toMatchObject({ session_key: "s-1", message: "Run the checks" });
});

test("desktop composer directory never silently overwrites a newer selection while its inspection is pending", async () => {
  const held = deferredReply<unknown>();
  let reads = 0;
  const { handlers } = chatGateway({
    "sessions.directory": () => ++reads === 1 ? { revision: 1, state: "selected", cwd: "/work/old" }
      : reads === 2 ? held.wait() : { revision: 2, state: "selected", cwd: "/work/other" },
  });
  const app = await openChat(handlers);
  const refresh = app.host.send("aleph.event", { topic: "sessions.directory.changed", data: { session_key: "s-1", revision: 2 } });
  try {
    await held.started;
    await app.type("label:Message", "/cwd /work/new");
    expect(app.enabled("Send")).toBe(false);
    await app.keyboard.press("enter");
  } finally {
    held.resolve({ revision: 2, state: "selected", cwd: "/work/other" });
    await refresh;
  }
  await app.waitFor("/work/other");
  expect(app.value("label:Message")).toBe("/cwd /work/new");
  expect(rpcParams(app, "sessions.directory").filter(request => request.action === "switch")).toHaveLength(0);
});

test("desktop composer directory distinguishes unavailable selections from the agent default and supports reset", async () => {
  const { handlers } = chatGateway({
    "sessions.directory": params => (params as { action: string }).action === "reset"
      ? { state: "default", revision: 5, cwd: "/agent" }
      : { state: "unavailable", revision: 4, cwd: "/missing" },
    "projects.list": () => ({ projects: [] }),
  });
  const app = await openChat(handlers);
  await app.waitFor("Directory unavailable. Choose another folder or reset.");
  await app.press("label:Choose working directory");
  expect(app.accessibility("label:Agent default directory")?.selected).toBe(false);
  await app.press("Agent default directory");
  expect(rpcParams(app, "sessions.directory").at(-1)).toEqual({ session_key: "s-1", action: "reset", expected_revision: 4 });
  await app.waitFor("/agent");
  expect(app.shows("/missing")).toBe(false);
});

test("desktop composer directory reports a failed first inspection and recovers on explicit inspection", async () => {
  let reads = 0;
  const { handlers } = chatGateway({
    "sessions.directory": () => ++reads === 1 ? new FixtureRefusal("Could not load directory")
      : { state: "selected", revision: 4, cwd: "/restored" },
  });
  const app = await openChat(handlers);
  await app.waitFor("Could not load directory");
  await app.type("label:Message", "/cwd");
  await app.press("Send");
  await app.waitFor("/restored");
  expect(app.shows("Could not load directory")).toBe(false);
  expect(rpcParams(app, "chat.send")).toHaveLength(0);
});

test("desktop composer directory marks access loss and clears paths without resending overrides", async () => {
  let status = { revision: 1, state: "selected", cwd: "/core/private" };
  const { handlers } = chatGateway({ "sessions.directory": () => status });
  const app = await openChat(handlers);
  await app.waitFor("/core/private");
  await app.type("label:Message", "Keep this draft");
  status = { revision: 2, state: "restricted", cwd: "" };
  await app.host.send("aleph.event", { topic: "sessions.directory.changed", data: { session_key: "s-1", revision: 2 } });
  await app.waitFor("Directory access restricted");
  expect(app.shows("/core/private")).toBe(false);
  expect(app.value("label:Message")).toBe("Keep this draft");
  expect(rpcParams(app, "chat.send")).toHaveLength(0);
});

test("desktop composer directory binds only the first successful send and retains a refused draft", async () => {
  const path = "/Volumes/Project X";
  const { handlers } = chatGateway({ "chat.send": () => new FixtureRefusal("Directory unavailable") });
  const app = await openChat(handlers);
  await app.press("label:Start new conversation");
  await app.type("label:Message", `/cwd '${path}'`);
  await app.press("Send");
  await app.waitFor(path);
  expect(rpcParams(app, "chat.send")).toHaveLength(0);
  await app.type("label:Message", "Do the work");
  await app.press("Send");
  await app.waitFor("Directory unavailable");
  expect(app.value("label:Message")).toBe("Do the work");
  expect(rpcParams(app, "chat.send")[0].initial_directory).toBe(path);
  await app.press("label:Choose working directory");
  await app.press("Agent default directory");
  await app.press("Send");
  expect(rpcParams(app, "chat.send")[1].initial_directory).toBe(undefined);
});

test("desktop composer directory allows a manual switch during a run without adding it to the queue", async () => {
  const { handlers } = chatGateway({
    "sessions.directory": directoryFixture(),
    "chat.history": () => ({ session_key: "s-1", queue_controls: true, active_run: "observed",
      messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }] }),
    "chat.send": () => new FixtureRefusal("The run has changed. Try again.", -32004),
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "/cwd /work/new");
  await app.press("label:Queue follow-up");
  expect(rpcParams(app, "chat.send")).toHaveLength(0);
  await app.waitFor("/work/new");
  await app.type("label:Message", "Keep this draft");
  await app.press("label:Force insert");
  expect(rpcParams(app, "chat.send")[0].initial_directory).toBe(undefined);
  expect(rpcParams(app, "chat.send")[0].project_root).toBe(undefined);
  expect(app.value("label:Message")).toBe("Keep this draft");
});

test("desktop composer directory switches a browsed folder without registering a project or clearing text", async () => {
  const { handlers } = chatGateway({
    "sessions.directory": directoryFixture(),
    "projects.list": () => ({ projects: [] }),
    "fs.allowed_roots": () => ({ roots: [{ label: "Workspace", path: "/work" }] }),
    "fs.list_dir": () => ({ path: "/work", parent: null, entries: [] }),
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "Keep this draft");
  await app.press("label:Choose working directory");
  await app.press("Use an existing folder");
  await app.press("Use this folder");
  expect(rpcParams(app, "sessions.directory").at(-1)).toEqual({
    session_key: "s-1", action: "switch", path: "/work", expected_revision: 0,
  });
  expect(rpcParams(app, "projects.add")).toHaveLength(0);
  expect(app.value("label:Message")).toBe("Keep this draft");
  expect(app.shows("Earlier answer")).toBe(true);
});

test("desktop composer directory keeps the current folder when a new blank name already exists", async () => {
  const current = { revision: 3, state: "selected", cwd: "/work/current" };
  const { handlers } = chatGateway({
    "sessions.directory": params => {
      const { action, path } = params as { action: string; path?: string };
      if (action === "check_create") return { ...current, error: "already_exists" };
      if (action === "switch") return { revision: 4, state: "selected", cwd: path };
      return current;
    },
    "projects.list": () => ({ projects: [] }),
    "fs.allowed_roots": () => ({ roots: [{ label: "Workspace", path: "/work" }] }),
    "fs.list_dir": () => ({ path: "/work", parent: null, entries: [] }),
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "Keep this draft");
  await app.press("label:Choose working directory");
  await app.press("New blank");
  await app.type("label:Folder name", "existing");
  await app.press("Check folder");
  expect(rpcParams(app, "sessions.directory").map(row => row.action)).toEqual(["inspect", "check_create"]);
  await app.waitFor("This name is already in use. Check the path and try again.");
  expect(app.shows("/work/current")).toBe(true);
  expect(app.shows("Confirm create folder")).toBe(false);
  expect(app.value("label:Message")).toBe("Keep this draft");
});

test("desktop composer directory asks Core to confirm a new folder from the session menu", async () => {
  const { handlers } = chatGateway({
    "sessions.directory": params => {
      const { action, path } = params as { action: string; path?: string };
      if (action === "check_create") return { revision: 3, state: "default", error: "not_found", confirmation: "grant" };
      return action === "create" ? { revision: 4, state: "selected", cwd: path } : { revision: 3, state: "default" };
    },
    "projects.list": () => ({ projects: [] }),
    "fs.allowed_roots": () => ({ roots: [{ label: "Workspace", path: "C:\\work" }] }),
    "fs.list_dir": () => ({ path: "C:\\work", parent: null, entries: [] }),
  });
  const app = await openChat(handlers);
  await app.type("label:Message", "Keep this draft");
  await app.press("label:Choose working directory");
  await app.press("New blank");
  await app.type("label:Folder name", "New folder");
  await app.press("Check folder");
  expect(rpcParams(app, "projects.create_blank")).toHaveLength(0);
  const target = { session_key: "s-1", path: "C:\\work\\New folder", expected_revision: 3 };
  expect(rpcParams(app, "sessions.directory").at(-1)).toEqual({ ...target, action: "check_create" });
  expect(app.shows("Create this folder on the Core host?")).toBe(true);
  expect(app.shows("Folder not found. Check the path on the Core host.")).toBe(false);
  await app.press("Confirm create folder");
  expect(rpcParams(app, "sessions.directory").at(-1)).toEqual({ ...target, action: "create", confirmation: "grant" });
  expect(app.value("label:Message")).toBe("Keep this draft");
});

test("desktop composer directory refuses project-room commands without sending them", async () => {
  const { handlers } = chatGateway({
    "chat.history": () => ({ session_key: "s-1", session: { project_id: "fixed" },
      messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }] }),
  });
  const app = await openChat(handlers);
  expect(app.shows("label:Choose working directory")).toBe(false);
  await app.type("label:Message", "/cwd /unexpected");
  await app.press("Send");
  expect(rpcParams(app, "chat.send")).toHaveLength(0);
  expect(rpcParams(app, "sessions.directory")).toHaveLength(0);
  expect(app.value("label:Message")).toBe("/cwd /unexpected");
});

test("desktop composer restores a working directory only for the conversation that selected it", async () => {
  const { handlers } = chatGateway({
    "sessions.directory": directoryFixture(),
    "projects.list": () => ({ projects: [chatDirectoryProject, { id: "no-folder", name: "Unbound project", workspace_path: null }] }),
    "sessions.list": () => ({ sessions: [
      { key: "s-1", label: "Release notes", message_count: 1 },
      { key: "s-2", label: "Beta notes", message_count: 1 },
    ], count: 2 }),
    "chat.history": (params) => {
      const session_key = (params as { session_key: string }).session_key;
      return { session_key, messages: [{ role: "assistant", content: session_key === "s-1" ? "Earlier answer" : "Beta answer", timestamp: "t0" }] };
    },
  });
  const app = await openChat(handlers);
  await app.press("label:Choose working directory");
  await app.waitFor("label:Use working directory Composer fixture");
  expect(app.shows("Unbound project")).toBe(false);
  await app.press("label:Use working directory Composer fixture");
  await app.waitFor(chatDirectoryProject.workspace_path);
  expect(app.shows("Earlier answer")).toBe(true);
  await app.press("label:Open chat Beta notes");
  await app.waitFor("Beta answer");
  expect(app.shows(chatDirectoryProject.workspace_path)).toBe(false);
  await app.press("label:Open chat Release notes");
  await app.waitFor(chatDirectoryProject.workspace_path);
  await app.press("label:Settings");
  await app.press("label:Settings");
  await app.waitFor(chatDirectoryProject.workspace_path);
  await app.type("label:Message", "Use this directory");
  await app.press("Send");
  const sent = rpcParams(app, "chat.send")[0];
  expect(sent.session_key).toBe("s-1");
  expect(sent.project_root).toBe(undefined);
  expect(sent.initial_directory).toBe(undefined);
  expect(sent.project_id).toBe(undefined);
  const before = rpcCalls(app, "sessions.directory");
  await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
  await app.host.send("aleph.connection", CONNECTED);
  await app.waitFor("label:Choose working directory");
  if (!app.shows("Earlier answer")) await app.press("label:Open chat Release notes");
  await app.waitFor(chatDirectoryProject.workspace_path);
  expect(rpcCalls(app, "sessions.directory") > before).toBe(true);
});

test("desktop composer registers a draft folder and creates a blank folder without changing the draft", async () => {
  const root = "/workspace";
  const existing = { id: "existing", name: "Registered folder", workspace_path: `${root}/existing` };
  const blank = { id: "blank", name: "Blank folder", workspace_path: `${root}/existing/Blank folder` };
  const { handlers } = chatGateway({
    "projects.list": () => ({ projects: [] }),
    "fs.allowed_roots": () => ({ roots: [{ label: "Workspace", path: root }, { label: "Archive", path: "/archive" }] }),
    "fs.list_dir": (params) => (params as { path: string }).path === root
      ? { path: root, parent: null, entries: [
        { name: "existing", path: existing.workspace_path, is_dir: true },
        { name: "notes.txt", path: `${root}/notes.txt`, is_dir: false },
      ] }
      : { path: existing.workspace_path, parent: root, entries: [] },
    "projects.add": () => ({ project: existing }),
    "projects.create_blank": () => ({ project: blank }),
  });
  const app = await openChat(handlers);
  await app.press("label:Start new conversation");
  await app.type("label:Message", "Keep this working draft");
  await app.press("label:Choose working directory");
  expect(rpcParams(app, "fs.allowed_roots")).toHaveLength(0);
  await app.press("Use an existing folder");
  await app.press("label:Open location Workspace");
  expect(app.shows("notes.txt")).toBe(false);
  expect(app.shows("Parent folder")).toBe(false);
  await app.press("label:Open folder existing");
  await app.waitFor("Parent folder");
  await app.press("Use this folder");
  await app.waitFor(existing.workspace_path);

  await app.press("label:Choose working directory");
  await app.press("New blank");
  await app.press("label:Open location Workspace");
  await app.press("label:Open folder existing");
  await app.type("label:Folder name", "Blank folder");
  await app.press("Create folder");
  await app.waitFor(blank.workspace_path);
  expect(rpcParams(app, "projects.create_blank")).toEqual([{
    parent: existing.workspace_path, name: "Blank folder", require_allowed_root: true,
  }]);
  expect(rpcParams(app, "fs.create_dir")).toHaveLength(0);
  expect(rpcParams(app, "fs.home_dir")).toHaveLength(0);
  expect(app.value("label:Message")).toBe("Keep this working draft");
  expect(rpcParams(app, "projects.add")).toEqual([{ path: existing.workspace_path }]);
  await app.press("Send");
  expect(rpcParams(app, "chat.send")[0]).toMatchObject({
    initial_directory: blank.workspace_path, message: "Keep this working draft",
  });
});

test("desktop composer preserves the selected directory and draft when Core refuses folder registration", async () => {
  const root = "/workspace";
  const denial = () => new FixtureRefusal("permission denied", -32008);
  const { handlers } = chatGateway({
    "projects.list": () => ({ projects: [chatDirectoryProject] }),
    "fs.allowed_roots": () => ({ roots: [{ label: "Workspace", path: root }] }),
    "fs.list_dir": () => ({ path: root, parent: null, entries: [] }),
    "projects.add": denial,
    "projects.create_blank": denial,
  });
  const app = await openChat(handlers);
  await app.press("label:Start new conversation");
  await app.press("label:Choose working directory");
  await app.press("label:Use working directory Composer fixture");
  await app.type("label:Message", "Retain this draft");
  await app.press("label:Choose working directory");
  await app.press("Use an existing folder");
  await app.press("Use this folder");
  const notice = "Choosing a working directory requires config access or a local connection.";
  await app.waitFor(notice);
  await app.press("label:Back to working directory choices");
  await app.press("New blank");
  await app.type("label:Folder name", "denied");
  await app.press("Create folder");
  await app.waitFor(notice);
  expect(rpcParams(app, "projects.add")).toEqual([{ path: root }]);
  expect(rpcParams(app, "projects.create_blank")).toEqual([{ parent: root, name: "denied", require_allowed_root: true }]);
  expect(rpcParams(app, "fs.create_dir")).toHaveLength(0);
  expect(rpcParams(app, "chat.send")).toHaveLength(0);
  expect(app.value("label:Message")).toBe("Retain this draft");
  await app.press("label:Back to working directory choices");
  expect(app.shows(chatDirectoryProject.name)).toBe(true);
  await app.press("label:Choose working directory");
  await app.press("Send");
  expect(rpcParams(app, "chat.send")[0]).toMatchObject({ initial_directory: chatDirectoryProject.workspace_path });
});

test("desktop composer transfers a new conversation's working directory and can reset it after a refusal", async () => {
  const refusal = "Choosing a working directory requires config-tier authorization";
  let sends = 0;
  const directory = directoryFixture();
  directory({ session_key: "s-assigned", action: "switch", path: chatDirectoryProject.workspace_path });
  const { handlers } = chatGateway({
    "sessions.directory": directory,
    "projects.list": () => ({ projects: [chatDirectoryProject] }),
    "chat.history": (params) => ({
      session_key: (params as { session_key: string }).session_key,
      messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }], active_run: null,
    }),
    "chat.send": () => ++sends === 2 ? new FixtureRefusal(refusal) : { run_id: `r-${sends}`, session_key: "s-assigned" },
  });
  const app = await openChat(handlers);
  await app.press("label:Start new conversation");
  await app.press("label:Choose working directory");
  await app.press("label:Use working directory Composer fixture");
  await app.type("label:Message", "Start in a working directory");
  await app.press("Send");
  await app.waitFor("Stop");
  await app.host.send("aleph.event", { topic: "stream.run_complete", data: { type: "run_complete", run_id: "r-1" } });
  await app.waitFor(chatDirectoryProject.workspace_path);
  await app.type("label:Message", "Retain this draft when refused");
  await app.press("Send");
  await app.waitFor(refusal);
  expect(app.value("label:Message")).toBe("Retain this draft when refused");
  expect(rpcParams(app, "chat.send")).toHaveLength(2);
  await app.press("label:Choose working directory");
  await app.press("Agent default directory");
  await app.press("Send");
  expect(rpcParams(app, "sessions.directory").at(-1)).toEqual({ session_key: "s-assigned", action: "reset", expected_revision: 1 });
  expect(rpcParams(app, "chat.send").map(({ session_key, initial_directory, project_root }) => [session_key, initial_directory, project_root])).toEqual([
    [undefined, chatDirectoryProject.workspace_path, undefined], ["s-assigned", undefined, undefined], ["s-assigned", undefined, undefined],
  ]);
});

test("Chat sends the Core model choice as a qualified override", async () => {
  const { handlers } = chatGateway({
    "chat.models.list": () => ({ items: [{
      provider: "fixture", model: "fixture-model", provider_label: "Fixture", model_label: "Fast model",
    }] }),
  });
  const app = await openChat(handlers);
  await app.press("label:Choose chat model");
  await app.press("label:Choose Fixture Fast model");
  await app.waitFor("Fixture · Fast model");
  await app.type("label:Message", "Use the selected model");
  await app.press("Send");
  expect(rpcParams(app, "chat.send")[0].model_override).toEqual({
    kind: "qualified", provider: "fixture", model: "fixture-model",
  });
});

test("stop aborts the running reply", async () => {
  const { handlers } = chatGateway();
  const app = await openChat(handlers);
  await app.type("label:Message", "long task");
  await app.press("Send");
  await app.press("Stop");
  await app.waitUntil(() => rpcParams(app, "chat.abort").length === 1);
  expect(rpcParams(app, "chat.abort")[0]).toEqual({ run_id: "r-1", session_key: "s-1" });
});

// Return in the middle of a composition is the platform's (the input method
// commits the candidate); the harness's `submit` focuses the input first,
// which commits, so that case is checked on a real Mac. Here: a composition
// that ended must not leave the composer refusing to send.
test("an ended composition does not block sending", async () => {
  const { handlers } = chatGateway();
  const app = await openChat(handlers);
  await app.type("label:Message", "你");
  await app.compose("label:Message", "hao");
  await app.compose("label:Message", "");
  expect(app.value("label:Message")).toBe("你");
  expect(rpcParams(app, "chat.send").length).toBe(0);
  await app.submit("label:Message");
  await app.waitUntil(() => rpcParams(app, "chat.send").length === 1);
  expect(rpcParams(app, "chat.send")[0].message).toBe("你");
});

test("GTK can submit committed text after a missing composition-end event", async () => {
  const { handlers } = chatGateway();
  const app = await openChat(handlers, { platform: "linux" });
  await app.type("label:Message", "中国");
  await app.compose("label:Message", "zhongguo");
  expect(rpcParams(app, "chat.send").length).toBe(0);
  await app.submit("label:Message");
  await app.waitUntil(() => rpcParams(app, "chat.send").length === 1);
  expect(rpcParams(app, "chat.send")[0].message).toBe("中国");
});

test("an interrupted live feed refetches the transcript", async () => {
  const { handlers, complete } = chatGateway();
  const app = await openChat(handlers);
  const loads = rpcParams(app, "chat.history").length;
  complete("Committed while disconnected");
  await app.host.send("aleph.event", { topic: "connection.stale", data: { dropped: 3 } });
  await app.waitFor("Committed while disconnected");
  expect(app.shows("Resyncing conversation…")).toBe(false);
  expect(rpcParams(app, "chat.history").length).toBe(loads + 1);
});

test("a send whose answer was lost is reported unknown, not retried", async () => {
  const { handlers } = chatGateway();
  const base = handlers["aleph.rpc"];
  const lossy = {
    ...handlers,
    "aleph.rpc": async (call: { method: string; params: unknown }) =>
      call.method === "chat.send" ? { error: { code: -32090, message: "disconnected" } } : base(call),
  };
  const app = await openChat(lossy);
  await app.type("label:Message", "did it arrive?");
  await app.press("Send");
  await app.waitFor("A send may have reached Aleph. Check Sessions before sending again.");
  await app.wait(100);
  expect(app.host.calls().filter((call) => (call.data as { method?: string })?.method === "chat.send").length).toBe(1);
});


test("palette replacement focuses the visible pane on wide Web", async () => {
  const app = await openPanel({ platform: "web", host: { handlers: gateway() } });
  await openModuleTab(app, "Notes");
  await app.waitFor("label:Search tabs");
  await app.keyboard.press("mod+k");
  await app.keyboard.press("s");
  expect(app.value("label:Search tabs")).toBe("s");
  expect(app.shows("label:Command search")).toBe(false);
  await app.keyboard.press("escape");
  await openModuleTab(app, "Sessions");
  await app.waitFor("Release notes");
  await app.keyboard.press("mod+k");
  await app.keyboard.press("r");
  expect(app.value("label:Search conversations")).toBe("r");
  expect(app.shows("label:Search tabs")).toBe(false);
  await app.press("label:Settings");
  await app.waitFor("label:Search settings");
  await app.keyboard.press("mod+k");
  await app.keyboard.press("a");
  expect(app.value("label:Search settings")).toBe("a");
  expect(app.shows("label:Search conversations")).toBe(false);
});

test("a Chinese shortcuts bookmark edits and reads back a device binding", async () => {
  const app = await openPanel({ platform: "web", host: { handlers: {
    ...gateway({ "general_config.get": () => ({ language: "zh-CN" }) }),
    "aleph.initialRoute": () => ({ settings: "shortcuts" }),
  } } });
  await app.waitFor("label:Settings 的快捷键");
  await app.type("label:Settings 的快捷键", "mod+j");
  await app.submit("label:Settings 的快捷键");
  await app.waitFor("Ctrl+J");
  expect(JSON.parse((await app.storage())[PREFS_KEY]).keybindings["shell.settings"]).toEqual({ key: "mod+j" });
  await app.press("label:清除 Settings 的快捷键");
  expect(JSON.parse((await app.storage())[PREFS_KEY]).keybindings["shell.settings"]).toBe("cleared");
});

test("palette replacement leaves compact composer focused without a filter", async () => {
  const { handlers } = chatGateway();
  const app = await openPanel({ storage: {}, host: { handlers }, width: 390 });
  const message = "label:Message";
  await app.waitFor(message);
  await app.type(message, "a");
  await app.keyboard.press("mod+k");
  await app.keyboard.press("b");
  expect(app.value(message)).toBe("ab");
});

test("saved focus-filter shortcuts keep their identifier", async () => {
  const keys = (binding: { key: string } | "cleared") => ({
    [LAYOUT_KEY]: OVERVIEW_LAYOUT,
    [PREFS_KEY]: JSON.stringify({ version: 1, keybindings: {
      "shell.palette": binding, "open:aleph:overview": { key: "mod+shift+j" },
    } }),
  });
  const custom = await openPanel({ platform: "web", host: { handlers: gateway() }, storage: keys({ key: "mod+j" }) });
  await openModuleTab(custom, "Notes");
  await custom.waitFor("label:Search tabs");
  await custom.keyboard.press("mod+k");
  await custom.keyboard.press("a");
  expect(custom.value("label:Search tabs")).toBe("");
  await custom.keyboard.press("mod+j");
  await custom.keyboard.press("j");
  expect(custom.value("label:Search tabs")).toBe("j");
  await custom.keyboard.press("escape");
  await custom.keyboard.press("mod+shift+j");
  await custom.waitFor("Gateway: healthy");
  const cleared = await openPanel({ platform: "web", host: { handlers: gateway() }, storage: keys("cleared") });
  await openModuleTab(cleared, "Notes");
  await cleared.waitFor("label:Search tabs");
  await cleared.keyboard.press("mod+k");
  await cleared.keyboard.press("k");
  expect(cleared.value("label:Search tabs")).toBe("");
});

test("recording owns the keyboard until cancelled or saved", async () => {
  const app = await openPanel({ platform: "linux", host: { handlers: gateway() },
    storage: { [LAYOUT_KEY]: OVERVIEW_LAYOUT, [PREFS_KEY]: JSON.stringify({ version: 1 }) } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Settings");
  await app.press("label:Settings page: Shortcuts");
  const filter = "label:Search settings";
  const record = "label:Record shortcut for Focus filter";
  const save = "label:Save shortcut for Focus filter";
  await app.press(record);
  await app.keyboard.press("mod+k");
  await app.waitFor(save);
  expect(app.value(filter)).toBe("");
  await app.keyboard.press("escape");
  expect(app.shows(save)).toBe(false);
  expect(JSON.parse((await app.storage())[PREFS_KEY]).keybindings?.["shell.palette"]).toBeUndefined();
  await app.press(record);
  await app.keyboard.press("mod+j");
  await app.keyboard.press("tab");
  await app.keyboard.press("mod+k");
  expect(app.value(filter)).toBe("");
  await app.press("label:Cancel shortcut recording for Focus filter");
  await app.keyboard.press("mod+k");
  await app.keyboard.press("s");
  expect(app.value(filter)).toBe("s");
  await app.keyboard.press("escape");
  await app.press(record);
  await app.keyboard.press("mod+j");
  await app.press(save);
  await app.waitFor("Ctrl+J");
  expect(JSON.parse((await app.storage())[PREFS_KEY]).keybindings["shell.palette"]).toEqual({ key: "mod+j" });
  await app.press("label:Settings");
  await openModuleTab(app, "Sessions");
  await app.waitFor("Release notes");
  await app.keyboard.press("mod+j");
  await app.keyboard.press("t");
  expect(app.value("label:Search conversations")).toBe("t");
});

test("a reserved override disables only itself", async () => {
  const stored = JSON.stringify({ version: 1, keybindings: { "shell.settings": { key: "mod+q" } } });
  const app = await openPanel({ host: { handlers: gateway() }, storage: { [LAYOUT_KEY]: OVERVIEW_LAYOUT, [PREFS_KEY]: stored } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Settings");
  await app.press("label:Settings page: Shortcuts");
  await app.waitUntil(() => app.texts().some((text) => text.startsWith("Reserved by the system")));
  await app.press("label:Settings");
  await openModuleTab(app, "Sessions");
  await app.waitFor("Release notes");
  await app.keyboard.press("mod+k");
  await app.keyboard.press("t");
  expect(app.value("label:Search conversations")).toBe("t");
});

test("conflicting shortcuts are shown", async () => {
  const app = await openPanel({ platform: "linux", host: { handlers: gateway() },
    storage: { [LAYOUT_KEY]: OVERVIEW_LAYOUT, [PREFS_KEY]: JSON.stringify({ version: 1 }) } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Settings");
  await app.press("label:Settings page: Shortcuts");
  await app.press("label:Record shortcut for Settings");
  await app.keyboard.press("mod+k");
  await app.press("label:Save shortcut for Settings");
  await app.waitFor("Conflicts with Focus filter");
  expect(JSON.parse((await app.storage())[PREFS_KEY]).keybindings?.["shell.settings"]).toBeUndefined();
  await app.press("label:Cancel shortcut recording for Settings");
  await app.type("label:Shortcut for Settings", "mod+j");
  await app.submit("label:Shortcut for Settings");
  expect(JSON.parse((await app.storage())[PREFS_KEY]).keybindings["shell.settings"]).toEqual({ key: "mod+j" });
  await app.press("label:Reset shortcut for Settings");
  expect(JSON.parse((await app.storage())[PREFS_KEY]).keybindings["shell.settings"]).toBeUndefined();
});

test("Native Browser Settings opens Runtimes from Overview and dismisses Settings", async () => {
  const app = await openPanel({ host: { handlers: gateway({
    "browser_config.get": () => browserSettingsFixture,
    "runtimes.list": () => ({ runtimes: [{ name: "obscura", status: "ready", supported_on_current_os: false }] }),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Browser");
  await app.waitFor("text:Browser runtimes unsupported on this Gateway: obscura");
  await app.press("label:Open Runtimes");
  await app.waitFor("Runtimes");
  expect(app.shows("Settings page: Browser")).toBe(false);
});

const browserSettingsFixture = {
  default_driver: "cdp", devtools_profile: "user", headless: true, nav_timeout_secs: 30,
  action_timeout_secs: 15, block_private: true, block_secrets_in_url: true,
  block_secrets_in_input: true, redact_secrets_in_content: true,
  allowed_domains: ["previous.test"], blocked_domains: [], headless_shadowed_by: [],
};

test("Browser settings load automatically and retry a refused field without replacing other fields", async () => {
  let refuse = true;
  const app = await openPanel({ host: { handlers: gateway({
    "browser_config.get": () => browserSettingsFixture,
    "browser_config.update": () => refuse ? new FixtureRefusal("Fixture policy refusal")
      : { success: true, reload_impact: { kind: "restart" } },
    "runtimes.list": () => ({ runtimes: [{ name: "obscura", status: "ready", supported_on_current_os: false }] }),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Browser");
  await app.waitFor("Default browser mode");
  await app.waitFor("text:Browser runtimes unsupported on this Gateway: obscura");
  await app.clear("label:Navigation timeout");
  await app.type("label:Navigation timeout", "4");
  await app.submit("label:Navigation timeout");
  await app.waitFor("Enter a whole number of seconds between 5 and 300.");
  expect(rpcParams(app, "browser_config.update")).toEqual([]);
  await app.clear("label:Navigation timeout");
  await app.type("label:Navigation timeout", "43");
  await app.submit("label:Navigation timeout");
  await app.waitFor("Retry save");
  const [refused] = rpcParams(app, "browser_config.update");
  expect(refused.patch).toEqual({ nav_timeout_secs: 43 });
  expect(typeof refused.idempotency_key).toBe("string");
  refuse = false;
  await app.press("Retry save");
  await app.waitFor("Saved. Restart required.");
  const writes = rpcParams(app, "browser_config.update");
  expect(writes.map(({ patch }) => patch)).toEqual([{ nav_timeout_secs: 43 }, { nav_timeout_secs: 43 }]);
  expect(writes[1].idempotency_key).not.toBe(refused.idempotency_key);
});

test("Browser settings read back an ambiguous result without replay and save a cleared list", async () => {
  let settings = browserSettingsFixture;
  const app = await openPanel({ host: { handlers: gateway({
    "browser_config.get": () => settings,
    "browser_config.update": (params) => {
      const { patch } = params as { patch: Partial<typeof settings> };
      settings = { ...settings, ...patch };
      return patch.allowed_domains?.length ? null : { success: true };
    },
    "runtimes.list": () => ({ runtimes: [] }),
  }) } });
  await app.press("label:Settings");
  await app.press("label:Settings page: Browser");
  await app.waitFor("label:Allowed domains");
  await app.clear("label:Allowed domains");
  await app.type("label:Allowed domains", " one.test \n\ntwo.test\n");
  await app.keyboard.press("tab");
  await app.waitFor("Readback confirmed the change was saved.");
  expect(rpcParams(app, "browser_config.get")).toHaveLength(2);
  expect(rpcParams(app, "browser_config.update").map(({ patch }) => patch)).toEqual([{ allowed_domains: ["one.test", "two.test"] }]);
  await app.clear("label:Allowed domains");
  await app.type("label:Allowed domains", " ");
  await app.keyboard.press("tab");
  await app.waitFor("Saved.");
  expect(rpcParams(app, "browser_config.update")[1].patch).toEqual({ allowed_domains: [] });
});

test("typing in chat does not trigger shortcuts", async () => {
  const { handlers } = chatGateway();
  const app = await openChat(handlers);
  await app.type("label:Message", "k,1");
  expect(app.value("label:Message")).toBe("k,1");
  expect(app.shows("Earlier answer")).toBe(true);
});

test("find conversation keeps its desktop shortcut", async () => {
  const { handlers } = chatGateway();
  const app = await openChat(handlers);
  await app.keyboard.press("mod+shift+k");
  const search = "label:Search conversations";
  await app.waitFor(search);
  await app.keyboard.press("r");
  expect(app.value(search)).toBe("r");
});

test("a module command can be rebound in Settings, which unmounts the module", async () => {
  const { handlers } = chatGateway();
  const app = await openChat(handlers);
  await app.press("label:Settings");
  await app.press("label:Settings page: Shortcuts");
  await app.type("label:Shortcut for Stop reply", "mod+j");
  await app.submit("label:Shortcut for Stop reply");
  await app.waitFor("⌘J");
  expect(JSON.parse((await app.storage())[PREFS_KEY]).keybindings["aleph:chat/stop"]).toEqual({ key: "mod+j" });
  await openModuleTab(app, "Sessions");
  await app.press("label:Open chat Release notes");
  await app.waitFor("Earlier answer");
  await app.type("label:Message", "long task");
  await app.press("Send");
  await app.keyboard.press("mod+j");
  await app.waitUntil(() => rpcParams(app, "chat.abort").length === 1);
});

for (const remountBeforeAck of [false, true]) test(`Chat transfers the first-send draft acknowledged after Chat unmounts (${remountBeforeAck ? "remounted" : "hidden"})`, async () => {
  const held = deferredReply<void>();
  const { handlers } = chatGateway({ "chat.send": async () => {
    await held.wait();
    return { session_key: "s-1", run_id: "r-1", streaming: true };
  } });
  const app = await openPanel({ host: { handlers } });
  await openModuleTab(app, "Chat");
  await app.type("label:Message", "submitted text");
  const submitted = app.press("Send");
  try {
    await held.started;
    expect(rpcParams(app, "chat.send").length).toBe(1);
    await app.type("label:Message", "newer draft");
    await app.press("label:Settings");
    if (remountBeforeAck) {
      await app.press("label:Settings");
      await app.type("label:Message", " plus remounted edit");
      app.onPick(() => [{ name: "remounted.txt", type: "text/plain", data: new Uint8Array([66]) }]);
      await app.press("label:Attach files");
      await app.waitFor("remounted.txt");
    }
  } finally {
    held.resolve();
    await submitted;
  }
  if (!remountBeforeAck) await app.press("label:Settings");
  await app.press("label:Open chat Release notes");
  const assigned = app.value("label:Message");
  await app.press("label:Start new conversation");
  const unassigned = app.value("label:Message");
  expect([assigned, unassigned]).toEqual([remountBeforeAck ? "newer draft plus remounted edit" : "newer draft", ""]);
  expect(app.shows("remounted.txt")).toBe(false);
  await app.press("label:Open chat Release notes");
  expect(app.shows("remounted.txt")).toBe(remountBeforeAck);
});


for (const remountBeforeAck of [false, true]) test(`Chat transfers the Canvas-first draft acknowledged after Chat unmounts (${remountBeforeAck ? "remounted" : "hidden"})`, async () => {
  const held = deferredReply<void>();
  let revision = 0;
  const canvas = { id: "cv-pending", title: "Pending canvas", revision: 0, shapes: [], created_at_ms: 1, updated_at_ms: 1 };
  const { handlers } = chatGateway({
    "canvas.list": () => ({ canvases: [{ ...canvas, shape_count: 0 }] }),
    "canvas.get": () => ({ canvas, selection: [] }),
    "canvas.apply": () => ({ revision: ++revision }),
    "chat.send": async () => { await held.wait(); return { session_key: "s-1", run_id: "r-1", streaming: true }; },
  });
  const app = await openPanel({ host: { handlers }, clock: {}, reducedMotion: true });
  await openModuleTab(app, "Chat");
  await app.type("label:Message", "ordinary draft");
  app.onPick(() => [{ name: "ordinary.txt", type: "text/plain", data: new Uint8Array([65]) }]);
  await app.press("label:Attach files");
  await openCanvasWorkspace(app);
  await app.press("label:Open canvas Pending canvas");
  await app.press("Add image frame");
  await app.type("label:Image prompt", "A blue square");
  const generated = app.press("Generate image");
  try {
    await held.started;
    expect(rpcParams(app, "chat.send").length).toBe(1);
    await app.press("Back to canvases");
    await app.press("Close Canvas library");
    await app.clear("label:Message");
    await app.type("label:Message", "edited while pending");
    await app.press("label:Settings");
    if (remountBeforeAck) {
      await app.press("label:Settings");
      await app.type("label:Message", " plus remounted edit");
      app.onPick(() => [{ name: "remounted.txt", type: "text/plain", data: new Uint8Array([66]) }]);
      await app.press("label:Attach files");
      await app.waitFor("remounted.txt");
    }
  } finally {
    held.resolve();
    await generated;
  }
  if (!remountBeforeAck) await app.press("label:Settings");
  await app.press("label:Open chat Release notes");
  const assigned = [app.value("label:Message"), app.shows("ordinary.txt")];
  await app.press("label:Start new conversation");
  const unassigned = [app.value("label:Message"), app.shows("ordinary.txt")];
  expect([assigned, unassigned]).toEqual([[remountBeforeAck ? "edited while pending plus remounted edit" : "edited while pending", true], ["", false]]);
  expect(app.shows("remounted.txt")).toBe(false);
  await app.press("label:Open chat Release notes");
  expect(app.shows("remounted.txt")).toBe(remountBeforeAck);
});


for (const targetText of ["", "independent target draft"]) test(`Chat acknowledged owner merges into an already mounted target (${targetText ? "collision" : "empty"})`, async () => {
  const held = deferredReply<void>();
  const { handlers } = chatGateway({ "chat.send": async () => {
    await held.wait();
    return { session_key: "s-1", run_id: "r-1", streaming: true };
  } });
  const app = await openPanel({ host: { handlers }, clock: {}, reducedMotion: true });
  await openModuleTab(app, "Chat");
  await app.type("label:Message", "submitted");
  const submitted = app.press("Send");
  try {
    await held.started;
    expect(rpcParams(app, "chat.send").length).toBe(1);
    await app.type("label:Message", "source draft");
    await app.press("label:Settings");
    await app.press("label:Settings");
    app.onPick(() => [{ name: "source.txt", type: "text/plain", data: new Uint8Array([65]) }]);
    await app.press("label:Attach files");
    await app.waitFor("source.txt");
    await app.press("label:Open chat Release notes");
    if (targetText) await app.type("label:Message", targetText);
    app.onPick(() => [{ name: "target.txt", type: "text/plain", data: new Uint8Array([66]) }]);
    await app.press("label:Attach files");
    await app.waitFor("target.txt");
  } finally { held.resolve(); await submitted; }
  await app.waitUntil(() => app.value("label:Message") === (targetText ? `source draft\n${targetText}` : "source draft"));
  expect(app.shows("source.txt")).toBe(true);
  expect(app.shows("target.txt")).toBe(true);
  await app.press("label:Start new conversation");
  expect(app.value("label:Message")).toBe("");
  expect(app.shows("source.txt")).toBe(false);
  expect(app.shows("target.txt")).toBe(false);
});

for (const refused of [false, true]) test(`Chat old generation ${refused ? "refusal" : "acknowledgement"} cannot settle a reconnected composer`, async () => {
  let responded = false;
  const held = deferredReply<void>();
  const { handlers } = chatGateway({ "chat.send": async () => {
    await held.wait();
    responded = true;
    return refused ? new FixtureRefusal("Old generation refusal") : { session_key: "s-1", run_id: "old-run", streaming: true };
  } });
  const app = await openPanel({ host: { handlers } });
  await openModuleTab(app, "Chat");
  await app.type("label:Message", "old send");
  const submitted = app.press("Send");
  try {
    await held.started;
    expect(rpcParams(app, "chat.send").length).toBe(1);
    await app.type("label:Message", "old draft");
    await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
    await app.host.send("aleph.connection", CONNECTED);
    await app.waitFor("label:Message");
    await app.type("label:Message", "new generation draft");
    app.onPick(() => [{ name: "new.txt", type: "text/plain", data: new Uint8Array([66]) }]);
    await app.press("label:Attach files");
    await app.waitFor("new.txt");
  } finally { held.resolve(); await submitted; }
  await app.waitUntil(() => responded);
  await app.press("label:Settings");
  await app.press("label:Settings");
  expect(app.value("label:Message")).toBe("new generation draft");
  expect(app.shows("new.txt")).toBe(true);
  await app.press("label:Open chat Release notes");
  expect(app.value("label:Message")).toBe("");
  expect(app.shows("new.txt")).toBe(false);
  await app.press("label:Start new conversation");
  expect(app.value("label:Message")).toBe("new generation draft");
  expect(app.shows("new.txt")).toBe(true);
});

for (const code of [-32000, -32008]) test(`Agent revoke ${code} retires postwrite roster and unsaved form`, async () => {
  let denied = false;
  const fixture = agentReconciliationFixture({
    "agents.list": () => denied ? new FixtureRefusal("Access revoked", code) : { agents: fixture.rows() },
    "agents.get": (params) => ({ definition: { id: (params as { id: string }).id, name: "Server name" }, file_count: 0 }),
    "agents.set_default": () => { denied = true; return { success: true }; },
  });
  const app = await fixture.open();
  await app.press("label:Open agent Release reviewer");
  await app.waitFor("label:Agent name");
  await app.type("label:Agent name", " old draft");
  await app.press("label:Change default agent");
  await app.press("label:Release reviewer");
  await app.waitFor("Agent directory is unavailable.");
  expect(app.shows("label:Open agent Release reviewer")).toBe(false);
  expect(app.shows("id:agent-detail-pane")).toBe(false);
  denied = false;
  await app.press("label:Refresh agents");
  await app.press("label:Open agent Release reviewer");
  await app.waitFor("label:Agent name");
  expect(app.value("label:Agent name")).toBe("Server name");
});
for (const code of [-32000, -32008]) test(`Agent manual revoke ${code} discards unsaved form on recovery`, async () => {
  let denied = false;
  const fixture = agentReconciliationFixture({
    "agents.list": () => denied ? new FixtureRefusal("Access revoked", code) : { agents: fixture.rows() },
    "agents.get": (params) => ({ definition: { id: (params as { id: string }).id, name: "Server name" }, file_count: 0 }),
  });
  const app = await fixture.open();
  await app.waitFor("label:Agent name");
  await app.type("label:Agent name", " old draft");
  denied = true;
  await app.press("label:Refresh agents");
  await app.waitFor("Agent directory is unavailable.");
  denied = false;
  await app.press("label:Refresh agents");
  await app.waitFor("label:Agent name");
  expect(app.value("label:Agent name")).toBe("Server name");
});
test("Chat reserves pending attachment capacity across same origin remount and refusal retry", async () => {
  const held = deferredReply<void>();
  let sends = 0;
  const { handlers } = chatGateway({
    "sessions.list": () => ({ sessions: [
      { key: "s-1", label: "Release notes", message_count: 3 },
      { key: "s-2", label: "Beta", message_count: 0 },
    ], count: 2 }),
    "chat.history": (params) => ({ session_key: (params as { session_key: string }).session_key,
      messages: [{ role: "assistant", content: "Earlier answer", timestamp: "t0" }], active_run: null }),
    "chat.send": async () => {
    if (++sends === 1) { await held.wait(); return new FixtureRefusal("Definite send refusal"); }
    return { session_key: "s-1", run_id: "retry-run", streaming: true };
  } });
  const app = await openChat(handlers);
  app.onPick(() => [{ name: "submitted.bin", type: "application/octet-stream", data: new Uint8Array(450 * 1024) }]);
  await app.type("label:Message", "with attachment");
  await app.press("label:Attach files");
  await app.waitFor("submitted.bin");
  const submitted = app.press("Send");
  try {
    await held.started;
    expect(rpcParams(app, "chat.send").length).toBe(1);
    await app.press("label:Settings");
    await app.press("label:Settings");
    await app.waitFor("label:Message");
    app.onPick(() => [{ name: "too-large.bin", type: "application/octet-stream", data: new Uint8Array(450 * 1024) }]);
    await app.press("label:Attach files");
    expect(app.shows("too-large.bin")).toBe(false);
    app.onPick(() => [{ name: "fits.bin", type: "application/octet-stream", data: new Uint8Array(60 * 1024) }]);
    await app.press("label:Attach files");
    await app.waitFor("fits.bin");
    await app.press("label:Open chat Beta");
    app.onPick(() => [{ name: "independent.bin", type: "application/octet-stream", data: new Uint8Array(450 * 1024) }]);
    await app.press("label:Attach files");
    await app.waitFor("independent.bin");
    await app.press("label:Open chat Release notes");
    await app.waitFor("fits.bin");
  } finally { held.resolve(); await submitted; }
  await app.waitFor("submitted.bin");
  expect(app.shows("fits.bin")).toBe(true);
  await app.press("Send");
  await app.waitUntil(() => rpcParams(app, "chat.send").length === 2);
  const retry = rpcParams(app, "chat.send")[1].attachments as { data: string }[];
  expect(retry.length).toBe(2);
  expect(retry.reduce((sum, entry) => sum + entry.data.length, 0) <= 4 * Math.ceil(512 * 1024 / 3) + 40).toBe(true);
});

test("Chat refuses an oversized first acknowledgement migration visibly and retains files for correction", async () => {
  const held = deferredReply<void>();
  const { handlers } = chatGateway({ "chat.send": async () => {
    await held.wait();
    return { session_key: "s-1", run_id: "r-1", streaming: true };
  } });
  const app = await openPanel({ host: { handlers }, clock: {}, reducedMotion: true });
  await openModuleTab(app, "Chat");
  await app.type("label:Message", "submitted");
  const submitted = app.press("Send");
  try {
    await held.started;
    expect(rpcParams(app, "chat.send").length).toBe(1);
    await app.type("label:Message", "source draft");
    await app.press("label:Settings");
    await app.press("label:Settings");
    app.onPick(() => [{ name: "source.bin", type: "application/octet-stream", data: new Uint8Array(450 * 1024) }]);
    await app.press("label:Attach files");
    await app.waitFor("source.bin");
    await app.press("label:Open chat Release notes");
    app.onPick(() => [{ name: "target.bin", type: "application/octet-stream", data: new Uint8Array(450 * 1024) }]);
    await app.press("label:Attach files");
    await app.waitFor("target.bin");
  } finally { held.resolve(); await submitted; }
  await app.waitFor("source.bin");
  await app.press("Send");
  await app.waitFor("Some files exceed the limit of 10 attachments and 512 KiB per message.");
  expect(rpcParams(app, "chat.send")).toHaveLength(1);
  expect(app.shows("source.bin")).toBe(true);
  expect(app.shows("target.bin")).toBe(true);
  expect(app.value("label:Message")).toBe("source draft");
  await app.press("label:Remove source.bin");
  await app.press("Send");
  await app.waitUntil(() => rpcParams(app, "chat.send").length === 2);
});

test("Chat restores the agent, mode and execution level with the detached draft", async () => {
  const held = deferredReply<void>();
  const { handlers } = chatGateway({
    "agents.list": () => ({ agents: [{ id: "main", name: "Main Agent" }, { id: "work", name: "Work Agent" }], default_id: "main" }),
    "config.get_tool_permissions": () => ({ mode: "chat", modes: [{ id: "chat" }, { id: "work" }],
      exec_tier: "auto", session_tiers: [{ id: "ask" }, { id: "auto" }] }),
    "chat.send": async () => { await held.wait(); return new FixtureRefusal("First send failed"); },
  });
  const app = await openPanel({ storage: {}, host: { handlers } });
  await app.waitFor("label:Agent for new conversations: Main Agent");
  await app.press("label:Agent for new conversations: Main Agent");
  await app.press("Work Agent");
  await app.press("Mode · Default");
  await app.press("label:Mode Work");
  await app.press("Execution permissions · Default");
  await app.press("label:Execution permissions Ask");
  await app.type("label:Message", "Work secret");
  const submitted = app.press("Send");
  try {
    await held.started;
    expect(rpcCalls(app, "chat.send")).toBe(1);
    await app.press("label:Agent for new conversations: Work Agent");
    await app.press("Main Agent");
    await app.type("label:Message", "Main draft");
  } finally { held.resolve(); await submitted; }
  await app.waitFor("label:Restore failed draft");
  await app.press("label:Restore failed draft");
  await app.press("Send");
  await app.waitFor("First send failed");
  expect(rpcCalls(app, "chat.send")).toBe(2);
  for (const request of rpcParams(app, "chat.send")) {
    expect(request).toMatchObject({ message: "Work secret", agent_id: "work", mode: "work", exec_tier: "ask" });
  }
  await app.press("label:Return to saved draft");
  expect(app.value("label:Message")).toBe("Main draft");
  expect(app.shows("label:Agent for new conversations: Main Agent")).toBe(true);
});

for (const outcome of ["refused", "unknown", "interrupted"]) test(`Chat recovers a detached first draft after ${outcome}`, async () => {
  const held = deferredReply<void>();
  const { handlers } = chatGateway({ "chat.send": async () => {
    await held.wait();
    return new FixtureRefusal("First send failed", outcome === "unknown" ? -32090 : -32000);
  } });
  const app = await openPanel({ host: { handlers } });
  await openModuleTab(app, "Chat");
  app.onPick(() => [{ name: "alpha.txt", type: "text/plain", data: new Uint8Array([65]) }]);
  await app.press("label:Attach files");
  await app.waitFor("alpha.txt");
  await app.type("label:Message", "Alpha");
  const submitted = app.press("Send");
  try {
    await held.started;
    expect(rpcCalls(app, "chat.send")).toBe(1);
    await app.press("label:Open chat Release notes");
    await app.waitFor("Earlier answer");
    await app.press("label:Start new conversation");
    await app.type("label:Message", "Brand new");
    app.onPick(() => [{ name: "new.txt", type: "text/plain", data: new Uint8Array([66]) }]);
    await app.press("label:Attach files");
    await app.waitFor("new.txt");
    if (outcome === "interrupted") {
      await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
      await app.host.send("aleph.connection", CONNECTED);
      await app.waitFor("label:Message");
    }
  } finally { held.resolve(); await submitted; }
  const unknown = outcome !== "refused";
  const restore = unknown ? "label:Restore unconfirmed draft" : "label:Restore failed draft";
  expect(app.value("label:Message")).toBe("Brand new");
  expect(app.shows("alpha.txt")).toBe(false);
  expect(app.shows("label:Dismiss send notice")).toBe(false);
  await app.waitFor(restore);
  await app.press(restore);
  expect(app.value("label:Message")).toBe("Alpha");
  expect(app.shows("alpha.txt")).toBe(true);
  expect(app.shows("new.txt")).toBe(false);
  expect(app.shows("label:Dismiss send notice")).toBe(unknown);
  if (unknown) await app.submit("label:Message");
  await app.press("label:Return to saved draft");
  expect(app.value("label:Message")).toBe("Brand new");
  expect(app.shows("new.txt")).toBe(true);
  expect(app.shows("alpha.txt")).toBe(false);
  expect(app.shows("label:Dismiss send notice")).toBe(false);
  expect(rpcCalls(app, "chat.send")).toBe(1);
  if (!unknown) {
    await app.press("label:Return to saved draft");
    await app.press("Send");
    await app.waitFor("First send failed");
    expect(app.value("label:Message")).toBe("Alpha");
    expect(app.shows("alpha.txt")).toBe(true);
    expect(rpcCalls(app, "chat.send")).toBe(2);
  } else {
    await app.press(restore);
    expect(app.shows("label:Dismiss send notice")).toBe(true);
    await app.press("label:Dismiss send notice");
    expect(rpcCalls(app, "chat.send")).toBe(1);
    await app.host.send("aleph.connection", { ...CONNECTED, subject: "another-fixture-user" });
    await app.waitFor("label:Message");
    expect(app.value("label:Message")).toBe("");
    expect(app.shows("alpha.txt")).toBe(false);
    expect(app.shows("label:Return to saved draft")).toBe(false);
  }
});

test("TeamsRunActivity targets the requested task and separates reply cancellation", async () => {
  const requestedTaskId = "second-task";
  const tasks = ["first", "second"].map(id => ({ id: `${id}-task`, run_id: id, step_id: "review", subject: "Same report", status: "pending" }));
  const runs = tasks.map(task => ({ run_id: task.run_id, team_id: "team.1", session: "agent:main:team_chat:team-1", kind: "workflow", name: "Weekly", steps: [{ ...task, task_id: task.id }] }));
  const { handlers } = chatGateway({
    "teams.list": () => ({ teams: [{ id: "team.1", name: "Release team" }] }),
    "teams.chat.history": () => ({ items: [] }),
    "teams.chat.send": () => ({ run_id: "reply" }), "teams.chat.cancel": () => ({}),
    "teams.list_tasks": params => (params as { observation?: unknown }).observation
      ? { observation: { status: "snapshot", cursor: "board", truncated: true, tasks: [tasks[0]] } } : { tasks },
    "workflow.list_runs": () => ({ runs }), "workflow.pending": () => ({ pending: [] }),
    "swarm.list_runs": () => ({ runs: [] }), "swarm.pending": () => ({ pending: [] }),
  });
  const app = await openPanel({ storage: {}, host: { handlers } });
  await app.waitFor("label:Release team");
  await app.press("label:Release team");
  await app.waitFor("label:Message team");
  await app.type("label:Message team", "@main Please check");
  await app.submit("label:Message team");
  await app.waitFor("Stop team reply");
  await app.press("Stop team reply");
  expect(rpcCalls(app, "teams.chat.cancel")).toBe(1);
  expect(rpcCalls(app, "workflow.control")).toBe(0);
  await app.waitFor("label:View task second second-task");
  await app.press("label:View task second second-task");
  await app.waitFor("Back to tasks");
  const openedTaskId = (rpcParams(app, "teams.task.get")[0] as { task_id: string }).task_id;
  expect(openedTaskId).toEqual(requestedTaskId);
});

test("TeamsRunActivity private Swarm confirmation reloads budget and controls", async () => {
  let accepted = false;
  let increased = false;
  const base = { kind: "swarm", goal: "Compare release options", session: "s-1", request_id: "turn", steps: [] };
  const { handlers } = chatGateway({
    "teams.list": () => ({ teams: [] }),
    "workflow.list_runs": () => ({ runs: [] }), "workflow.pending": () => ({ pending: [] }),
    "swarm.pending": () => ({ pending: accepted ? [] : [{ ...base, pending_id: "digest", budget: { rounds: 2, dispatches: 4 } }] }),
    "swarm.confirm": () => { accepted = true; return { run_id: "a" }; },
    "swarm.list_runs": () => ({ runs: accepted ? [{ ...base, run_id: "a", swarm: { state: increased ? "ready" : "budget",
      rounds_left: increased ? 1 : 0, dispatches_left: increased ? 1 : 0, reason: "Needs another source" } }] : [] }),
    "swarm.control": () => { increased = true; return new FixtureRefusal("Lost budget reply", -32090); },
    "swarm.status": () => ({ run_id: "a", controls: [{ request_id: rpcParams(app, "swarm.control")[0].request_id }] }),
  });
  const app = await openChat(handlers);
  await app.waitFor("Confirm");
  await app.press("Confirm");
  await app.waitFor("Needs another source");
  expect(rpcParams(app, "swarm.confirm")).toEqual([{ session: "s-1", pending_id: "digest", accepted: true }]);
  await app.press("Add 1 round and 1 dispatch");
  await app.waitFor("1 round · 1 dispatch left");
  expect(rpcCalls(app, "swarm.control")).toBe(1);
  expect(rpcParams(app, "swarm.status")).toEqual([{ session: "s-1", run_id: "a" }]);
  expect(app.shows("Lost budget reply")).toBe(false);
});

test("TeamsRunActivity checks a lost command receipt without replay and preserves composition", async () => {
  let request = "";
  const { handlers } = chatGateway({
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release team" }] }),
    "teams.chat.history": () => ({ items: [] }),
    "teams.chat.send": params => {
      request = (params as { request_id: string }).request_id;
      return new FixtureRefusal("Reply lost", -32090);
    },
    "workflow.status": () => ({ request_id: request, run_id: "live-42" }),
    "workflow.list_runs": () => ({ runs: [] }), "workflow.pending": () => ({ pending: [] }),
    "swarm.list_runs": () => ({ runs: [] }), "swarm.pending": () => ({ pending: [] }),
  });
  const app = await openPanel({ storage: {}, host: { handlers } });
  await app.waitFor("label:Release team");
  await app.press("label:Release team");
  const input = "label:Message team";
  await app.type(input, "/workflow run release");
  await app.compose(input, "shang");
  expect(rpcCalls(app, "teams.chat.send")).toBe(0);
  await app.compose(input, "");
  await app.submit(input);
  await app.waitFor("workflow · live-42");
  expect(Boolean(request)).toBe(true);
  expect(rpcParams(app, "workflow.status")).toEqual([{ team_id: "team-1", request_id: request }]);
  expect(rpcCalls(app, "teams.chat.send")).toBe(1);
  expect(app.shows("Stop team reply")).toBe(false);
  expect(app.value(input)).toBe("");
});

test("TeamsRunActivity discards revoked previews and reloads on reconnect", async () => {
  let visible = true;
  const { handlers } = chatGateway({
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release team" }] }),
    "teams.chat.history": () => ({ items: [] }),
    "workflow.list_runs": () => ({ runs: [] }),
    "workflow.pending": () => ({ pending: visible ? [{ kind: "workflow", team_id: "team-1", session: "agent:main:team_chat:team-1",
      pending_id: "secret", request: { input: "Review the release" }, name: "Report", steps: [], budget: [["review", 60, 1]] }] : [] }),
    "swarm.list_runs": () => ({ runs: [] }), "swarm.pending": () => ({ pending: [] }),
  });
  const app = await openPanel({ storage: {}, host: { handlers } });
  await app.waitFor("label:Release team");
  await app.press("label:Release team");
  await app.waitFor("Review the release");
  visible = false;
  await app.host.send("aleph.event", { topic: "team.changed", data: { team_id: "team-1" } });
  await app.waitFor("Review the release", { state: "gone" });
  await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
  visible = true;
  await app.host.send("aleph.connection", CONNECTED);
  await app.waitFor("label:Release team");
  await app.press("label:Release team");
  await app.waitFor("Review the release");
  visible = false;
  await app.host.send("aleph.connection", { ...CONNECTED, subject: "other-user" });
  await app.waitFor("Review the release", { state: "gone" });
  expect(rpcCalls(app, "workflow.confirm")).toBe(0);
});

test("TeamsRunActivity ignores a late snapshot after switching teams and blocks double confirmation", async () => {
  const previous = deferredReply<unknown>();
  const confirm = deferredReply<unknown>();
  let delay = false;
  let accepted = false;
  const preview = (id: string) => ({ pending: [{ kind: "swarm", team_id: id, session: `agent:main:team_chat:${id}`,
    pending_id: id, goal: `${id} proposal`, steps: [] }] });
  const { handlers } = chatGateway({
    "teams.list": () => ({ teams: [{ id: "alpha", name: "Alpha team" }, { id: "beta", name: "Beta team" }] }),
    "teams.chat.history": () => ({ items: [] }),
    "workflow.list_runs": () => ({ runs: [] }), "workflow.pending": () => ({ pending: [] }),
    "swarm.list_runs": () => ({ runs: [] }),
    "swarm.pending": params => {
      const id = (params as { team_id: string }).team_id;
      return id === "alpha" && delay ? previous.wait() : accepted ? { pending: [] } : preview(id);
    },
    "swarm.confirm": () => { accepted = true; return confirm.wait(); },
  });
  const app = await openPanel({ storage: {}, host: { handlers } });
  await app.waitFor("label:Alpha team");
  await app.press("label:Alpha team");
  await app.waitFor("Confirm");
  delay = true;
  const refresh = app.press("Refresh progress");
  try {
    await previous.started;
    await app.press("Back to conversation");
    await app.press("label:Beta team");
    await app.waitFor("Confirm");
  } finally { previous.resolve(preview("alpha")); await refresh; }
  const first = app.press("Confirm");
  try {
    await confirm.started;
    expect(app.enabled("Confirm")).toBe(false);
  } finally { confirm.resolve({ run_id: "new" }); await first; }
  expect(rpcParams(app, "swarm.confirm")).toEqual([{ team_id: "beta", pending_id: "beta", accepted: true }]);
});

test("TeamsRunActivity opens the text result for review without treating descriptions as output", async () => {
  const task = { id: "release", subject: "Review release", status: "waiting_review", run_id: "report-1", step_id: "summary", result: "Verified output" };
  const { handlers } = chatGateway({
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release team" }] }),
    "teams.chat.history": () => ({ items: [] }),
    "teams.chat.thread": () => ({ items: [{ kind: "task", task_id: task.id, run_id: task.run_id, content: task.result },
      { kind: "task", task_id: "empty", run_id: task.run_id, content: "Description only" }] }),
    "teams.list_tasks": params => (params as { observation?: unknown }).observation
      ? { observation: { status: "snapshot", cursor: "board", truncated: false, tasks: [task] } }
      : { tasks: [task, { ...task, id: "empty", result: null }] },
    "teams.workflow.approve_step": () => ({ status: "completed" }),
    "workflow.list_runs": () => ({ runs: [] }), "workflow.pending": () => ({ pending: [] }),
    "swarm.list_runs": () => ({ runs: [] }), "swarm.pending": () => ({ pending: [] }),
  });
  const app = await openPanel({ storage: {}, host: { handlers } });
  await app.waitFor("label:Release team");
  await app.press("label:Release team");
  await app.type("label:Message team", "Keep this draft");
  await app.press("Team tasks");
  await app.press("label:Deliverables");
  await app.waitFor("Verified output");
  expect(app.shows("Description only")).toBe(false);
  await app.press("View task");
  await app.waitFor("Back to tasks");
  await app.press("Approve task");
  expect(rpcCalls(app, "teams.workflow.approve_step")).toBe(0);
  await app.press("id:confirm-task-action");
  expect(rpcParams(app, "teams.workflow.approve_step")[0].task_id).toBe(task.id);
  await app.press("label:Close team tasks");
  expect(app.value("label:Message team")).toBe("Keep this draft");
});

test("TeamsRunActivity private Workflow targets its team and keeps the receipt in the original session", async () => {
  const task = { id: "write", run_id: "weekly-1", step_id: "draft", subject: "Draft summary", status: "pending" };
  const scope = { team_id: "release", session: "s-1" };
  const base = { ...scope, kind: "workflow", name: "Weekly report", request_id: "turn-1" };
  let accepted = false;
  const { handlers } = chatGateway({
    "teams.list": () => ({ teams: [{ id: "release", name: "Release team" }] }),
    "teams.chat.history": () => ({ items: [] }),
    "teams.list_tasks": params => (params as { observation?: unknown }).observation
      ? { observation: { status: "snapshot", cursor: "board", truncated: false, tasks: [task] } } : { tasks: [task] },
    "workflow.pending": () => ({ pending: accepted ? [] : [{ ...base, pending_id: "preview", steps: [],
      request: { input: "Private weekly input", role_mapping: { editor: "main" } }, budget: [["draft", 90, 1]] }] }),
    "workflow.confirm": () => { accepted = true; return { run_id: task.run_id }; },
    "workflow.list_runs": () => ({ runs: accepted ? [{ ...base, run_id: task.run_id, steps: [{ ...task, task_id: task.id }] }] : [] }),
    "swarm.list_runs": () => ({ runs: [] }), "swarm.pending": () => ({ pending: [] }),
  });
  const app = await openChat(handlers);
  await app.waitFor("Private weekly input");
  await app.waitFor("editor → main");
  await app.press("Confirm");
  expect(rpcParams(app, "workflow.confirm")).toEqual([{ ...scope, pending_id: "preview", accepted: true }]);
  await app.waitFor("label:View task weekly-1 write");
  await app.press("label:View task weekly-1 write");
  await app.waitFor("Back to tasks");
  expect(rpcParams(app, "teams.task.get")[0].task_id).toBe("write");
  expect(app.shows("label:View task weekly-1 write")).toBe(false);
  expect(rpcCalls(app, "teams.chat.send")).toBe(0);
  await app.press("label:Close team tasks");
  await app.press("label:Back to conversation");
  await app.waitFor("label:View task weekly-1 write");
  expect(rpcCalls(app, "workflow.confirm")).toBe(1);
});

test("TeamsRunActivity restores an unresolved command before retrying with its original request", async () => {
  const runs = new Set<string>();
  let reads = 0;
  const { handlers } = chatGateway({
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release team" }] }),
    "teams.chat.history": () => ({ items: [] }),
    "teams.chat.send": params => {
      const request = (params as { request_id: string }).request_id;
      runs.add(request);
      if (reads < 2) return new FixtureRefusal("Reply lost", -32090);
      return { run_id: null, orchestration: { kind: "workflow", request_id: request, run_id: "run-1" } };
    },
    "workflow.status": () => { ++reads; return new FixtureRefusal("Unknown", -32602); },
  });
  const app = await openPanel({ storage: {}, host: { handlers } });
  const open = async () => { await app.waitFor("label:Release team"); await app.press("label:Release team"); };
  await open();
  await app.type("label:Message team", "/workflow run release");
  await app.submit("label:Message team");
  await app.waitFor("Check receipt");
  expect(app.shows("Resume composing")).toBe(false);
  await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
  await app.host.send("aleph.connection", CONNECTED);
  await open();
  await app.waitFor("Retry original command");
  expect(reads >= 2).toBe(true);
  expect(rpcCalls(app, "teams.chat.send")).toBe(1);
  await app.press("Retry original command");
  await app.waitUntil(() => rpcCalls(app, "teams.chat.send") === 2);
  expect(runs.size).toBe(1);
  expect(reads >= 3).toBe(true);
});

test("TeamsRunActivity keeps reply control on metadata edits and clears it on revoked access", async () => {
  let visible = true;
  const { handlers } = chatGateway({
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release team" }] }),
    "teams.chat.history": () => visible ? { items: [] } : new FixtureRefusal("Access revoked", -32008),
    "teams.chat.send": () => ({ run_id: "reply-a" }),
  });
  const app = await openPanel({ storage: {}, host: { handlers } });
  await app.waitFor("label:Release team");
  await app.press("label:Release team");
  await app.type("label:Message team", "@main report");
  await app.submit("label:Message team");
  await app.waitFor("Stop team reply");
  const update = () => app.host.send("aleph.event", { topic: "team.changed", data: { team_id: "team-1", change: "updated" } });
  await update();
  expect(app.shows("Stop team reply")).toBe(true);
  visible = false;
  await update();
  await app.waitFor("Stop team reply", { state: "gone" });
});

test("TeamsRunActivity keeps clarification separate from run pause ownership", async () => {
  const actions: string[] = [];
  const { handlers } = chatGateway({
    "workflow.list_runs": () => ({ runs: [{ kind: "workflow", session: "s-1", run_id: "flow", name: "Report",
      can_pause: actions.length !== 1, can_resume: actions.length === 1, steps: [
        { step_id: "ask", task_id: "question", owner: "__clarify__", status: "paused", clarification: { question: "Which city?", choices: [], room: false } },
        { step_id: "draft", task_id: "write", status: actions.length === 1 ? "paused" : "pending" },
      ] }] }),
    "workflow.control": params => { actions.push((params as { action: string }).action); return {}; },
  });
  const app = await openChat(handlers);
  await app.waitFor("Which city?");
  expect(app.shows("Resume")).toBe(false);
  await app.press("Pause");
  await app.waitFor("Resume");
  await app.press("Resume");
  await app.waitFor("Pause");
  expect(actions).toEqual(["pause", "resume"]);
});

test("TeamsRunActivity resumes mixed failure before retry and reviews personal output with Core credentials", async () => {
  const actions: string[] = [];
  const { handlers } = chatGateway({
    "workflow.list_runs": () => ({ runs: [{ kind: "workflow", session: "s-1", run_id: "flow", name: "Report", can_resume: !actions.length, steps: [
      { step_id: "draft", task_id: "write", status: actions.length ? "pending" : "paused" },
      { step_id: "check", task_id: "read", status: actions.length > 1 ? "completed" : "failed" },
      { step_id: "review", task_id: "review", status: "waiting_review", result: "Private result", review_id: "core-attempt" },
    ] }] }),
    "workflow.control": params => { actions.push((params as { action: string }).action); return {}; },
  });
  const app = await openChat(handlers);
  await app.waitFor("Resume");
  await app.press("Resume");
  await app.waitFor("Retry failed");
  await app.press("Retry failed");
  await app.waitFor("Private result");
  await app.press("Approve step");
  expect(actions).toEqual(["resume", "retry_failed", "approve_step"]);
  const review = rpcParams(app, "workflow.control")[2];
  expect([review.session, review.task_id, review.review_id]).toEqual(["s-1", "review", "core-attempt"]);
});

test("TeamsRunActivity only offers the scoped Swarm proposal and displays the complete preview", async () => {
  const { handlers } = chatGateway({
    "swarm.pending": () => ({ pending: [{ kind: "swarm", session: "s-1", pending_id: "preview", steps: [], goal: "Compare",
      preview: { destination: "origin_session", completion: "summary", composition: ["Workflow"], reviews: ["draft"], actors: ["editor"] } }] }),
    "swarm.list_runs": () => ({ runs: [{ kind: "swarm", session: "s-1", run_id: "plan", steps: [], swarm: { state: "approval" },
      proposal: { token: "core-only", step: "report", name: "Weekly", input: "Scope" } }] }),
    "swarm.control": () => ({}),
  });
  const app = await openChat(handlers);
  await app.waitFor("Results return to this conversation");
  await app.waitFor("Completion · Final summary");
  await app.waitFor("Calls · Workflow");
  await app.waitFor("Review · draft");
  await app.press("Approve proposal");
  const decision = rpcParams(app, "swarm.control")[0];
  expect([decision.session, decision.run_id, decision.token, decision.action]).toEqual(["s-1", "plan", "core-only", "approve"]);
});

test("TeamsRunActivity discards the previous account's unresolved command and late receipt", async () => {
  const late = deferredReply<unknown>();
  const { handlers } = chatGateway({
    "teams.list": () => ({ teams: [{ id: "shared", name: "Shared team" }] }),
    "teams.chat.history": () => ({ items: [] }),
    "teams.chat.send": () => late.wait(),
    "swarm.status": () => ({ run_id: "old-run" }),
  });
  const app = await openPanel({ storage: {}, host: { handlers } });
  const enter = async () => { await app.waitFor("label:Shared team"); await app.press("label:Shared team"); };
  await enter();
  await app.type("label:Message team", "/swarm old");
  const sending = app.submit("label:Message team");
  try {
    await late.started;
    await app.host.send("aleph.connection", { ...CONNECTED, subject: "next-user" });
    await enter();
    await app.type("label:Message team", "New draft");
  } finally {
    late.resolve(new FixtureRefusal("Lost previous reply", -32090));
    await sending;
  }
  expect(app.value("label:Message team")).toBe("New draft");
  expect(app.shows("Retry original command")).toBe(false);
  expect(rpcCalls(app, "swarm.status")).toBe(0);
  expect(rpcCalls(app, "teams.chat.send")).toBe(1);
});

test("TeamsRunActivity releases a refused retry for editing and ordinary chat without restoring it on reentry", async () => {
  let sends = 0;
  const { handlers } = chatGateway({
    "teams.list": () => ({ teams: [{ id: "team-1", name: "Release team" }] }),
    "teams.chat.history": () => ({ items: [] }),
    "workflow.status": () => new FixtureRefusal("No receipt", -32602),
    "teams.chat.send": () => {
      ++sends;
      if (sends === 1) return new FixtureRefusal("Lost connection", -32090);
      if (sends === 2) return new FixtureRefusal("Server error", -32603);
      if (sends === 3) return new FixtureRefusal("Invalid workflow parameters", -32602);
      return { run_id: "ordinary-reply" };
    },
  });
  const app = await openPanel({ storage: {}, host: { handlers } });
  const open = async () => { await app.waitFor("label:Release team"); await app.press("label:Release team"); };
  const input = "label:Message team";
  await open();
  await app.type(input, "/workflow run missing");
  await app.submit(input);
  await app.waitFor("Retry original command");
  await app.press("Retry original command");
  await app.waitFor("Server error");
  await app.clear(input);
  await app.type(input, "Revised draft");
  await app.submit(input);
  expect(sends).toBe(2);
  await app.press("Retry original command");
  await app.waitFor("Invalid workflow parameters");
  expect(app.shows("Retry original command")).toBe(false);
  expect(app.value(input)).toBe("Revised draft");
  await app.submit(input);
  await app.waitFor("Stop team reply");
  const requests = rpcParams(app, "teams.chat.send");
  expect(requests.slice(0, 3).every(p => p.request_id === requests[0].request_id && p.message === "/workflow run missing")).toBe(true);
  expect(requests[3].message).toBe("Revised draft");
  expect(requests[3].request_id === requests[0].request_id).toBe(false);
  await app.press("label:Back to conversation");
  await open();
  await app.waitFor("No team messages yet");
  expect(app.shows("Retry original command")).toBe(false);
  expect(rpcCalls(app, "workflow.status")).toBe(3);
});

test("TeamsRunActivity reviews a personal child Workflow attempt without independent run controls", async () => {
  const { handlers } = chatGateway({
    "workflow.list_runs": () => ({ runs: [{ kind: "workflow", session: "s-1", parent_run: "parent", run_id: "child", name: "Nested", steps: [
      { step_id: "draft", task_id: "child-task", status: "waiting_review", result: "Nested output", review_id: "child-attempt" },
    ] }] }),
    "workflow.control": () => ({ run_id: "child" }),
  });
  const app = await openChat(handlers);
  await app.waitFor("Nested output");
  expect(app.shows("Pause")).toBe(false);
  expect(app.shows("Cancel Workflow")).toBe(false);
  await app.press("Approve step");
  const decision = rpcParams(app, "workflow.control")[0];
  expect([decision.action, decision.session, decision.run_id, decision.task_id, decision.review_id])
    .toEqual(["approve_step", "s-1", "child", "child-task", "child-attempt"]);
});

for (const room of [false, true]) {
  test(`TeamsRunActivity WorkflowAnswer targets parallel questions and retries in ${room ? "team" : "private"} chat`, async () => {
    const method = room ? "teams.chat.send" : "chat.send";
    const history = room ? "teams.chat.history" : "chat.history";
    const scope = room ? { team_id: "blue" } : { session_key: "s-1" };
    const answered = new Set<string>();
    let attempt = 0;
    let offline = false;
    const { handlers } = chatGateway({
      "teams.list": () => ({ teams: room ? [{ id: "blue", name: "Blue team" }] : [] }),
      "teams.chat.history": () => ({ items: [] }),
      "workflow.list_runs": () => offline ? new FixtureRefusal("Read timeout", -32090) : ({ runs: ["one", "two", "three", "four"].map(id => ({
        kind: "workflow", name: "Report", run_id: id, session: room ? "agent:main:team_chat:blue" : "s-1",
        team_id: room ? "blue" : undefined, steps: [{ step_id: "ask", task_id: `ask-${id}`, subject: "Report",
          owner: "__clarify__", status: answered.has(id) ? "completed" : "paused",
          clarification: id === "three" ? undefined : { question: "Which city?", choices: id === "one" ? ["London", "Paris"] : [], room } }],
      })) }), "workflow.pending": () => ({ pending: [] }),
      "swarm.list_runs": () => ({ runs: [] }), "swarm.pending": () => ({ pending: [] }),
      [method]: params => {
        if (++attempt === 1) {
          offline = true;
          return new FixtureRefusal("Reply lost", -32090);
        }
        const task_id = (params as { reply_to_task_id: string }).reply_to_task_id;
        if (attempt === 4) return new FixtureRefusal("Answer denied", -32602);
        const run_id = task_id.slice(4);
        answered.add(run_id);
        return { run_id: room ? null : run_id, ...scope, workflow_answer: { run_id, task_id } };
      },
    });
    const app = room ? await openPanel({ storage: {}, host: { handlers } }) : await openChat(handlers);
    if (room) { await app.waitFor("label:Blue team"); await app.press("label:Blue team"); }
    const input = "label:Answer two ask-two";
    await app.waitFor(input);
    expect(app.shows("label:Answer three ask-three")).toBe(false);
    const composer = room ? "label:Message team" : "label:Message";
    await app.type(composer, "@main draft");
    await app.type(input, "Rome");
    await app.compose(input, "luo");
    expect(rpcCalls(app, method)).toBe(0);
    await app.compose(input, "");
    const reads = rpcCalls(app, history);
    await app.press("label:Send answer two ask-two");
    await app.waitFor("Some runs could not be loaded");
    offline = false;
    await app.press("Refresh progress");
    await app.waitFor("Retry answer");
    await app.waitFor("Rome");
    await app.press("Retry answer");
    await app.waitFor(input, { state: "gone" });
    const calls = rpcParams(app, method);
    const request_id = calls[0].request_id;
    expect(Boolean(request_id)).toBe(true);
    const expected = { ...scope, request_id, message: "Rome", reply_to_task_id: "ask-two" };
    expect(calls).toEqual([expected, expected]);
    await app.waitUntil(() => rpcCalls(app, history) > reads);
    await app.press("label:Paris one ask-one");
    await app.waitFor("label:Paris one ask-one", { state: "gone" });
    expect(rpcParams(app, method)[2].reply_to_task_id).toBe("ask-one");
    expect(rpcParams(app, method)[2].message).toBe("Paris");
    expect(rpcParams(app, method)[2].reply_choice_index).toBe(1);
    expect(app.value(composer)).toBe("@main draft");
    const remaining = "label:Answer four ask-four";
    await app.type(remaining, "private answer");
    await app.submit(remaining);
    await app.waitFor("Answer declined. Check the question and try again.");
    expect(app.value(remaining)).toBe("private answer");
    await app.type(remaining, "revised answer");
    await app.host.send("aleph.connection", { ...CONNECTED, subject: "other-user" });
    await app.waitUntil(() => !app.shows(remaining) || app.value(remaining) === "");
    expect(rpcCalls(app, method)).toBe(4);
  });
}

for (const room of [false, true]) {
  test(`TeamsRunActivity WorkflowAnswer reloads ordinary ${room ? "team" : "private"} answers without waiting for a stream`, async () => {
    const method = room ? "teams.chat.send" : "chat.send";
    const history = room ? "teams.chat.history" : "chat.history";
    const { handlers } = chatGateway({
      "teams.list": () => ({ teams: room ? [{ id: "blue", name: "Blue team" }] : [] }),
      "teams.chat.history": () => ({ items: [] }),
      "workflow.list_runs": () => ({ runs: [] }), "workflow.pending": () => ({ pending: [] }),
      "swarm.list_runs": () => ({ runs: [] }), "swarm.pending": () => ({ pending: [] }),
      [method]: () => ({ session_key: "s-1", run_id: room ? null : "one", streaming: false,
        workflow_answer: { run_id: "one", task_id: "ask-one" } }),
    });
    const app = room ? await openPanel({ storage: {}, host: { handlers } }) : await openChat(handlers);
    if (room) { await app.waitFor("label:Blue team"); await app.press("label:Blue team"); }
    const composer = room ? "label:Message team" : "label:Message";
    await app.waitFor(composer);
    await app.waitUntil(() => rpcCalls(app, "workflow.list_runs") > 0);
    const reads = rpcCalls(app, history);
    const snapshots = rpcCalls(app, "workflow.list_runs");
    await app.type(composer, "London");
    await app.submit(composer);
    await app.waitUntil(() => rpcCalls(app, history) > reads && rpcCalls(app, "workflow.list_runs") > snapshots);
    expect(app.value(composer)).toBe("");
    expect(app.shows(room ? "Stop team reply" : "label:Stop")).toBe(false);
    expect(rpcCalls(app, method)).toBe(1);
  });
}

for (const target of ["private", "team", "private team"]) for (const code of [-32090, -32603]) {
  const room = target === "team";
  const combined = target === "private team";
  test(`TeamsRunActivity WorkflowAnswer binds numeric choice and recovers lost snapshot (${code}) in ${target} chat`, async () => {
    const method = room ? "teams.chat.send" : "chat.send";
    const scope = room ? { team_id: "blue" } : { session_key: "s-1" };
    let read = "available";
    let sends = 0;
    const { handlers } = chatGateway({
      "teams.list": () => ({ teams: room || combined ? [{ id: "blue", name: "Blue team" }] : [] }),
      "teams.chat.history": () => ({ items: [] }),
      "workflow.list_runs": () => read === "offline" ? new FixtureRefusal("Read failed", code)
        : read === "revoked" ? new FixtureRefusal("Access denied", -32008)
        : { includes_teams: combined, runs: read === "empty" ? [] : [{ kind: "workflow", name: "Numbers", run_id: "one",
          session: room ? "agent:main:team_chat:blue" : "s-1", team_id: room || combined ? "blue" : undefined,
          steps: [{ step_id: "ask", task_id: "num", subject: "Pick", owner: "__clarify__", status: "paused",
            clarification: { question: "Which number?", choices: ["2", "6"], room } }] }] },
      "workflow.pending": () => ({ pending: [] }), "swarm.list_runs": () => ({ runs: [] }), "swarm.pending": () => ({ pending: [] }),
      [method]: () => {
        if (++sends === 2) {
          read = "empty";
          return { ...scope, workflow_answer: { run_id: "one", task_id: "num" } };
        }
        read = "offline";
        return new FixtureRefusal("Lost response", -32090);
      },
    });
    const app = room ? await openPanel({ storage: {}, host: { handlers } }) : await openChat(handlers);
    if (room) { await app.waitFor("label:Blue team"); await app.press("label:Blue team"); }
    const choice = "label:2 one num";
    await app.waitFor(choice);
    await app.press(choice);
    await app.waitFor("Some runs could not be loaded");
    read = "available";
    await app.press("Refresh progress");
    await app.waitFor("Some runs could not be loaded", { state: "gone" });
    await app.waitFor("Retry answer");
    await app.press("Retry answer");
    await app.waitFor("Which number?", { state: "gone" });
    const calls = rpcParams(app, method);
    expect(Boolean(calls[0].request_id)).toBe(true);
    const expected = { ...scope, request_id: calls[0].request_id, reply_to_task_id: "num", message: "2", reply_choice_index: 0 };
    expect(calls).toEqual([expected, expected]);
    for (const state of ["empty", "revoked"]) {
      read = "available";
      await app.host.send("aleph.event", { topic: "team.changed", data: { team_id: "blue" } });
      await app.waitFor(choice);
      await app.press(choice);
      await app.waitFor("Some runs could not be loaded");
      read = state;
      await app.press("Refresh progress");
      await app.waitFor("Which number?", { state: "gone" });
      read = "available";
      await app.host.send("aleph.event", { topic: "team.changed", data: { team_id: "blue" } });
      await app.waitFor(choice);
      expect(app.shows("Retry answer")).toBe(false);
    }
    await app.press(choice);
    await app.waitFor("Some runs could not be loaded");
    read = "available";
    await app.press("Refresh progress");
    await app.waitFor("Retry answer");
    await app.host.send("aleph.connection", { ...CONNECTED, subject: "other-user" });
    await app.waitFor("Retry answer", { state: "gone" });
    expect(rpcCalls(app, method)).toBe(5);
  });
}

test("TeamsRunActivity reads all private targets once and filters foreign rows", async () => {
  const teams = Array.from({ length: 16 }, (_, i) => ({ id: `team-${i}`, name: `Team ${i}` }));
  const row = { kind: "workflow", session: "s-1", team_id: "team-15", steps: [], name: "Private activity", run_id: "private" };
  const { handlers } = chatGateway({
    "teams.list": () => ({ teams }),
    "workflow.list_runs": () => ({ includes_teams: true, runs: [row,
      { ...row, team_id: "lost", name: "Lost team" }, { ...row, session: "other", name: "Other session" }] }),
    "workflow.pending": () => ({ includes_teams: true, pending: [] }),
    "swarm.list_runs": () => ({ includes_teams: true, runs: [] }),
    "swarm.pending": () => ({ includes_teams: true, pending: [] }),
  });
  const app = await openChat(handlers);
  await app.waitFor("Workflow · Private activity · private");
  for (const method of ["workflow.list_runs", "workflow.pending", "swarm.list_runs", "swarm.pending"]) {
    expect(rpcParams(app, method)).toEqual([{ session: "s-1", include_teams: true }]);
  }
  expect(app.shows("Workflow · Lost team · private")).toBe(false);
  expect(app.shows("Workflow · Other session · private")).toBe(false);
});

test("workspace denies downgrade", () => {
  const valid = { revision: 4, declarations: [], project_context: { generation: 3, project_id: null } };
  const connected = { ...CONNECTED, state: "connected" as const, workspace_v1: true };
  const legacy = { ...connected, workspace_v1: false };
  const compatible = projectPanelView(valid, null, legacy, 3);
  expect(compatible.workspace.map(view => view.id)).toEqual(["files", "canvas", "research", "browser", "design", "tray", "activity", "approvals"]);
  expect(compatible.workspace.filter(view => view.status === "enabled").map(view => view.id)).toEqual(["files", "canvas", "research", "activity", "approvals"]);
  const invalid = { ...valid, declarations: [{ ...COMMUNITY_TAB, source_revision: 99 }] };
  const newWrites: string[] = [];
  for (const view of [
    projectPanelView(valid, null, connected, 3),
    projectPanelView(invalid, null, connected, 3),
    projectPanelView(invalid, null, legacy, 3),
    projectPanelView(valid, null, legacy, 4),
    projectPanelView(null, null, legacy, 3),
    projectPanelView(valid, null, { ...legacy, state: "disconnected" }, 3),
    projectPanelView(valid, null, { ...connected, workspace_v1: undefined }, 3),
  ]) newWrites.push(...view.workspace.map(row => row.id));
  expect(newWrites).toEqual([]);
});

test("i18n_startup_switch keeps the offline reconnect control accessible", async () => {
  const app = await openPanel({ locale: "en-US", host: { handlers: {
    ...gateway(), "aleph.connect": () => null,
  } } });
  await app.waitFor("Gateway: healthy");
  await app.host.send("aleph.connection", { ...CONNECTED, state: "disconnected", subject: null });
  await app.waitFor("Disconnected from Aleph");
  expect(app.enabled("label:Reconnect")).toBe(true);
  await app.setLocaleSettings({ languages: ["zh-CN"] });
  await app.waitFor("已断开 Aleph 连接");
  expect(app.enabled("label:重新连接")).toBe(true);
  await app.setLocaleSettings({ languages: ["en-US"] });
  await app.waitFor("Disconnected from Aleph");
  await app.press("label:Reconnect");
  expect(app.host.calls().filter(call => call.name === "aleph.connect").length).toBe(1);
});

test("i18n_chat_switch keeps the narrow composer draft and send action", async () => {
  const { handlers } = chatGateway();
  const app = await openChat(handlers, { locale: "en-US" });
  await app.setViewport(390, 640);
  const draft = "Draft <b>{count}</b>";
  await app.type("label:Message", draft);
  await app.setLocaleSettings({ languages: ["zh-CN"] });
  await app.waitFor("发送");
  await app.waitFor("label:复制消息");
  expect(app.shows("Send")).toBe(false);
  expect(app.layout("label:发送")!.clipped).toBe(false);
  expect(app.shows(draft)).toBe(true);
  await app.setLocaleSettings({ languages: ["en-US"] });
  await app.waitFor("Send");
  await app.waitFor("label:Copy message");
  expect(app.layout("label:Send")!.clipped).toBe(false);
  await app.press("label:Send");
  expect(rpcParams(app, "chat.send")[0]).toMatchObject({ message: draft });
});
