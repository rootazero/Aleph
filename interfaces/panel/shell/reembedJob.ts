import { signal } from "nsh";
import { HOST_UNAVAILABLE, RpcError, type PanelEvent, type PanelSdk } from "./sdk";

export type ReembedProgress = { phase?: string; total?: number; completed?: number; failed?: number };
type ReembedOutcome = { facts_updated?: number; facts_total?: number; facts_skipped?: number; cancelled?: boolean; errors?: string[]; error?: string };
type ReembedFrame = { task_id: string } & ReembedProgress & ReembedOutcome;
type ReembedSnapshot =
  | { status: "idle" | "not_found" }
  | { status: "running"; task_id: string; progress?: ReembedProgress; cancelling: boolean }
  | { status: "finished"; task_id: string; outcome: ReembedOutcome };
type Job =
  | { kind: "running"; id: string; progress?: ReembedProgress; stale?: boolean; cancelling?: boolean; cancelFailed?: boolean }
  | { kind: "finished"; id: string; outcome: ReembedOutcome }
  | { kind: "unconfirmed"; id: string }
  | { kind: "start-failed" | "start-unknown"; detail?: string };
type Observation = { frame: ReembedFrame; terminal: boolean };

function processed(progress: ReembedProgress) {
  return (progress.completed ?? 0) + (progress.failed ?? 0);
}

function includesProgress(frame: ReembedProgress, previous: ReembedProgress) {
  const completed = processed(frame);
  const previousCompleted = processed(previous);
  return completed > previousCompleted || (completed === previousCompleted && (frame.total ?? 0) >= (previous.total ?? 0));
}

function retainEvent(events: Map<string, Observation>, frame: ReembedFrame, terminal: boolean) {
  const previous = events.get(frame.task_id);
  if (events.size >= 16 && !previous) return;
  if (terminal || (!previous?.terminal && (!previous || includesProgress(frame, previous.frame)))) {
    events.set(frame.task_id, { frame, terminal });
  }
}

