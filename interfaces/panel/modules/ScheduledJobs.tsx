import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { NavigationRow } from "../shell/PanelChrome";
import { PANEL_CONTROL } from "../shell/panelLook";
import { type PanelSdk, RpcError } from "../shell/sdk";
import { ScheduledJobEditor, type ScheduledJobDraft } from "./ScheduledJobEditor";
import { ScheduledTaskWorkspace } from "./ScheduledTaskWorkspace";
import { taskDeliveryLabel, taskTriggerLabel } from "./scheduledTaskLabels";
import { watchScheduledChanges } from "./watchScheduledChanges";

export type Schedule =
  | { kind: "cron"; expr: string; tz?: string | null; stagger_ms?: number | null }
  | { kind: "every"; every_ms: number; anchor_ms?: number | null }
  | { kind: "at"; at: number; delete_after_run?: boolean };

export type Job = {
  id: string;
  name: string;
  agent_id: string;
  source_channel_id?: string | null;
  enabled: boolean;
  parked: boolean;
  schedule_kind: Schedule | null;
  timezone?: string | null;
  prompt: string;
  session_target: string;
  tags?: string[];
  next_run_at?: number | null;
  last_run_at?: number | null;
  last_run_status?: string | null;
  last_error?: string | null;
  running_at_ms?: number | null;
  consecutive_errors?: number | null;
  last_delivery_status?: string | null;
  failure_alert?: FailureAlert | null;
};

export type FailureAlertTarget =
  | { kind: "Gateway"; channel: string; chat_id: string; format?: string | null }
  | { kind: "Webhook"; url: string; method?: string | null; headers?: Record<string, string> | null }
  | { kind: "Memory"; tags?: string[]; importance?: number | null };

export type FailureAlert = {
  after: number;
  cooldown_ms: number;
  target: FailureAlertTarget;
};

type JobChange = { kind: "toggle"; enabled: boolean } | { kind: "run" } | { kind: "delete" };

const JOB_PRESETS: { label: string; chinese: string; prompt: string; promptZh: string; schedule: Schedule }[] = [
  { label: "Daily 9 AM digest", chinese: "每天上午 9 点摘要", schedule: { kind: "cron", expr: "0 0 9 * * *" },
    prompt: "Summarize my emails, calendar, and tasks for today.", promptZh: "汇总我今天的邮件、日程和任务。" },
  { label: "Hourly health check", chinese: "每小时健康检查", schedule: { kind: "every", every_ms: 3_600_000 },
    prompt: "Check system health and notify on anything unusual.", promptZh: "检查系统健康状况，有异常时通知我。" },
  { label: "Weekly Monday review", chinese: "每周一复盘", schedule: { kind: "cron", expr: "0 0 10 * * MON" },
    prompt: "Review last week's progress and plan this week's priorities.", promptZh: "回顾上周进展，并列出本周的优先事项。" },
  { label: "Every 5 minutes monitor", chinese: "每五分钟监控", schedule: { kind: "every", every_ms: 300_000 },
    prompt: "Run a lightweight check and alert me only on changes.", promptZh: "执行轻量检查，只在出现变化时提醒我。" },
];

export type ScheduledRun = {
  id: string;
  status: string;
  started_at: number;
  ended_at?: number | null;
  trigger_source?: string | null;
  error_reason?: string | null;
  duration_ms?: number | null;
  delivery_status?: string | null;
  error?: string | null;
};

function dateLabel(value: number): string {
  return new Date(value).toLocaleString();
}

