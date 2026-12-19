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

export function formatTeamTaskTimestamp(millis: number | undefined, chinese: boolean): string | undefined {
  return millis === undefined ? undefined : new Date(millis).toLocaleString(chinese ? "zh-CN" : "en-US");
}

export function formatTeamTaskTime(value: unknown, chinese: boolean): string | undefined {
  return formatTeamTaskTimestamp(teamTaskTimestamp(value), chinese);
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
  ["pending", "Pending", "待处理", "bg-muted-foreground"],
  ["blocked", "Blocked", "受阻", "bg-amber-500"],
  ["in_progress", "In progress", "进行中", "bg-primary"],
  ["waiting_review", "Waiting review", "等待审核", "bg-primary"],
  ["paused", "Paused", "已暂停", "bg-amber-500"],
  ["completed", "Completed", "已完成", "bg-emerald-500"],
  ["skipped", "Skipped", "已跳过", "bg-muted-foreground"],
  ["failed", "Failed", "失败", "bg-destructive"],
  ["cancelled", "Cancelled", "已取消", "bg-muted-foreground"],
] as const;

export type BoardColumn = typeof BOARD_COLUMNS[number][0];
export const taskColumn = (status: string) => status === "unsatisfiable" ? "blocked" : status;

export function taskStatusLabel(status: string, chinese: boolean) {
  if (status === "unsatisfiable") return chinese ? "依赖无法满足" : "Unsatisfiable";
  const column = BOARD_COLUMNS.find(([key]) => key === status);
  return column ? column[chinese ? 2 : 1] : status.replaceAll("_", " ");
}

export function taskStatusColor(status: string) {
  return BOARD_COLUMNS.find(([key]) => key === taskColumn(status))?.[3] ?? "bg-muted-foreground";
}

const UPDATE = "teams.update_task";
export const TASK_ACTIONS = {
  start: { en: "Start task", zh: "开始任务", method: UPDATE, target: "in_progress", confirm: false },
  complete: { en: "Complete task", zh: "完成任务", method: UPDATE, target: "completed", confirm: true },
  fail: { en: "Fail task", zh: "标记失败", method: UPDATE, target: "failed", confirm: true },
  cancel: { en: "Cancel task", zh: "取消任务", method: UPDATE, target: "cancelled", confirm: true },
  pause: { en: "Pause task", zh: "暂停任务", method: "teams.task.pause", target: "paused", confirm: false },
  resume: { en: "Resume task", zh: "恢复任务", method: "teams.task.resume", target: "pending", confirm: false },
  retry: { en: "Retry task", zh: "重试任务", method: "teams.task.retry", target: "pending", confirm: false },
  skip: { en: "Skip task", zh: "跳过任务", method: "teams.task.skip", target: "skipped", confirm: true },
  approve: { en: "Approve task", zh: "批准任务", method: "teams.workflow.approve_step", target: "completed", confirm: true },
  reject: { en: "Reject task", zh: "拒绝任务", method: "teams.workflow.reject_step", target: "failed", confirm: true },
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
