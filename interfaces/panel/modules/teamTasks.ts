import type { Translator } from "../i18n";
import type { PanelSdk } from "../shell/sdk";

export type TeamTask = {
  run_id?: string;
  step_id?: string;
  result?: string;
  id: string;
  subject: string;
  status: string;
  description?: string;
  owner?: string | null;
  priority?: string;
  dependency_count?: number;
  dependencies?: string[];
  dispatcher_managed?: boolean;
  require_grounding?: boolean;
  completed_at?: number;
  started_at?: number;
  created_at?: number;
  metadata?: { managed_by?: string; require_grounding?: boolean };
};

export type TeamTaskJournal = {
  task_id: string;
  agent_id: string;
  summary: string;
  decisions: string[];
  artifacts_ref: string[];
  next_steps: string[];
  confidence: number | null;
  created_at?: number;
};

export function teamTaskTimestamp(value: unknown): number | undefined {
  const millis = typeof value === "number" && Number.isSafeInteger(value) && value >= 0
    ? value * 1000 : typeof value === "string" ? Date.parse(value) : NaN;
  return Number.isFinite(millis) && Math.abs(millis) <= 8_640_000_000_000_000 ? millis : undefined;
}

export function formatTeamTaskTimestamp(millis: number | undefined, t: Translator): string | undefined {
  return millis === undefined ? undefined : new Date(millis).toLocaleString(t("teams.panel.task_en_us"));
}

export function formatTeamTaskTime(value: unknown, t: Translator): string | undefined {
  return formatTeamTaskTimestamp(teamTaskTimestamp(value), t);
}

function taskAttention(status: string) {
  switch (status) {
    case "waiting_review": return 0;
    case "in_progress": return 1;
    case "completed": case "failed": case "cancelled": case "skipped": case "unsatisfiable": return 3;
    default: return 2;
  }
}

export function mostSalientTask(tasks: TeamTask[]) {
  const time = (task: TeamTask) => task.completed_at ?? task.started_at ?? task.created_at ?? 0;
  return tasks.reduce<TeamTask | null>((best, task) => {
    if (!best) return task;
    const order = taskAttention(task.status) - taskAttention(best.status) || time(best) - time(task) || task.id.localeCompare(best.id);
    return order < 0 ? task : best;
  }, null);
}

export const BOARD_COLUMNS = [
  ["pending", (t: Translator) => t("teams.panel.status_pending"), "bg-muted-foreground"],
  ["blocked", (t: Translator) => t("teams.panel.status_blocked"), "bg-amber-500"],
  ["in_progress", (t: Translator) => t("teams.panel.status_in_progress"), "bg-primary"],
  ["waiting_review", (t: Translator) => t("teams.panel.status_waiting_review"), "bg-primary"],
  ["paused", (t: Translator) => t("teams.panel.status_paused"), "bg-amber-500"],
  ["completed", (t: Translator) => t("teams.panel.status_completed"), "bg-emerald-500"],
  ["skipped", (t: Translator) => t("teams.panel.status_skipped"), "bg-muted-foreground"],
  ["failed", (t: Translator) => t("teams.panel.status_failed"), "bg-destructive"],
  ["cancelled", (t: Translator) => t("teams.panel.status_cancelled"), "bg-muted-foreground"],
] as const;

export type BoardColumn = typeof BOARD_COLUMNS[number][0];
export const taskColumn = (status: string) => status === "unsatisfiable" ? "blocked" : status;

export function taskStatusLabel(status: string, t: Translator) {
  if (status === "unsatisfiable") return t("teams.panel.task_unsatisfiable");
  const column = BOARD_COLUMNS.find(([key]) => key === status);
  return column ? column[1](t) : status.replaceAll("_", " ");
}

export function taskStatusColor(status: string) {
  return BOARD_COLUMNS.find(([key]) => key === taskColumn(status))?.[2] ?? "bg-muted-foreground";
}