export function runMarker(status: string): { symbol: string; color: string; background: string; english: string; chinese: string } {
  switch (status.toLowerCase()) {
    case "success": case "ok": case "completed":
      return { symbol: "✓", color: "text-primary", background: "bg-primary", english: "Succeeded", chinese: "成功" };
    case "failed": case "error":
      return { symbol: "×", color: "text-destructive", background: "bg-destructive", english: "Failed", chinese: "失败" };
    case "timeout": case "timed_out":
      return { symbol: "!", color: "text-destructive", background: "bg-destructive", english: "Timed out", chinese: "超时" };
    case "running":
      return { symbol: "◐", color: "text-foreground", background: "bg-foreground", english: "Running", chinese: "运行中" };
    case "skipped": case "missed":
      return { symbol: "–", color: "text-muted-foreground", background: "bg-muted-foreground", english: "Skipped", chinese: "已跳过" };
    default:
      return { symbol: "?", color: "text-muted-foreground", background: "bg-muted-foreground", english: status, chinese: status };
  }
}

function RunTimeline(props: { runs: ScheduledRun[] }) {
  return <View class="flex-row flex-wrap gap-1" accessibilityLabel="Recent run timeline">
    <Each of={props.runs.slice(0, 12).reverse()} key={(run) => run.id}>{(run) => <View class="rounded border border-border px-2 py-1">
      <Text class={runMarker(run().status).color} accessibilityLabel={`${dateLabel(run().started_at)} · ${run().status}`}>
        {runMarker(run().status).symbol}
      </Text>
    </View>}</Each>
  </View>;
}

function scheduleLabel(value: Schedule | null, chinese = false, timezone?: string | null): string {
  if (value?.kind === "cron") return `${value.expr} · ${timezone || value.tz || "UTC"}`;
  if (value?.kind === "every") return chinese ? `每 ${value.every_ms / 1000} 秒` : `Every ${value.every_ms / 1000} seconds`;
  if (value?.kind === "at") return `${chinese ? "一次性" : "Once"} · ${dateLabel(value.at)}`;
  return chinese ? "无法读取计划" : "Schedule unavailable";
}

export async function readScheduledJobs(sdk: PanelSdk): Promise<Job[]> {
  const result = await sdk.invoke("cron.list") as { jobs?: Job[] } | null;
  if (!Array.isArray(result?.jobs)) throw new Error("Missing scheduled job inventory");
  return result.jobs;
}

export async function readScheduledRuns(sdk: PanelSdk, jobId: string, limit = 20): Promise<ScheduledRun[]> {
  const result = await sdk.invoke("cron.runs", { job_id: jobId, limit }) as { runs?: ScheduledRun[] } | null;
  if (!Array.isArray(result?.runs)) throw new Error("Missing scheduled job history");
  return result.runs;
}

export function scheduledJobError(error: unknown, fallback: string, chinese = false): string {
  if (error instanceof RpcError && error.code === -32000) return chinese ? "计划任务需要管理员权限。" : "Scheduled jobs require administrator permission.";
  if (error instanceof RpcError && error.code === -32601) return chinese ? "此 Gateway 不支持计划任务。" : "Scheduled jobs are unavailable on this Gateway.";
  return fallback;
}

