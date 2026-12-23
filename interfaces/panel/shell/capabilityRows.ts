import type { Translator } from "../i18n";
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
  t: Translator,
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
      title: key || (t("capabilities.panel.other")),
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

export function capabilityBadgeLabel(badge: CapabilityBadge, t: Translator): string {
  switch (badge) {
    case "enabled": return t("capabilities.panel.enabled");
    case "disabled": return t("capabilities.panel.disabled");
    case "pending": return t("capabilities.panel.switching");
    case "failed": return t("capabilities.panel.failed");
    case "restart_required": return t("capabilities.panel.restart_required");
    case "blocked": return t("capabilities.panel.blocked");
  }
}

/** Why a row cannot be switched, or undefined when it can. */
export function lockReason(item: CapabilitySetting, t: Translator): string | undefined {
  if (item.editable) return undefined;
  return t("capabilities.panel.a_recovery_command_is_always_available_and_cannot");
}

/** Member detail of a capability group row; absent members project to no rows. */
export function memberRows(item: CapabilitySetting): CapabilityGroupMember[] {
  return Array.isArray(item.members) ? item.members : [];
}

export function memberLabel(id: string, t: Translator): string {
  if (id === "terminal") return t("capabilities.panel.terminal");
  if (id === "memory") return t("capabilities.panel.memory");
  return id;
}

const memberStatusLabel: Record<string, (t: Translator) => string> = {
  discovered: t => t("capabilities.panel.member_status_discovered"), cold: t => t("capabilities.panel.member_status_cold"), disabled: t => t("capabilities.panel.runtime_disabled"), starting: t => t("capabilities.panel.member_status_starting"),
  ready: t => t("capabilities.panel.member_status_ready"), stopping: t => t("capabilities.panel.member_status_stopping"), stopped: t => t("capabilities.panel.member_status_stopped"), failed: t => t("capabilities.panel.runtime_failed"),
  off: t => t("capabilities.panel.member_status_off"), running: t => t("capabilities.panel.member_status_running"), draining: t => t("capabilities.panel.member_status_draining"),
};

export function memberState(member: CapabilityGroupMember, t: Translator): string {
  if (member.provider === "unavailable") return t("capabilities.panel.no_provider_observed");
  const status = member.status;
  const observed = status && Object.hasOwn(memberStatusLabel, status) ? memberStatusLabel[status](t) : status ?? t("capabilities.panel.unknown");
  return `${member.provider === "terminal" ? t("capabilities.panel.terminal_provider") : member.provider === "memory" ? t("capabilities.panel.memory_provider") : member.provider} · ${observed}`;
}

export function memberOutcomeLabel(member: CapabilityGroupMember, t: Translator): string | undefined {
  switch (member.outcome) {
    case "pending": return t("capabilities.panel.switching");
    case "applied": return t("capabilities.panel.applied");
    case "failed": return t("capabilities.panel.failed");
    default: return undefined;
  }
}
