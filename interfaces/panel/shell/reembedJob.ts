import { signal } from "nsh";
import { HOST_UNAVAILABLE, RpcError, type PanelEvent, type PanelSdk } from "./sdk";

export type ReembedProgress = { phase?: string; total?: number; completed?: number; failed?: number };
type ReembedOutcome = {
  facts_updated?: number;
  facts_total?: number;
  facts_skipped?: number;
  cancelled?: boolean;
  errors?: string[];
  error?: string;
};
type ReembedFrame = { task_id: string } & ReembedProgress & ReembedOutcome;
type Job =
  | { kind: "running"; id: string; progress?: ReembedProgress; stale?: boolean; cancelling?: boolean; cancelFailed?: boolean }
  | { kind: "finished"; outcome: ReembedOutcome }
  | { kind: "start-failed" | "start-unknown"; detail?: string };

export function createReembedJob() {
  const job = signal<Job | null>(null);
  const pending = signal<"start" | "cancel" | null>(null);
  let operation: object | null = null;
  const early = new Map<string, { frame: ReembedFrame; terminal: boolean }>();

  function completeOperation() {
    operation = null;
    early.clear();
    pending.set(null);
  }

  function apply(frame: ReembedFrame, terminal: boolean) {
    const current = job();
    if (current?.kind !== "running" || current.id !== frame.task_id) return;
    job.set(terminal ? { kind: "finished", outcome: frame }
      : { ...current, progress: frame, stale: false });
  }

  function receive(event: PanelEvent) {
    const terminal = event.topic === "memory.reembed.completed";
    if (!terminal && event.topic !== "memory.reembed.progress") return;
    const frame = event.data as ReembedFrame | null;
    if (typeof frame?.task_id !== "string" || !frame.task_id) return;
    if (pending() === "start") {
      if (early.size >= 16 && !early.has(frame.task_id)) return;
      if (terminal || !early.get(frame.task_id)?.terminal) early.set(frame.task_id, { frame, terminal });
      return;
    }
    apply(frame, terminal);
  }

  async function start(sdk: PanelSdk, expectedProviderId: string) {
    const current = job();
    if (pending() || current?.kind === "running" || current?.kind === "start-unknown" || !sdk.active()) return;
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
      if (operation === attempt) completeOperation();
    }
  }

  async function cancel(sdk: PanelSdk) {
    const current = job();
    if (current?.kind !== "running" || current.stale || current.cancelling || pending() || !sdk.active()) return;
    const attempt = {};
    operation = attempt;
    pending.set("cancel");
    let cancelled = false;
    try {
      const receipt = await sdk.invokeOnConnection("memory.reembed.cancel") as { status?: string } | null;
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
    completeOperation();
  }

  function clear() {
    completeOperation();
    job.set(null);
  }

  return { job, pending, receive, start, cancel, interrupt, clear };
}

export type ReembedJob = ReturnType<typeof createReembedJob>;
