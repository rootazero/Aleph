import { PanelModel } from "aleph/panel";

export type Preset = { source: string; account: string; destination: string };
export type Draft = Preset & { session: string; repository: string; pr: number; step: string; deadline: number; read_limit: number };
type Agent = { agent_id: string; revision: number };
export type Terms = {
  draft: Draft; owner: string; scope: string; agent: Agent; source_instance: string; recipient: string;
  interval_ms: number; last_planned_read: number | null; reads_remaining: number; notifications_remaining: number;
};
export type Control = "pause" | "resume" | "revoke";
export type DelegationView = {
  delegation_id: string; control_version: number; as_of: number;
  phase: keyof typeof phases; delivery: keyof typeof deliveries; reason: Reason | null; available_actions: Control[];
  details: {
    terms: Terms; confirmed_at: number; next_read: number | null;
    observation: { observed_at: number; head: string; run: string;
      check: { status: "pending" | "running" | "passed" } | { status: "failed"; failed_step: string } } | null;
    gap: { start: number; end: number | null; reason: Reason } | null;
    attempts: { attempt_id: string; admitted_at: number; settled_at: number | null; kind: "read" | "send"; reason: Reason | null }[];
  } | null;
};
export type Preview = { result: "preview"; operation_id: string; handle: string; expires_at: number; previous_agent: Agent | null; terms: Terms };
export type DelegationReply = { version: 1 } & (
  | { result: "draft"; draft: Draft; panel: string }
  | Preview
  | { result: "list"; as_of: number; views: DelegationView[]; presets?: Preset[] }
  | { result: "detail"; view: DelegationView }
  | { result: "error"; reason: Reason }
);

// Only these two values survive a remount or a same-identity reconnection.
export type DelegationMemory = { pendingIds: string[]; asOf: number | null };
export const phases = {
  waiting: { key: "pr_delegations.panel.phases.waiting", args: undefined },
  reading: { key: "pr_delegations.panel.phases.reading", args: undefined },
  candidate: { key: "pr_delegations.panel.phases.candidate", args: undefined },
  sending: { key: "pr_delegations.panel.phases.sending", args: undefined },
  paused: { key: "pr_delegations.panel.phases.paused", args: undefined },
  revoked: { key: "pr_delegations.panel.phases.revoked", args: undefined },
  expired: { key: "pr_delegations.panel.phases.expired", args: undefined },
  completed: { key: "pr_delegations.panel.phases.completed", args: undefined },
} as const;
export const deliveries = {
  unused: { key: "pr_delegations.panel.deliveries.unused", args: undefined },
  sending: { key: "pr_delegations.panel.deliveries.sending", args: undefined },
  not_sent: { key: "pr_delegations.panel.deliveries.not_sent", args: undefined },
  delivered: { key: "pr_delegations.panel.deliveries.delivered", args: undefined },
  rejected: { key: "pr_delegations.panel.deliveries.rejected", args: undefined },
  unknown: { key: "pr_delegations.panel.deliveries.unknown", args: undefined },
} as const;
export const reasons = {
  forbidden: { key: "pr_delegations.panel.reasons.forbidden", args: undefined },
  binding_changed: { key: "pr_delegations.panel.reasons.binding_changed", args: undefined },
  budget_exhausted: { key: "pr_delegations.panel.reasons.budget_exhausted", args: undefined },
  backoff: { key: "pr_delegations.panel.reasons.backoff", args: undefined },
  unknown_outcome: { key: "pr_delegations.panel.reasons.unknown_outcome", args: undefined },
  conflict: { key: "pr_delegations.panel.reasons.conflict", args: undefined },
  invalid_draft: { key: "pr_delegations.panel.reasons.invalid_draft", args: undefined },
  invalid_snapshot: { key: "pr_delegations.panel.reasons.invalid_snapshot", args: undefined },
  invalid_confirmation: { key: "pr_delegations.panel.reasons.invalid_confirmation", args: undefined },
  unavailable: { key: "pr_delegations.panel.reasons.unavailable", args: undefined },
  disconnected: { key: "pr_delegations.panel.reasons.disconnected", args: undefined },
  paused: { key: "pr_delegations.panel.reasons.paused", args: undefined },
  revoked: { key: "pr_delegations.panel.reasons.revoked", args: undefined },
  expired: { key: "pr_delegations.panel.reasons.expired", args: undefined },
  restarted: { key: "pr_delegations.panel.reasons.restarted", args: undefined },
  rate_limited: { key: "pr_delegations.panel.reasons.rate_limited", args: undefined },
  clock_rollback: { key: "pr_delegations.panel.reasons.clock_rollback", args: undefined },
} as const;
export type Reason = keyof typeof reasons;

// Rust checks the tagged protocol. Reject values that JS cannot round-trip as IDs or display safely.
export function parseDelegationReply(value: unknown): DelegationReply {
  const invalid = () => { throw new Error("Invalid PR delegation reply"); };
  if (!value || !PanelModel.validDelegationReply(value)) return invalid();
  const reply = value as DelegationReply;
  function check(field: unknown) {
    if (typeof field === "number" && !Number.isSafeInteger(field)) invalid();
    if (typeof field === "string" && !field.trim()) invalid();
    if (field && typeof field === "object") Object.values(field).forEach(check);
  }
  check(reply);
  if (reply.result === "list" && new Set(reply.views.map(view => view.delegation_id)).size !== reply.views.length) invalid();
  return reply;
}

export function utc(ms: number | null): string {
  if (ms === null) return "—";
  const date = new Date(ms);
  return Number.isFinite(date.getTime()) ? date.toISOString().replace("T", " ").replace("Z", " UTC") : `${ms} ms UTC`;
}
export function presetLabel(preset: Preset) {
  return `${preset.source} · ${preset.account} · ${preset.destination}`;
}
export function samePreset(a: Preset, b: Preset) {
  return a.source === b.source && a.account === b.account && a.destination === b.destination;
}
