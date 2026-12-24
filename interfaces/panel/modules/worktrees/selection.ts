import type { MessageRef, Translator } from "../../i18n";

export type ViewToken = {
  connection: object; subject: string; project: string; tree: string; generation: number;
};

export function isCurrent(request: ViewToken, active: ViewToken): boolean {
  return request.connection === active.connection && request.subject === active.subject &&
    request.project === active.project && request.tree === active.tree && request.generation === active.generation;
}

export function retryDelay(error: unknown): number {
  const rpc = error as { code?: number; data?: { retry_after_ms?: number } } | null;
  if (rpc?.code !== -32002) return 0;
  const ms = rpc.data?.retry_after_ms;
  return ms && Number.isFinite(ms) && ms > 0 ? ms : 60000;
}

export function retryMessage(delay: number): MessageRef {
  return { key: "worktrees.panel.rate_limited", args: { seconds: String(Math.ceil(delay / 1000)) } };
}

export type Task = {
  id: string; revision: number; title: string; state: string; path: string; branch: string; diagnostic?: string;
};
export type Snapshot = Task & {
  project_id: string; creator_id: string; base_ref: string; base_commit: string; merge_target?: string;
  resources: { kind: string; id: string }[];
};
export const sessions = (tree: Snapshot) => tree.resources.filter(r => r.kind === "session").map(r => r.id);

export function statusLabel(status: string, t: Translator): string {
  switch (status) {
    case "creating": return t("worktrees.panel.creating");
    case "ready": return t("worktrees.panel.ready");
    case "archived": return t("worktrees.panel.archived");
    case "removing": return t("worktrees.panel.removing");
    case "needs_attention": return t("worktrees.panel.needs_attention");
    case "starting": return t("worktrees.panel.starting");
    case "queued": return t("worktrees.panel.queued");
    case "running": return t("worktrees.panel.running");
    case "approval": return t("worktrees.panel.approval");
    case "failed": return t("worktrees.panel.failed");
    case "complete": return t("worktrees.panel.complete");
    default: return status;
  }
}
