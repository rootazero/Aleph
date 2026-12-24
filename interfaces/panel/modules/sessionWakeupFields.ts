import { type Translator, type MessageRef, MessageError } from "../i18n";
// Shared shapes and helpers for the session wakeup panel.
//
// The Gateway owns the loop capability; the Panel only renders the projection
// it returns. These helpers stay pure so both the list and the editor agree
// on how a row is read, and so the Panel never invents state the server did
// not send.

export type WakeupKey = {
  session_id?: string | null;
  instance_id?: number | null;
};

export type WakeupTrigger = {
  kind?: string | null;
  interval_ms?: number | null;
  cron?: string | null;
  tz?: string | null;
  source?: string | null;
  id?: string | number | null;
  selection?: { run_id?: string } | null;
  clock?: WakeupTrigger | null;
  task?: { id?: string } | null;
};

export type WakeupRow = {
  key?: WakeupKey | null;
  session_id?: string | null;
  instance_id?: number | null;
  revision?: number | null;
  prompt?: string | null;
  status?: string | null;
  cadence?: unknown;
  next_wake_ms?: number | null;
  iterations_used?: number | null;
  max_iterations?: number | null;
  timeout_minutes?: number | null;
  deadline_ms?: number | null;
  token_budget?: number | null;
  stop_reason?: string | null;
  scope_id?: string | null;
  allowed_actions?: string[] | null;
  trigger?: WakeupTrigger | null;
  cleanup_pending?: boolean | null;
  last_wake_ms?: number | null;
  observed_status?: string | null;
};

export type WakeupSession = { key: string; label?: string | null; topic?: string | null };

export function wakeupSessionLabels(sessions: readonly WakeupSession[]): Map<string, string> {
  const labels = new Map<string, string>();
  const counts = new Map<string, number>();
  for (const session of sessions) {
    const title = session.label || session.topic || session.key;
    labels.set(session.key, title);
    counts.set(title, (counts.get(title) ?? 0) + 1);
  }
  for (const [key, title] of labels) {
    if ((counts.get(title) ?? 0) > 1) labels.set(key, `${title} · ${key}`);
  }
  return labels;
}

export type ManageReply = {
  type?: string;
  row?: WakeupRow | null;
  rows?: WakeupRow[];
  success?: boolean;
  message?: string;
};

export type TriggerKind = "fixed" | "adaptive" | "calendar" | "event";

// Epoch milliseconds start here; a smaller value is a relative duration.
const EPOCH_FLOOR = 1_000_000_000_000;

export const MIN_INTERVAL_MS = 1_000;

export function sessionIdOf(row: WakeupRow | null | undefined): string {
  const key = row?.key?.session_id;
  if (typeof key === "string" && key) return key;
  return typeof row?.session_id === "string" ? row.session_id : "";
}

export function instanceIdOf(row: WakeupRow | null | undefined): number | null {
  const instance = row?.key?.instance_id;
  if (typeof instance === "number") return instance;
  return typeof row?.instance_id === "number" ? row.instance_id : null;
}

export function durationLabel(t: Translator, ms: number): string {
  if (!Number.isFinite(ms) || ms < 0) return t("wakeups.panel.unknown");
  const seconds = Math.round(ms / 1000);
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  const rest = minutes % 60;
  return rest ? `${hours}h ${rest}m` : `${hours}h`;
}

export function durationInput(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return "";
  if (ms % 3_600_000 === 0) return `${ms / 3_600_000}h`;
  if (ms % 60_000 === 0) return `${ms / 60_000}m`;
  if (ms % 1000 === 0) return `${ms / 1000}s`;
  return `${ms}ms`;
}

// Mirrors the Gateway duration grammar: "1500ms", "30s", "5m", "2h" or a
// bare millisecond count.
export function parseInterval(t: Translator, text: string): number {
  const value = text.trim().toLowerCase();
  if (!value) throw new MessageError(t, { key: "wakeups.panel.enter_an_interval", args: undefined });
  const match = /^(\d+)\s*(ms|s|m|h)?$/.exec(value);
  if (!match) throw new MessageError(t, { key: "wakeups.panel.enter_an_interval_such_as_30s_5m_or_2h", args: undefined });
  const amount = Number(match[1]);
  if (!Number.isSafeInteger(amount)) throw new MessageError(t, { key: "wakeups.panel.enter_an_interval_such_as_30s_5m_or_2h", args: undefined });
  const unit = match[2] ?? "ms";
  const factor = unit === "ms" ? 1 : unit === "s" ? 1_000 : unit === "m" ? 60_000 : 3_600_000;
  const milliseconds = amount * factor;
  if (!Number.isSafeInteger(milliseconds) || milliseconds < MIN_INTERVAL_MS) {
    throw new MessageError(t, { key: "wakeups.panel.the_interval_must_be_at_least_one_second", args: undefined });
  }
  return milliseconds;
}

