import { type Translator, type MessageRef, messageSignal } from "../i18n";
import { cleanup, Scroll, signal, Text, View } from "nsh";
import { NavigationRow, PanelAction, PanelDialog, PanelEmpty, PanelRow, PanelSection, PanelStatus } from "../ui";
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

const JOB_PRESETS: { label: (t: Translator) => string; prompt: (t: Translator) => string; schedule: Schedule }[] = [
  { label: (t: Translator) => t("tasks.panel.daily_9_am_digest"), schedule: { kind: "cron", expr: "0 0 9 * * *" },
    prompt: (t: Translator) => t("tasks.panel.summarize_my_emails_calendar_and_tasks_for_today") },
  { label: (t: Translator) => t("tasks.panel.hourly_health_check"), schedule: { kind: "every", every_ms: 3_600_000 },
    prompt: (t: Translator) => t("tasks.panel.check_system_health_and_notify_on_anything_unusual") },
  { label: (t: Translator) => t("tasks.panel.weekly_monday_review"), schedule: { kind: "cron", expr: "0 0 10 * * MON" },
    prompt: (t: Translator) => t("tasks.panel.review_last_weeks_progress_and_plan_this_weeks_priorities") },
  { label: (t: Translator) => t("tasks.panel.every_5_minutes_monitor"), schedule: { kind: "every", every_ms: 300_000 },
    prompt: (t: Translator) => t("tasks.panel.run_a_lightweight_check_and_alert_me_only_on_changes") },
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

export function runMarker(status: string): { symbol: string; color: string; background: string; label: (t: Translator) => string } {
  switch (status.toLowerCase()) {
    case "success": case "ok": case "completed":
      return { symbol: "✓", color: "text-primary", background: "bg-primary", label: (t: Translator) => t("tasks.panel.succeeded") };
    case "failed": case "error":
      return { symbol: "×", color: "text-destructive", background: "bg-destructive", label: (t: Translator) => t("tasks.panel.failed") };
    case "timeout": case "timed_out":
      return { symbol: "!", color: "text-destructive", background: "bg-destructive", label: (t: Translator) => t("tasks.panel.timed_out") };
    case "running":
      return { symbol: "◐", color: "text-foreground", background: "bg-foreground", label: (t: Translator) => t("tasks.panel.running") };
    case "skipped": case "missed":
      return { symbol: "–", color: "text-muted-foreground", background: "bg-muted-foreground", label: (t: Translator) => t("tasks.panel.skipped") };
    default:
      return { symbol: "?", color: "text-muted-foreground", background: "bg-muted-foreground", label: () => status };
  }
}

function RunTimeline(props: { t: Translator; runs: ScheduledRun[] }) {
  const { t } = props;
  return <View class="flex-row flex-wrap gap-1" accessibilityLabel={t("tasks.panel.recent_run_timeline")}>
    <Each of={props.runs.slice(0, 12).reverse()} key={(run) => run.id}>{(run) => <View class="rounded-(--radius) bg-muted px-2 py-1">
      <Text class={runMarker(run().status).color} accessibilityLabel={`${dateLabel(run().started_at)} · ${runMarker(run().status).label(t)}`}>
        {runMarker(run().status).symbol}
      </Text>
    </View>}</Each>
  </View>;
}

function scheduleLabel(value: Schedule | null, t: Translator, timezone?: string | null): string {
  if (value?.kind === "cron") return `${value.expr} · ${timezone || value.tz || "UTC"}`;
  if (value?.kind === "every") return t("tasks.panel.every_seconds_seconds", { seconds: String(value.every_ms / 1000) });
  if (value?.kind === "at") return `${t("tasks.panel.once")} · ${dateLabel(value.at)}`;
  return t("tasks.panel.schedule_unavailable");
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

export function scheduledJobError(error: unknown, fallback: MessageRef): MessageRef {
  if (error instanceof RpcError && error.code === -32000) return { key: "tasks.panel.scheduled_jobs_require_administrator_permission", args: undefined };
  if (error instanceof RpcError && error.code === -32601) return { key: "tasks.panel.scheduled_jobs_are_unavailable_on_this_gateway", args: undefined };
  return fallback;
}

export function ScheduledJobs(props: { sdk: PanelSdk; initialAgentId?: () => string | null; t: Translator }) {
  const { sdk } = props;
  const { t } = props;
  const now = signal(Date.now());
  const clock = setInterval(() => now.set(Date.now()), 1000);
  cleanup(() => clearInterval(clock));
  const jobStatus = (job: Job) => job.parked ? t("tasks.panel.parked") : job.running_at_ms != null ? t("tasks.panel.running")
    : job.enabled ? t("tasks.panel.enabled") : t("tasks.panel.disabled");
  const overdue = (job: Job) => job.enabled && !job.parked && job.running_at_ms == null && job.next_run_at != null && job.next_run_at > 0 && job.next_run_at < now();
  const runStatus = (status: string) => runMarker(status).label(t);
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
  const notice = messageSignal(t);
  const error = messageSignal(t);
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
      notice.set("");
      runs.set(null);
    }
    loading.set(true);
    error.set("");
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
      error.set(scheduledJobError(failure, readingInventory ? { key: "tasks.panel.could_not_load_scheduled_jobs", args: undefined } : { key: "tasks.panel.could_not_load_run_history", args: undefined }));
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
    notice.set("");
    saving.set(true);
    error.set("");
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
        notice.set(change.kind === "run" ? { key: "tasks.panel.run_queued_check_recent_runs_for_its_result", args: undefined }
          : change.kind === "delete" ? { key: "tasks.panel.scheduled_job_deleted", args: undefined }
          : change.enabled ? { key: "tasks.panel.scheduled_job_enabled", args: undefined } : { key: "tasks.panel.scheduled_job_disabled", args: undefined });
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
        notice.set("");
        error.set(change.kind === "toggle" ? { key: "tasks.panel.the_requested_job_status_could_not_be_confirmed", args: undefined }
          : change.kind === "run" ? { key: "tasks.panel.the_run_request_could_not_be_confirmed", args: undefined } : { key: "tasks.panel.job_deletion_could_not_be_confirmed", args: undefined });
      }
    } catch (failure) {
      if (!current()) return;
      jobs.set(null);
      selected.set(null);
      runs.set(null);
      detailOpen.set(false);
      error.set(scheduledJobError(failure, acknowledged ? { key: "tasks.panel.could_not_read_back_the_job_refresh_scheduled_jobs", args: undefined }
        : { key: "tasks.panel.the_operation_could_not_be_confirmed_refresh_the_list_before", args: undefined }));
    } finally {
      if (current()) saving.set(false);
      flushChanges();
    }
  }

  void load(null);
  return (
    <ScheduledTaskWorkspace detailOpen={detailOpen()} t={t} editing={!!editor()}
      onBack={() => { confirmingDelete.set(false); detailOpen.set(false); }}
      feedback={<If when={loading() || error() || notice()}><View class="gap-1 px-4 py-2">
        <If when={loading()}><PanelStatus message={t("tasks.panel.checking_scheduled_jobs")} /></If>
        <If when={error()}>{(message) => <PanelStatus error message={message()} />}</If>
        <If when={notice()}>{(message) => <PanelStatus message={message()} />}</If>
      </View></If>}
      list={<View class="gap-2 p-3">
        <Text class="text-sm font-semibold text-foreground">{t("tasks.panel.scheduled_jobs")}</Text>
        <PanelRow>
          <PanelAction tone="quiet" onPress={() => void load(selected(), true)} disabled={loading() || saving() || !!editor()}
            label={t("tasks.panel.refresh_scheduled_jobs")} />
          <If when={jobs() != null}>
            <PanelAction tone="primary" onPress={() => openNewEditor()} disabled={loading() || saving() || !!editor()}
              label={t("tasks.panel.new_scheduled_job")} />
            <PanelAction expanded={presetsOpen()} onPress={() => presetsOpen.set(!presetsOpen())} disabled={loading() || saving() || !!editor()}
              label={t("tasks.panel.quick_create")} />
          </If>
        </PanelRow>
        <If when={jobs() != null && presetsOpen()}>
          <PanelSection gap="gap-1">
            <Each of={JOB_PRESETS} key={(preset) => preset.label}>{(preset) =>
              <PanelAction tone="quiet" class="justify-start" disabled={loading() || saving() || !!editor()}
                onPress={() => openNewEditor({ name: preset().label(t), prompt: preset().prompt(t), schedule: preset().schedule })}
                label={preset().label(t)} />}
            </Each>
          </PanelSection>
        </If>
        <If when={jobs()?.length === 0}><PanelEmpty text={t("tasks.panel.no_scheduled_jobs")} /></If>
        <Each of={jobs() ?? []} key={(job) => job.id}>
          {(job) => <NavigationRow label={t("tasks.panel.open_scheduled_job_name", { name: String(job().name) })} selected={selected()?.id === job().id}
            disabled={inventoryLoading() || saving() || !!editor()} onPress={() => {
              detailOpen.set(true);
              if (selected()?.id !== job().id || error() || runs() === null) void load(job());
            }}>
            <View class="min-w-0 flex-1 gap-1">
              <Text class="text-sm">{job().name} · {jobStatus(job())}</Text>
              <Text class="text-xs text-muted-foreground">{scheduleLabel(job().schedule_kind, t)}</Text>
              <If when={job().enabled && (job().next_run_at ?? 0) > 0}>
                <Text class="text-xs text-muted-foreground">{t("tasks.panel.next_run")} · {dateLabel(job().next_run_at ?? 0)}</Text>
              </If>
              <If when={job().last_run_at != null}>
                <Text class="text-xs text-muted-foreground">{t("tasks.panel.last_run")} · {dateLabel(job().last_run_at ?? 0)}{job().last_run_status ? ` · ${runStatus(job().last_run_status ?? "")}` : ""}</Text>
              </If>
              <If when={overdue(job())}><Text class="text-xs text-destructive">{t("tasks.panel.overdue")}</Text></If>
              <If when={(job().consecutive_errors ?? 0) > 0}>
                <Text class="text-xs text-destructive">{t("tasks.panel.consecutive_failures")} · {job().consecutive_errors}</Text>
              </If>
            </View>
          </NavigationRow>}
        </Each>
      </View>}
      detail={<If when={editor()} else={<Scroll class="min-h-0 flex-1" scrollbar>
        <If when={selected()} else={<PanelEmpty text={t("tasks.panel.select_a_scheduled_job")} />}>
          {(job) => <View class="gap-2 p-4">
            <Text class="text-sm font-semibold text-foreground">{job().name}</Text>
            <Text class="text-sm text-foreground">{t("tasks.panel.job_status")} · {jobStatus(job())}</Text>
            <PanelRow>
              <PanelAction onPress={() => editor.set({ job: job() })} disabled={loading() || saving() || confirmingDelete()}
                label={t("tasks.panel.edit_scheduled_job")} />
              <If when={job().parked}>
                <PanelAction onPress={() => void changeJob(job(), { kind: "toggle", enabled: true })} disabled={loading() || saving() || confirmingDelete()}
                  label={t("tasks.panel.resume_parked_job")} />
              </If>
              <PanelAction onPress={() => void changeJob(job(), { kind: "toggle", enabled: !job().enabled })} disabled={loading() || saving() || confirmingDelete()}
                label={job().enabled ? t("tasks.panel.disable_scheduled_job") : t("tasks.panel.enable_scheduled_job")} />
              <PanelAction onPress={() => void changeJob(job(), { kind: "run" })}
                disabled={!job().enabled || job().running_at_ms != null || loading() || saving() || confirmingDelete()}
                label={t("tasks.panel.run_scheduled_job_now")} />
              <PanelAction tone="danger" onPress={() => confirmingDelete.set(true)} disabled={loading() || saving() || confirmingDelete()}
                label={t("tasks.panel.delete_scheduled_job")} />
            </PanelRow>
            <If when={confirmingDelete()}>
              <PanelDialog title={t("tasks.panel.delete_name", { name: String(job().name) })}
                cancel={{ label: t("tasks.panel.cancel_deletion"), run: () => confirmingDelete.set(false) }}
                confirm={{ label: t("tasks.panel.confirm_job_deletion"), tone: "danger", disabled: saving(), run: () => changeJob(job(), { kind: "delete" }) }} />
            </If>
            <Text class="text-foreground">{t("tasks.panel.schedule")} · {scheduleLabel(job().schedule_kind, t, job().timezone)}</Text>
            <Text class="text-foreground">{t("tasks.panel.agent_id", { id: String(job().agent_id) })}</Text>
            <Text class="text-foreground">{t("tasks.panel.session")} · {job().session_target}</Text>
            <If when={job().next_run_at}>{(value) => <Text class="text-foreground">{t("tasks.panel.next_run")} · {dateLabel(value())}</Text>}</If>
            <If when={job().last_run_at}>{(value) => <Text class="text-foreground">{t("tasks.panel.last_run")} · {dateLabel(value())}</Text>}</If>
            <If when={overdue(job())}><Text class="text-destructive">{t("tasks.panel.overdue")}</Text></If>
            <If when={(job().consecutive_errors ?? 0) > 0}>
              <Text class="text-destructive">{t("tasks.panel.consecutive_failures")} · {job().consecutive_errors}</Text>
            </If>
            <If when={job().last_error}><Text class="text-destructive">{job().last_error}</Text></If>
            <If when={job().last_delivery_status}>{(status) =>
              <Text class="text-foreground">{t("tasks.panel.last_delivery")} · {taskDeliveryLabel(status(), t)}</Text>}
            </If>
            <If when={job().failure_alert}>{(alert) => <View class="gap-1">
              <Text class="text-foreground">{t("tasks.panel.failure_alert_count", { count: alert().after })}</Text>
              <Text class="text-muted-foreground">{t("tasks.panel.cooldown_seconds_seconds", { seconds: String(alert().cooldown_ms / 1000) })}</Text>
              <Text class="text-muted-foreground">{t("tasks.panel.alert_target_kind", { kind: String(alert().target.kind) })}</Text>
            </View>}</If>
            <Text class="text-muted-foreground">{job().prompt}</Text>
            <Text class="text-sm font-semibold text-foreground">{t("tasks.panel.recent_runs")}</Text>
            <If when={(runs()?.length ?? 0) > 0}><RunTimeline t={t} runs={runs() ?? []} /></If>
            <If when={runs()?.length === 0}><PanelEmpty text={t("tasks.panel.no_recorded_runs")} /></If>
            <Each of={runs() ?? []} key={(run) => run.id}>
              {(run) => <PanelSection gap="gap-1">
                <Text class={runMarker(run().status).color}>{runStatus(run().status)}</Text>
                <Text class="text-muted-foreground">{t("tasks.panel.started")} · {dateLabel(run().started_at)}</Text>
                <If when={run().ended_at != null}><Text class="text-muted-foreground">{t("tasks.panel.finished")} · {dateLabel(run().ended_at ?? 0)}</Text></If>
                <If when={run().trigger_source}>{(source) =>
                  <Text class="text-muted-foreground">{t("tasks.panel.trigger")} · {taskTriggerLabel(source(), t)}</Text>}
                </If>
                <If when={run().duration_ms != null}><Text class="tabular-nums text-muted-foreground">{t("tasks.panel.duration_ms", { duration: String(run().duration_ms) })}</Text></If>
                <If when={run().delivery_status}>{(status) =>
                  <Text class="text-muted-foreground">{t("tasks.panel.delivery")} · {taskDeliveryLabel(status(), t)}</Text>}
                </If>
                <If when={run().error_reason}>{(reason) =>
                  <Text class="text-destructive">{t("tasks.panel.failure_type")} · {reason() === "permanent" ? t("tasks.panel.permanent")
                    : reason() === "transient" ? t("tasks.panel.transient") : reason()}</Text>}
                </If>
                <If when={run().error}><Text class="text-destructive">{run().error}</Text></If>
              </PanelSection>}
            </Each>
          </View>}
        </If>
      </Scroll>}>
        {(view) => <ScheduledJobEditor sdk={sdk} job={view().job} draft={view().draft} t={t}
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
            if (acknowledged) notice.set({ key: "tasks.panel.scheduled_job_save_accepted_by_the_gateway", args: undefined });
            jobs.set(null);
            selected.set(null);
            runs.set(null);
            detailOpen.set(false);
            error.set({ key: "tasks.panel.scheduled_jobs_require_administrator_permission", args: undefined });
            editor.set(null);
          }} onSave={(inventory, saved) => {
            const editing = view().job !== null;
            jobs.set(inventory);
            selected.set(editing ? saved : null);
            if (!editing) {
              runs.set(null);
              detailOpen.set(false);
            }
            notice.set(editing ? { key: "tasks.panel.scheduled_job_updated", args: undefined } : { key: "tasks.panel.scheduled_job_created", args: undefined });
            error.set("");
            editor.set(null);
            flushChanges();
          }} />}
      </If>} />
  );
}