export function ScheduledJobs(props: { sdk: PanelSdk; initialAgentId?: () => string | null; chinese?: () => boolean }) {
  const { sdk } = props;
  const chinese = () => props.chinese?.() ?? false;
  const t = (english: string, zh: string) => chinese() ? zh : english;
  const now = signal(Date.now());
  const clock = setInterval(() => now.set(Date.now()), 1000);
  cleanup(() => clearInterval(clock));
  const jobStatus = (job: Job) => job.parked ? t("Parked", "已停驻") : job.running_at_ms != null ? t("Running", "运行中")
    : job.enabled ? t("Enabled", "已启用") : t("Disabled", "已停用");
  const overdue = (job: Job) => job.enabled && !job.parked && job.running_at_ms == null && job.next_run_at != null && job.next_run_at > 0 && job.next_run_at < now();
  const runStatus = (status: string) => chinese() ? runMarker(status).chinese : runMarker(status).english;
  const jobs = signal<Job[] | null>(null);
  const selected = signal<Job | null>(null);
  const runs = signal<ScheduledRun[] | null>(null);
  const loading = signal(false);
  const inventoryLoading = signal(false);
  const saving = signal(false);
  const editor = signal<{ job: Job | null; initialAgentId?: string; draft?: ScheduledJobDraft } | null>(null);
  const presetsOpen = signal(false);
  // An agent link lands in the new editor itself; later editors start clean.
  const landingAgent = props.initialAgentId?.() ?? null;
  const detailOpen = signal(landingAgent !== null);
  if (landingAgent !== null) editor.set({ job: null, initialAgentId: landingAgent });
  const openNewEditor = (draft?: ScheduledJobDraft) => {
    presetsOpen.set(false);
    detailOpen.set(true);
    editor.set({ job: null, draft });
  };
  const confirmingDelete = signal(false);
  const notice = signal<string | null>(null);
  const error = signal<string | null>(null);
  let version = 0;
  cleanup(() => { version += 1; });

  const flushChanges = watchScheduledChanges(sdk, "cron.job.changed",
    () => loading() || saving() || !!editor(), () => void load(selected(), true));

  async function load(job: Job | null, refreshInventory = false) {
    if (saving()) return;
    const request = ++version;
    const current = () => request === version && sdk.active();
    selected.set(job);
    if (!refreshInventory) {
      confirmingDelete.set(false);
      notice.set(null);
      runs.set(null);
    }
    loading.set(true);
    error.set(null);
    let readingInventory = refreshInventory || !job;
    inventoryLoading.set(readingInventory);
    try {
      if (readingInventory) {
        const inventory = await readScheduledJobs(sdk);
        if (!current()) return;
        jobs.set(inventory);
        inventoryLoading.set(false);
        const jobId = job?.id;
        job = inventory.find((row) => row.id === jobId) ?? null;
        selected.set(job);
        if (!job) {
          confirmingDelete.set(false);
          detailOpen.set(false);
          runs.set(null);
        }
      }
      if (job) {
        readingInventory = false;
        const history = await readScheduledRuns(sdk, job.id);
        if (!current()) return;
        runs.set(history);
      }
    } catch (failure) {
      if (!current()) return;
      runs.set(null);
      if (readingInventory || (failure instanceof RpcError && failure.code === -32000)) {
        jobs.set(null);
        selected.set(null);
        confirmingDelete.set(false);
        detailOpen.set(false);
      }
      error.set(scheduledJobError(failure, readingInventory ? "Could not load scheduled jobs." : "Could not load run history."));
    } finally {
      if (current()) {
        loading.set(false);
        inventoryLoading.set(false);
      }
      flushChanges();
    }
  }

  async function changeJob(job: Job, change: JobChange) {
    if (saving() || loading() || !sdk.active() || selected()?.id !== job.id) return;
    const request = ++version;
    const current = () => request === version && sdk.active();
    const params = change.kind === "toggle"
      ? { job_id: job.id, enabled: change.enabled } : { job_id: job.id };
    confirmingDelete.set(false);
    notice.set(null);
    saving.set(true);
    error.set(null);
    let acknowledged = false;
    try {
      const result = await sdk.invoke(`cron.${change.kind}`, params) as {
        job_id?: string;
        enabled?: boolean;
        triggered?: string;
        status?: string;
        deleted?: string;
      } | null;
      if (!current()) return;
      acknowledged = change.kind === "toggle" ? result?.job_id === job.id && result.enabled === change.enabled
        : change.kind === "run" ? result?.triggered === job.id && result.status === "queued"
        : result?.deleted === job.id;
      if (acknowledged) {
        notice.set(change.kind === "run" ? "Run queued. Check Recent runs for its result."
          : change.kind === "delete" ? "Scheduled job deleted."
          : change.enabled ? "Scheduled job enabled." : "Scheduled job disabled.");
      }
      const inventory = await readScheduledJobs(sdk);
      if (!current()) return;
      const updated = inventory.find((row) => row.id === job.id) ?? null;
      jobs.set(inventory);
      selected.set(updated);
      if (!updated) {
        runs.set(null);
        detailOpen.set(false);
      }
      if (!acknowledged || (change.kind === "toggle" && (updated?.enabled !== change.enabled || (job.parked && change.enabled && updated?.parked))) ||
          (change.kind === "delete" && !!updated)) {
        notice.set(null);
        error.set(change.kind === "toggle" ? "The requested job status could not be confirmed."
          : change.kind === "run" ? "The run request could not be confirmed." : "Job deletion could not be confirmed.");
      }
    } catch (failure) {
      if (!current()) return;
      jobs.set(null);
      selected.set(null);
      runs.set(null);
      detailOpen.set(false);
      error.set(scheduledJobError(failure, acknowledged ? "Could not read back the job. Refresh scheduled jobs."
        : "The operation could not be confirmed. Refresh the list before trying again."));
    } finally {
      if (current()) saving.set(false);
      flushChanges();
    }
  }

  void load(null);
  return (
    <ScheduledTaskWorkspace detailOpen={detailOpen()} chinese={props.chinese?.()} editing={!!editor()}
      onBack={() => { confirmingDelete.set(false); detailOpen.set(false); }}
      feedback={<If when={loading() || error() || notice()}><View class="gap-1 px-4 py-2">
        <If when={loading()}><Text class="text-muted-foreground">Checking scheduled jobs…</Text></If>
        <If when={error()}><Text class="text-destructive">{error()}</Text></If>
        <If when={notice()}><Text class="text-foreground">{notice()}</Text></If>
      </View></If>}
      list={<View class="gap-2 p-3">
        <Text class="font-semibold text-foreground">{t("Scheduled jobs", "计划任务")}</Text>
        <View class="flex-row flex-wrap gap-2">
          <Button class={PANEL_CONTROL} onPress={() => void load(selected(), true)} disabled={loading() || saving() || !!editor()}>
            <Text>{t("Refresh scheduled jobs", "刷新计划任务")}</Text>
          </Button>
          <If when={jobs() != null}>
            <Button class={PANEL_CONTROL} onPress={() => openNewEditor()} disabled={loading() || saving() || !!editor()}>
              <Text>{t("New scheduled job", "新建计划任务")}</Text>
            </Button>
            <Button class={PANEL_CONTROL} onPress={() => presetsOpen.set(!presetsOpen())} disabled={loading() || saving() || !!editor()}>
              <Text>{t("Quick create", "快捷创建")}</Text>
            </Button>
          </If>
        </View>
        <If when={jobs() != null && presetsOpen()}>
          <View class="gap-1 rounded-md border border-border p-2">
            <Each of={JOB_PRESETS} key={(preset) => preset.label}>{(preset) =>
              <Button class={PANEL_CONTROL} disabled={loading() || saving() || !!editor()}
                onPress={() => openNewEditor({ name: t(preset().label, preset().chinese), prompt: t(preset().prompt, preset().promptZh), schedule: preset().schedule })}>
                <Text>{t(preset().label, preset().chinese)}</Text>
              </Button>}
            </Each>
          </View>
        </If>
        <If when={jobs()?.length === 0}><Text class="text-muted-foreground">{t("No scheduled jobs.", "暂无计划任务。")}</Text></If>
        <Each of={jobs() ?? []} key={(job) => job.id}>
          {(job) => <NavigationRow label={t(`Open scheduled job ${job().name}`, `打开计划任务 ${job().name}`)} selected={selected()?.id === job().id}
            disabled={inventoryLoading() || saving() || !!editor()} onPress={() => {
              detailOpen.set(true);
              if (selected()?.id !== job().id || error() || runs() === null) void load(job());
            }}>
            <View class="min-w-0 flex-1 gap-1">
              <Text class="text-sm">{job().name} · {jobStatus(job())}</Text>
              <Text class="text-xs text-muted-foreground">{scheduleLabel(job().schedule_kind, chinese())}</Text>
              <If when={job().enabled && (job().next_run_at ?? 0) > 0}>
                <Text class="text-xs text-muted-foreground">{t("Next run", "下次运行")} · {dateLabel(job().next_run_at ?? 0)}</Text>
              </If>
              <If when={job().last_run_at != null}>
                <Text class="text-xs text-muted-foreground">{t("Last run", "上次运行")} · {dateLabel(job().last_run_at ?? 0)}{job().last_run_status ? ` · ${runStatus(job().last_run_status ?? "")}` : ""}</Text>
              </If>
              <If when={overdue(job())}><Text class="text-xs text-destructive">{t("Overdue", "已逾期")}</Text></If>
              <If when={(job().consecutive_errors ?? 0) > 0}>
                <Text class="text-xs text-destructive">{t("Consecutive failures", "连续失败")} · {job().consecutive_errors}</Text>
              </If>
            </View>
          </NavigationRow>}
        </Each>
      </View>}
      detail={<If when={editor()} else={<Scroll class="min-h-0 flex-1" scrollbar>
        <If when={selected()} else={<Text class="p-4 text-muted-foreground">Select a scheduled job.</Text>}>
          {(job) => <View class="gap-2 p-4">
            <Text class="font-semibold text-foreground">{job().name}</Text>
            <Text class="text-foreground">{t("Job status", "任务状态")} · {jobStatus(job())}</Text>
            <View class="flex-row flex-wrap gap-2">
              <Button onPress={() => editor.set({ job: job() })} disabled={loading() || saving() || confirmingDelete()}>
                <Text>{t("Edit scheduled job", "编辑计划任务")}</Text>
              </Button>
              <If when={job().parked}>
                <Button onPress={() => void changeJob(job(), { kind: "toggle", enabled: true })} disabled={loading() || saving() || confirmingDelete()}>
                  <Text>{t("Resume parked job", "恢复停驻任务")}</Text>
                </Button>
              </If>
              <Button onPress={() => void changeJob(job(), { kind: "toggle", enabled: !job().enabled })} disabled={loading() || saving() || confirmingDelete()}>
                <Text>{job().enabled ? t("Disable scheduled job", "停用计划任务") : t("Enable scheduled job", "启用计划任务")}</Text>
              </Button>
              <Button onPress={() => void changeJob(job(), { kind: "run" })} disabled={!job().enabled || job().running_at_ms != null || loading() || saving() || confirmingDelete()}>
                <Text>Run scheduled job now</Text>
              </Button>
              <Button onPress={() => confirmingDelete.set(true)} disabled={loading() || saving() || confirmingDelete()}>
                <Text>Delete scheduled job</Text>
              </Button>
            </View>
            <If when={confirmingDelete()}>
              <Text class="text-foreground">Delete {job().name}?</Text>
              <View class="flex-row flex-wrap gap-2">
                <Button onPress={() => confirmingDelete.set(false)}><Text>Cancel deletion</Text></Button>
                <Button onPress={() => void changeJob(job(), { kind: "delete" })}><Text>Confirm job deletion</Text></Button>
              </View>
            </If>
            <Text class="text-foreground">{t("Schedule", "计划")} · {scheduleLabel(job().schedule_kind, chinese(), job().timezone)}</Text>
            <Text class="text-foreground">Agent · {job().agent_id}</Text>
            <Text class="text-foreground">{t("Session", "会话")} · {job().session_target}</Text>
            <If when={job().next_run_at}>{(value) => <Text class="text-foreground">{t("Next run", "下次运行")} · {dateLabel(value())}</Text>}</If>
            <If when={job().last_run_at}>{(value) => <Text class="text-foreground">{t("Last run", "上次运行")} · {dateLabel(value())}</Text>}</If>
            <If when={overdue(job())}><Text class="text-destructive">{t("Overdue", "已逾期")}</Text></If>
            <If when={(job().consecutive_errors ?? 0) > 0}>
              <Text class="text-destructive">{t("Consecutive failures", "连续失败")} · {job().consecutive_errors}</Text>
            </If>
            <If when={job().last_error}><Text class="text-destructive">{job().last_error}</Text></If>
            <If when={job().last_delivery_status}>{(status) =>
              <Text class="text-foreground">{t("Last delivery", "上次投递")} · {taskDeliveryLabel(status(), chinese())}</Text>}
            </If>
            <If when={job().failure_alert}>{(alert) => <View class="gap-1">
              <Text class="text-foreground">Failure alert · After {alert().after} consecutive {alert().after === 1 ? "failure" : "failures"}</Text>
              <Text class="text-muted-foreground">Cooldown · {alert().cooldown_ms / 1000} seconds</Text>
              <Text class="text-muted-foreground">Alert target · {alert().target.kind}</Text>
            </View>}</If>
            <Text class="text-muted-foreground">{job().prompt}</Text>
            <Text class="font-semibold text-foreground">{t("Recent runs", "最近运行")}</Text>
            <If when={(runs()?.length ?? 0) > 0}><RunTimeline runs={runs() ?? []} /></If>
            <If when={runs()?.length === 0}><Text class="text-muted-foreground">{t("No recorded runs.", "暂无运行记录。")}</Text></If>
            <Each of={runs() ?? []} key={(run) => run.id}>
              {(run) => <View class="gap-1 rounded-md border border-border p-3">
                <Text class={runMarker(run().status).color}>{runStatus(run().status)}</Text>
                <Text class="text-muted-foreground">{t("Started", "开始时间")} · {dateLabel(run().started_at)}</Text>
                <If when={run().ended_at != null}><Text class="text-muted-foreground">{t("Finished", "结束时间")} · {dateLabel(run().ended_at ?? 0)}</Text></If>
                <If when={run().trigger_source}>{(source) =>
                  <Text class="text-muted-foreground">{t("Trigger", "触发来源")} · {taskTriggerLabel(source(), chinese())}</Text>}
                </If>
                <If when={run().duration_ms != null}><Text class="text-muted-foreground">{run().duration_ms} ms</Text></If>
                <If when={run().delivery_status}>{(status) =>
                  <Text class="text-muted-foreground">{t("Delivery", "投递")} · {taskDeliveryLabel(status(), chinese())}</Text>}
                </If>
                <If when={run().error_reason}>{(reason) =>
                  <Text class="text-destructive">{t("Failure type", "失败类型")} · {reason() === "permanent" ? t("Permanent", "永久")
                    : reason() === "transient" ? t("Transient", "暂时") : reason()}</Text>}
                </If>
                <If when={run().error}><Text class="text-destructive">{run().error}</Text></If>
              </View>}
            </Each>
          </View>}
        </If>
      </Scroll>}>
        {(view) => <ScheduledJobEditor sdk={sdk} job={view().job} draft={view().draft} chinese={props.chinese}
          initialAgentId={view().initialAgentId} readJobs={() => readScheduledJobs(sdk)}
          onCancel={(reload) => {
            editor.set(null);
            detailOpen.set(selected() !== null);
            if (reload) {
              jobs.set(null);
              void load(null);
            } else {
              flushChanges();
            }
          }} onRefused={(acknowledged) => {
            if (acknowledged) notice.set("Scheduled job save accepted by the Gateway.");
            jobs.set(null);
            selected.set(null);
            runs.set(null);
            detailOpen.set(false);
            error.set("Scheduled jobs require administrator permission.");
            editor.set(null);
          }} onSave={(inventory, saved) => {
            const editing = view().job !== null;
            jobs.set(inventory);
            selected.set(editing ? saved : null);
            if (!editing) {
              runs.set(null);
              detailOpen.set(false);
            }
            notice.set(editing ? t("Scheduled job updated.", "计划任务已更新。") : t("Scheduled job created.", "计划任务已创建。"));
            error.set(null);
            editor.set(null);
            flushChanges();
          }} />}
      </If>} />
  );
}
