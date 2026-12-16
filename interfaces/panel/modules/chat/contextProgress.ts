const phases = {
  queued: ["Queued", "排队中"], running: ["Compacting", "压缩中"], committed: ["Compacted", "已压缩"],
  skipped: ["Skipped", "已跳过"], failed: ["Failed", "压缩失败"], cancelled: ["Cancelled", "已取消"],
};
const reasons = {
  disabled: ["Compaction disabled", "压缩已关闭"], busy: ["Session busy", "会话繁忙"],
  changed: ["Context changed", "上下文已变化"], fits: ["Already fits", "无需压缩"],
  no_savings: ["No token savings", "无法节省 token"], unavailable: ["Compaction unavailable", "压缩暂不可用"],
  failed: ["Compaction failed", "压缩失败"], cancelled: ["Compaction cancelled", "压缩已取消"],
};

export type ContextProgress = {
  session_key: string; run_id: string | null; request_id: string; version: number | null;
  phase: keyof typeof phases; before_tokens: number | null; after_tokens: number | null;
  estimated: boolean; saved_tokens: number | null; reason: keyof typeof reasons | null; continued: boolean;
};

// Only one operation is displayed. Keep ordering across an interruption or a later request.
export type ContextState = {
  current: ContextProgress | null; run: string | null; seq: number; version: number | null;
};
type Frame = { run_id?: string; session_key?: string; seq?: number; event?: { kind?: string; progress?: unknown } };
const count = (value: unknown) => typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : null;

function readProgress(raw: unknown, session: string, run: string | null): ContextProgress | null {
  const p = raw as Partial<ContextProgress> | null;
  if (!session || p?.session_key !== session || p.run_id !== run || typeof p.request_id !== "string" || !p.request_id.trim() ||
      typeof p.phase !== "string" || !Object.hasOwn(phases, p.phase)) return null;
  const committed = p.phase === "committed";
  const version = count(p.version);
  if (committed ? version === null : p.version !== null || run === null) return null;
  return {
    session_key: session, run_id: run, request_id: p.request_id, version, phase: p.phase,
    before_tokens: committed && run ? count(p.before_tokens) : null,
    after_tokens: committed && run ? count(p.after_tokens) : null,
    estimated: p.estimated !== false, saved_tokens: committed ? count(p.saved_tokens) : null,
    reason: typeof p.reason === "string" && Object.hasOwn(reasons, p.reason) ? p.reason : null,
    continued: committed && run !== null && p.continued === true,
  };
}

function contextActive(p: ContextProgress | null | undefined): boolean {
  return p?.phase === "queued" || p?.phase === "running";
}

export function reduceContextProgress(previous: ContextProgress | null, next: ContextProgress, session: string): ContextProgress | null {
  const prior = previous?.session_key === session ? previous : null;
  if (next.session_key !== session) return prior;
  if (!prior) return next;
  if (prior.version !== null && next.version !== null) {
    if (next.version !== prior.version) return next.version > prior.version ? next : prior;
    if (next.request_id !== prior.request_id || !next.run_id || (prior.run_id && prior.run_id !== next.run_id)) return prior;
    return { ...next, continued: prior.continued || next.continued,
      before_tokens: prior.before_tokens ?? next.before_tokens, after_tokens: prior.after_tokens ?? next.after_tokens,
      saved_tokens: prior.saved_tokens ?? next.saved_tokens };
  }
  if (next.request_id === prior.request_id && (!prior.run_id || prior.run_id === next.run_id)) {
    if (!contextActive(prior) || (prior.phase === "running" && next.phase === "queued")) return prior;
  }
  return next;
}

