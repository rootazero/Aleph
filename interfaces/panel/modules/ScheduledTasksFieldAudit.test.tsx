import { expect, open, type OpenOptions, test } from "nsh/test";

const ENDPOINT = "https://aleph.test";
const SUBJECT = "0123456789abcdef0123456789abcdef";
const LAYOUT_KEY = `aleph.panel.layout.v1:${ENDPOINT}:${SUBJECT}`;
const CONNECTED = { state: "connected", endpoint: ENDPOINT, subject: SUBJECT, pairing: false };
const OVERVIEW_LAYOUT = JSON.stringify({
  version: 1, order: [], hidden: [], active: { plugin_id: "aleph", tab_id: "overview" },
});

function gateway(answers: Record<string, (params: unknown) => unknown> = {}) {
  const methods: Record<string, (params: unknown) => unknown> = {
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
      const answer = methods[call.method];
      if (!answer) return { error: { code: -32601, message: "method unavailable on Web v1" } };
      return { result: await answer(call.params) };
    },
  };
}

const openPanel = (options: OpenOptions) => open("../App.tsx", {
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

  expect(updates).toEqual([{ task_id: task.id, name: "Inbox monitor", agent_id: "quality-v2" }]);
  expect(task.interval_ms).toBe(300000);
  expect(task.probe).toEqual({
    tool_name: "mail.unread_count",
    tool_params: { folder: "inbox", unread_only: true },
    trigger_condition: { type: "GreaterThan", value: 4 },
  });
});

test("Heartbeat verifies accepted saves against its inventory and defaults to the Core Agent", async () => {
  const task = {
    id: "heartbeat-main", name: "Core default check", agent_id: "main", enabled: true,
    interval_ms: 300000, probe: { tool_name: "fixture", trigger_condition: { type: "Always" } },
    state: { consecutive_errors: 0 },
  };
  let created = false;
  let writes = 0;
  const app = await openPanel({ host: { handlers: gateway({
    "heartbeat.list": () => ({ tasks: created ? [task] : [] }),
    "heartbeat.runs": () => ({ runs: [] }),
    "heartbeat.create": (params) => {
      writes += 1;
      expect((params as { agent_id: string }).agent_id).toBe("main");
      return { task };
    },
  }) } });
  await app.waitFor("Gateway: healthy");
  await app.press("Open Heartbeat");
  await app.waitFor("No Heartbeat tasks.");
  await app.press("New task");
  expect(app.value("label:Heartbeat agent ID")).toBe("main");
  await app.type("label:Heartbeat task name", task.name);
  await app.type("label:Heartbeat probe tool", task.probe.tool_name);
  await app.press("Save task");
  await app.waitFor("The Gateway accepted the Heartbeat operation, but the task could not be verified. Refresh Heartbeat tasks.");
  expect(app.shows("Heartbeat task updated.")).toBe(false);
  created = true;
  await app.press("Refresh");
  await app.waitFor("Core default check · Enabled");
  expect(writes).toBe(1);
});

test("Cron editor offers Core Agents and preserves the read-only source channel", async () => {
  const job = {
    id: "cron-source", name: "Imported job", agent_id: "retired", source_channel_id: "fixture-room",
    enabled: false, parked: false, prompt: "Audit inventory", session_target: "isolated",
    schedule_kind: { kind: "every", every_ms: 60_000 },
    failure_alert: { after: 2, cooldown_ms: 60000, target: {
      kind: "Webhook", url: "https://old.invalid/alert", method: "POST", headers: { "X-Fixture": "retain" },
    } },
  };
  const updates: unknown[] = [];
  const app = await openPanel({ host: { handlers: gateway({
    "agents.list": () => ({ agents: [{ id: "quality", name: "Quality" }] }),
    "cron.list": () => ({ jobs: [job] }),
    "cron.runs": () => ({ runs: [] }),
    "cron.update": (params) => {
      updates.push(params);
      Object.assign(job, params);
      return { job };
    },
  }) } });

  await app.waitFor("Gateway: healthy");
  await app.press("label:Open scheduled jobs");
  await app.press("label:Open scheduled job Imported job");
  await app.press("Edit scheduled job");
  await app.waitFor("Source channel · fixture-room");
  expect(app.value("label:Scheduled job Agent ID")).toBe("retired");
  await app.press("label:Choose scheduled job Agent");
  await app.press("Quality · quality");
  expect(app.value("label:Scheduled job Agent ID")).toBe("quality");
  await app.press("Save job changes");
  await app.waitFor("Scheduled job updated.");
  expect(updates).toEqual([{ job_id: "cron-source", agent_id: "quality" }]);
  expect(job.source_channel_id).toBe("fixture-room");
  expect(app.accessibility("label:Open scheduled job Imported job")?.selected).toBe(true);
  await app.press("Edit scheduled job");
  await app.clear("label:Failure alert webhook URL");
  await app.type("label:Failure alert webhook URL", "https://new.invalid/alert");
  await app.press("Save job changes");
  await app.waitFor("Scheduled job updated.");
  expect(updates[1]).toEqual({ job_id: "cron-source", failure_alert: {
    after: 2, cooldown_ms: 60000, target: {
      kind: "Webhook", url: "https://new.invalid/alert", method: "POST", headers: { "X-Fixture": "retain" },
    },
  } });
});

