import { signal } from "nsh";
import type { PanelEvent } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";

type Phase = "starting" | "queued" | "running" | "approval" | "complete" | "failed";
export type Submission = { session: string; text: string; key: string; accepted?: string };
export type RunRegistration = { run_id: string; phase: "queued" | "running" };
export type RunHistory = {
  active_run?: string | null; pending?: { run_id: string }[];
  run_observation?: { status?: string; markers?: { run_id: string; phase: string; outcome?: string }[] };
};
type Session = {
  runs: Map<string, Phase>; submission?: Submission; uncertain?: boolean;
  joined?: Map<string, string>; verifyReceipt?: boolean;
  pruned?: boolean; pendingReceipt?: { id: string; target: string; current: boolean };
};
const terminal = (phase?: Phase): phase is "complete" | "failed" => phase === "complete" || phase === "failed";

// Preserve both the original send and a later replay. Split a Core snapshot's
// worth of candidates between the two ends of a potentially long receipt gap.
function excessCandidates(ids: string[], pendingTarget?: string) {
  const edge = 32;
  const excess = ids.slice(edge, -edge);
  if (pendingTarget !== undefined && excess.includes(pendingTarget)) {
    // Keep all recent replay candidates. The known target replaces an early candidate.
    return ids.slice(edge - 1, -edge).filter(id => id !== pendingTarget);
  }
  return excess;
}

function tracks(state: Session, id: string) {
  return state.runs.has(id) || state.pendingReceipt?.target === id;
}

// Terminal entries are appended in finish order, independent of registration order.
function settleTerminals(state: Session): Session {
  const { runs, submission, pendingReceipt } = state;
  if (submission && pendingReceipt?.current && terminal(runs.get(pendingReceipt.target))) {
    submission.accepted = pendingReceipt.target;
    state = { runs, submission, verifyReceipt: state.verifyReceipt };
  }
  const finished = [...runs].filter(([, phase]) => terminal(phase)).map(([id]) => id);
  if (submission && !submission.accepted) {
    const targets = new Set(state.joined?.values());
    const ordinary = finished.filter(id => !targets.has(id));
    for (const id of excessCandidates(ordinary, pendingReceipt?.target)) {
      runs.delete(id);
      state.pruned = true;
    }
    return state;
  }
  const latest = finished.at(-1);
  for (const id of finished) if (id !== submission?.accepted && id !== latest) runs.delete(id);
  return state;
}