const UPDATE = "teams.update_task";
export const TASK_ACTIONS = {
  start: { label: (t: Translator) => t("teams.panel.action_start"), method: UPDATE, target: "in_progress", confirm: false },
  complete: { label: (t: Translator) => t("teams.panel.action_complete"), method: UPDATE, target: "completed", confirm: true },
  fail: { label: (t: Translator) => t("teams.panel.action_fail"), method: UPDATE, target: "failed", confirm: true },
  cancel: { label: (t: Translator) => t("teams.panel.action_cancel"), method: UPDATE, target: "cancelled", confirm: true },
  pause: { label: (t: Translator) => t("teams.panel.action_pause"), method: "teams.task.pause", target: "paused", confirm: false },
  resume: { label: (t: Translator) => t("teams.panel.action_resume"), method: "teams.task.resume", target: "pending", confirm: false },
  retry: { label: (t: Translator) => t("teams.panel.action_retry"), method: "teams.task.retry", target: "pending", confirm: false },
  skip: { label: (t: Translator) => t("teams.panel.action_skip"), method: "teams.task.skip", target: "skipped", confirm: true },
  approve: { label: (t: Translator) => t("teams.panel.action_approve"), method: "teams.workflow.approve_step", target: "completed", confirm: true },
  reject: { label: (t: Translator) => t("teams.panel.action_reject"), method: "teams.workflow.reject_step", target: "failed", confirm: true },
} as const;

export type TaskAction = keyof typeof TASK_ACTIONS;
const allowed: Record<string, readonly TaskAction[]> = {
  pending: ["start", "pause", "skip", "cancel"],
  blocked: ["pause", "skip", "cancel"],
  unsatisfiable: ["pause", "skip", "cancel"],
  in_progress: ["complete", "fail", "pause", "cancel"],
  waiting_review: ["approve", "reject", "skip", "cancel"],
  paused: ["resume", "cancel"],
  failed: ["retry"],
};
const primary: Partial<Record<string, readonly TaskAction[]>> = {
  pending: ["start"], in_progress: ["complete"], waiting_review: ["approve", "reject"], paused: ["resume"], failed: ["retry"],
};
export const dispatcherManaged = (task: TeamTask) => task.dispatcher_managed ?? task.metadata?.managed_by === "dispatcher";
export const needsGrounding = (task: TeamTask) => task.require_grounding ?? task.metadata?.require_grounding === true;
export const taskActions = (task: TeamTask) => (allowed[task.status] ?? []).filter((action) => action !== "start" || !dispatcherManaged(task));
export const primaryTaskActions = (task: TeamTask) => taskActions(task).filter((action) => primary[task.status]?.includes(action));

export type ReviewGrounding = { kind: string; source: string; value: string };
export async function performTaskAction(sdk: PanelSdk, taskId: string, action: TaskAction, key: string, comment: string, grounding?: ReviewGrounding) {
  const entry = TASK_ACTIONS[action];
  const reply = await sdk.invoke(entry.method, {
    task_id: taskId, idempotency_key: key,
    ...(entry.method === UPDATE ? { status: entry.target } : {}),
    ...((action === "approve" || action === "reject") && comment ? { comment } : {}),
    ...(action === "approve" && grounding ? { grounding } : {}),
  }) as { status?: string; task?: { id: string; status: string } };
  const status = entry.method === UPDATE && reply?.task?.id === taskId ? reply.task.status : reply?.status;
  if (status !== entry.target && !(action === "resume" && status === "waiting_review")) {
    throw new Error("Invalid task status response.");
  }
}

export function createTeamTaskReader(sdk: PanelSdk) {
  type Read = { request: Promise<TeamTask[]>; done: boolean; stale: boolean };
  const reads = new Map<string, Read>();
  const invalidate = (teamId: string) => {
    const entry = reads.get(teamId);
    if (!entry) return;
    if (entry.done) reads.delete(teamId);
    else entry.stale = true;
  };
  const read = (teamId: string): Promise<TeamTask[]> => {
    const existing = reads.get(teamId);
    if (existing) return existing.request;
    const entry: Read = { request: Promise.resolve().then(fetchLatest), done: false, stale: false };
    reads.set(teamId, entry);
    return entry.request;

    async function fetchLatest() {
      try {
        for (;;) {
          const reply = await sdk.invoke("teams.list_tasks", { team_id: teamId }) as { tasks?: TeamTask[] };
          if (entry.stale) {
            entry.stale = false;
            continue;
          }
          if (!Array.isArray(reply?.tasks) || reply.tasks.some((task) => !task || typeof task.id !== "string" ||
              typeof task.subject !== "string" || typeof task.status !== "string" || (task.dependencies !== undefined &&
              (!Array.isArray(task.dependencies) || task.dependencies.some((id) => typeof id !== "string"))))) {
            throw new Error("Invalid task list.");
          }
          entry.done = true;
          return reply.tasks;
        }
      } catch (error) {
        reads.delete(teamId);
        throw error;
      }
    }
  };
  return { read, invalidate };
}