// A short run can emit traces before sendChat returns. Retain only the scoped
// fields, then check the envelope again against the actual send receipt.
export type PendingContextFrame = {
  run_id: string; seq: number; event: { kind: "context_progress"; progress: ContextProgress };
};
export function pendingContextFrame(previous: PendingContextFrame | undefined, frame: Frame, session: string | null): PendingContextFrame | undefined {
  const run = frame.run_id;
  const key = session ?? (frame.event?.progress as Partial<ContextProgress> | null)?.session_key;
  if (!run || typeof key !== "string") return previous;
  const prior = previous ? { run, seq: previous.seq, current: previous.event.progress, version: previous.event.progress.version } : null;
  const next = acceptContextProgress(prior, frame, key, run);
  if (!next?.current || next === prior) return previous;
  return { run_id: run, seq: next.seq, event: { kind: "context_progress", progress: next.current } };
}

export function acceptContextProgress(
  previous: ContextState | null, frame: Frame, session: string, run: string | null, recovering = false,
): ContextState | null {
  const seq = count(frame.seq);
  if (typeof run !== "string" || !run || frame.run_id !== run || (frame.session_key != null && frame.session_key !== session) ||
      frame.event?.kind !== "context_progress" || seq === null || (previous?.run === run && seq <= previous.seq)) return previous;
  const next = readProgress(frame.event.progress, session, run);
  if (!next) return previous;
  const version = previous?.version ?? null;
  if (next.version !== null && version !== null && (next.version < version ||
      (next.version === version && previous?.current?.version !== version))) return previous;
  const current = reduceContextProgress(previous?.current ?? null, next, session);
  const state = { current, run, seq, version: next.version ?? version };
  return recovering ? endContextProgress(state) : state;
}

export function endContextProgress(state: ContextState | null): ContextState | null {
  return state && contextActive(state.current) ? { ...state, current: null } : state;
}

export function restoreContextProgress(
  previous: ContextState | null, raw: unknown, session: string, atRead = previous,
): ContextState | null {
  const prior = previous?.current ?? null;
  if (raw === null) return prior?.phase === "committed" && prior === atRead?.current ? null : previous;
  const next = readProgress(raw, session, null);
  if (!next || next.version === null) return previous;
  if (previous?.version != null && (previous.version > next.version || (prior && previous.version === next.version))) return previous;
  // A latest-page read may race a more recent live request that has no version yet.
  const newerRequest = prior && prior.version === null && prior.request_id !== next.request_id &&
    (contextActive(prior) || previous !== atRead || previous?.version == null);
  const current = newerRequest ? prior : next;
  return { current, run: previous?.run ?? null, seq: previous?.seq ?? -1, version: next.version };
}

export function contextLabel(p: ContextProgress | null | undefined, chinese: boolean): string {
  if (!p) return "";
  if (p.continued) return chinese ? "已继续" : "Continued";
  return phases[p.phase][chinese ? 1 : 0];
}

export function contextDetail(p: ContextProgress | null | undefined, chinese: boolean): string {
  if (!p) return "";
  const index = chinese ? 1 : 0;
  const parts = [chinese ? `上下文压缩 · ${phases[p.phase][index]}` : `Context compaction · ${phases[p.phase][index]}`];
  if (p.reason && p.reason !== p.phase) parts.push(reasons[p.reason][index]);
  if (p.phase === "committed") {
    const format = (n: number) => n.toLocaleString(chinese ? "zh-CN" : "en-US");
    const estimate = p.estimated ? (chinese ? "估算" : "Estimated ") : "";
    if (p.before_tokens !== null && p.after_tokens !== null) {
      parts.push(`${estimate}${chinese ? "片段" : "fragment"} ${format(p.before_tokens)} → ${format(p.after_tokens)} ${chinese ? "token" : "tokens"}`);
    }
    if (p.saved_tokens !== null) parts.push(chinese ? `${estimate}节省 ${format(p.saved_tokens)} token` : `${estimate}savings ${format(p.saved_tokens)} tokens`);
    parts.push(p.continued ? (chinese ? "同一运行已继续" : "Same run continued") : (chinese ? "尚未确认续跑" : "Continuation unconfirmed"));
  }
  return parts.join(" · ");
}
