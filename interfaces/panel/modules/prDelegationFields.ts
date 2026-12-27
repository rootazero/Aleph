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
export type Translate = (en: string, zh: string) => string;
export const phases = {
  waiting: ["Tracking", "跟踪中"], reading: ["Reading", "读取中"], candidate: ["Failure observed", "已观察到失败"],
  sending: ["Sending", "发送中"], paused: ["Paused", "已暂停"], revoked: ["Revoked", "已撤销"],
  expired: ["Expired", "已到期"], completed: ["Completed", "已结束"],
} as const;
export const deliveries = {
  unused: ["Notification unused", "未使用通知"], sending: ["Sending notification", "正在发送通知"],
  not_sent: ["Not sent", "未发送"], delivered: ["Delivered", "已送达"], rejected: ["Delivery rejected", "发送被拒绝"],
  unknown: ["Delivery unknown · No automatic resend", "送达结果未知 · 不会自动重发"],
} as const;
export const reasons = {
  forbidden: ["Access denied or record unavailable", "无权访问或记录不可用"], binding_changed: ["Binding changed. Preview again.", "绑定已改变，请重新预览。"],
  budget_exhausted: ["Insufficient budget", "预算不足"], backoff: ["Waiting after an error", "出错后退避等待中"],
  unknown_outcome: ["Outcome unknown", "结果未知"], conflict: ["Control version changed. Check the refreshed details.", "控制版本已改变，请核对最新详情。"],
  invalid_draft: ["Invalid draft", "草稿无效"], invalid_snapshot: ["Invalid snapshot", "快照无效"],
  invalid_confirmation: ["Confirmation invalid. Preview again.", "确认已失效，请重新预览。"], unavailable: ["Service unavailable", "服务不可用"],
  disconnected: ["Disconnected", "连接断开"], paused: ["Paused", "已暂停"], revoked: ["Revoked", "已撤销"],
  expired: ["Deadline reached", "已到期"], restarted: ["Service restarted", "服务已重启"], rate_limited: ["Rate limited", "受到限流"],
  clock_rollback: ["Clock moved backwards", "时钟回拨"],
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