test("Cron quick presets preview the historical schedules without persisting them", async () => {
  let creates = 0;
  const app = await openPanel({ host: { handlers: gateway({
    "cron.list": () => ({ jobs: [] }),
    "cron.create": () => { creates += 1; return {}; },
  }) } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Open scheduled jobs");
  for (const [name, value] of [
    ["Daily 9 AM digest", "0 0 9 * * *"], ["Hourly health check", "3600000"],
    ["Weekly Monday review", "0 0 10 * * MON"], ["Every 5 minutes monitor", "300000"],
  ]) {
    await app.press("Quick create");
    await app.press(name);
    await app.waitFor("label:Schedule value");
    expect(app.value("label:Schedule value")).toBe(value);
    expect(creates).toBe(0);
    await app.press("Return to scheduled jobs");
  }
});

test("Cron diagnoses failures and recovers an enabled parked job", async () => {
  const job = { id: "parked-job", name: "Parked report", enabled: true, parked: true, consecutive_errors: 3,
    schedule_kind: { kind: "every", every_ms: 60000 }, next_run_at: 0, last_run_at: 1700000000000 };
  const writes: unknown[] = [];
  const app = await openPanel({ host: { handlers: gateway({
    "cron.list": () => ({ jobs: [{ ...job }] }),
    "cron.runs": () => ({ runs: [
      { id: "timeout", status: "timeout", started_at: 1700000000000, duration_ms: 76, trigger_source: "Manual",
        error_reason: "permanent", error: "Fixture timed out", delivery_status: "not_delivered" },
      { id: "skipped", status: "skipped", started_at: 1699900000000, delivery_status: "not_requested" },
    ] }),
    "cron.toggle": (params) => {
      writes.push(params);
      job.parked = false;
      job.next_run_at = Date.now() - 30000;
      return { job_id: job.id, enabled: true };
    },
  }) } });
  await app.waitFor("Gateway: healthy");
  await app.press("label:Open scheduled jobs");
  await app.press("label:Open scheduled job Parked report");
  await app.waitFor("Timed out");
  await app.waitFor("Skipped");
  await app.waitFor("Failure type · Permanent");
  await app.waitFor("Trigger · Manual");
  await app.waitFor("Delivery · Not delivered");
  await app.waitFor("Delivery · Not requested");
  await app.press("Resume parked job");
  await app.waitFor("Job status · Enabled");
  await app.waitFor("Overdue");
  expect(writes).toEqual([{ job_id: job.id, enabled: true }]);
});

test("Scheduled Tasks operates Cron and Heartbeat in Chinese", async () => {
  const job = { id: "cron-zh", name: "每日核对", agent_id: "main", prompt: "核对库存",
    schedule_kind: { kind: "every", every_ms: 60_000 }, enabled: true, parked: false };
  const heartbeat = { id: "heartbeat-zh", name: "库存检查", agent_id: "main", enabled: true,
    interval_ms: 300_000, probe: { tool_name: "inventory.check", trigger_condition: { type: "Always" } },
    state: { consecutive_errors: 0 } };
  const updates: unknown[] = [];
  const app = await openPanel({ locale: "zh-CN", host: { handlers: gateway({
    "general_config.get": () => ({ language: "zh-CN" }),
    "cron.list": () => ({ jobs: [{ ...job }] }),
    "cron.runs": () => ({ runs: [] }),
    "cron.update": (params) => {
      updates.push(params);
      Object.assign(job, params);
      return { job: { ...job } };
    },
    "heartbeat.list": () => ({ tasks: [heartbeat] }),
    "heartbeat.get": () => ({ task: heartbeat }),
    "heartbeat.runs": () => ({ runs: [] }),
  }) } });

  await app.waitFor("网关系统");
  await app.press("label:计划任务");
  await app.press("快捷创建");
  await app.press("每天上午 9 点摘要");
  expect(app.value("label:任务名称")).toBe("每天上午 9 点摘要");
  expect(app.value("label:调度值")).toBe("0 0 9 * * *");
  await app.press("返回计划任务");
  await app.press("label:打开计划任务 每日核对");
  await app.press("编辑计划任务");
  await app.clear("label:任务名称");
  await app.type("label:任务名称", "每周核对");
  await app.press("保存任务变更");
  await app.waitFor("计划任务已更新。");
  expect(updates).toEqual([{ job_id: job.id, name: "每周核对" }]);
  expect(app.accessibility("label:打开计划任务 每周核对")?.selected).toBe(true);

  await app.press("label:心跳页签");
  await app.press("label:打开心跳任务 库存检查");
  await app.waitFor("探针 inventory.check · 每 300 秒");
  await app.waitFor("运行历史");
  await app.press("编辑任务");
  expect(app.value("label:心跳探针工具")).toBe("inventory.check");
});