export function positiveInteger(t: Translator, value: string, invalid: MessageRef): number | null {
  const text = value.trim();
  if (!text) return null;
  if (!/^\d+$/.test(text)) throw new MessageError(t, invalid);
  const number = Number(text);
  if (!Number.isSafeInteger(number) || number < 1) throw new MessageError(t, invalid);
  return number;
}

// Core stores wake stamps as epoch milliseconds. A relative duration is
// accepted as well, so one formatter covers both shapes.
export function stampLabel(t: Translator, value: number | null | undefined, relative: "in" | "ago"): string {
  if (value == null || !Number.isFinite(value)) return t("wakeups.panel.unknown");
  if (value >= EPOCH_FLOOR) return new Date(value).toLocaleString(t.locale());
  return relative === "in" ? t("wakeups.panel.in_time", { time: String(durationLabel(t, value)) }) : t("wakeups.panel.time_ago", { time: String(durationLabel(t, value)) });
}

export function triggerLabel(t: Translator, trigger: WakeupTrigger | null | undefined): string {
  if (!trigger) return t("wakeups.panel.unavailable");
  const kind = (trigger.kind ?? "").toLowerCase();
  switch (kind) {
    case "fixed":
      return trigger.interval_ms != null
        ? t("wakeups.panel.fixed_every_value", { value: String(durationLabel(t, trigger.interval_ms)) })
        : t("wakeups.panel.fixed");
    case "adaptive":
      return t("wakeups.panel.adaptive_model_paced");
    case "batch":
      return t("wakeups.panel.subagent_batch");
    case "calendar":
      return `${t("wakeups.panel.calendar")} · ${trigger.cron ?? t("wakeups.panel.expression_unavailable")}${trigger.tz ? ` (${trigger.tz})` : ""}`;
    case "event":
      return `${t("wakeups.panel.event")} · ${trigger.source ?? t("wakeups.panel.source_unavailable")}${trigger.id ? ` ${trigger.id}` : ""}`;
    case "clock_and_task":
      return `${triggerLabel(t, trigger.clock)} · ${t("wakeups.panel.task")} ${trigger.task?.id ?? t("wakeups.panel.unavailable")}`;
    case "process":
      return t("wakeups.panel.background_process_value", { value: String(trigger.id ?? "") }).trim();
    case "workflow":
      return t("wakeups.panel.ordered_workflow_value", { value: String(trigger.selection?.run_id ?? "") }).trim();
    default:
      return trigger.kind ? t("wakeups.panel.trigger_value", { value: String(trigger.kind) }) : t("wakeups.panel.unavailable");
  }
}

export function cadenceLabel(t: Translator, cadence: unknown): string {
  if (typeof cadence === "string") return cadence;
  if (cadence && typeof cadence === "object") {
    const value = cadence as { kind?: unknown; interval_ms?: unknown; fallback_ms?: unknown };
    const kind = String(value.kind ?? "").toLowerCase();
    if (kind === "fixed" && typeof value.interval_ms === "number") {
      return t("wakeups.panel.every_value", { value: String(durationLabel(t, value.interval_ms)) });
    }
    if (kind.includes("model") && typeof value.fallback_ms === "number") {
      return t("wakeups.panel.model_paced_fallback_value", { value: String(durationLabel(t, value.fallback_ms)) });
    }
    if (kind) return kind;
  }
  return t("wakeups.panel.unavailable");
}

export function triggerKindOf(row: WakeupRow | null | undefined): TriggerKind {
  const kind = (row?.trigger?.kind ?? "").toLowerCase();
  if (kind === "calendar" || kind === "event" || kind === "adaptive") return kind;
  const cadence = row?.cadence;
  if (cadence && typeof cadence === "object") {
    const cadenceKind = String((cadence as { kind?: unknown }).kind ?? "").toLowerCase();
    if (cadenceKind.includes("model")) return "adaptive";
  }
  return "fixed";
}

export function allowedAction(row: WakeupRow, action: string): boolean {
  const actions = row.allowed_actions;
  if (!Array.isArray(actions)) return false;
  return actions.some((entry) => typeof entry === "string" && entry.toLowerCase() === action);
}

export function cleanupPending(row: WakeupRow): boolean {
  return row.cleanup_pending === true;
}

// The event source a wakeup waits for, when no next wake is scheduled.
export function waitingFor(t: Translator, row: WakeupRow): string | null {
  if (row.next_wake_ms != null) return null;
  const kind = (row.trigger?.kind ?? "").toLowerCase();
  if (kind !== "event") return null;
  const source = row.trigger?.source ?? "";
  const id = row.trigger?.id ?? "";
  const label = [source, id].filter(Boolean).join(" ");
  return label || t("wakeups.panel.an_event");
}