export function createReembedJob() {
  const job = signal<Job | null>(null);
  const pending = signal<"start" | "cancel" | null>(null);
  const checking = signal(false);
  const canCancel = signal(false);
  const statusUnavailable = signal(false);
  let operation: object | null = null;
  let statusRead: Map<string, Observation> | null = null;
  let reconciledGeneration: number | null = null;
  const early = new Map<string, Observation>();

  function completeOperation() {
    operation = null;
    early.clear();
    pending.set(null);
  }

  function apply(frame: ReembedFrame, terminal: boolean) {
    const current = job();
    if (current?.kind !== "running" || current.id !== frame.task_id) return;
    if (!terminal && current.progress && !includesProgress(frame, current.progress)) return;
    job.set(terminal ? { kind: "finished", id: frame.task_id, outcome: frame }
      : { ...current, progress: frame, stale: false });
  }

  function receive(event: PanelEvent) {
    const terminal = event.topic === "memory.reembed.completed";
    if (!terminal && event.topic !== "memory.reembed.progress") return;
    const frame = event.data as ReembedFrame | null;
    if (typeof frame?.task_id !== "string" || !frame.task_id) return;
    if (pending() === "start") {
      retainEvent(early, frame, terminal);
      return;
    }
    if (statusRead) retainEvent(statusRead, frame, terminal);
    apply(frame, terminal);
  }

  async function reconcile(sdk: PanelSdk, scope: "tracked" | "current" = "tracked") {
    if (!sdk.active() || pending() || statusRead || (scope === "tracked" && reconciledGeneration === sdk.generation)) return;
    const before = job();
    const trackedId = scope === "tracked" && before && "id" in before ? before.id : undefined;
    const events = new Map<string, Observation>();
    statusRead = events;
    checking.set(true);
    statusUnavailable.set(false);
    try {
      const receipt = await sdk.invokeOnConnection("memory.reembed.status", trackedId ? { task_id: trackedId } : {}) as ReembedSnapshot | null;
      if (statusRead !== events) return;
      if (!receipt) throw new Error("Missing migration status");
      if (receipt.status === "running" || receipt.status === "finished") {
        if (typeof receipt.task_id !== "string" || !receipt.task_id || (trackedId && receipt.task_id !== trackedId)) {
          throw new Error("Invalid migration task ID");
        }
        if (receipt.status === "finished" && (!receipt.outcome || typeof receipt.outcome !== "object")) {
          throw new Error("Missing migration outcome");
        }
      } else if (receipt.status !== "idle" && receipt.status !== "not_found") {
        throw new Error("Invalid migration status");
      }
      canCancel.set(true);
      reconciledGeneration = sdk.generation;
      if (receipt.status === "running" || receipt.status === "finished") {
        const observed = events.get(receipt.task_id);
        if (receipt.status === "finished") {
          job.set({ kind: "finished", id: receipt.task_id, outcome: receipt.outcome });
        } else {
          job.set({ kind: "running", id: receipt.task_id, progress: receipt.progress, cancelling: receipt.cancelling });
          if (observed) apply(observed.frame, observed.terminal);
        }
      } else if (job() === before) {
        if (trackedId && before?.kind !== "finished") {
          job.set({ kind: "unconfirmed", id: trackedId });
        } else if (!trackedId) {
          job.set(null);
        }
      }
    } catch (error) {
      if (statusRead === events) {
        if (scope === "current") statusUnavailable.set(true);
        if (error instanceof RpcError && error.code === -32601) {
          canCancel.set(false);
          reconciledGeneration = sdk.generation;
        }
      }
    } finally {
      if (statusRead === events) {
        statusRead = null;
        checking.set(false);
      }
    }
  }

  async function start(sdk: PanelSdk, expectedProviderId: string) {
    const current = job();
    if (pending() || checking() || current?.kind === "running" || current?.kind === "unconfirmed" || current?.kind === "start-unknown" || !sdk.active()) return;
    const attempt = {};
    operation = attempt;
    job.set(null);
    pending.set("start");
    try {
      // A route change disposes its SDK. The receipt still belongs to the same connection.
      const receipt = await sdk.invokeOnConnection("memory.reembed", { expected_provider_id: expectedProviderId }) as { status?: string; task_id?: string } | null;
      if (operation !== attempt) return;
      if (receipt?.status !== "started" || typeof receipt.task_id !== "string" || !receipt.task_id) {
        job.set({ kind: "start-unknown" });
        return;
      }
      const observed = early.get(receipt.task_id);
      job.set({ kind: "running", id: receipt.task_id });
      if (observed) apply(observed.frame, observed.terminal);
    } catch (error) {
      if (operation !== attempt) return;
      if (error instanceof RpcError && error.code !== HOST_UNAVAILABLE) {
        job.set({ kind: "start-failed", detail: error.message });
      } else {
        job.set({ kind: "start-unknown" });
      }
    } finally {
      if (operation === attempt) {
        completeOperation();
        const latest = job();
        if (latest?.kind === "running" || latest?.kind === "start-unknown") void reconcile(sdk);
      }
    }
  }

  async function cancel(sdk: PanelSdk) {
    const current = job();
    if (current?.kind !== "running" || current.stale || current.cancelling || pending() || checking() || !canCancel() || !sdk.active()) return;
    const attempt = {};
    operation = attempt;
    pending.set("cancel");
    let cancelled = false;
    try {
      const receipt = await sdk.invokeOnConnection("memory.reembed.cancel", { task_id: current.id }) as { status?: string } | null;
      cancelled = receipt?.status === "cancelled";
    } catch {
      // The connected receipt is required before showing a pending cancellation.
    } finally {
      if (operation === attempt) {
        const latest = job();
        if (latest?.kind === "running" && latest.id === current.id) {
          job.set({ ...latest, cancelling: cancelled, cancelFailed: !cancelled });
        }
        completeOperation();
      }
    }
  }

  function interrupt() {
    const current = job();
    if (current?.kind === "running") job.set({ ...current, stale: true });
    if (pending() === "start") job.set({ kind: "start-unknown" });
    statusRead = null;
    reconciledGeneration = null;
    checking.set(false);
    canCancel.set(false);
    statusUnavailable.set(false);
    completeOperation();
  }

  function clear() {
    interrupt();
    job.set(null);
  }

  return { job, pending, checking, canCancel, statusUnavailable, receive, reconcile, start, cancel, interrupt, clear };
}

export type ReembedJob = ReturnType<typeof createReembedJob>;
