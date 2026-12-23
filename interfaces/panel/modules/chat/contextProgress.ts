import type { Translator } from "../../i18n";
const phases = {
  queued: (t: Translator) => t("chat.panel.context_phases_queued"), running: (t: Translator) => t("chat.panel.context_phases_running"), committed: (t: Translator) => t("chat.panel.context_phases_committed"),
  skipped: (t: Translator) => t("chat.panel.context_phases_skipped"), failed: (t: Translator) => t("chat.panel.context_phases_failed"), cancelled: (t: Translator) => t("chat.panel.context_phases_cancelled"),
};
const reasons = {
  disabled: (t: Translator) => t("chat.panel.context_reasons_disabled"), busy: (t: Translator) => t("chat.panel.context_reasons_busy"),
  changed: (t: Translator) => t("chat.panel.context_reasons_changed"), fits: (t: Translator) => t("chat.panel.context_reasons_fits"),
  no_savings: (t: Translator) => t("chat.panel.context_reasons_no_savings"), unavailable: (t: Translator) => t("chat.panel.context_reasons_unavailable"),
  failed: (t: Translator) => t("chat.panel.context_reasons_failed"), cancelled: (t: Translator) => t("chat.panel.context_reasons_cancelled"),
};

export type ContextProgress = {
  session_key: string; run_id: string | null; request_id: string; version: number | null;
  phase: keyof typeof phases; before_tokens: number | null; after_tokens: number | null;
  estimated: boolean; saved_tokens: number | null; reason: keyof typeof reasons | null; continued: boolean;
};

// Only one operation is displayed. Keep ordering across an interruption or a later request.
export type ContextState = {
  session: string; current: ContextProgress | null; run: string | null; seq: number; ended: boolean;
  version: number | null; receiptRequest: string | null; revokedRequests: readonly string[];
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
    if (next.phase !== "committed" && (!contextActive(prior) || (prior.phase === "running" && next.phase === "queued"))) return prior;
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
  const prior = previous ? acceptContextProgress(null, previous, key, run) : null;
  const next = acceptContextProgress(prior, frame, key, run);
  if (!next?.current || next === prior) return previous;
  return { run_id: run, seq: next.seq, event: { kind: "context_progress", progress: next.current } };
}

export function acceptContextProgress(
  previous: ContextState | null, frame: Frame, session: string, run: string | null, recovering = false,
): ContextState | null {
  if (previous && previous.session !== session) return previous;
  const seq = count(frame.seq);
  if (typeof run !== "string" || !run || frame.run_id !== run || (frame.session_key != null && frame.session_key !== session) ||
      frame.event?.kind !== "context_progress" || seq === null || (previous?.run === run && seq <= previous.seq)) return previous;
  const next = readProgress(frame.event.progress, session, run);
  if (!next || previous?.revokedRequests.includes(next.request_id)) return previous;
  const ended = previous?.run === run && previous.ended;
  if (ended && contextActive(next)) return previous;
  const version = previous?.version ?? null;
  if (next.version !== null && version !== null) {
    if (next.version < version) return previous;
    if (next.version === version && previous?.receiptRequest === next.request_id && previous.current?.version !== version) return previous;
  }
  const current = reduceContextProgress(previous?.current ?? null, next, session);
  const state = {
    session, current, run, seq, ended, version: current?.version ?? version,
    receiptRequest: current?.version != null ? current.request_id : previous?.receiptRequest ?? null,
    revokedRequests: previous?.revokedRequests ?? [],
  };
  return recovering ? interruptContextProgress(state) : state;
}

export function interruptContextProgress(state: ContextState | null): ContextState | null {
  return state && contextActive(state.current) ? { ...state, current: null } : state;
}

export function endContextProgress(state: ContextState | null): ContextState | null {
  const stopped = interruptContextProgress(state);
  return stopped && !stopped.ended ? { ...stopped, ended: true } : stopped;
}

