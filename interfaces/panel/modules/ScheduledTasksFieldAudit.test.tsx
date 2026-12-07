import { expect, open, type OpenOptions, test } from "nsh/test";

const ENDPOINT = "https://aleph.test";
const SUBJECT = "0123456789abcdef0123456789abcdef";
const LAYOUT_KEY = `aleph.panel.layout.v1:${ENDPOINT}:${SUBJECT}`;
const CONNECTED = { state: "connected", endpoint: ENDPOINT, subject: SUBJECT, pairing: false };
const OVERVIEW_LAYOUT = JSON.stringify({
  version: 1, order: [], hidden: [], active: { plugin_id: "aleph", tab_id: "overview" },
});

function gateway(answers: Record<string, (params: unknown) => unknown> = {}) {
  const methods = {
    health: () => ({ status: "healthy" }),
    "general_config.get": () => ({ language: null }),
    "sessions.list": () => ({ sessions: [], count: 0 }),
    "teams.list": () => ({ teams: [] }),
    "agents.list": () => ({ agents: [{ id: "main", name: "Main Agent" }], default_id: "main" }),
    "panel.capabilities.snapshot": () => ({ revision: 4, declarations: [], project_context: { project_id: null, generation: 0 } }),
    ...answers,
  };
  return {
    "aleph.connection": () => CONNECTED,
    "aleph.connect": () => null,
    "aleph.navigate": () => ({ result: null }),
    "aleph.pair": () => ({ result: null }),
    "aleph.rpc": async (call: { method: string; params: unknown }) => {
      const answer = methods[call.method as keyof typeof methods];
      if (!answer) return { error: { code: -32601, message: "method unavailable on Web v1" } };
      return { result: await answer(call.params) };
    },
  };
}

const openPanel = (options: OpenOptions) => open("./App.tsx", {
  platform: "macos", width: 1024, height: 768,
  storage: { [LAYOUT_KEY]: OVERVIEW_LAYOUT },
  ...options,
});

test("Heartbeat editor updates the selected Agent without replacing its probe", async () => {
  const task = {
    id: "heartbeat-agent-edit",
    name: "Inbox monitor",
    agent_id: "quality",
    enabled: true,
    interval_ms: 300000,
    probe: {
      tool_name: "mail.unread_count",
      tool_params: { folder: "inbox", unread_only: true },
      trigger_condition: { type: "GreaterThan", value: 4 },
    },
    state: { consecutive_errors: 0 },
  };
  const updates: Record<string, unknown>[] = [];
  const app = await openPanel({ host: { handlers: gateway({
    "heartbeat.list": () => ({ tasks: [{ ...task }] }),
    "heartbeat.get": () => ({ task: { ...task } }),
    "heartbeat.runs": () => ({ runs: [] }),
    "heartbeat.update": (params) => {
      const patch = params as Record<string, unknown>;
      updates.push(patch);
      Object.assign(task, patch);
      return { task: { ...task } };
    },
  }) } });

  await app.waitFor("Gateway: healthy");
  await app.press("Open Heartbeat");
  await app.waitFor("Inbox monitor · Enabled");
  await app.press("label:Open Heartbeat task Inbox monitor");
  await app.press("Edit task");
  await app.waitFor("label:Heartbeat agent ID");
  expect(app.value("label:Heartbeat agent ID")).toBe("quality");
  await app.type("label:Heartbeat agent ID", "-v2");
  await app.press("Save task");
  await app.waitFor("Heartbeat task updated.");
  await app.waitFor("Agent quality-v2 · Enabled");

  expect(updates).toEqual([{ task_id: task.id, agent_id: "quality-v2" }]);
  expect(task.interval_ms).toBe(300000);
  expect(task.probe).toEqual({
    tool_name: "mail.unread_count",
    tool_params: { folder: "inbox", unread_only: true },
    trigger_condition: { type: "GreaterThan", value: 4 },
  });
});