// Live runs and FIFO waiters share a session. Only the batch receipt binds a
// submission to a run, even when stream events arrive before the receipt.
export class TaskRuns {
  private sessions = new Map<string, Session>();
  private changed = signal(0);
  version(session: string) { return this.sessions.get(session) ?? null; }
  private put(session: string, state: Session) {
    this.sessions.set(session, state);
    this.changed.update(n => n + 1);
  }
  forget(session: string) {
    if (this.sessions.delete(session)) this.changed.update(n => n + 1);
  }
  active(session: string) {
    const state = this.version(session);
    return !!state && [...state.runs.values()].some(p => !terminal(p));
  }
  status(keys: string[]) {
    this.changed();
    const phases = keys.flatMap(key => {
      const state = this.version(key);
      if (!state) return [];
      const values = [...state.runs.values()];
      if (state.submission && !state.submission.accepted) values.push(state.uncertain ? "failed" : "starting");
      return values;
    });
    return (["approval", "starting", "running", "queued", "failed", "complete"] as Phase[]).find(p => phases.includes(p)) ?? "";
  }
  retry(keys: string[]) {
    this.changed();
    for (const key of keys) {
      const state = this.version(key), submission = state?.submission;
      if (submission && (state?.uncertain || (submission.accepted && state?.runs.get(submission.accepted) === "failed"))) return submission;
    }
  }
  begin(session: string, text: string, retry?: Submission) {
    const previous = retry ?? this.retry([session]);
    const state = this.version(session);
    if (previous && previous === state?.submission && !previous.accepted && previous.text === text) {
      // The key may have expired. Keep the old target as evidence until the replay returns its ID.
      const pendingReceipt = state.pendingReceipt && { ...state.pendingReceipt, current: false };
      this.put(session, { ...state, pendingReceipt, uncertain: false });
      return previous;
    }
    const submission: Submission = { session, text, key: newIdempotencyKey() };
    const runs = new Map(state?.runs);
    for (const [id, phase] of runs) if (terminal(phase)) runs.delete(id);
    this.put(session, { runs, submission });
    return submission;
  }
  uncertain(submission: Submission) {
    const state = this.version(submission.session);
    if (state?.submission === submission && !submission.accepted) this.put(submission.session, { ...state, uncertain: true });
  }
  ack(submission: Submission, id: string, replay = false) {
    const state = this.version(submission.session);
    if (state?.submission !== submission || submission.accepted) return;
    const previous = state.pendingReceipt;
    const target = previous?.id === id ? previous.target : state.joined?.get(id) ?? id;
    // After eviction an unknown receipt may be a joined alias. Never create a
    // synthetic running entry that a markerless snapshot could silently drop.
    if (state.pruned && !terminal(state.runs.get(target))) {
      const pendingReceipt = { id, target, current: true };
      const runs = new Map(state.runs);
      if (previous && terminal(runs.get(previous.target)) && !new Set(state.joined?.values()).has(previous.target)) {
        runs.delete(previous.target);
      }
      this.put(submission.session, { ...state, runs, pendingReceipt, uncertain: true, verifyReceipt: true });
      return;
    }
    submission.accepted = target;
    const runs = new Map(state.runs);
    if (!runs.has(target)) runs.set(target, "running");
    this.put(submission.session, settleTerminals({ runs, submission, verifyReceipt: replay }));
  }
  restore(session: string, id: string, phase: Phase, version = this.version(session)) {
    if (!id || this.version(session) !== version) return;
    const before = version?.runs.get(id);
    if (before === phase || terminal(before) || (before === "approval" && !terminal(phase))) return;
    const runs = new Map(version?.runs);
    runs.set(id, phase);
    this.put(session, { ...version, runs });
  }
  reconcile(session: string, history: RunHistory, approval: boolean, version: Session | null, registration?: RunRegistration) {
    if (this.version(session) !== version) return;
    const runs = new Map<string, Phase>();
    for (const [id, phase] of version?.runs ?? []) {
      if (terminal(phase)) runs.set(id, phase);
    }
    // Partial history must not promote an old terminal over a newer live one.
    const latest = [...runs.keys()].at(-1);
    for (const marker of history.run_observation?.markers ?? []) {
      const id = marker.run_id;
      if (marker.phase !== "finished" || !version || !tracks(version, id)) continue;
      const previous = version.runs.get(id);
      if (terminal(previous) && id !== latest) continue;
      runs.delete(id);
      runs.set(id, terminal(previous) ? previous : marker.outcome === "completed" ? "complete" : "failed");
    }
    const next = settleTerminals({ ...version, runs, verifyReceipt: false });
    for (const { run_id } of history.pending ?? []) if (!runs.has(run_id)) runs.set(run_id, "queued");
    const active = history.active_run;
    if (active && !terminal(runs.get(active))) {
      const phase = registration?.run_id === active ? registration.phase : "running";
      runs.set(active, approval ? "approval" : phase);
    }
    this.put(session, next);
  }
  eventSession(event: { session_key?: string; run_id?: string } | undefined) {
    const id = event?.run_id;
    return event?.session_key || (id && [...this.sessions].find(([, state]) => tracks(state, id))?.[0]);
  }
  receive({ topic, data }: PanelEvent) {
    const event = data as { session_key?: string; run_id?: string; joined_run_id?: string; summary?: { terminate_reason?: string } };
    const id = event?.run_id;
    const session = this.eventSession(event);
    if (!session) return;
    const state = this.version(session);
    if (id && (topic === "stream.run_accepted" || topic === "stream.run_queued")) {
      this.restore(session, id, topic.endsWith("queued") ? "queued" : "running");
      return;
    }
    const runs = new Map(state?.runs);
    if (id && topic === "stream.run_joined" && event.joined_run_id) {
      const target = event.joined_run_id;
      runs.delete(id);
      if (!runs.has(target)) runs.set(target, "running");
      const submission = state?.submission;
      if (submission?.accepted === id) submission.accepted = target;
      const joined = submission && !submission.accepted ? new Map(state?.joined).set(id, target) : undefined;
      const next = { ...state, runs, joined };
      if (joined) {
        if (next.pendingReceipt?.target === id) next.pendingReceipt = { ...next.pendingReceipt, target };
        for (const alias of excessCandidates([...joined.keys()])) {
          joined.delete(alias);
          next.pruned = true;
        }
      }
      this.put(session, joined ? settleTerminals(next) : next);
    } else if (id && state && tracks(state, id) && (topic === "stream.run_complete" || topic === "stream.run_error")) {
      const failed = topic.endsWith("error") || event.summary?.terminate_reason === "failed";
      const before = runs.get(id);
      if (terminal(before) && (!failed || before === "failed")) return;
      if (!terminal(before)) runs.delete(id);
      runs.set(id, failed ? "failed" : "complete");
      this.put(session, settleTerminals({ ...state, runs }));
    } else if (topic === "approval.requested" || topic === "approval.resolved" || topic === "approval.expired") {
      for (const [run, phase] of runs) if ((phase === "running" || phase === "approval") && (!id || id === run)) {
        runs.set(run, topic === "approval.requested" ? "approval" : "running");
      }
      this.put(session, { ...state, runs });
    }
  }
}