export function restoreContextProgress(
  previous: ContextState | null, raw: unknown, session: string, atRead = previous,
): ContextState | null {
  if ((previous && previous.session !== session) || (atRead && atRead.session !== session)) return previous;
  const prior = previous?.current ?? null;
  // A run ending during the read doesn't change the identity of its terminal frame.
  const changed = prior !== (atRead?.current ?? null);
  if (raw === null) {
    if (!previous?.receiptRequest || changed) return previous;
    // Retain only request IDs, never the withdrawn usage or continuation flag.
    return {
      ...previous, current: prior?.phase === "committed" ? null : prior, receiptRequest: null,
      revokedRequests: [...previous.revokedRequests, previous.receiptRequest],
    };
  }
  const next = readProgress(raw, session, null);
  if (!next || next.version === null) return previous;
  const revoked = previous?.revokedRequests ?? [];
  if (revoked.includes(next.request_id) && !atRead?.revokedRequests.includes(next.request_id)) return previous;
  if (previous?.version != null) {
    if (previous.version > next.version) return previous;
    if (previous.version === next.version && prior && (prior.version !== null || previous.receiptRequest === next.request_id)) return previous;
  }
  // A receipt can correct its own failed request. An unrelated one must not
  // displace a newer frame or consume its version while this run is active.
  if (prior && prior.request_id !== next.request_id && (changed || (prior.version === null && !previous?.ended))) return previous;
  return {
    session, current: next, run: previous?.run ?? null, seq: previous?.seq ?? -1, ended: previous?.ended ?? false,
    version: next.version, receiptRequest: next.request_id, revokedRequests: revoked.filter((id) => id !== next.request_id),
  };
}

export function contextLabel(p: ContextProgress | null | undefined, t: Translator): string {
  if (!p) return "";
  if (p.continued) return t("chat.panel.context_continued");
  return phases[p.phase](t);
}

export function contextDetail(p: ContextProgress | null | undefined, t: Translator): string {
  if (!p) return "";
  const parts = [t("chat.panel.context_compaction", { phase: String(phases[p.phase](t)) })];
  if (p.reason && p.reason !== p.phase) parts.push(reasons[p.reason](t));
  if (p.phase === "committed") {
    if (p.before_tokens !== null && p.after_tokens !== null) {
      const args = { count: p.after_tokens, before: p.before_tokens.toLocaleString(t.locale()), after: p.after_tokens.toLocaleString(t.locale()) };
      parts.push(p.estimated ? t("chat.panel.context_estimated_fragment", args)
        : t("chat.panel.context_fragment", args));
    }
    if (p.saved_tokens !== null) {
      const saved = p.saved_tokens.toLocaleString(t.locale());
      parts.push(p.estimated ? t("chat.panel.context_estimated_savings", { saved, count: p.saved_tokens })
        : t("chat.panel.context_savings", { saved, count: p.saved_tokens }));
    }
    parts.push(p.continued ? t("chat.panel.context_resumed") : t("chat.panel.context_unconfirmed"));
  }
  return parts.join(" · ");
}

// A window is a live fact about one accepted request. It has no fold version
// and history recovery must never restore it or consume a receipt's cursor.
export type RequestWindow = { session: string; run: string; seq: number; omitted: [number, number][] };
export function acceptRequestWindow(previous: RequestWindow | null, frame: Frame, session: string | null, run: string | null): RequestWindow | null {
  const seq = count(frame.seq);
  if (!run || frame.run_id !== run || frame.event?.kind !== "context_progress" || seq === null ||
      (previous?.run === run && seq <= previous.seq)) return previous;
  const p = frame.event.progress as { phase?: unknown; run_id?: unknown; session_key?: unknown; omitted?: unknown } | null;
  if (p?.phase !== "window" || p.run_id !== run || typeof p.session_key !== "string" || !p.session_key ||
      (session !== null && p.session_key !== session) || (frame.session_key != null && frame.session_key !== p.session_key) ||
      (previous?.run === run && previous.session !== p.session_key)) return previous;
  const spans = p.omitted === undefined ? [] : p.omitted;
  if (!Array.isArray(spans)) return previous;
  const omitted: [number, number][] = [];
  let last = -1;
  for (const span of spans) {
    if (!Array.isArray(span) || span.length !== 2) return previous;
    const start = count(span[0]), end = count(span[1]);
    if (start === null || end === null || start <= last || end < start) return previous;
    omitted.push([start, end]);
    last = end;
  }
  return { session: p.session_key, run, seq, omitted };
}

export function windowDetail(window: RequestWindow | null, t: Translator): string {
  if (!window?.omitted.length) return "";
  const spans = window.omitted.map(([start, end]) => start === end ? `${start}` : `${start}–${end}`).join(t("chat.panel.context_separator"));
  return t("chat.panel.context_recover", { spans: String(spans) });
}
