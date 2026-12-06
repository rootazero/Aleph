import type { CapabilityGroupMember, CapabilitySetting } from "./capabilitySettings";

// Pure projections shared by the built-in commands and capability groups pages.
// No SDK, no signals, no IO: every function here is a total function of its arguments.

export type CapabilityBadge =
  | "enabled"
  | "disabled"
  | "pending"
  | "failed"
  | "restart_required"
  | "blocked";

export type CapabilityRowGroup = {
  key: string;
  title: string;
  rows: CapabilitySetting[];
};

function matchesSearch(item: CapabilitySetting, search: string): boolean {
  return !search || [item.label, item.id, item.description ?? "", ...item.aliases]
    .some((text) => text.toLowerCase().includes(search));
}

export function matchesQuery(item: CapabilitySetting, query: string): boolean {
  return matchesSearch(item, query.trim().toLowerCase());
}

/** Rows that answer the search, grouped by namespace, ungrouped rows last. */
export function builtinGroups(
  items: readonly CapabilitySetting[],
  query: string,
  chinese: boolean,
): CapabilityRowGroup[] {
  const grouped = new Map<string, CapabilitySetting[]>();
  const search = query.trim().toLowerCase();
  for (const row of items) {
    if (!matchesSearch(row, search)) continue;
    const key = row.group ?? "";
    const bucket = grouped.get(key);
    if (bucket) bucket.push(row);
    else grouped.set(key, [row]);
  }
  return [...grouped.entries()]
    .map(([key, rows]) => ({
      key,
      title: key || (chinese ? "其他" : "Other"),
      rows: rows.sort((left, right) => left.label.localeCompare(right.label)),
    }))
    .sort((left, right) => {
      if (left.key === "") return 1;
      if (right.key === "") return -1;
      return left.key.localeCompare(right.key);
    });
}

/** Total and switched-off counts for the page summary line. */
export function builtinSummary(items: readonly CapabilitySetting[]): { total: number; disabled: number } {
  return { total: items.length, disabled: items.filter((item) => !item.configured_enabled).length };
}

export function capabilityBadge(item: CapabilitySetting): CapabilityBadge {
  if (item.runtime_state === "failed" || item.runtime_state === "pending" || item.runtime_state === "restart_required") {
    return item.runtime_state;
  }
  if (item.blocked_reason) return "blocked";
  return item.effective_enabled ? "enabled" : "disabled";
}

export function capabilityBadgeLabel(badge: CapabilityBadge, chinese: boolean): string {
  switch (badge) {
    case "enabled": return chinese ? "已启用" : "Enabled";
    case "disabled": return chinese ? "已停用" : "Disabled";
    case "pending": return chinese ? "切换中" : "Switching";
    case "failed": return chinese ? "应用失败" : "Failed";
    case "restart_required": return chinese ? "需重启" : "Restart required";
    case "blocked": return chinese ? "被阻止" : "Blocked";
  }
}

/** Why a row cannot be switched, or undefined when it can. */
export function lockReason(item: CapabilitySetting, chinese: boolean): string | undefined {
  if (item.editable) return undefined;
  return chinese
    ? "恢复命令始终可用，无法停用。"
    : "A recovery command is always available and cannot be switched off.";
}

/** Member detail of a capability group row; absent members project to no rows. */
export function memberRows(item: CapabilitySetting): CapabilityGroupMember[] {
  return Array.isArray(item.members) ? item.members : [];
}

export function memberLabel(id: string, chinese: boolean): string {
  if (id === "terminal") return chinese ? "终端" : "Terminal";
  if (id === "memory") return chinese ? "记忆" : "Memory";
  return id;
}

const memberStatusZh: Readonly<Record<string, string>> = {
  discovered: "已发现", cold: "未启动", disabled: "已停用", starting: "启动中",
  ready: "就绪", stopping: "停止中", stopped: "已停止", failed: "失败",
  off: "已关闭", running: "运行中", draining: "结束处理中",
};

export function memberState(member: CapabilityGroupMember, chinese: boolean): string {
  if (member.provider === "unavailable") return chinese ? "未观测到提供方" : "No provider observed";
  const status = member.status;
  if (!chinese) return `${member.provider} · ${status ?? "unknown"}`;
  const observed = status && Object.hasOwn(memberStatusZh, status) ? memberStatusZh[status] : status ?? "未知";
  return `${memberLabel(member.provider, true)} · ${observed}`;
}

export function memberOutcomeLabel(member: CapabilityGroupMember, chinese: boolean): string | undefined {
  switch (member.outcome) {
    case "pending": return chinese ? "切换中" : "Switching";
    case "applied": return chinese ? "已生效" : "Applied";
    case "failed": return chinese ? "应用失败" : "Failed";
    default: return undefined;
  }
}
