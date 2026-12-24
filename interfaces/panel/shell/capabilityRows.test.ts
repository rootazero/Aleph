import { createTranslator } from "../i18n";
const en = createTranslator(() => "en");
const zh = createTranslator(() => "zh-Hans");
// The pure projections behind the built-in commands and capability groups pages.
import { expect, test } from "nsh/test";
import type { CapabilitySetting } from "./capabilitySettings";
import {
  builtinGroups, builtinSummary, capabilityBadge, capabilityBadgeLabel, lockReason, matchesQuery,
  memberOutcomeLabel, memberRows, memberState,
} from "./capabilityRows";

function row(overrides: Partial<CapabilitySetting> = {}): CapabilitySetting {
  return {
    id: "builtin:cron_manage",
    kind: "builtin",
    category: "built-in commands",
    label: "cron_manage",
    origin: "Aleph",
    aliases: ["/cron_manage", "/cron"],
    configured_enabled: true,
    effective_enabled: true,
    runtime_state: "enabled",
    editable: true,
    revision: "cron-1",
    description: "Manage scheduled jobs",
    param_hint: "<action> [id]",
    group: "cron",
    ...overrides,
  };
}

test("a built-in row answers a search over its name, id, aliases and description", () => {
  const item = row();
  expect(matchesQuery(item, "")).toBe(true);
  expect(matchesQuery(item, "CRON_MANAGE")).toBe(true);
  expect(matchesQuery(item, "builtin:cron")).toBe(true);
  expect(matchesQuery(item, "/cron")).toBe(true);
  expect(matchesQuery(item, "scheduled")).toBe(true);
  expect(matchesQuery(item, "memory")).toBe(false);
});

test("built-in rows group by namespace with ungrouped rows last", () => {
  const items = [
    row({ id: "builtin:help", label: "help", group: undefined, aliases: ["/help"] }),
    row({ id: "builtin:session_new", label: "session_new", group: "session" }),
    row({ id: "builtin:cron_list", label: "cron_list", group: "cron" }),
    row({ id: "builtin:cron_manage", label: "cron_manage", group: "cron" }),
  ];

  const groups = builtinGroups(items, "", en);
  expect(groups.map((group) => group.key)).toEqual(["cron", "session", ""]);
  expect(groups[0].rows.map((item) => item.label)).toEqual(["cron_list", "cron_manage"]);
  expect(groups[2].title).toBe("Other");
  expect(builtinGroups(items, "", zh)[2].title).toBe("其他");
});

test("a search keeps only matching rows and drops emptied groups", () => {
  const items = [
    row({ id: "builtin:cron_manage", label: "cron_manage", group: "cron" }),
    row({ id: "builtin:session_new", label: "session_new", group: "session", description: "Start a session" }),
  ];

  const groups = builtinGroups(items, "session", en);
  expect(groups.map((group) => group.key)).toEqual(["session"]);
  expect(builtinGroups(items, "nothing matches", en)).toEqual([]);
});

test("the summary counts switched-off rows", () => {
  const items = [
    row({ id: "builtin:a", configured_enabled: true }),
    row({ id: "builtin:b", configured_enabled: false }),
    row({ id: "builtin:c", configured_enabled: false }),
  ];
  expect(builtinSummary(items)).toEqual({ total: 3, disabled: 2 });
  expect(builtinSummary([])).toEqual({ total: 0, disabled: 0 });
});

test("a runtime failure keeps its badge when a reason is present", () => {
  expect(capabilityBadge(row({ blocked_reason: "Disabled by capability group core" }))).toBe("blocked");
  expect(capabilityBadge(row({ runtime_state: "failed", blocked_reason: "Provider refused" }))).toBe("failed");
  expect(capabilityBadge(row({ runtime_state: "pending" }))).toBe("pending");
  expect(capabilityBadge(row({ runtime_state: "restart_required" }))).toBe("restart_required");
  expect(capabilityBadge(row({ runtime_state: "enabled" }))).toBe("enabled");
  expect(capabilityBadge(row({ runtime_state: "disabled", effective_enabled: false }))).toBe("disabled");
  expect(capabilityBadge(row({ runtime_state: "cold", effective_enabled: false }))).toBe("disabled");
});

test("badge labels exist in both languages", () => {
  expect(capabilityBadgeLabel("enabled", en)).toBe("Enabled");
  expect(capabilityBadgeLabel("enabled", zh)).toBe("已启用");
  expect(capabilityBadgeLabel("restart_required", en)).toBe("Restart required");
  expect(capabilityBadgeLabel("blocked", zh)).toBe("被阻止");
});

test("a row that cannot be switched explains why", () => {
  expect(lockReason(row(), en)).toBeUndefined();
  expect(lockReason(row({ editable: false }), en)).toContain("recovery command");
  expect(lockReason(row({ editable: false }), zh)).toContain("恢复命令");
});

test("member detail projects from the group row and tolerates its absence", () => {
  const members = [
    { id: "terminal", native_enabled: true, effective_enabled: true, provider: "terminal", status: "ready", outcome: "applied" },
    { id: "memory", native_enabled: true, effective_enabled: false, provider: "memory", status: "off", outcome: "failed", error: "refused" },
  ];
  expect(memberRows(row({ kind: "group", members }))).toEqual(members);
  expect(memberRows(row())).toEqual([]);
});

test("member state and outcome read in both languages", () => {
  const ready = { id: "terminal", native_enabled: true, effective_enabled: true, provider: "terminal", status: "ready", outcome: "applied" };
  const missing = { id: "terminal", native_enabled: false, effective_enabled: false, provider: "unavailable", outcome: "pending" };
  const failed = { id: "memory", native_enabled: true, effective_enabled: false, provider: "memory", status: "off", outcome: "failed", error: "refused" };

  expect(memberState(ready, en)).toBe("terminal · ready");
  expect(memberState(ready, zh)).toBe("终端 · 就绪");
  expect(memberState(missing, en)).toBe("No provider observed");
  expect(memberState(missing, zh)).toBe("未观测到提供方");
  expect(memberOutcomeLabel(ready, en)).toBe("Applied");
  expect(memberOutcomeLabel(missing, zh)).toBe("切换中");
  expect(memberOutcomeLabel(failed, en)).toBe("Failed");
  expect(memberOutcomeLabel({ ...ready, outcome: undefined }, en)).toBeUndefined();
});

test("execution switches retain their identity and show the observed state", () => {
  for (const kind of ["tasks", "subagents", "group_chat", "teams", "workflow"]) {
    const id = `${kind}:native`;
    const item = row({ id, kind, category: "execution", group: undefined, aliases: [], runtime_state: "cold" });
    expect(matchesQuery(item, id)).toBe(true);
    expect(matchesQuery(item, "group:group_chat")).toBe(false);
    expect(capabilityBadge(item)).toBe("enabled");
    expect(capabilityBadge({ ...item, runtime_state: "failed" })).toBe("failed");
    expect(capabilityBadge({ ...item, effective_enabled: false, blocked_reason: "handler unavailable" })).toBe("blocked");
    expect(lockReason(item, zh)).toBe(undefined);
  }
});
